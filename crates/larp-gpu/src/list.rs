//! Command allocators and command lists.
//!
//! The title's inlined code writes packets into a list only while its put
//! pointer is below a limit, and calls the list's method otherwise. Our
//! lists keep the pointer and every limit at zero, so every command reaches
//! the table as a call.
//!
//! Each list records onto a host command list as its methods are called
//! (decision 0007); draw state lives in `crate::draw`. Methods not
//! written yet log once with their caller, so a run lists what to do next.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::mem::offset_of;
use std::sync::{Arc, Mutex, MutexGuard};

use crate::object::{
    self, ALLOCATOR, E_INVALIDARG, HRESULT, Iid, LIST, Object, S_OK, Table, This, guid,
};
use crate::queue::Written;
use crate::resource::PAGEABLE_IIDS;

const ALLOCATOR_IIDS: [Iid; 4] = [
    guid(
        0x6102dee4,
        0xaf59,
        0x4b09,
        [0xb9, 0x99, 0xb4, 0x4d, 0x73, 0xf0, 0x9b, 0x24],
    ),
    PAGEABLE_IIDS[0],
    PAGEABLE_IIDS[1],
    PAGEABLE_IIDS[2],
];

/// The list interfaces up to `ID3D12GraphicsCommandList6` (the table has
/// all their slots): those whose ids are the same as on PC, the console's
/// own List5 and List6 (the title asks for List6), then the
/// device child's.
const LIST_IIDS: [Iid; 10] = [
    guid(
        0x7116d91c,
        0xe7e4,
        0x47ce,
        [0xb8, 0xc6, 0xec, 0x81, 0x68, 0xf4, 0x37, 0xe5],
    ),
    guid(
        0x5b160d0f,
        0xac1b,
        0x4185,
        [0x8b, 0xa8, 0xb3, 0xae, 0x42, 0xa5, 0xa4, 0x55],
    ),
    guid(
        0x553103fb,
        0x1fe7,
        0x4557,
        [0xbb, 0x38, 0x94, 0x6d, 0x7d, 0x0e, 0x7c, 0xa7],
    ),
    guid(
        0x38c3e585,
        0xff17,
        0x412c,
        [0x91, 0x50, 0x4f, 0xc6, 0xf9, 0xd7, 0x2a, 0x28],
    ),
    guid(
        0x6fda83a7,
        0xb84c,
        0x4e38,
        [0x9a, 0xc8, 0xc7, 0xbd, 0x22, 0x01, 0x6b, 0x3d],
    ),
    guid(
        0x8754318e,
        0xd3a9,
        0x4541,
        [0x98, 0xcf, 0x64, 0x5b, 0x50, 0xdc, 0x48, 0x74],
    ),
    guid(
        0x55050859,
        0x4024,
        0x474c,
        [0x98, 0xcf, 0x64, 0x5b, 0x51, 0xdc, 0x48, 0x74],
    ),
    guid(
        0xc3827890,
        0x4024,
        0x474c,
        [0x98, 0xcf, 0x64, 0x5b, 0x51, 0xdc, 0x48, 0x74],
    ),
    PAGEABLE_IIDS[1],
    PAGEABLE_IIDS[2],
];

#[repr(C)]
struct Allocator {
    object: Object,
    kind: u32,
}

/// The layout the title's inlined code reads.
#[repr(C)]
struct List {
    object: Object,
    kind: u32,
    /// The put pointer, then the plain, draw, API and unbiased API limits:
    /// all zero, so every inline check fails.
    put: [u64; 5],
    reserved: [u32; 64],
    /// State the inline code keeps for building packets; unused by us.
    graphics_root_headers: [u32; 128],
    compute_root_headers: [u32; 128],
    pipeline_shadow: [u32; 8],
    /// Newer titles' lists are larger: the title's state flush
    /// (title+0x32786) copies a pipeline's 32 bytes to +0x544..+0x564 and
    /// tests +0x548, so its layout runs past 0x560. Its size is unknown;
    /// this keeps our fields clear of whatever the title writes there.
    newer: [u32; 256],
    // Only these fields are borrowed mutably. COM reference counting and
    // reads of the guest header can continue independently.
    recorded: Mutex<Recorded>,
    thin: Mutex<thin::Front>,
}

/// One ownership domain: a queue takes the commands, uploads and descriptor
/// state together. An open list has one recorder (or one thin translator).
/// Close hands it to any number of submitters until the next exclusive reset.
#[derive(Default)]
struct Recorded {
    uploads: Vec<Vec<u8>>,
    host: Option<Arc<HostLease>>,
    /// Boxed: a submission takes it, and the bound views and roots it holds
    /// inline are kilobytes that would be copied at every hand-over.
    state: Box<crate::draw::State>,
    /// `state` came cleared from [`spare_state`] and nothing has used it
    /// since: the next reset only has to bind its pipeline.
    pristine: bool,
    earlier: Vec<Part>,
    gate: Vec<ValueWait>,
    compute: bool,
    closed: bool,
    taken: bool,
    worked: bool,
    syncs: u32,
}

impl Recorded {
    /// [`crate::draw::State::tables_done`], which marks the state used.
    fn tables_done(&mut self) {
        self.pristine = false;
        self.state.tables_done();
    }
}

/// SAFETY: only the exclusive recorder or translator may use this projection.
/// No queue may submit an open list. Thin submission waits for the final
/// translation to publish completion before exposing the back to any queue.
/// End the borrow before calling another method on this same recording.
#[inline]
unsafe fn recording<'a>(this: This) -> &'a mut Recorded {
    // SAFETY: the caller owns just the recording, never the whole COM object.
    unsafe { (*this.cast_mut().cast::<List>()).recorded.get_mut() }.unwrap_or_else(|e| e.into_inner())
}

/// All closed-list access, including inspection before a detach, uses this
/// same lock. A queue never holds two list locks at once.
fn locked_recording<'a>(this: This) -> MutexGuard<'a, Recorded> {
    // SAFETY: callers hold a live list through the operation. During recording
    // the sole recorder must end its exclusive borrow before locking here.
    unsafe { &(*this.cast::<List>()).recorded }.lock().unwrap_or_else(|e| e.into_inner())
}

impl Drop for List {
    fn drop(&mut self) {
        crate::dlssfg::discard_recording(std::ptr::from_ref(self).cast());
    }
}

/// One part of a title list cut at its waits: the waits the queue stands
/// at, then the host list that runs once they are met.
struct Part {
    waits: Vec<ValueWait>,
    host: Arc<HostLease>,
}
const _: () = assert!(offset_of!(List, put) == 0x18);
const _: () = assert!(offset_of!(List, pipeline_shadow) + 32 == 0x560);

/// Runs `f` directly on a non-thin list's host list and draw state without
/// `thin::for_external` or mutex overhead.
#[inline]
fn with_back_state(back: &mut Recorded, f: impl FnOnce(&crate::host::HostList, &mut crate::draw::State)) {
    let Some(list) = back.host.as_ref() else { return };
    debug_assert!(!back.pristine, "a host is given only by a reset, which takes the mark");
    #[cfg(feature = "diagnostics")]
    let started = std::time::Instant::now();
    f(list, &mut back.state);
    #[cfg(feature = "diagnostics")]
    crate::copystat::recorded(started);
}

/// Runs `f` with the host list and draw state of a title list, if there
/// is a host GPU.
pub(crate) fn with_state(this: This, f: impl FnOnce(&crate::host::HostList, &mut crate::draw::State)) {
    // A title list written down: the list of ours, its stream translated so far.
    let this = thin::for_external(this);
    if this.is_null() {
        return;
    }
    // SAFETY: the sole recorder owns this list. for_external has waited
    // for any earlier translated chunks to finish.
    with_back_state(unsafe { recording(this) }, f);
}

/// The submission of `lists` has run: each gives its descriptor tables'
/// slots back ([`crate::draw::State::tables_done`]). A list cut at waits
/// keeps them: its state goes with its last part.
pub(crate) fn tables_done(lists: &[This]) {
    for &this in lists {
        if this.is_null() {
            continue;
        }
        let mut list = locked_recording(this);
        if !waits_in(&list) {
            list.tables_done();
        }
    }
}

/// The host lists a title list was recorded into, as the addresses the
/// host knows them by: its earlier parts, then the one it records in.
#[cfg(feature = "diagnostics")]
pub(crate) fn host_parts(this: This) -> Vec<usize> {
    use windows::core::Interface;
    if this.is_null() {
        return Vec::new();
    }
    let list = locked_recording(this);
    list.earlier.iter().map(|p| &p.host).chain(list.host.as_ref())
        .map(|h| h.list.as_raw() as usize)
        .collect()
}

/// Keep a closed host alive while another queue may detach and recycle it.
/// Only the borrower and the flight need to agree on its lifetime.
pub(crate) struct Borrowed(Arc<HostLease>);

impl std::ops::Deref for Borrowed {
    type Target = crate::host::HostList;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

/// A recording method borrows only until its next call on this list.
#[inline]
fn recording_host<'a>(this: This) -> Option<&'a crate::host::HostList> {
    let this = thin::for_external(this);
    if this.is_null() {
        return None;
    }
    // SAFETY: the sole recorder owns the back after for_external drains it.
    unsafe { recording(this) }.host.as_deref().map(std::ops::Deref::deref)
}

/// Queue diagnostics can overlap a detach by another queue.
#[cfg(any(test, feature = "diagnostics"))]
pub(crate) fn host_list(this: This) -> Option<Borrowed> {
    let this = thin::for_external(this);
    if this.is_null() {
        return None;
    }
    locked_recording(this).host.clone().map(Borrowed)
}

/// Take a snapshot of all parts in recording order under the detach lock.
pub(crate) fn host_lists_of(this: This) -> smallvec::SmallVec<[Borrowed; 2]> {
    if this.is_null() {
        return smallvec::SmallVec::new();
    }
    let list = locked_recording(this);
    list.earlier.iter().map(|p| &p.host).chain(list.host.as_ref()).cloned().map(Borrowed).collect()
}

/// The last owner of a thin recording is returning its closed back to the
/// pool. Whether the shell now holds nothing: no host, and a cleared state.
pub(super) fn release_back(this: This) -> bool {
    let (earlier, uploads, gate, host, pristine);
    {
        let mut list = locked_recording(this);
        earlier = std::mem::take(&mut list.earlier);
        uploads = std::mem::take(&mut list.uploads);
        gate = std::mem::take(&mut list.gate);
        // A detached host belongs solely to the flight. Otherwise this is
        // an abandoned or synchronously completed recording. Its cut parts
        // were settled and closed at each cut, the tail at title close.
        if !list.taken {
            list.tables_done();
        }
        host = list.host.take();
        pristine = list.pristine;
        if !list.taken && list.closed && list.state.heap_pass_owed == 0 {
            for lease in earlier.iter().map(|part| &part.host).chain(host.iter()) {
                lease.reclaimable.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        }
    }
    // Only the final borrower may join a parked close and release allocators.
    // Do that off-lock, even when the shell will fit in BACKS.
    drop((gate, uploads, earlier, host));
    pristine
}

pub(crate) fn has_setup_sync(this: This) -> bool {
    !this.is_null() && locked_recording(this).syncs != 0
}

/// Runs `f` on the host list and draw state of the title's list `this`, if it is one of
/// ours (its function table is ours) and has a host list: for work of the layer's that a
/// hooked call of the title records in the middle of the list (`crate::rt`).
pub(crate) fn with_recording<R>(
    this: This,
    f: impl FnOnce(&crate::host::HostList, &mut crate::draw::State) -> R,
) -> Option<R> {
    // A title list written down (its table is not one of the two below): the list of ours.
    let this = if this.is_null() { this } else { thin::for_external(this) };
    if this.is_null() {
        return None;
    }
    // SAFETY: the title passes a command list, ours or not: an object whose first field is
    // its function table.
    let table = unsafe { this.cast::<*const ()>().read() };
    if table != LIST_FUNCTIONS.0.as_ptr().cast() && table != NEWER_LIST_FUNCTIONS.0.as_ptr().cast() {
        return None;
    }
    // SAFETY: one of our lists, by its table; exclusively recorded on this thread.
    let list = unsafe { recording(this) };
    let host = list.host.as_ref()?;
    host.note_gpu_work();
    host.bump_indirect_epoch();
    Some(f(host, &mut list.state))
}

/// The host side of a submitted list, taken from it: a queue that waits
/// for a fence runs it later, and the title may reset the list meanwhile.
/// With it go the upload memory and the dynamic descriptor slots its
/// commands name, kept until it has run.
pub(crate) struct Detached {
    host: Arc<HostLease>,
    _uploads: Vec<Vec<u8>>,
    /// The recording's draw state; none with an earlier part of a list cut
    /// at waits (the state goes with the list's last part).
    _state: Option<Box<crate::draw::State>>,
}

impl Detached {
    pub(crate) fn host(&self) -> &crate::host::HostList {
        &self.host
    }
}

/// Mark only the lists going to the host. Lists held behind a wait may
/// instead be discarded without ever reaching submission.
pub(crate) fn mark_sent(lists: &[Detached], order: &[usize]) {
    // Also required in release builds: once submitted, even a closed
    // repeat placeholder may only return via flight retirement.
    for &i in order {
        lists[i].host.sent.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// A released list, retained upload bytes and oversized indirect bytes.
struct Idle(Box<crate::host::HostList>, u64, u64);

const INDIRECT_HOT_MIN: u64 = 64 << 10;
static IDLE_INDIRECT_BYTES: [std::sync::atomic::AtomicU64; 2] =
    [const { std::sync::atomic::AtomicU64::new(0) }; 2];

fn idle_indirect_cap() -> u64 {
    static MB: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
    MB.get_or_init(|| std::env::var("LARP_IDLE_INDIRECT_CAP_MB").ok()?.trim().parse().ok())
        .unwrap_or_else(|| if crate::cardmem::tight_budget() { 16 } else { 32 })
        .saturating_mul(1 << 20)
}

fn over_indirect_cap(retained: u64, bytes: u64, cap: u64) -> bool {
    bytes > INDIRECT_HOT_MIN && cap != 0 && retained.saturating_add(bytes) > cap
}

pub(crate) fn idle_indirect_bytes() -> [u64; 2] {
    IDLE_INDIRECT_BYTES.each_ref().map(|v| v.load(std::sync::atomic::Ordering::Relaxed))
}

// SAFETY: all native closes have joined and nobody touches an idle
// list until exclusive ownership is transferred back out of the pool.
unsafe impl Send for Idle {}

/// Retired or unused host lists, given back (`crate::host::HostList::release`:
/// closed, holding no allocator): the host side of a list a queue held, or
/// of a part of a list cut at a wait, is taken from the title's list at its
/// submission, and the title's list needs another. Each was made new and
/// thrown away after its run: a hundred a frame in gameplay, each two
/// command allocators and two lists, and for four in ten a budget and an
/// argument buffer (one run: "104 host lists made 21.2 ms" a frame, and the
/// graphics kernel's time to free them). Kept by type, graphics then
/// compute (`HostList::compute`): a list is only ever given to a title list
/// of its own type, which is its queue's.
struct IdlePool {
    lists: [Vec<Idle>; 2],
    scratch: u64,
    indirect: [u64; 2],
}

impl IdlePool {
    const fn new() -> Self {
        Self { lists: [Vec::new(), Vec::new()], scratch: 0, indirect: [0; 2] }
    }
}

static IDLE: std::sync::Mutex<IdlePool> = std::sync::Mutex::new(IdlePool::new());
// Skip releasing a list for the pool when its list count is already full.
// Insertion still checks both limits with IDLE locked.
static IDLE_FULL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The most host lists kept idle, and the most upload memory they may keep
/// between them (a list keeps no scratch chunks over a reset). The count is
/// above what a frame's flights hold at once, not a budget: a list dropped
/// here is made again at the next need, with its prelude's list and its
/// budget and argument buffers, and on Microsoft's runtime each
/// of those is an allocation of the graphics kernel's own, mapped into the
/// card's address space and unmapped again (one run, native Windows, at
/// 128: 45 host lists made a frame, 250 allocations a second, the card
/// running packets 8% of the time; under vkd3d-proton they are pieces of
/// larger allocations and 7 lists a frame were made).
const IDLE_MOST: (usize, u64) = (1024, 256 << 20);

/// Keep enough cleared draw states for the observed ~100-list gameplay load,
/// without inheriting the much larger host-list retention ceiling.
const SPARE_STATES_MOST: usize = 128;

/// Draw states of lists that have run, cleared (`State::clear`), for the
/// title's lists whose state goes with their submission ([`detach`]): a
/// state taken new there grew its vectors and maps again in every
/// recording. At most [`SPARE_STATES_MOST`] of them.
static SPARE_STATES: std::sync::Mutex<Vec<Box<crate::draw::State>>> = std::sync::Mutex::new(Vec::new());

/// A cleared draw state ([`SPARE_STATES`]), or a new one.
fn spare_state() -> Box<crate::draw::State> {
    let spare = SPARE_STATES.lock().unwrap_or_else(|e| e.into_inner()).pop();
    spare.unwrap_or_else(|| {
        // A default state is not yet a cleared one (`pending_replay`).
        let mut state = Box::<crate::draw::State>::default();
        state.clear();
        state
    })
}

/// Keeps a state already cleared for [`spare_state`], up to the pool's limit.
fn keep_spare_state(state: Box<crate::draw::State>) {
    let mut spare = SPARE_STATES.lock().unwrap_or_else(|e| e.into_inner());
    if spare.len() < SPARE_STATES_MOST {
        spare.push(state);
    }
}

/// A host list that has run and was given back ([`IDLE`]), if one of the
/// type asked for (`compute`, as `HostList::compute`) is kept.
fn idle_list(compute: bool) -> Option<Box<crate::host::HostList>> {
    let mut idle = IDLE.lock().unwrap_or_else(|e| e.into_inner());
    let pool = usize::from(compute);
    let Idle(list, bytes, excess) = idle.lists[pool].pop()?;
    if excess != 0 {
        idle.indirect[pool] -= excess;
        IDLE_INDIRECT_BYTES[pool].store(idle.indirect[pool], std::sync::atomic::Ordering::Relaxed);
    }
    if idle.lists[0].len() + idle.lists[1].len() == IDLE_MOST.0 - 1 {
        IDLE_FULL.store(false, std::sync::atomic::Ordering::Release);
    }
    idle.scratch -= bytes;
    Some(list)
}

/// Whether the host lists of a title list of `kind` are compute ones
/// (`HostList::compute`): the type of the queue it is submitted to.
fn compute_for(kind: u32) -> bool {
    crate::queues::allocator_kind(kind == 2) == crate::allocators::COMPUTE
}

/// A host list open for recording on one of this thread's allocators (for
/// the part after a cut), of the type asked for (`compute`, as the part
/// before it): one that has run, or a new one.
fn fresh_list(compute: bool) -> Option<Box<crate::host::HostList>> {
    match idle_list(compute) {
        Some(list) => {
            list.open();
            Some(list)
        }
        None => crate::host::host().and_then(|h| h.new_list_for(compute).ok()).map(Box::new),
    }
}

/// Closed, on no allocator. Only a reset or a repeated submission needs one.
fn spare_list(compute: bool) -> Option<Box<crate::host::HostList>> {
    idle_list(compute)
        .or_else(|| crate::host::host().and_then(|h| h.new_closed_list_for(compute).ok()).map(Box::new))
}

/// The host sides of lists whose submission has run (submissions are
/// waited for; `ran` names the ones it ran, by their place in `lists`):
/// what they held is let go, as before, and the host lists are given back
/// (their allocators with them) and kept for [`fresh_list`] and
/// [`spare_list`].
pub(crate) fn recycle(lists: Vec<Detached>, ran: &[usize]) {
    for (i, Detached { host, _uploads, _state }) in lists.into_iter().enumerate() {
        // The descriptor slots and the upload memory its commands named
        // (the state cleared as dropping it did, and kept for another).
        if let Some(mut state) = _state {
            state.clear();
            keep_spare_state(state);
        }
        drop(_uploads);
        if !ran.contains(&i) {
            #[cfg(feature = "diagnostics")]
            crate::copystat::add(crate::copystat::C::HostListsNotRun, 1);
            continue;
        }
        host.ran.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Recycle only after both the queue and any borrowers of this closed list
/// have finished. The final Arc may go away on either side of a reset.
struct HostLease {
    /// Boxed for its whole life: a host list is kilobytes, and a hundred or
    /// more a frame go from the idle pool to a lease and back.
    host: Option<Box<crate::host::HostList>>,
    sent: std::sync::atomic::AtomicBool,
    ran: std::sync::atomic::AtomicBool,
    // Only set on a closed repeat placeholder or a settled back being
    // retired. Neither can ever be opened again through this lease.
    reclaimable: std::sync::atomic::AtomicBool,
}

impl HostLease {
    fn new(host: Box<crate::host::HostList>) -> Arc<Self> {
        Arc::new(Self { host: Some(host), sent: false.into(), ran: false.into(), reclaimable: false.into() })
    }

    fn repeat(compute: bool) -> Option<Arc<Self>> {
        let lease = Self::new(spare_list(compute)?);
        lease.reclaimable.store(true, std::sync::atomic::Ordering::Relaxed);
        Some(lease)
    }
}

impl std::ops::Deref for HostLease {
    type Target = crate::host::HostList;

    fn deref(&self) -> &Self::Target {
        self.host.as_deref().expect("host taken only at drop")
    }
}

fn idle_for_return(
    idle: &std::sync::Mutex<IdlePool>,
    pool: usize,
    bytes: u64,
    cap: u64,
    shed: impl FnOnce(),
) -> (std::sync::MutexGuard<'_, IdlePool>, u64) {
    let excess = if bytes > INDIRECT_HOT_MIN { bytes } else { 0 };
    if !over_indirect_cap(IDLE_INDIRECT_BYTES[pool].load(std::sync::atomic::Ordering::Relaxed), excess, cap) {
        let guard = idle.lock().unwrap_or_else(|e| e.into_inner());
        // Another returning list may have consumed the last headroom.
        if !over_indirect_cap(guard.indirect[pool], excess, cap) {
            return (guard, excess);
        }
    }
    // Neither the list lock nor COM destruction runs under IDLE.
    shed();
    (idle.lock().unwrap_or_else(|e| e.into_inner()), 0)
}

#[test]
fn idle_list_sheds_oversized_indirect_off_lock_and_retains_64kib_hot() {
    struct Probe<'a>(&'a std::sync::Mutex<IdlePool>);
    impl Drop for Probe<'_> {
        fn drop(&mut self) { assert!(self.0.try_lock().is_ok()); }
    }
    let pool = std::sync::Mutex::new(IdlePool::new());
    let cap = 16 << 20;
    pool.lock().unwrap().indirect[0] = cap;
    let (guard, excess) = idle_for_return(&pool, 0, 4 << 20, cap, || drop(Probe(&pool)));
    assert_eq!(excess, 0);
    drop(guard);
    for (queue, bytes, limit, expected) in [(0, 65536, cap, 0), (1, cap, cap, cap), (0, cap, 0, cap)] {
        let (mut guard, excess) = idle_for_return(&pool, queue, bytes, limit, || panic!("unexpected release"));
        assert_eq!(excess, expected);
        guard.indirect[queue] += excess;
        guard.indirect[queue] -= excess;
        assert_eq!(guard.indirect, [cap, 0]);
    }
}

impl Drop for HostLease {
    fn drop(&mut self) {
        let ran = *self.ran.get_mut();
        let sent = *self.sent.get_mut();
        debug_assert!(ran || !sent, "submitted host dropped before recycle");
        if !ran && (sent || !*self.reclaimable.get_mut()) {
            return;
        }
        let Some(host) = self.host.take() else { return };
        if IDLE_FULL.load(std::sync::atomic::Ordering::Acquire) {
            #[cfg(feature = "diagnostics")]
            crate::copystat::add(crate::copystat::C::HostListsOver, 1);
            return;
        }
        // As the title's reset does: what the list kept for its commands
        // goes; and its allocators' leases.
        host.release();
        debug_assert!(host.released());
        let bytes = host.scratch_kept();
        let pool = usize::from(host.compute);
        let indirect = host.indirect_bytes();
        let cap = if indirect > INDIRECT_HOT_MIN { idle_indirect_cap() } else { 0 };
        let (mut idle, excess) = idle_for_return(&IDLE, pool, indirect, cap, || {
            if let Some((buffer, freed)) = host.take_oversized_indirect(INDIRECT_HOT_MIN) {
                drop(buffer);
                crate::host::bind_trimmed(freed);
            }
        });
        let kept = idle.lists[0].len() + idle.lists[1].len();
        if kept < IDLE_MOST.0 && idle.scratch + bytes <= IDLE_MOST.1 {
            idle.lists[pool].push(Idle(host, bytes, excess));
            if excess != 0 {
                idle.indirect[pool] += excess;
                IDLE_INDIRECT_BYTES[pool].store(idle.indirect[pool], std::sync::atomic::Ordering::Relaxed);
            }
            idle.scratch += bytes;
            if kept + 1 == IDLE_MOST.0 {
                IDLE_FULL.store(true, std::sync::atomic::Ordering::Release);
            }
        } else {
            #[cfg(feature = "diagnostics")]
            crate::copystat::add(crate::copystat::C::HostListsOver, 1);
        }
    }
}

/// A wait for a memory value recorded into list `this`: the list is cut
/// there (`crate::queue`). On the console the queue runs the
/// list up to the wait, stands there until the value is in memory, and
/// runs on; the list's bottom-of-pipe writes before the wait are done by
/// then, and other queues may be waiting for exactly those. So the
/// recording is cut here: the host list so far is closed and kept as a
/// part of its own ([`Part`]), the title's calls record into a new host
/// list from here on, and the wait stands before that one. A submission
/// then gives the queue the parts in order ([`detach_parts`]).
///
/// A wait before any work (the first call after a reset, or a wait right
/// after another) cuts nothing: it joins the waits before the current
/// host list.
///
/// The host list after a wait begins with no barrier: what another queue
/// wrote before the value, ordered on the console by the signal and the
/// wait alone, ran in an earlier `ExecuteCommandLists` call, whose
/// completion orders it (`crate::barriers`, the module header).
///
/// A bottom-of-pipe value write that a queue may wait for ends its host
/// list too ([`end_at_write`]), so that a waiter goes behind what was
/// recorded before the write and nothing after it.
fn cut(this: This, wait: ValueWait) {
    waited_at(&wait);
    if this.is_null() {
        return;
    }
    // SAFETY: the title passes one of our lists; a list is recorded by one
    // thread at a time and is not submitted while it records.
    let list = unsafe { recording(this) };
    let Some(current) = list.host.as_ref() else {
        return;
    };
    list.state.settle_before_close(current);
    if current.untouched() {
        list.gate.push(wait);
        return;
    }
    let Some(fresh) = fresh_list(current.compute) else {
        // shortcut: without a new host list the wait stands before the part
        // it was recorded in.
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| tracing::warn!("command lists: no host list for the part after a wait; the wait moves to the part's start (said once)"));
        list.gate.push(wait);
        return;
    };
    // The title's queries open here go on in the next part.
    let open = crate::query::hand_over(current);
    current.close();
    static CUTS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    if CUTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 4 {
        tracing::debug!(parts = list.earlier.len() + 2, "command lists: a list is cut at a wait for a memory value");
    }
    if let Some(done) = list.host.replace(HostLease::new(fresh)) {
        let waits = std::mem::replace(&mut list.gate, vec![wait]);
        list.earlier.push(Part { waits, host: done });
    }
    // What the title set so far, on the new host list.
    if let Some(host) = list.host.as_ref() {
        list.state.replay(host);
        if !open.is_empty() {
            host.note_gpu_work();
        }
        crate::query::take_over(host, open);
    }
}

/// The memory value waits have named, as the 8-byte words they read: a
/// bottom-of-pipe value write into one of them ends its host list
/// ([`end_at_write`]). The title waits for values in slots it keeps for
/// the purpose and writes them every frame (its cross-queue fences), so a
/// slot is named by the first frame's waits; a write into a slot no wait
/// has named yet counts when its flight has run, later than its place,
/// never earlier.
static WAITED: std::sync::Mutex<Option<std::collections::HashSet<u64>>> = std::sync::Mutex::new(None);

/// Notes the memory `wait` reads ([`WAITED`]).
fn waited_at(wait: &ValueWait) {
    let (address, bytes) = wait.place();
    if address == 0 {
        return;
    }
    let mut waited = WAITED.lock().unwrap_or_else(|e| e.into_inner());
    let words = waited.get_or_insert_with(Default::default);
    for word in (address as u64 & !7..address as u64 + bytes as u64).step_by(8) {
        words.insert(word);
    }
}

/// Whether a value wait has named any of the `bytes` at `address`
/// ([`WAITED`]).
fn waited(address: u64, bytes: usize) -> bool {
    let waited = WAITED.lock().unwrap_or_else(|e| e.into_inner());
    let Some(words) = waited.as_ref() else {
        return false;
    };
    (address & !7..address + bytes as u64).step_by(8).any(|word| words.contains(&word))
}

/// A bottom-of-pipe value write into memory a value wait has named
/// ([`WAITED`]), recorded into list `this`: on the console it is made when
/// the work recorded before it in the queue has run, and a queue waiting
/// for it goes on from there, while the work recorded after it runs on.
/// So the host list so far takes the write as its last thing, is closed
/// and kept as a part of its own ([`Part`], with no wait before the part
/// after it), and the title's calls record into a new host list from here
/// on, which takes what the title set so far, as at a wait ([`cut`]). The
/// submission sends the lists in groups, a fence signal behind each list
/// that ends at such a write (`crate::host::Host::submit`), and a queue
/// waiting for the value goes behind that signal.
///
/// With nothing recorded since a part that ended at a write, and no wait
/// between, the write joins that part: nothing lies between the two
/// places. Without a new host list the write stays in the host list it was
/// recorded in and counts when that one has run (said once, counted).
fn end_at_write(this: This, address: u64, what: Written, bytes: usize) {
    use crate::queues::{WRITE_ENDED, WRITE_JOINED, WRITE_NO_LIST, write};
    // SAFETY: the title passes one of our lists; a list is recorded by one
    // thread at a time and is not submitted while it records.
    let list = unsafe { recording(this) };
    let Some(current) = list.host.as_ref() else {
        return;
    };
    list.state.settle_before_close(current);
    if list.gate.is_empty()
        && current.untouched()
        && let Some(last) = list.earlier.last()
        && last.host.ends_at_write()
    {
        defer_write_on(&last.host, address, what, bytes);
        write(WRITE_JOINED);
        return;
    }
    defer_write_on(current, address, what, bytes);
    let Some(fresh) = fresh_list(current.compute) else {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            tracing::warn!(
                "command lists: no host list for the part after a bottom-of-pipe write; it counts when its list has run \
                 (said once)"
            )
        });
        write(WRITE_NO_LIST);
        return;
    };
    // The title's queries open here go on in the next part.
    let open = crate::query::hand_over(current);
    current.end_at_write();
    current.close();
    static ENDS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    if ENDS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 4 {
        tracing::debug!(
            parts = list.earlier.len() + 2,
            address = format_args!("{address:#x}"),
            "command lists: a host list ends at a bottom-of-pipe write a queue may wait for"
        );
    }
    if let Some(done) = list.host.replace(HostLease::new(fresh)) {
        let waits = std::mem::take(&mut list.gate);
        list.earlier.push(Part { waits, host: done });
    }
    // What the title set so far, on the new host list.
    if let Some(host) = list.host.as_ref() {
        list.state.replay(host);
        if !open.is_empty() {
            host.note_gpu_work();
        }
        crate::query::take_over(host, open);
    }
    write(WRITE_ENDED);
}

/// Whether title list `list` recorded a wait for a memory value: then a
/// submission gives it to its queue part by part ([`detach_parts`]).
fn waits_in(list: &Recorded) -> bool {
    !list.gate.is_empty() || list.earlier.iter().any(|p| !p.waits.is_empty())
}

/// Whether list `this` recorded a wait for a memory value (with waits cut
/// into lists).
pub(crate) fn cut_list(this: This) -> bool {
    if this.is_null() {
        return false;
    }
    waits_in(&locked_recording(this))
}

/// What a queue is given for submitted lists that were cut at their waits:
/// the waits it stands at, the host lists it runs once they are met, and
/// the order those run in.
pub(crate) type Parts = Vec<(Vec<ValueWait>, Vec<Detached>, Vec<usize>)>;

/// Takes the host sides of the submitted `lists`, part by part ([`cut`]),
/// leaving each list hostless until reset or repeat, as [`detach`] does.
/// What comes back is in the order the queue runs it: a
/// new entry starts at every part that has waits; host lists without
/// waits join the entry before them. The list's upload memory and draw
/// state (its dynamic descriptor slots) go with its last part, which runs
/// last.
/// shortcut: a list the submission names a second time runs again only if
/// it has no wait and its host lists are in the entry being filled;
/// otherwise the second naming is dropped (logged once).
pub(crate) fn detach_parts(lists: &[This]) -> Parts {
    let mut parts: Parts = vec![(Vec::new(), Vec::new(), Vec::new())];
    // The lists taken: where its host lists are (entry, places), or none
    // for a list with a wait.
    let mut seen = crate::host::FastMap::<This, Option<(usize, Vec<usize>)>>::default();
    for &this in lists {
        if this.is_null() {
            continue;
        }
        if let Some(at) = seen.get(&this) {
            match at {
                Some((entry, places)) if entry + 1 == parts.len() => parts[*entry].2.extend_from_slice(places),
                _ => {
                    static ONCE: std::sync::Once = std::sync::Once::new();
                    ONCE.call_once(|| {
                        tracing::warn!(
                            "command lists: a list named twice by a submission that waits for memory values runs once \
                             (said once)"
                        )
                    });
                }
            }
            continue;
        }
        let Some((host, earlier, gate, uploads, state)) = take_recording(this) else {
            continue;
        };
        let single = gate.is_empty() && earlier.iter().all(|part| part.waits.is_empty());
        let mut pieces: Vec<(Vec<ValueWait>, Detached)> = earlier
            .into_iter()
            .map(|part| {
                (
                    part.waits,
                    Detached {
                        host: part.host,
                        _uploads: Vec::new(),
                        _state: None,
                    },
                )
            })
            .collect();
        pieces.push((
            gate,
            Detached {
                host,
                _uploads: uploads,
                _state: Some(state),
            },
        ));
        let mut places = Vec::new();
        for (waits, detached) in pieces {
            if !waits.is_empty() {
                parts.push((waits, Vec::new(), Vec::new()));
            }
            let entry = parts.len() - 1;
            let (_, taken, order) = &mut parts[entry];
            let place = taken.len();
            order.push(place);
            taken.push(detached);
            places.push(place);
        }
        seen.insert(this, single.then(|| (parts.len() - 1, places)));
    }
    // (The first entry is empty if the first list begins with a wait.)
    parts.retain(|(_, taken, _)| !taken.is_empty());
    parts
}

impl Recorded {
    fn take_hosts(&mut self, spare: impl FnOnce(bool) -> Option<Arc<HostLease>>) -> Option<(Arc<HostLease>, Vec<Part>)> {
        // Only a resubmission needs a closed placeholder for setup syncs.
        let host = if self.taken { spare(self.compute)? } else { self.host.take()? };
        self.taken = true;
        Some((host, std::mem::take(&mut self.earlier)))
    }

    fn take_payload(&mut self) -> (Vec<Vec<u8>>, Box<crate::draw::State>) {
        self.pristine = true;
        (std::mem::take(&mut self.uploads), std::mem::replace(&mut self.state, spare_state()))
    }
}

type TakenRecording = (Arc<HostLease>, Vec<Part>, Vec<ValueWait>, Vec<Vec<u8>>, Box<crate::draw::State>);

/// Both detach paths replace the entire recording under the same guard as
/// tables_done. A repeated submission takes the spare and repeats only syncs.
fn take_recording(this: This) -> Option<TakenRecording> {
    let mut list = locked_recording(this);
    let again = list.taken;
    let (host, earlier) = list.take_hosts(HostLease::repeat)?;
    let first = earlier.first().map_or(&host, |part| &part.host);
    if !again {
        list.worked = !first.untouched();
    }
    first.mark(crate::host::Repeat {
        syncs: list.syncs > 0,
        again,
        worked: again && list.worked,
    });
    let gate = std::mem::take(&mut list.gate);
    let (uploads, state) = list.take_payload();
    debug_assert_eq!(state.heap_pass_owed, 0);
    Some((host, earlier, gate, uploads, state))
}

/// Takes the host sides of submitted lists without waits for memory values
/// (each once, however often the submission names it): what was taken,
/// and which of them run in what order. A list cut at its bottom-of-pipe
/// writes ([`end_at_write`]) gives its parts in order, its upload memory and
/// draw state going with the last.
pub(crate) fn detach(lists: &[This]) -> (Vec<Detached>, Vec<usize>) {
    let mut taken: Vec<Detached> = Vec::with_capacity(lists.len());
    // The lists taken, with the places of their host lists in `taken`.
    let mut seen = crate::host::FastMap::<This, std::ops::Range<usize>>::default();
    let mut order = Vec::with_capacity(lists.len());
    for &this in lists {
        if this.is_null() {
            continue;
        }
        if let Some(places) = seen.get(&this) {
            order.extend(places.clone());
            continue;
        }
        let Some((host, earlier, _, uploads, state)) = take_recording(this) else {
            continue;
        };
        let start = taken.len();
        for part in earlier {
            taken.push(Detached {
                host: part.host,
                _uploads: Vec::new(),
                _state: None,
            });
        }
        taken.push(Detached {
            host,
            _uploads: uploads,
            _state: Some(state),
        });
        let places = start..taken.len();
        order.extend(places.clone());
        seen.insert(this, places);
    }
    (taken, order)
}

pub(crate) extern "system" fn create_allocator(
    _: This,
    kind: u32,
    iid: *const Iid,
    out: *mut This,
) -> HRESULT {
    let allocator = Box::new(Allocator {
        object: Object::new(&ALLOCATOR_FUNCTIONS),
        kind,
    });
    object::hand_out(ALLOCATOR, allocator, iid, &ALLOCATOR_IIDS, out)
}

/// Lists start open, as in D3D12.
pub(crate) extern "system" fn create_list(
    _: This,
    _nodes: u32,
    kind: u32,
    allocator: This,
    pipeline: This,
    iid: *const Iid,
    out: *mut This,
) -> HRESULT {
    new_list(kind, allocator, pipeline, iid, out)
}

/// The console's list creation: type, flags, node mask and barrier batch
/// size in a description.
#[repr(C)]
#[derive(Debug)]
pub(crate) struct ListDesc {
    kind: u32,
    flags: u32,
    nodes: u32,
    barrier_batch: u32,
}

pub(crate) extern "system" fn create_list_x(
    _: This,
    desc: *const ListDesc,
    allocator: This,
    pipeline: This,
    iid: *const Iid,
    out: *mut This,
) -> HRESULT {
    // SAFETY: the title passes a description (null is tolerated).
    let Some(desc) = (unsafe { desc.as_ref() }) else {
        return E_INVALIDARG;
    };
    tracing::debug!(?desc, "command lists: console command list made");
    new_list(desc.kind, allocator, pipeline, iid, out)
}

/// `pipeline` is the list's initial pipeline (null: none), bound until the
/// title sets another, as after a reset.
fn new_list(
    kind: u32,
    allocator: This,
    pipeline: This,
    iid: *const Iid,
    out: *mut This,
) -> HRESULT {
    if allocator.is_null() {
        return E_INVALIDARG;
    }
    tracing::debug!(kind, "command lists: made");
    if thin::on() {
        let mut list = boxed(kind, pipeline, Made::Front);
        list.thin.get_mut().unwrap_or_else(|e| e.into_inner()).begin(kind, pipeline);
        return object::hand_out(LIST, list, iid, &LIST_IIDS, out);
    }
    object::hand_out(LIST, boxed(kind, pipeline, Made::Title), iid, &LIST_IIDS, out)
}

/// How a list is made ([`boxed`]).
#[derive(Clone, Copy, PartialEq)]
enum Made {
    /// A title's, recording into a host list.
    Title,
    /// A title's whose calls are written down ([`thin`]): no host list.
    Front,
    /// A hostless shell. The translator acquires its host at RESET.
    Back,
}

/// A list of ours for [`thin`] to make recordings on.
fn back_list_boxed(kind: u32) -> Box<List> {
    boxed(kind, std::ptr::null(), Made::Back)
}

fn boxed(kind: u32, pipeline: This, made: Made) -> Box<List> {
    // A back starts on a cleared state, its pipeline bound by its reset.
    let pristine = made == Made::Back && pipeline.is_null();
    let mut recorded = Recorded {
        compute: compute_for(kind),
        host: match made {
            Made::Title => crate::host::host().and_then(|h| match h.new_list_for(kind == 2) {
                Ok(list) => Some(Box::new(list)),
                Err(e) => {
                    tracing::warn!(error = %e, "command lists: no host command list");
                    None
                }
            }),
            Made::Front | Made::Back => None,
        }
        .map(HostLease::new),
        state: if pristine { spare_state() } else { Box::default() },
        pristine,
        // Spelled out: `..default()` would make a second draw state to drop.
        uploads: Vec::new(),
        earlier: Vec::new(),
        gate: Vec::new(),
        closed: false,
        taken: false,
        worked: false,
        syncs: 0,
    };
    if !pristine {
        recorded.state.reset(pipeline);
    }
    Box::new(List {
        object: match (crate::device::newer(), made == Made::Front) {
            (true, false) => Object::new(&NEWER_LIST_FUNCTIONS),
            (false, false) => Object::new(&LIST_FUNCTIONS),
            (true, true) => Object::new(&NEWER_THIN_FUNCTIONS),
            (false, true) => Object::new(&THIN_FUNCTIONS),
        },
        kind,
        put: [0; 5],
        reserved: [0; 64],
        graphics_root_headers: [0; 128],
        compute_root_headers: [0; 128],
        pipeline_shadow: [0; 8],
        newer: [0; 256],
        recorded: Mutex::new(recorded),
        thin: Mutex::default(),
    })
}

extern "system" fn allocator_query(this: This, iid: *const Iid, out: *mut This) -> HRESULT {
    let found = object::is(iid, &ALLOCATOR_IIDS).then_some(this);
    object::answer(ALLOCATOR, iid, found, out)
}
extern "system" fn allocator_release(this: This) -> u32 {
    object::release_boxed::<Allocator>(this)
}
/// Nothing is recorded, so there is nothing to free.
extern "system" fn allocator_reset(_: This) -> HRESULT {
    S_OK
}

extern "system" fn list_query(this: This, iid: *const Iid, out: *mut This) -> HRESULT {
    object::answer(LIST, iid, object::is(iid, &LIST_IIDS).then_some(this), out)
}
extern "system" fn list_release(this: This) -> u32 {
    object::release_boxed::<List>(this)
}
extern "system" fn list_type(this: This) -> u32 {
    // SAFETY: `this` is one of our lists.
    unsafe { (*this.cast::<List>()).kind }
}
extern "system" fn close(this: This) -> HRESULT {
    let _zone = larp_tracy::zone!("list: close");
    let this = thin::for_external(this);
    if !this.is_null() {
        // SAFETY: the title passes one of our lists; closed on its recording thread.
        let list = unsafe { recording(this) };
        if let Some(host) = list.host.as_ref() {
            list.state.settle_before_close(host);
            host.close_title();
            list.closed = true;
        }
    }
    S_OK
}
extern "system" fn reset(this: This, allocator: This, pipeline: This) -> HRESULT {
    if allocator.is_null() {
        return E_INVALIDARG;
    }
    crate::dlssfg::discard_recording(this);
    larp_tracy::title_thread_name("title: records lists");
    let _zone = larp_tracy::zone!("list: reset");
    // Every submission of the list has run (submissions are waited for).
    // The parts of a recording that was cut and never submitted go with it
    // (a submission takes the parts it runs).
    let (spare, pristine) = {
        // SAFETY: the title passes one of our lists, and neither records
        // into it nor submits it during its reset.
        let list = unsafe { recording(this) };
        list.uploads.clear();
        list.earlier.clear();
        list.gate.clear();
        list.closed = false;
        // Only a newly acquired spare is known clean. Repeat placeholders
        // never enter list.host and must pass through release before reuse.
        let spare = list.host.is_none();
        if spare {
            list.host = spare_list(list.compute).map(HostLease::new);
        }
        list.taken = false;
        list.worked = false;
        list.syncs = 0;
        (spare, std::mem::take(&mut list.pristine))
    };
    with_state(this, |host, state| {
        host.reset_for_recording(spare);
        crate::cardzones::own(host, crate::cardzones::START);
        if pristine {
            // Cleared when the last submission was recycled, and untouched
            // since: clearing it again only walks its cold tables.
            state.set_pipeline(pipeline);
        } else {
            state.reset(pipeline);
        }
    });
    S_OK
}

/// A resource barrier as titles pass it: type, flags, then a resource and
/// either a subresource and two states (transition) or a second resource
/// (aliasing). The same layout as the host's.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct Barrier {
    kind: u32,
    flags: u32,
    first: This,
    second: u64,
    last: u64,
}

// Based on mynzjerko's larp f93a07e9 via ByBogdy.
// Legacy barriers borrow native pointers until execution. Keep the owner
// of the resource actually named, including on deferred thin-list replay.
enum LegacyOperand {
    Global,
    Copy(Arc<crate::resource::HostTexture>),
    Twin(Arc<crate::resource::Twin>),
}

impl LegacyOperand {
    fn resolve(resource: This, uav: bool) -> Option<Self> {
        if resource.is_null() {
            return Some(Self::Global);
        }
        let (copy, twin) = crate::resource::host_side(resource)?;
        if uav && let Some(twin) = twin {
            // Preserve the diagnostics census of twins asked for by a UAV.
            #[cfg(feature = "diagnostics")]
            let _ = crate::resource::twin_resource(resource);
            return Some(Self::Twin(twin));
        }
        // Ordinary title textures use enhanced barriers. Their legacy
        // barrier covers all resources, as does an explicit null operand.
        Some(if copy.rest().is_some() {
            Self::Copy(copy)
        } else {
            Self::Global
        })
    }

    fn hold(self, list: &crate::host::HostList) -> This {
        use windows::core::Interface;
        match self {
            Self::Global => std::ptr::null(),
            Self::Copy(copy) => {
                let ptr = copy.texture.as_raw();
                list.hold(Box::new(copy));
                ptr.cast()
            }
            Self::Twin(twin) => {
                list.holds_twin(&twin);
                twin.colour.texture.as_raw().cast()
            }
        }
    }
}

fn legacy_barrier<T>(
    b: &Barrier,
    resolve: impl Fn(This, bool) -> Option<T>,
    mut hold: impl FnMut(T) -> This,
) -> Option<Barrier> {
    match b.kind {
        1 => {
            // Resolve both operands before committing either to the list.
            let before = resolve(b.first, false)?;
            let after = resolve(b.second as This, false)?;
            Some(Barrier {
                first: hold(before),
                second: hold(after) as u64,
                ..*b
            })
        }
        2 => Some(Barrier {
            first: hold(resolve(b.first, true)?),
            ..*b
        }),
        _ => None,
    }
}

/// Transitions are recorded as texture barriers. A failed host lookup
/// drops the legacy entry, leaving the buffer fallback to the batch.
fn host_barrier(list: &crate::host::HostList, b: &Barrier) -> Option<Barrier> {
    match b.kind {
        0 => {
            // A split barrier's first half: its second half transitions.
            const BEGIN_ONLY: u32 = 1;
            if b.flags & BEGIN_ONLY != 0 {
                return None;
            }
            if crate::resource::host_side(b.first).is_some() {
                let (subresource, before) = (b.second as u32, (b.second >> 32) as u32);
                crate::barriers::title_transition(list, b.first as usize, subresource, before, b.last as u32);
            }
            None
        }
        _ => legacy_barrier(b, LegacyOperand::resolve, |operand| operand.hold(list)),
    }
}

/// An unordered access barrier on every resource: earlier shader writes
/// finish before later work reads or writes.
const UAV_BARRIER: Barrier = Barrier {
    kind: 2,
    flags: 0,
    first: std::ptr::null(),
    second: 0,
    last: 0,
};

/// Returns the console's barrier "actions" (none).
extern "system" fn barrier(this: This, count: u32, barriers: *const Barrier) -> u32 {
    let _zone = larp_tracy::zone_fine!("list: barrier");
    thread_local! {
        static LEGACY: std::cell::RefCell<Vec<Barrier>> = const { std::cell::RefCell::new(Vec::new()) };
    }
    if let Some(list) = recording_host(this)
        && !barriers.is_null()
        && count != 0
    {
        // SAFETY: the title passes `count` barriers.
        let barriers = unsafe { std::slice::from_raw_parts(barriers, count as usize) };
        LEGACY.with_borrow_mut(|host| {
            host.clear();
            host.extend(barriers.iter().filter_map(|b| host_barrier(list, b)));
            // Buffers have host copies, not resources the barrier can name:
            // a barrier on one waits for every shader write before it.
            if barriers.iter().any(|b| {
                b.kind != 1 && !b.first.is_null() && crate::resource::buffer_bytes(b.first).is_some()
            }) {
                host.push(UAV_BARRIER);
                #[cfg(feature = "diagnostics")]
                crate::copystat::add(crate::copystat::C::WaitsForBuffers, 1);
            }
            if !host.is_empty() {
                list.note_gpu_work();
                list.bump_indirect_epoch();
                #[cfg(feature = "diagnostics")]
                crate::barriers::other_barrier(list);
                use windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_BARRIER;
                const _: () = assert!(size_of::<Barrier>() == size_of::<D3D12_RESOURCE_BARRIER>());
                // SAFETY: the same layout; borrowed resource pointers, never
                // released through this slice.
                let host = unsafe {
                    std::slice::from_raw_parts(
                        host.as_ptr().cast::<D3D12_RESOURCE_BARRIER>(),
                        host.len(),
                    )
                };
                // SAFETY: an open list and live resources.
                unsafe { list.list.ResourceBarrier(host) };
            }
        });
    }
    0
}

/// A command of the title's about to be recorded into the list uses
/// title texture `resource` in a way that needs legacy state `state`
/// (`crate::host::HostList::uses`): nothing for a resource with no host
/// texture.
#[cfg_attr(feature = "diagnostics", track_caller)]
pub(crate) fn uses(list: &crate::host::HostList, resource: This, state: u32) {
    if let Some((copy, _)) = crate::resource::host_side(resource) {
        list.uses(resource, &copy, state);
    }
}

const COPY_DEST: u32 = 0x400;
const COPY_SOURCE: u32 = 0x800;

/// `len` bytes at `offset` of a title buffer, if they are inside it.
fn buffer_range(buffer: This, offset: u64, len: u64) -> Option<*mut u8> {
    let (data, size) = crate::resource::buffer_bytes(buffer)?;
    let end = offset.checked_add(len)?;
    if end > size {
        tracing::warn!(offset, len, size, "copies: a range reaches outside its buffer");
        return None;
    }
    // SAFETY: inside the buffer, checked above.
    Some(unsafe { data.add(offset as usize) })
}

/// A GPU copy of the title's, `len` bytes from title address `src` to
/// `dst`, of which a side is memory the GPU owns
/// (`crate::regions::owned`), or whose source lies in a buffer object of
/// `crate::bufobj`'s class: recorded where the list stands, on the card,
/// from the source's host copy into the destination's. A side the GPU does
/// not own is handled as a shader's read or write of its copy: the source
/// brought up to date from title memory before the lists, the destination
/// declared written and put back into title memory after the submission. A
/// buffer object's copy holds the object's bytes as they were at the
/// recording (its first use uploads them; `tex_cmd_copy`'s staging buffer
/// is released right after the copy is recorded). False otherwise: the copy
/// is done in title memory at submission, as before.
fn copy_owned(list: &crate::host::HostList, dst: u64, src: u64, len: u64) -> bool {
    let n = len as usize;
    // A buffer object of the class as the destination leaves it first: the
    // copy then finds its mirrored copy.
    crate::bufobj::destination(dst as usize, n);
    // The fed heap (`crate::heapfeed`) as either side: its card buffer holds
    // what the card wrote there, and a copy into it made in title memory
    // would not reach it.
    // A piece (`crate::pieces`) as either side: its bytes are on the card
    // only.
    let owned_side = crate::regions::owned(dst as usize, n)
        || crate::regions::owned(src as usize, n)
        || crate::heapfeed::holds(dst, len)
        || crate::heapfeed::holds(src, len)
        || crate::pieces::holds(dst, len)
        || crate::pieces::holds(src, len);
    if len == 0 || !(owned_side || crate::bufobj::in_one(src as usize, n)) {
        // Partly over a taken buffer (`crate::wcheap`): made in title
        // memory, whose bytes there are not the GPU's (counted).
        if len > 0 && (crate::regions::touches_taken(dst as usize, n) || crate::regions::touches_taken(src as usize, n)) {
            crate::regions::refused(crate::regions::Refused::CopyPart, dst as usize, n);
        }
        return false;
    }
    // A failed initial upload cannot become a deferred title-memory
    // copy. The caller can recycle the source as soon as recording ends.
    // No command was recorded, and the next lookup may try again.
    let Ok(from) = crate::shadow::try_find(src, len) else { return true };
    let Ok(to) = crate::shadow::try_find(dst, len) else { return true };
    let (Some(from), Some(to), Some(host)) = (from, to, crate::host::host()) else {
        // Only a buffer object's source: done in title memory, which holds
        // its bytes.
        if !owned_side {
            return false;
        }
        crate::regions::refused(crate::regions::Refused::Copy, dst as usize, n);
        return true;
    };
    if from.left(src) < len || to.left(dst) < len {
        if !owned_side {
            return false;
        }
        crate::regions::refused(crate::regions::Refused::Copy, dst as usize, n);
        return true;
    }
    from.refresh(list, src, len, crate::askwhy::Ask::sized(crate::askwhy::Who::CopySource, len));
    to.refresh(list, dst, len, crate::askwhy::Ask::sized(crate::askwhy::Who::CopyDest, len));
    to.gpu_writes(list, dst, len);
    let (at, into) = (from.offset(src), to.offset(dst));
    #[cfg(feature = "diagnostics")]
    if owned_side {
        crate::regions::on_card(dst as usize, src as usize, n);
        list.note_op(|| format!("title copy {src:#x} -> {dst:#x} ({len:#x} bytes) on the card, memory the GPU owns"));
    } else {
        list.note_op(|| format!("title copy {src:#x} -> {dst:#x} ({len:#x} bytes) on the card, from a buffer object's copy"));
    }
    crate::barriers::wait_for_copy(list, crate::barriers::Wait::CopyBefore, &from.buffer, Some(&to.buffer));
    list.note_gpu_work();
    list.bump_indirect_epoch();
    // SAFETY: an open list; the ranges lie in the live buffers (checked
    // above), which the list keeps.
    unsafe {
        if std::sync::Arc::ptr_eq(&from, &to) {
            // One buffer: through one of the list's own.
            use windows::Win32::Graphics::Direct3D12::{D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE};
            let Some(through) = host.uav_buffer(crate::hostmem::Pool::Bind, len) else {
                crate::regions::refused(crate::regions::Refused::Copy, dst as usize, n);
                return true;
            };
            list.list.CopyBufferRegion(&through, 0, &from.buffer, at, len);
            list.list.ResourceBarrier(&[crate::host::transition(
                &through,
                D3D12_RESOURCE_STATE_COPY_DEST,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
            )]);
            crate::barriers::wait(list, crate::barriers::Wait::CopyBetween);
            list.list.CopyBufferRegion(&to.buffer, into, &through, 0, len);
            list.keep(&through);
        } else {
            list.list.CopyBufferRegion(&to.buffer, into, &from.buffer, at, len);
        }
    }
    crate::barriers::wait_for_copy(list, crate::barriers::Wait::CopyAfter, &from.buffer, Some(&to.buffer));
    true
}

#[cfg(all(test, windows))]
#[test]
#[ignore = "requires an isolated D3D12 device and queued object uploads"]
fn refused_initial_upload_never_defers_a_recyclable_source() {
    use crate::shadow::{self, first_upload_tests::{refuse_once, with_object}};

    let host = crate::host::host().expect("D3D12 device");
    let list = host.new_list().unwrap();
    with_object(|bytes| {
        let src = bytes.as_ptr() as u64;
        let mut destination = [0u8; 256];
        let dst = destination.as_mut_ptr() as u64;
        assert!(crate::bufobj::in_one(src as usize, destination.len()));
        assert!(!crate::regions::owned(dst as usize, destination.len()));
        // All three recording paths schedule a deferred CPU read on false.
        let handled = refuse_once(|| copy_owned(&list, dst, src, destination.len() as u64));
        assert!(handled, "deferred a read of memory the title is free to recycle");
        assert!(!shadow::owned_sends_waiting());
        bytes.fill(0x79);
        assert_eq!(destination, [0; 256]);
        let copy = shadow::try_find(src, 256).unwrap().unwrap();
        let sends = shadow::owned_sends(0);
        assert_eq!(sends.len(), 1);
        assert!(std::sync::Arc::ptr_eq(&copy, &sends[0].copy));
    });
    list.close();
    list.release();
}

/// Buffer to buffer: both are host memory, copied at submission (on the
/// card where a side is memory the GPU owns, [`copy_owned`]).
extern "system" fn copy_buffer_region(
    this: This,
    dst: This,
    dst_offset: u64,
    src: This,
    src_offset: u64,
    len: u64,
) {
    let _zone = larp_tracy::zone_fine!("list: copy buffer region");
    if let Some(list) = recording_host(this)
        && let Some(to) = buffer_range(dst, dst_offset, len)
        && let Some(from) = buffer_range(src, src_offset, len)
        && !crate::rt::size_copied(list, to as usize, from as usize, len)
        && !copy_owned(list, to as u64, from as u64, len)
    {
        list.defer_copy(to, from, len as usize, crate::host::StepFrom::CopyRegion);
    }
}

/// Whether one of two resources is a target in a stand-in format and the
/// other is not ([`crate::resource::target_format`]): their texels differ
/// in size, so the host cannot copy between them (logged once).
fn unlike(dst: This, src: This) -> bool {
    let unlike = crate::resource::stands_in(dst) != crate::resource::stands_in(src);
    if unlike {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            tracing::warn!(?dst, ?src, "copies: a copy between a stand-in target and title-format texels skipped (said once)")
        });
    }
    unlike
}

extern "system" fn copy_resource(this: This, dst: This, src: This) {
    let _zone = larp_tracy::zone_fine!("list: copy resource");
    let Some(list) = recording_host(this) else {
        return;
    };
    if let (Some(to), Some(from)) = (
        crate::resource::host_resource(dst),
        crate::resource::host_resource(src),
    ) {
        if unlike(dst, src) {
            return;
        }
        // A source the title fills holds what its statements put there
        // (diagnostics: a use before any, counted).
        #[cfg(feature = "diagnostics")]
        if crate::texture::title_written(from) {
            crate::texture::used(src);
        }
        uses(list, dst, COPY_DEST);
        uses(list, src, COPY_SOURCE);
        crate::texture::host_written(dst);
        #[cfg(feature = "diagnostics")]
        list.note_op(|| format!("copy resource {src:?} to {dst:?}"));
        list.note_gpu_work();
        list.bump_indirect_epoch();
        // SAFETY: an open list and live textures.
        unsafe { list.list.CopyResource(to, from) };
    } else if let (Some((to, a)), Some((from, b))) = (
        crate::resource::buffer_bytes(dst),
        crate::resource::buffer_bytes(src),
    ) && !copy_owned(list, to as u64, from as u64, a.min(b))
    {
        list.defer_copy(to, from, a.min(b) as usize, crate::host::StepFrom::CopyResource);
    }
}

extern "system" fn copy_resource_x(this: This, dst: This, src: This, _flags: u32) {
    copy_resource(this, dst, src);
}

/// A copy location as titles pass it, laid out as the host's: a resource,
/// then a subresource index (type 0) or a placed footprint (type 1).
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct CopyLocation {
    resource: This,
    kind: u32,
    footprint: crate::resource::PlacedFootprint,
}

/// Texture to texture on the GPU; buffer to texture through an upload
/// buffer filled at submission. Texture to buffer (read back) is not done
/// yet.
extern "system" fn copy_texture_region(
    this: This,
    dst: *const CopyLocation,
    x: u32,
    y: u32,
    z: u32,
    src: *const CopyLocation,
    source_box: *const [u32; 6],
) {
    let _zone = larp_tracy::zone_fine!("list: copy texture region");
    use windows::Win32::Graphics::Direct3D12::{D3D12_BOX, D3D12_TEXTURE_COPY_LOCATION};
    use windows::core::Interface;
    const FOOTPRINT: u32 = 1;
    // SAFETY: the title passes both locations (null is tolerated).
    let (Some(list), Some(&dst), Some(&src)) = (recording_host(this), unsafe { dst.as_ref() }, unsafe {
        src.as_ref()
    }) else {
        return;
    };
    let Some(to) = crate::resource::host_resource(dst.resource) else {
        // Texture to buffer: a read back. The list copies the texels
        // into a host buffer of ours; once it has run they go to the
        // title's buffer (`HostList::defer_read_back`).
        // The title reads two tiny float targets back every frame (5x1
        // and 1x1 RGBA32F, 80 and 16 bytes: one run), and read a buffer
        // nobody wrote.
        static COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        let made = read_back(list, dst, x, y, z, src, source_box);
        if n <= 16 || n.is_multiple_of(4096) || made.is_err() {
            static REFUSED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            if made.is_err() && REFUSED.fetch_add(1, std::sync::atomic::Ordering::Relaxed) >= 16 {
                return;
            }
            let source = crate::resource::host_resource(src.resource).map(|r| {
                // SAFETY: a live resource.
                let d = unsafe { r.GetDesc() };
                format!("{}x{} f{} mips {}", d.Width, d.Height, d.Format.0, d.MipLevels)
            });
            tracing::debug!(
                copies = n,
                made = ?made,
                source = ?source,
                source_kind = src.kind,
                destination_kind = dst.kind,
                destination_offset = dst.footprint.offset,
                destination_bytes = ?dst.footprint.bytes(),
                "copies: a texture to buffer copy (a read back)"
            );
        }
        return;
    };
    if unlike(dst.resource, src.resource) {
        return;
    }
    let mut from = src;
    let _upload; // keeps the source alive while this call records it
    #[cfg(feature = "diagnostics")]
    let mut read = None;
    if src.kind == FOOTPRINT {
        let (Some(host), Some(bytes)) = (crate::host::host(), src.footprint.bytes()) else {
            return;
        };
        let Some(data) = buffer_range(src.resource, src.footprint.offset, bytes) else {
            return;
        };
        // Memory the GPU owns: from its host copy, on the card.
        let (buffer, offset) = if crate::regions::owned(data as usize, bytes as usize) {
            let Some(placed) = owned_footprint_source(list, host, data as u64, bytes) else {
                return;
            };
            placed
        } else {
            let Some((buffer, staging)) = list.upload(host, bytes) else {
                return;
            };
            // The list owns this mapped D3D12 upload buffer. Wine can report
            // its address as MEM_FREE, so use the host-upload path.
            list.defer_fill(staging, data, bytes as usize, crate::host::StepFrom::FillFootprint);
            (buffer, 0)
        };
        from.resource = buffer.as_raw().cast_const().cast();
        from.footprint.offset = offset;
        #[cfg(feature = "diagnostics")]
        {
            // SAFETY: a live buffer.
            read = Some((unsafe { buffer.GetGPUVirtualAddress() } + offset, bytes));
        }
        _upload = buffer;
    } else {
        let Some(texture) = crate::resource::host_resource(src.resource) else {
            return;
        };
        #[cfg(feature = "diagnostics")]
        if crate::texture::title_written(texture) {
            crate::texture::used(src.resource);
        }
        uses(list, src.resource, COPY_SOURCE);
        from.resource = texture.as_raw().cast_const().cast();
    }
    uses(list, dst.resource, COPY_DEST);
    crate::texture::host_written(dst.resource);
    let mut to_location = dst;
    to_location.resource = to.as_raw().cast_const().cast();
    let host_box = (!source_box.is_null()).then(|| source_box.cast::<D3D12_BOX>());
    #[cfg(feature = "diagnostics")]
    {
        let text = || {
            // SAFETY: a live texture; the box is the title's or null.
            let (d, b) = unsafe { (to.GetDesc(), host_box.map(|b| *b)) };
            format!(
                "copy to {:?} {}x{} f{} sub/kind {} at {x},{y},{z} from {:?} kind {} footprint {:?} box {b:?}",
                dst.resource,
                d.Width,
                d.Height,
                d.Format.0,
                dst.kind,
                src.resource,
                src.kind,
                (src.kind == FOOTPRINT).then_some(src.footprint)
            )
        };
        match read {
            Some(range) => list.note_read(text, range),
            None => list.note_op(text),
        }
    }
    const _: () = assert!(size_of::<CopyLocation>() == size_of::<D3D12_TEXTURE_COPY_LOCATION>());
    list.note_gpu_work();
    list.bump_indirect_epoch();
    // SAFETY: an open list; both locations in the host's layout, naming
    // live resources; the box is the title's (same layout).
    unsafe {
        list.list.CopyTextureRegion(
            (&raw const to_location).cast(),
            x,
            y,
            z,
            (&raw const from).cast(),
            host_box,
        )
    };
}

/// The buffer and offset a buffer-to-texture copy reads `bytes` of title
/// memory at `data` from, memory the GPU owns: its host copy, where the
/// offset suits a placed footprint (512 bytes); else a buffer of the list's
/// own the bytes are first copied into on the card. `None` (said once) if
/// there is no host copy.
fn owned_footprint_source(
    list: &crate::host::HostList,
    host: &crate::host::Host,
    data: u64,
    bytes: u64,
) -> Option<(windows::Win32::Graphics::Direct3D12::ID3D12Resource, u64)> {
    use windows::Win32::Graphics::Direct3D12::{
        D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_TEXTURE_DATA_PLACEMENT_ALIGNMENT,
    };
    let Some(shadow) = crate::shadow::find(data, bytes).filter(|s| s.left(data) >= bytes) else {
        crate::regions::refused(crate::regions::Refused::Copy, data as usize, bytes as usize);
        return None;
    };
    shadow.refresh(list, data, bytes, crate::askwhy::Ask::sized(crate::askwhy::Who::CopySource, bytes));
    #[cfg(feature = "diagnostics")]
    crate::regions::on_card(0, data as usize, bytes as usize);
    let at = shadow.offset(data);
    crate::barriers::wait_for_copy(list, crate::barriers::Wait::CopyBefore, &shadow.buffer, None);
    if at.is_multiple_of(u64::from(D3D12_TEXTURE_DATA_PLACEMENT_ALIGNMENT)) {
        return Some((shadow.buffer.clone(), at));
    }
    let Some(through) = host.uav_buffer(crate::hostmem::Pool::Bind, bytes) else {
        crate::regions::refused(crate::regions::Refused::Copy, data as usize, bytes as usize);
        return None;
    };
    // SAFETY: an open list; the range lies in the live copy (checked
    // above); `through` is fresh, so in the common state until this copy.
    unsafe {
        list.list.CopyBufferRegion(&through, 0, &shadow.buffer, at, bytes);
        list.list.ResourceBarrier(&[crate::host::transition(
            &through,
            D3D12_RESOURCE_STATE_COPY_DEST,
            D3D12_RESOURCE_STATE_COPY_SOURCE,
        )]);
    }
    list.keep(&through);
    Some((through, 0))
}

/// Records a texture to buffer copy (a read back) of [`copy_texture_region`]
/// into `list`, or says why not.
#[allow(clippy::too_many_arguments)] // the method's own arguments
fn read_back(
    list: &crate::host::HostList,
    dst: CopyLocation,
    x: u32,
    y: u32,
    z: u32,
    src: CopyLocation,
    source_box: *const [u32; 6],
) -> Result<(), &'static str> {
    use windows::Win32::Graphics::Direct3D12::D3D12_BOX;
    use windows::core::Interface;
    const FOOTPRINT: u32 = 1;
    if dst.kind != FOOTPRINT || src.kind == FOOTPRINT {
        return Err("not a texture subresource into a placed footprint");
    }
    if (x, y, z) != (0, 0, 0) {
        return Err("a destination corner other than the footprint's");
    }
    let host = crate::host::host().ok_or("no host")?;
    let (footprint, [size, row, rows, pitch]) = dst.footprint.host_rows().ok_or("an unknown format")?;
    // The title's buffer holds every row at its own pitch.
    let bytes = pitch * (rows - 1) + row;
    let data = buffer_range(dst.resource, dst.footprint.offset, bytes).ok_or("a destination outside its buffer")?;
    // A buffer object of `crate::bufobj`'s class there leaves it: the texels
    // go to title memory.
    crate::bufobj::destination(data as usize, bytes as usize);
    let texture = crate::resource::host_resource(src.resource).ok_or("no host texture")?;
    // Memory the GPU owns: straight into its host copy, on the card, where
    // the title's rows are pitched as the host's and the offset suits a
    // placed footprint; else not made (said once).
    let owned = if crate::regions::owned(data as usize, bytes as usize) {
        use windows::Win32::Graphics::Direct3D12::D3D12_TEXTURE_DATA_PLACEMENT_ALIGNMENT;
        let mut title = dst.footprint;
        title.offset = 0;
        let copy = crate::shadow::find(data as u64, bytes).filter(|s| s.left(data as u64) >= bytes);
        let Some(copy) = copy.filter(|c| {
            title == footprint && c.offset(data as u64).is_multiple_of(u64::from(D3D12_TEXTURE_DATA_PLACEMENT_ALIGNMENT))
        }) else {
            crate::regions::refused(crate::regions::Refused::ReadBack, data as usize, bytes as usize);
            return Err("into memory the GPU owns, with rows or an offset the host cannot copy to");
        };
        copy.refresh(list, data as u64, bytes, crate::askwhy::Ask::sized(crate::askwhy::Who::CopyDest, bytes as u64));
        copy.gpu_writes(list, data as u64, bytes);
        #[cfg(feature = "diagnostics")]
        crate::regions::on_card(data as usize, 0, bytes as usize);
        title.offset = copy.offset(data as u64);
        Some((copy.buffer.clone(), title))
    } else {
        None
    };
    if let Some((buffer, placed)) = owned {
        #[cfg(feature = "diagnostics")]
        if crate::texture::title_written(texture) {
            crate::texture::used(src.resource);
        }
        uses(list, src.resource, COPY_SOURCE);
        let mut from = src;
        from.resource = texture.as_raw().cast_const().cast();
        let mut to = dst;
        to.resource = buffer.as_raw().cast_const().cast();
        to.footprint = placed;
        let host_box = (!source_box.is_null()).then(|| source_box.cast::<D3D12_BOX>());
        crate::barriers::wait_for_copy_dest(list, crate::barriers::Wait::CopyBefore, &buffer);
        // SAFETY: an open list; both locations in the host's layout, naming
        // a live texture and the live host copy, which the list keeps; the
        // footprint lies in the copy (checked above); the box is the
        // title's.
        unsafe {
            list.list
                .CopyTextureRegion((&raw const to).cast(), 0, 0, 0, (&raw const from).cast(), host_box)
        };
        crate::barriers::wait_for_copy_dest(list, crate::barriers::Wait::CopyAfter, &buffer);
        return Ok(());
    }
    let buffer = host.read_back_buffer(crate::hostmem::Pool::ReadBack, size).ok_or("no read-back buffer")?;
    #[cfg(feature = "diagnostics")]
    if crate::texture::title_written(texture) {
        crate::texture::used(src.resource);
    }
    uses(list, src.resource, COPY_SOURCE);
    let mut from = src;
    from.resource = texture.as_raw().cast_const().cast();
    let mut to = dst;
    to.resource = buffer.as_raw().cast_const().cast();
    to.footprint = footprint;
    let host_box = (!source_box.is_null()).then(|| source_box.cast::<D3D12_BOX>());
    #[cfg(feature = "diagnostics")]
    list.note_op(|| {
        format!(
            "read back of {:?} sub {} into buffer {:?}+{:#x}: {rows} rows of {row} bytes",
            src.resource, src.footprint.offset as u32, dst.resource, dst.footprint.offset
        )
    });
    list.note_gpu_work();
    list.bump_indirect_epoch();
    // SAFETY: an open list; both locations in the host's layout (asserted
    // in `copy_texture_region`), naming a live texture and our buffer, which
    // the list keeps until it is reset; the box is the title's.
    unsafe {
        list.list
            .CopyTextureRegion((&raw const to).cast(), 0, 0, 0, (&raw const from).cast(), host_box)
    };
    list.defer_read_back(buffer, data, [row as usize, rows as usize, pitch as usize]);
    Ok(())
}

/// The title's copy of a readback item's level, where it states it
/// (`gctx_copy_from_texture_memory_q`, `crate::copyback::buffers`
/// `item_copy`): subresource `subresource` of title texture `resource` into
/// the item's block `buffer` at `footprint`, recorded in title list `this`
/// where it stands, as a read back of [`copy_texture_region`]'s.
/// False if there is no list or host copy.
pub(crate) fn copy_into_block(
    this: This,
    resource: This,
    subresource: u32,
    buffer: &windows::Win32::Graphics::Direct3D12::ID3D12Resource,
    footprint: windows::Win32::Graphics::Direct3D12::D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
) -> bool {
    use windows::Win32::Graphics::Direct3D12::*;
    let (Some(list), Some(copy)) = (recording_host(this), crate::resource::host_copy(resource)) else {
        return false;
    };
    let texture = &copy.texture;
    // The title's `gctx_copy_from_texture_memory_q` uses `CopyMemoryToMemoryX`
    // on the console and may not transition the texture into a copy-source
    // layout first. For title-managed textures (`rest().is_none()`), bracket
    // with a layout transition to `COPY_SOURCE` (and back) when the texture's
    // current layout does not allow copy reads, or emit a copy-before barrier
    // otherwise so prior GPU writes (and DCC on AMD) are visible to
    // `CopyTextureRegion`. Layer-owned textures (`rest().is_some()`) are
    // transitioned by `uses` via `own_use`.
    let layout = copy.rest().is_none().then(|| list.layout_of_now(&copy, subresource)).flatten();
    let bracket = layout
        .filter(|&l| !crate::barriers::holds(l, crate::barriers::ACCESS_COPY_SOURCE))
        .map(|l| crate::barriers::around(texture, [subresource, 0, 0, 0, 0, 0], l, crate::barriers::ACCESS_COPY_SOURCE));
    #[cfg(feature = "diagnostics")]
    if crate::texture::title_written(texture) {
        crate::texture::used(resource);
    }
    uses(list, resource, COPY_SOURCE);
    #[cfg(feature = "diagnostics")]
    list.note_op(|| format!("copy of {resource:?} sub {subresource} into a readback item's block"));
    if let Some([to_barrier, _]) = bracket {
        crate::barriers::record_textures(&list.list, &[to_barrier]);
    } else if copy.rest().is_none() {
        crate::barriers::wait_for_block(list, crate::barriers::Wait::CopyBefore, layout);
    }
    list.note_gpu_work();
    list.bump_indirect_epoch();
    // SAFETY: an open list; a live texture and our buffer, which the list
    // keeps until it is reset; the footprint lies in the buffer.
    unsafe {
        let to = D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::transmute_copy(buffer),
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: footprint },
        };
        let from = D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::transmute_copy(texture),
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: subresource },
        };
        list.list.CopyTextureRegion(&to, 0, 0, 0, &from, None);
    }
    if let Some([_, from_barrier]) = bracket {
        crate::barriers::record_textures(&list.list, &[from_barrier]);
    } else if copy.rest().is_none() {
        crate::barriers::wait_for_block(list, crate::barriers::Wait::CopyAfter, layout);
    }
    list.keep(buffer);
    true
}

#[allow(clippy::too_many_arguments)] // the method's own arguments
extern "system" fn copy_texture_region_x(
    this: This,
    dst: *const CopyLocation,
    x: u32,
    y: u32,
    z: u32,
    src: *const CopyLocation,
    source_box: *const [u32; 6],
    _flags: u32,
) {
    copy_texture_region(this, dst, x, y, z, src, source_box);
}

extern "system" fn resolve(
    this: This,
    dst: This,
    dst_sub: u32,
    src: This,
    src_sub: u32,
    format: u32,
) {
    let _zone = larp_tracy::zone_fine!("list: resolve");
    if let Some(list) = recording_host(this)
        && let (Some(to), Some(from)) = (
            crate::resource::host_resource(dst),
            crate::resource::host_resource(src),
        )
    {
        use windows::Win32::Foundation::RECT;
        use windows::Win32::Graphics::Direct3D12::{
            D3D12_RESOLVE_MODE_AVERAGE, ID3D12GraphicsCommandList1,
        };
        use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT;
        use windows::core::Interface;
        const RESOLVE_DEST: u32 = 0x1000;
        const RESOLVE_SOURCE: u32 = 0x2000;
        if unlike(dst, src) {
            return;
        }
        uses(list, dst, RESOLVE_DEST);
        uses(list, src, RESOLVE_SOURCE);
        crate::texture::host_written(dst);
        #[cfg(feature = "diagnostics")]
        list.note_op(|| format!("resolve {src:?} to {dst:?} format {format}"));
        list.note_gpu_work();
        list.bump_indirect_epoch();
        // SAFETY: an open list and live textures; the region is inside both.
        unsafe {
            let (a, b) = (to.GetDesc(), from.GetDesc());
            let format = if crate::resource::stands_in(dst) { a.Format } else { DXGI_FORMAT(format as i32) };
            if (a.Width, a.Height) == (b.Width, b.Height) {
                list.list
                    .ResolveSubresource(to, dst_sub, from, src_sub, format);
            } else if let Ok(list1) = list.list.cast::<ID3D12GraphicsCommandList1>() {
                // The console clips a larger source to the destination.
                let rect = RECT {
                    left: 0,
                    top: 0,
                    right: a.Width.min(b.Width) as i32,
                    bottom: a.Height.min(b.Height) as i32,
                };
                list1.ResolveSubresourceRegion(
                    to,
                    dst_sub,
                    0,
                    0,
                    from,
                    src_sub,
                    Some(&rect),
                    format,
                    D3D12_RESOLVE_MODE_AVERAGE,
                );
            }
        }
    }
}

#[repr(C)]
pub(crate) struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

extern "system" fn clear_rtv(
    this: This,
    handle: u64,
    color: *const [f32; 4],
    count: u32,
    rects: *const Rect,
) {
    let _zone = larp_tracy::zone_fine!("list: clear");
    let (Some(list), Some(record)) = (recording_host(this), crate::descriptor::rtv_record(handle))
    else {
        return;
    };
    let (Some(texture), Some(host)) = (
        crate::resource::host_resource(record.resource),
        crate::host::host(),
    ) else {
        return;
    };
    // SAFETY: the title passes four floats (null is tolerated).
    let Some(color) = (unsafe { color.as_ref() }) else {
        return;
    };
    let rects = (count > 0 && !rects.is_null()).then(|| {
        // SAFETY: the title passes `count` rectangles, laid out as the host's.
        unsafe { std::slice::from_raw_parts(rects.cast(), count as usize) }
    });
    #[cfg(feature = "diagnostics")]
    crate::capture::op(std::ptr::from_ref(list) as usize, || {
        // SAFETY: a live resource.
        let d = unsafe { texture.GetDesc() };
        format!(
            "clear colour of {:#x} {}x{} f{} to {color:?}, {count} rectangles",
            record.resource as usize, d.Width, d.Height, d.Format.0
        )
    });
    #[cfg(feature = "diagnostics")]
    crate::passrec::clear(list, record.resource as usize, || format!("colour to {color:?}, {count} rectangles"));
    const RENDER_TARGET: u32 = 0x4;
    let rtv = host.rtv(0, Some(texture), record.desc().as_ref());
    list.note_gpu_work();
    list.bump_indirect_epoch();
    // SAFETY: an open list, a fresh view of a live texture.
    unsafe {
        uses(list, record.resource, RENDER_TARGET);
        list.list.ClearRenderTargetView(rtv, color, rects);
    }
}

/// `ClearDepthStencilView(handle, flags, depth, stencil, count, rects)`;
/// flags: 1 depth, 2 stencil.
extern "system" fn clear_dsv(
    this: This,
    handle: u64,
    flags: u32,
    depth: f32,
    stencil: u8,
    count: u32,
    rects: *const Rect,
) {
    let _zone = larp_tracy::zone_fine!("list: clear");
    use windows::Win32::Graphics::Direct3D12::D3D12_CLEAR_FLAGS;
    let (Some(list), Some(record)) = (recording_host(this), crate::descriptor::dsv_record(handle))
    else {
        return;
    };
    let (Some(texture), Some(host)) = (
        crate::resource::host_resource(record.resource),
        crate::host::host(),
    ) else {
        return;
    };
    let rects = (count > 0 && !rects.is_null()).then(|| {
        // SAFETY: the title passes `count` rectangles, laid out as the host's.
        unsafe { std::slice::from_raw_parts(rects.cast(), count as usize) }
    });
    #[cfg(feature = "diagnostics")]
    crate::capture::op(std::ptr::from_ref(list) as usize, || {
        // SAFETY: a live resource.
        let d = unsafe { texture.GetDesc() };
        format!(
            "clear depth of {:#x} {}x{} f{} flags {flags:#x} to {depth} stencil {stencil}, {count} rectangles",
            record.resource as usize, d.Width, d.Height, d.Format.0
        )
    });
    #[cfg(feature = "diagnostics")]
    crate::passrec::clear(list, record.resource as usize, || {
        format!("depth flags {flags:#x} to {depth} stencil {stencil}, {count} rectangles")
    });
    const DEPTH_WRITE: u32 = 0x10;
    uses(list, record.resource, DEPTH_WRITE);
    if crate::resource::depth_and_unordered(record.resource) {
        crate::resource::DEPTH_UNORDERED[2].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    let dsv = host.dsv(texture, record.depth_desc().as_ref());
    list.note_gpu_work();
    list.bump_indirect_epoch();
    // SAFETY: an open list, a fresh view of a live texture.
    unsafe {
        list.list
            .ClearDepthStencilView(dsv, D3D12_CLEAR_FLAGS(flags as i32 & 3), depth, stencil, rects)
    };
}

/// `CopyMemoryToMemoryX(destination, source, size, flags)`: GPU addresses
/// are title memory, copied at submission like buffer copies (if mapped).
extern "system" fn copy_memory(this: This, dst: u64, src: u64, len: u64, _flags: u32) {
    let _zone = larp_tracy::zone_fine!("list: copy memory");
    if let Some(list) = recording_host(this)
        && dst != 0
        && src != 0
        && !copy_owned(list, dst, src, len)
    {
        let len = len as usize;
        list.defer(move || {
            if crate::texture::committed(src as *const u8, len)
                && crate::texture::committed(dst as *const u8, len)
            {
                // SAFETY: both ranges are committed title memory.
                unsafe { std::ptr::copy(src as *const u8, dst as *mut u8, len) };
            }
        });
    }
}

/// `DriverHintX(feature, value)`: no hints for the host.
extern "system" fn driver_hint(_: This, _feature: u64, _value: u64) -> u64 {
    0
}

#[cfg(feature = "diagnostics")]
pub(crate) const RECORDING_SHARDS: usize = 32;

/// Recording threads use separate counter shards while the report drains them.
#[cfg(feature = "diagnostics")]
pub(crate) fn recording_shard() -> usize {
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    thread_local! { static SHARD: usize = NEXT.fetch_add(1, Relaxed) % RECORDING_SHARDS; }
    SHARD.with(|&shard| shard)
}

/// `DispatchX` counts for the title's thread-dimension and wave-size flags,
/// other flag combinations, and the thread and group totals that ran.
#[cfg(feature = "diagnostics")]
#[repr(align(64))]
struct DispatchCounts {
    common: [std::sync::atomic::AtomicU64; 4],
    ran: [std::sync::atomic::AtomicU64; 2],
    other: std::sync::Mutex<std::collections::BTreeMap<u32, u64>>,
}

#[cfg(feature = "diagnostics")]
static DISPATCH_X: [DispatchCounts; RECORDING_SHARDS] = [const {
    DispatchCounts {
        common: [const { std::sync::atomic::AtomicU64::new(0) }; 4],
        ran: [const { std::sync::atomic::AtomicU64::new(0) }; 2],
        other: std::sync::Mutex::new(std::collections::BTreeMap::new()),
    }
}; RECORDING_SHARDS];

#[cfg(feature = "diagnostics")]
const DISPATCH_FLAGS: [u32; 4] = [0, USE_THREAD_DIMENSIONS, 0x8000, 0x8000 | USE_THREAD_DIMENSIONS];

/// A `DispatchX` call with [`USE_THREAD_DIMENSIONS`] goes to the host: the
/// threads it asked for and the groups dispatched for it.
#[cfg(feature = "diagnostics")]
pub(crate) fn note_dispatch_x(threads: u64, groups: u64) {
    use std::sync::atomic::Ordering::Relaxed;
    let counts = &DISPATCH_X[recording_shard()];
    counts.ran[0].fetch_add(threads, Relaxed);
    counts.ran[1].fetch_add(groups, Relaxed);
}

/// The report's line of `DispatchX` calls by flags.
#[cfg(feature = "diagnostics")]
pub(crate) fn dispatch_x_line(frames: f64) {
    use std::sync::atomic::Ordering::Relaxed;
    let mut by = std::collections::BTreeMap::<u32, u64>::new();
    let mut ran = [0, 0];
    for shard in &DISPATCH_X {
        for (flags, count) in DISPATCH_FLAGS.into_iter().zip(&shard.common) {
            let n = count.swap(0, Relaxed);
            if n != 0 {
                *by.entry(flags).or_default() += n;
            }
        }
        let other = std::mem::take(&mut *shard.other.lock().unwrap_or_else(|e| e.into_inner()));
        for (flags, n) in other {
            *by.entry(flags).or_default() += n;
        }
        for (total, count) in ran.iter_mut().zip(&shard.ran) {
            *total += count.swap(0, Relaxed);
        }
    }
    let by: Vec<String> = by.iter().map(|(flags, n)| format!("{flags:#x}: {:.1}", *n as f64 / frames)).collect();
    let [threads, groups] = ran.map(|n| n as f64 / frames);
    tracing::debug!(
        "  DispatchX calls per frame by their flags: [{}]; those with bit 5 (x y z count threads) that ran asked for \
         {threads:.1} threads and {groups:.1} groups were dispatched (each count divided by the program's group size, \
         rounded up)",
        by.join(", ")
    );
}

/// `COMPUTE_DISPATCH_INITIATOR.USE_THREAD_DIMENSIONS` in `DispatchX`'s
/// flags: x, y and z count threads, not thread groups; such a dispatch
/// runs the groups that hold the threads it counts.
const USE_THREAD_DIMENSIONS: u32 = 1 << 5;

#[cfg(feature = "diagnostics")]
fn note_dispatch_x_flags(flags: u32) {
    let counts = &DISPATCH_X[recording_shard()];
    if let Some(i) = DISPATCH_FLAGS.iter().position(|&common| common == flags) {
        counts.common[i].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    } else {
        *counts.other.lock().unwrap_or_else(|e| e.into_inner()).entry(flags).or_default() += 1;
    }
}

/// `DispatchX(x, y, z, flags)`: a dispatch with the hardware's
/// `COMPUTE_DISPATCH_INITIATOR` bits in `flags` (the ray-tracing builder
/// dispatches this way). Of them [`USE_THREAD_DIMENSIONS`] is followed;
/// bit 15, waves of 32 lanes, is the program's own.
extern "system" fn dispatch_x(this: This, x: u32, y: u32, z: u32, flags: u32) {
    let _zone = larp_tracy::zone_fine!("list: dispatch");
    #[cfg(feature = "diagnostics")]
    note_dispatch_x_flags(flags);
    state::dispatch_x(this, x, y, z, flags & USE_THREAD_DIMENSIONS != 0);
}

/// `BeginQuery(heap, type, index)`: an occlusion query runs on the host
/// (`crate::query`).
extern "system" fn begin_query(this: This, heap: This, kind: u32, index: u32) {
    if let Some(host) = recording_host(this) {
        if kind == crate::query::OCCLUSION {
            host.note_gpu_work();
        }
        crate::query::begin(host, heap, kind, index);
    }
}

/// `EndQuery(heap, type, index)`, likewise.
extern "system" fn end_query(this: This, heap: This, kind: u32, index: u32) {
    if let Some(host) = recording_host(this) {
        if kind == crate::query::OCCLUSION {
            host.note_gpu_work();
        }
        crate::query::end(host, heap, kind, index);
    }
}

/// `ResolveQueryData(heap, type, first, count, buffer, offset)`: writes
/// each query's result into the buffer once the list has run. Occlusion
/// counts (0) of an occlusion heap are the answers the host counted
/// (`crate::query`), each as it is when this list has run: the lists that
/// counted them ran before it. Otherwise timestamps (type 2) are the GPU
/// clock then; occlusion counts of a heap the layer does not answer say a
/// million samples passed and binary occlusion (1) visible, so nothing is
/// culled by a query.
/// shortcut: timestamps, binary occlusion and pipeline statistics are not
/// run on the host GPU; their results are plausible values, not measured
/// ones (time spans come out as the submission's length). The title
/// resolves none of them.
extern "system" fn resolve_queries(
    this: This,
    heap: This,
    kind: u32,
    first: u32,
    count: u32,
    buffer: This,
    offset: u64,
) {
    let _zone = larp_tracy::zone_fine!("list: resolve queries");
    use crate::query::{BINARY_OCCLUSION as BINARY, OCCLUSION, PIPELINE_STATISTICS, TIMESTAMP};
    let Some((data, size)) = crate::resource::buffer_bytes(buffer) else {
        return;
    };
    if let Some((answers, at)) = crate::query::resolved(heap, kind, first, count) {
        if offset + at.len() as u64 * 8 > size {
            return;
        }
        if let Some(list) = recording_host(this) {
            list.queries().hold(answers);
        }
        for (i, &from) in at.iter().enumerate() {
            // SAFETY: inside the buffer, checked above.
            let to = unsafe { data.add((offset + i as u64 * 8) as usize) };
            defer_write(this, to as u64, Written::Answer(from), 8);
        }
        return;
    }
    let (what, bytes) = match kind {
        OCCLUSION => (Written::Value(1 << 20), 8),
        BINARY => (Written::Value(1), 8),
        TIMESTAMP => (Written::GpuTimestamp, 8),
        PIPELINE_STATISTICS => (Written::Value(0), 88),
        _ => (Written::Value(0), 16),
    };
    if offset + u64::from(count) * bytes > size {
        return;
    }
    for i in 0..u64::from(count) {
        // Wider results are written as 8-byte pieces.
        for piece in 0..bytes / 8 {
            // SAFETY: inside the buffer, checked above.
            let at = unsafe { data.add((offset + i * bytes + piece * 8) as usize) };
            let what = if piece == 0 { what } else { Written::Value(0) };
            defer_write(this, at as u64, what, 8);
        }
    }
}

/// IUnknown 3, object 4, device child 1, allocator 2.
static ALLOCATOR_FUNCTIONS: Table<24> = {
    let mut f = object::d3d12_object(object::missing_table::<ALLOCATOR, 24>());
    f[0] = allocator_query as *const ();
    f[2] = allocator_release as *const ();
    f[7] = object::parent_device as *const (); // 0x38
    f[8] = allocator_reset as *const (); // 0x40
    f[9] = object::ignore as *const (); // 0x48 allocation callback
    Table(f)
};

extern "system" fn set_pipeline(this: This, pipeline: This) {
    let _zone = larp_tracy::zone_fine!("list: set pipeline");
    crate::pipeline::bound(pipeline);
    with_state(this, |_, state| state.set_pipeline(pipeline));
}

/// Pipeline syncs `(flags, control, address, size)`: the cache
/// write-back or invalidate (vt+0x418 on newer lists) and the wait for
/// earlier work (vt+0x420) of the title's setup lists, and one cache action
/// a list after a texture is created.
/// The title orders no shader write before a read with a sync (it
/// uses barriers). The cache action records nothing (the host's barriers
/// make memory visible).
extern "system" fn sync_cache(this: This, flags: u32, control: u32, _address: u64, _size: u64) {
    #[cfg(feature = "diagnostics")]
    if let Some(list) = recording_host(this) {
        crate::barriers::sync_seen(list, true, flags, control, "nothing recorded");
    }
    let _ = (this, flags, control);
}

/// The wait for earlier work of the pipeline syncs ([`sync_cache`]): a
/// global barrier ALL / COMMON to ALL / COMMON (`crate::barriers::sync_wait`).
extern "system" fn sync_wait(this: This, flags: u32, control: u32, _address: u64, _size: u64) {
    if !this.is_null() {
        // SAFETY: a pipeline sync is recorded by the exclusive recorder.
        let list = unsafe { recording(this) };
        list.syncs = list.syncs.wrapping_add(1);
    }
    if let Some(list) = recording_host(this) {
        #[cfg(feature = "diagnostics")]
        crate::barriers::sync_seen(list, false, flags, control, "a global barrier ALL>ALL access COMMON>COMMON");
        crate::barriers::sync_wait(list);
        #[cfg(feature = "diagnostics")]
        crate::barriers::title_ordered_indirect(list);
    }
    let _ = (this, flags, control);
}

/// Reset with console flags `(allocator, pipeline, flags)`; the flags only
/// tune the console's command memory.
extern "system" fn reset_x(this: This, allocator: This, pipeline: This, _flags: u32) -> HRESULT {
    reset(this, allocator, pipeline)
}

/// Newer lists' 0x4a0 `(size, alignment) -> pointer`: memory the list
/// owns until it is reset, which the CPU writes and the GPU reads at the
/// same address; null on failure. The title's BVH builder puts
/// its instance descriptions and its per-geometry records there and binds
/// them as root views (and wrote through our old `E_NOTIMPL` as a
/// pointer). The block is ours, from our heap: the list's state is told
/// its range, and a root view bound inside it takes the block's bytes
/// (`crate::draw::State::upload_block`).
extern "system" fn allocate_upload(this: This, size: u32, alignment: u32) -> *mut u8 {
    let _zone = larp_tracy::zone_fine!("list: allocate upload");
    // (both 32 bits wide: the upper halves of their registers are not the title's)
    let (size, align) = (u64::from(size), (alignment as usize).max(16));
    let Some(len) = usize::try_from(size).ok().and_then(|s| s.checked_add(align)) else {
        return std::ptr::null_mut();
    };
    if this.is_null() || !align.is_power_of_two() {
        return std::ptr::null_mut();
    }
    let mut block = vec![0u8; len];
    let start = block.as_mut_ptr();
    // SAFETY: the offset is below `align`, so `size` bytes fit after it.
    let at = unsafe { start.add(start.align_offset(align)) };
    // The title may request an upload even on a closed list.
    let mut list = locked_recording(this);
    // Moving the vector keeps its heap block where it is.
    list.uploads.push(block);
    with_back_state(&mut list, |_, s| s.upload_block(at as u64, size));
    at
}

/// Draw state the host has no use for (root signatures: ours come with
/// the pipeline; depth order and shading rate hints): any arguments,
/// nothing returned.
extern "system" fn ignored_state(_: This) {}

/// The title's draw state (decision 0007, step 3), kept for its draws or
/// set on the host list at once. Without a host GPU these do nothing.
mod state {
    use super::{This, with_state};
    use crate::draw::{IndexView, VertexView};
    use windows::Win32::Foundation::RECT;
    use windows::Win32::Graphics::Direct3D12::D3D12_VIEWPORT;

    /// `count` items at `items`, or none.
    fn items<'a, T>(items: *const T, count: u32) -> &'a [T] {
        if items.is_null() || count == 0 {
            return &[];
        }
        // SAFETY: the title passes `count` items.
        unsafe { std::slice::from_raw_parts(items, count as usize) }
    }

    pub(super) extern "system" fn topology(this: This, topology: u32) {
        with_state(this, |list, s| s.set_topology(list, topology));
    }
    pub(super) extern "system" fn viewports(
        this: This,
        count: u32,
        viewports: *const D3D12_VIEWPORT,
    ) {
        // (Through the draw state, which keeps them for the host list
        // that continues this one after a cut: `State::replay`.)
        with_state(this, |list, s| s.set_viewports(list, items(viewports, count)));
    }
    pub(super) extern "system" fn scissors(this: This, count: u32, rects: *const RECT) {
        with_state(this, |list, s| s.set_scissors(list, items(rects, count)));
    }
    pub(super) extern "system" fn blend_factor(this: This, factor: *const [f32; 4]) {
        with_state(this, |list, s| {
            // SAFETY: the title passes four floats or null.
            s.set_blend_factor(list, unsafe { factor.as_ref() })
        });
    }
    pub(super) extern "system" fn stencil_ref(this: This, reference: u32) {
        with_state(this, |list, s| s.set_stencil_ref(list, reference));
    }
    pub(super) extern "system" fn depth_bounds(this: This, min: f32, max: f32) {
        with_state(this, |list, s| s.set_depth_bounds(list, min, max));
    }
    pub(super) extern "system" fn quad_mask(this: This, mask: u64) {
        with_state(this, |_, s| s.set_quad_mask(mask));
    }
    pub(super) extern "system" fn heaps(this: This, count: u32, heaps: *const This) {
        with_state(this, |_, s| s.set_heaps(items(heaps, count)));
    }
    pub(super) extern "system" fn compute_table(this: This, slot: u32, handle: u64) {
        let _zone = larp_tracy::zone_fine!("list: table");
        with_state(this, |_, s| s.set_table(true, slot, handle));
    }
    pub(super) extern "system" fn graphics_table(this: This, slot: u32, handle: u64) {
        let _zone = larp_tracy::zone_fine!("list: table");
        with_state(this, |_, s| s.set_table(false, slot, handle));
    }
    pub(super) extern "system" fn compute_constant(this: This, slot: u32, value: u32, offset: u32) {
        with_state(this, |_, s| s.set_constants(true, slot, &[value], offset));
    }
    pub(super) extern "system" fn graphics_constant(
        this: This,
        slot: u32,
        value: u32,
        offset: u32,
    ) {
        with_state(this, |_, s| s.set_constants(false, slot, &[value], offset));
    }
    pub(super) extern "system" fn compute_constants(
        this: This,
        slot: u32,
        count: u32,
        values: *const u32,
        offset: u32,
    ) {
        let _zone = larp_tracy::zone_fine!("list: constants");
        with_state(this, |_, s| {
            s.set_constants(true, slot, items(values, count), offset)
        });
    }
    pub(super) extern "system" fn graphics_constants(
        this: This,
        slot: u32,
        count: u32,
        values: *const u32,
        offset: u32,
    ) {
        let _zone = larp_tracy::zone_fine!("list: constants");
        with_state(this, |_, s| {
            s.set_constants(false, slot, items(values, count), offset)
        });
    }
    /// Root constant buffer, shader resource and unordered access views.
    pub(super) extern "system" fn compute_view(this: This, slot: u32, address: u64) {
        let _zone = larp_tracy::zone_fine!("list: root view");
        #[cfg(feature = "diagnostics")]
        crate::writers::view(true, slot, address, false);
        with_state(this, |_, s| s.set_view(true, slot, address, 0));
    }
    pub(super) extern "system" fn graphics_view(this: This, slot: u32, address: u64) {
        let _zone = larp_tracy::zone_fine!("list: root view");
        #[cfg(feature = "diagnostics")]
        crate::writers::view(false, slot, address, false);
        with_state(this, |_, s| s.set_view(false, slot, address, 0));
    }
    /// The size the engine's setter stored for a root view bound now on
    /// this thread (`crate::rootsize::bound`; 0: none, and always 0 on a
    /// build without the hooks): it goes with the view to the draws that
    /// use it. Diagnostics: the bind is counted, and with
    /// `LARP_WRITERS=1` its binder noted, apart if the hooks are in and
    /// gave no size.
    pub(super) fn root_size(compute: bool, uav: bool, slot: u32, address: u64) -> u64 {
        let size = crate::rootsize::bound(compute, uav, slot, address);
        #[cfg(feature = "diagnostics")]
        {
            let sizeless = crate::rootsize::is_hooked() && address != 0 && size.is_none();
            crate::writers::view(compute, slot, address, sizeless);
        }
        size.unwrap_or(0)
    }
    /// Root shader resource and unordered access views have entries of
    /// their own: bound as the views above, with the size the engine has
    /// for a shader resource view (`crate::rootsize`).
    pub(super) extern "system" fn compute_srv(this: This, slot: u32, address: u64) {
        let _zone = larp_tracy::zone_fine!("list: root view");
        let size = root_size(true, false, slot, address);
        with_state(this, |_, s| s.set_view(true, slot, address, size));
    }
    pub(super) extern "system" fn graphics_srv(this: This, slot: u32, address: u64) {
        let _zone = larp_tracy::zone_fine!("list: root view");
        let size = root_size(false, false, slot, address);
        with_state(this, |_, s| s.set_view(false, slot, address, size));
    }
    pub(super) extern "system" fn compute_uav(this: This, slot: u32, address: u64) {
        let _zone = larp_tracy::zone_fine!("list: root view");
        let size = root_size(true, true, slot, address);
        with_state(this, |_, s| s.set_view(true, slot, address, size));
    }
    pub(super) extern "system" fn graphics_uav(this: This, slot: u32, address: u64) {
        let _zone = larp_tracy::zone_fine!("list: root view");
        let size = root_size(false, true, slot, address);
        with_state(this, |_, s| s.set_view(false, slot, address, size));
    }
    pub(super) extern "system" fn index_buffer(this: This, view: *const IndexView) {
        let _zone = larp_tracy::zone_fine!("list: index buffer");
        // SAFETY: the title passes a view or null.
        with_state(this, |_, s| s.set_index_buffer(unsafe { view.as_ref() }));
    }
    pub(super) extern "system" fn vertex_buffers(
        this: This,
        start: u32,
        count: u32,
        views: *const VertexView,
    ) {
        let _zone = larp_tracy::zone_fine!("list: vertex buffers");
        with_state(this, |_, s| {
            if views.is_null() {
                s.clear_vertex_buffers(start, count);
            } else {
                s.set_vertex_buffers(start, items(views, count));
            }
        });
    }
    /// `(count, handles, one range, depth)`: with one range, the handles
    /// follow the first at the render target view size (128 bytes).
    pub(super) extern "system" fn targets(
        this: This,
        count: u32,
        handles: *const u64,
        one_range: i32,
        depth: *const u64,
    ) {
        let _zone = larp_tracy::zone_fine!("list: targets");
        // A copy of the handles, on the stack up to the eight targets a
        // list sets at most.
        let mut fixed = [0u64; 8];
        let more: Vec<u64>;
        let handles: &[u64] = if one_range != 0 && !handles.is_null() {
            // SAFETY: the title passes the first handle.
            let first = unsafe { *handles };
            match fixed.get_mut(..count as usize) {
                Some(fixed) => {
                    for (i, h) in fixed.iter_mut().enumerate() {
                        *h = first + 128 * i as u64;
                    }
                    fixed
                }
                None => {
                    more = (0..u64::from(count)).map(|i| first + 128 * i).collect();
                    &more
                }
            }
        } else {
            let given = items(handles, count);
            match fixed.get_mut(..given.len()) {
                Some(fixed) => {
                    fixed.copy_from_slice(given);
                    fixed
                }
                None => {
                    more = given.to_vec();
                    &more
                }
            }
        };
        // SAFETY: the title passes a handle or null.
        let depth = unsafe { depth.as_ref() }.copied().unwrap_or(0);
        with_state(this, |list, s| s.set_targets(list, &handles, depth));
    }
    pub(super) extern "system" fn draw(
        this: This,
        vertices: u32,
        instances: u32,
        first: u32,
        first_instance: u32,
    ) {
        let _zone = larp_tracy::zone_fine!("list: draw");
        super::count_draw();
        with_state(this, |list, s| {
            s.draw(list, vertices, instances, first, first_instance)
        });
    }
    pub(super) extern "system" fn dispatch(this: This, x: u32, y: u32, z: u32) {
        let _zone = larp_tracy::zone_fine!("list: dispatch");
        super::count_dispatch();
        with_state(this, |list, s| s.dispatch(list, x, y, z, false));
    }
    /// `DispatchX`; `threads`: x, y and z count threads.
    pub(super) fn dispatch_x(this: This, x: u32, y: u32, z: u32, threads: bool) {
        super::count_dispatch();
        with_state(this, |list, s| s.dispatch(list, x, y, z, threads));
    }
    /// `DispatchMesh(x, y, z)` (the PC method of List6); the title's mesh
    /// programs take `x` groups only.
    pub(super) extern "system" fn dispatch_mesh(this: This, x: u32, y: u32, z: u32) {
        let _zone = larp_tracy::zone_fine!("list: mesh dispatch");
        super::count_draw();
        if y * z != 1 {
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| tracing::warn!(x, y, z, "mesh dispatches: one with y or z groups; only x is run (said once)"));
        }
        with_state(this, |list, s| s.dispatch_mesh(list, x));
    }
    /// `DispatchMeshX(x, flags, indirect arguments, payload)`.
    /// shortcut: dispatches whose group count is in GPU memory (indirect)
    /// are dropped; make them ExecuteIndirect when the title uses them.
    pub(super) extern "system" fn dispatch_mesh_x(
        this: This,
        x: u32,
        _flags: u64,
        indirect: u64,
        _payload: u64,
    ) {
        let _zone = larp_tracy::zone_fine!("list: mesh dispatch");
        super::count_draw();
        if indirect != 0 {
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| tracing::warn!("mesh dispatches: an indirect one dropped (said once)"));
            return;
        }
        with_state(this, |list, s| s.dispatch_mesh(list, x));
    }
    pub(super) extern "system" fn draw_indexed(
        this: This,
        indices: u32,
        instances: u32,
        first: u32,
        base: i32,
        first_instance: u32,
    ) {
        let _zone = larp_tracy::zone_fine!("list: draw");
        super::count_draw();
        with_state(this, |list, s| {
            s.draw_indexed(list, indices, instances, first, base, first_instance)
        });
    }
}

/// Publish once per translated chunk, including an early exit or unwind.
#[derive(Default)]
struct ChunkCounts {
    draws: u64,
    dispatches: u64,
}

impl Drop for ChunkCounts {
    #[inline]
    fn drop(&mut self) {
        count_draws(self.draws);
        count_dispatches(self.dispatches);
    }
}

/// Cache-line-padded per-thread counter shards so concurrent recording and
/// `larp-list-*` translator threads never ping-pong a shared cache line on
/// every draw or dispatch (`larpcity/larp#6453`).
const LIST_COUNTER_SHARDS: usize = 16;

#[repr(align(128))]
struct ListCounterShard {
    draws: std::sync::atomic::AtomicU64,
    dispatches: std::sync::atomic::AtomicU64,
}

impl ListCounterShard {
    const fn new() -> Self {
        Self {
            draws: std::sync::atomic::AtomicU64::new(0),
            dispatches: std::sync::atomic::AtomicU64::new(0),
        }
    }
}

static LIST_COUNTERS: [ListCounterShard; LIST_COUNTER_SHARDS] =
    [const { ListCounterShard::new() }; LIST_COUNTER_SHARDS];

#[inline]
fn my_list_counter_shard() -> &'static ListCounterShard {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    thread_local! {
        static IDX: std::cell::Cell<usize> = const { std::cell::Cell::new(usize::MAX) };
    }
    let idx = IDX.with(|c| {
        let mut v = c.get();
        if v == usize::MAX {
            v = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed) & (LIST_COUNTER_SHARDS - 1);
            c.set(v);
        }
        v
    });
    &LIST_COUNTERS[idx]
}

#[inline]
fn count_draws(n: u64) {
    if n == 0 {
        return;
    }
    my_list_counter_shard().draws.fetch_add(n, std::sync::atomic::Ordering::Relaxed);
    if crate::cardzones::times() {
        for _ in 0..n {
            crate::framewaits::happened(crate::framewaits::Then::Draw);
        }
    }
}

#[inline]
fn count_draw() {
    count_draws(1);
}

#[inline]
fn count_dispatches(n: u64) {
    if n == 0 {
        return;
    }
    my_list_counter_shard().dispatches.fetch_add(n, std::sync::atomic::Ordering::Relaxed);
}

#[inline]
fn count_dispatch() {
    count_dispatches(1);
}

/// `back`: the list of ours the execution is recorded into (none: it is
/// only counted as dropped).
fn execute_indirect_back(
    back: Option<&mut Recorded>,
    signature: This,
    max: u32,
    arguments: This,
    offset: u64,
    count: This,
    count_offset: u64,
) {
    let _zone = larp_tracy::zone_fine!("list: ExecuteIndirect");
    let Some((stride, args)) = crate::signature::layout(signature) else {
        return;
    };
    let buffer = |resource, offset| {
        crate::resource::buffer_bytes(resource).map(|(p, width)| crate::indirect::Buffer {
            base: p as u64,
            width,
            offset,
        })
    };
    let source = buffer(arguments, offset);
    let counter = buffer(count, count_offset);
    let mut ran = false;
    if let [[kind, ..]] = args {
        const DISPATCH: u32 = 2;
        const DISPATCH_SINGLE: u32 = 105;
        let kind = if *kind == DISPATCH_SINGLE { DISPATCH } else { *kind };
        let spec = (kind, stride, max);
        let records = source
            .filter(|_| count.is_null() || counter.is_some())
            .and_then(|src| crate::indirect::records(spec, src, counter));
        // A valid zero-count command reads no argument records and cannot
        // affect a query. In particular, offset == width needs no shadow.
        if max == 0 && records.is_some() {
            return;
        }
        #[cfg(feature = "diagnostics")]
        if records.is_none() {
            crate::pipeline::note_why(format!(
                "invalid indirect buffers: kind {kind}, stride {stride}, max {max}, offset {offset}, width {:?}, count offset {count_offset}, count width {:?}",
                source.map(|b| b.width),
                counter.map(|b| b.width),
            ));
        }
        if let Some(back) = back {
            with_back_state(back, |list, s| {
                ran = records.is_some_and(|r| s.execute_indirect(list, spec, r));
                if kind != DISPATCH {
                    s.queried(list, ran);
                }
            });
        }
    }
    if !ran {
        indirect_dropped(signature, stride, args, max, source, offset, !count.is_null());
    }
}

/// Counts an indirect execution that was not recorded, and says so once per
/// signature.
#[cold]
#[inline(never)]
fn indirect_dropped(
    signature: This,
    stride: u32,
    args: &[[u32; 4]],
    max: u32,
    source: Option<crate::indirect::Buffer>,
    offset: u64,
    counted: bool,
) {
    #[cfg(feature = "diagnostics")]
    if !matches!(args, [[_, ..]]) {
        crate::pipeline::note_why(format!("unsupported indirect signature {args:?}"));
    }
    INDIRECT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    thread_local! {
        static RECENT: [std::cell::Cell<Option<usize>>; 16] = const { [const { std::cell::Cell::new(None) }; 16] };
    }
    static SEEN: std::sync::Mutex<Option<crate::host::FastSet<usize>>> = std::sync::Mutex::new(None);
    let key = signature as usize;
    let first = RECENT.with(|recent| {
        let index = (((key >> 4) as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 60) as usize;
        let slot = &recent[index];
        if slot.replace(Some(key)) == Some(key) {
            return false;
        }
        SEEN.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(Default::default).insert(key)
    });
    if first {
        tracing::warn!(
            stride,
            ?args,
            max,
            address = ?source.and_then(|b| b.base.checked_add(b.offset)).map(|a| format!("{a:#x}")),
            width = ?source.map(|b| b.width),
            offset,
            counted,
            "indirect execution: dropped (said once per signature)"
        );
    }
}

/// `ExecuteIndirect(signature, max count, arguments, offset, count buffer,
/// offset)`. The title's signatures (title+0x2479466)
/// hold one argument each: draw (stride 16), indexed draw (20), dispatch
/// (12), mesh dispatch (12), and the console's single-pass dispatch, type
/// 105 (stride 12: the three group counts; its flags live in the
/// signature, the title passes none), run as a plain dispatch. They run
/// through the host's indirect execution (`State::execute_indirect`).
/// shortcut: signatures that change root arguments are dropped (logged
/// once per signature).
extern "system" fn execute_indirect(
    this: This,
    signature: This,
    max: u32,
    arguments: This,
    offset: u64,
    count: This,
    count_offset: u64,
) {
    count_draw();
    // A title list written down: the list of ours, its stream translated so far.
    let this = thin::for_external(this);
    // SAFETY: the sole recorder owns this list, with nothing left to translate.
    let back = (!this.is_null()).then(|| unsafe { recording(this) });
    execute_indirect_back(
        back,
        signature,
        max,
        arguments,
        offset,
        count,
        count_offset,
    );
}

/// Indirect executions dropped since the last call.
pub(crate) fn take_indirect() -> u64 {
    INDIRECT.swap(0, std::sync::atomic::Ordering::Relaxed)
}
static INDIRECT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Draws (any kind, mesh and indirect included) and compute dispatches
/// recorded since the last call.
pub(crate) fn take_counts() -> (u64, u64) {
    use std::sync::atomic::Ordering::Relaxed;
    let (mut draws, mut dispatches) = (0u64, 0u64);
    for shard in &LIST_COUNTERS {
        draws += shard.draws.swap(0, Relaxed);
        dispatches += shard.dispatches.swap(0, Relaxed);
    }
    (draws, dispatches)
}

/// A GPU wait for a memory value: the list's commands after it run when
/// the value at `address` compares as asked with `reference`. Only
/// 32-bit waits mask the observed word.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ValueWait {
    address: u64,
    comparison: u32,
    reference: u64,
    mask: Option<u32>,
}

impl ValueWait {
    /// Whether the memory holds what is waited for now.
    /// shortcut: the comparison codes are taken to be the comparison
    /// functions' (1 never .. 8 always, value against reference); one not
    /// known counts as met, and so does memory that is not mapped.
    ///
    /// The value is read through the kernel, which reports memory that is
    /// not there instead of faulting (as the copies of title memory are
    /// read, `crate::host::copy_mapped`). Asking Windows first whether the
    /// memory is committed (`VirtualQuery`) walks the page tables to the
    /// end of the region: the title keeps these values in a 1.1 GB
    /// allocation (0xd00000000), where one question took about 8 ms, and a
    /// queue asks at every submission and every signal, for each queue that
    /// stands at a wait (the title has five queues). That was
    /// 1.0-2.2 s of every cutscene frame on the thread that submits (several
    /// runs: "between its submissions ... kernel"; 47 of 110 looks at
    /// that thread in one run found it in this question).
    pub(crate) fn met(&self) -> bool {
        #[cfg(feature = "diagnostics")]
        let started = std::time::Instant::now();
        let met = self.holds();
        #[cfg(feature = "diagnostics")]
        {
            use crate::copystat::{C, add};
            add(C::WaitChecks, 1);
            add(C::WaitCheckNs, started.elapsed().as_nanos() as u64);
        }
        met
    }

    fn holds(&self) -> bool {
        let (address, bytes) = self.place();
        if address == 0 {
            return true;
        }
        // The low `bytes` bytes; the rest stays zero.
        let mut raw = [0u8; 8];
        if !crate::host::read_into(address as *const u8, &mut raw[..bytes]) {
            return true;
        }
        self.holds_for(u64::from_le_bytes(raw))
    }

    /// The raw value at the address now, if the memory is there: for the
    /// stall report.
    pub(crate) fn now(&self) -> Option<u64> {
        let (address, bytes) = self.place();
        let mut raw = [0u8; 8];
        (address != 0 && crate::host::read_into(address as *const u8, &mut raw[..bytes]))
            .then(|| u64::from_le_bytes(raw))
    }

    /// Where the value waited for is: address and bytes.
    pub(crate) fn place(&self) -> (usize, usize) {
        (self.address as usize, if self.mask.is_some() { 4 } else { 8 })
    }

    /// Whether the wait is met with `value` at its address.
    pub(crate) fn holds_for(&self, value: u64) -> bool {
        let value = self.mask.map_or(value, |mask| u64::from(value as u32 & mask));
        let reference = self.reference;
        match self.comparison {
            1 => false,
            2 => value < reference,
            3 => value == reference,
            4 => value <= reference,
            5 => value > reference,
            6 => value != reference,
            7 => value >= reference,
            _ => true,
        }
    }
}

fn wait_for(this: This, address: u64, comparison: u32, reference: u64, mask: Option<u32>) {
    let _zone = larp_tracy::zone_fine!("list: wait for a memory value");
    let wait = ValueWait {
        address,
        comparison,
        reference,
        mask,
    };
    static SEEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    if SEEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 12 {
        tracing::debug!(
            address = format_args!("{address:#x}"),
            comparison,
            reference,
            ?mask,
            met = wait.met(),
            "command lists: a list waits for a memory value"
        );
    }
    #[cfg(feature = "diagnostics")]
    if let Some(host) = recording_host(this) {
        crate::capture::op(std::ptr::from_ref(host) as usize, || {
            format!(
                "WAIT VALUE at {address:#x} comparison {comparison} reference {reference:#x} mask {mask:#x?} met {}",
                wait.met()
            )
        });
    }
    // The list is cut here, and the wait stands before what follows.
    cut(this, wait);
}
extern "system" fn wait_value(
    this: This,
    address: u64,
    comparison: u32,
    reference: u32,
    mask: u32,
    _flags: u32,
) {
    wait_for(this, address, comparison, u64::from(reference), Some(mask));
}
extern "system" fn wait_value64(
    this: This,
    address: u64,
    comparison: u32,
    reference: u64,
    _flags: u32,
) {
    wait_for(this, address, comparison, reference, None);
}

/// The enhanced barriers `(group count, groups)`: the title's barrier
/// groups, PC `D3D12_BARRIER_GROUP`s of buffer and texture barriers,
/// passed to the host: the buffer barriers as global barriers with their
/// syncs and accesses, the texture barriers on the textures' host copies,
/// which are in the layouts the title states (`crate::barriers`).
extern "system" fn barrier_groups(this: This, count: u32, groups: *const u8) {
    let _zone = larp_tracy::zone_fine!("list: barrier groups");
    // Diagnostics: counted.
    #[cfg(feature = "diagnostics")]
    if count > 0 {
        crate::copystat::add(crate::copystat::C::WaitsForGroups, 1);
    }
    if count > 0
        && let Some(list) = recording_host(this)
    {
        let _orders = crate::barriers::title_groups(list, count, groups);
        #[cfg(feature = "diagnostics")]
        if _orders {
            crate::barriers::title_ordered_indirect(list);
        }
    }
}

/// The bottom-of-pipe value writes `(address, value, flush, flags)`, 32 and
/// 64 bits: made when the work recorded before them has run. Flag 1 writes
/// the GPU timestamp instead (64-bit form), flag 2 the system timestamp.
///
/// A value write into memory a value wait has named ends its host list
/// there ([`end_at_write`]): a queue waiting for it goes on when the work
/// recorded before it has run. Every write is stored in title memory when
/// its flight has run, later than its place and never earlier; for the
/// others that is all there is, which none of their readers can tell: no
/// queue waits for them, and the title's CPU reads them without a fence
/// (the clocks a few frames later for its frame statistics, the
/// watchdog's location markers at a crash).
extern "system" fn write32(this: This, address: u64, value: u32, _flush: u32, _flags: u32) {
    crate::queues::write(crate::queues::WRITE_VALUE32);
    value_written(this, address, u64::from(value));
    write_value(this, address, Written::Value(u64::from(value)), 4);
}
extern "system" fn write64(this: This, address: u64, value: u64, _flush: u32, flags: u32) {
    const GPU_TIMESTAMP: u32 = 1;
    const SYSTEM_TIMESTAMP: u32 = 2;
    let what = match flags {
        GPU_TIMESTAMP => Written::GpuTimestamp,
        SYSTEM_TIMESTAMP => Written::SystemTimestamp,
        _ => Written::Value(value),
    };
    crate::queues::write(match what {
        Written::GpuTimestamp => crate::queues::WRITE_GPU_CLOCK,
        Written::SystemTimestamp => crate::queues::WRITE_SYSTEM_CLOCK,
        _ => crate::queues::WRITE_VALUE64,
    });
    if let Written::Value(value) = what {
        value_written(this, address, value);
        write_value(this, address, what, 8);
    } else {
        defer_write(this, address, what, 8);
    }
}

/// A bottom-of-pipe value write: at its place if a value wait has named
/// its memory ([`end_at_write`]), else when its flight has run. Only where
/// submissions are sent ahead (`crate::host::late`): a submission that
/// runs at once has nothing in the air for a queue to wait behind.
fn write_value(this: This, address: u64, what: Written, bytes: usize) {
    if address != 0 && crate::host::late() && recording_host(this).is_some() && waited(address, bytes) {
        crate::queues::write(crate::queues::WRITE_WAITED);
        end_at_write(this, address, what, bytes);
        return;
    }
    defer_write(this, address, what, bytes);
}

/// The title wrote a value at the bottom of the pipe (not a timestamp, not
/// a query result): listed (diagnostics).
fn value_written(this: This, address: u64, value: u64) {
    let _zone = larp_tracy::zone_fine!("list: write a value");
    if address == 0 || this.is_null() {
        return;
    }
    #[cfg(not(feature = "diagnostics"))]
    let _ = value;
    #[cfg(feature = "diagnostics")]
    if let Some(host) = recording_host(this) {
        crate::capture::op(std::ptr::from_ref(host) as usize, || {
            format!("WRITE VALUE at {address:#x} value {value:#x}")
        });
    }
}

fn defer_write(this: This, address: u64, what: Written, bytes: usize) {
    if address == 0 {
        return;
    }
    if let Some(list) = recording_host(this) {
        defer_write_on(list, address, what, bytes);
        return;
    }
    let _ = this;
    // Without a host GPU nothing runs later: write now.
    what.write(address as *mut u8, bytes);
}

/// [`defer_write`] into host list `list`.
fn defer_write_on(list: &crate::host::HostList, address: u64, what: Written, bytes: usize) {
    // At a piece's address (`crate::pieces`): not memory; refused (counted).
    if crate::pieces::holds(address, bytes as u64) {
        crate::pieces::refused(crate::pieces::Refused::ListWrite, address, bytes as u64);
        return;
    }
    // Into a buffer object of `crate::bufobj`'s class: it leaves the
    // class (the write lands in title memory).
    crate::bufobj::destination(address as usize, bytes);
    // Into memory the GPU owns: its host copy does not see it (said
    // once, counted).
    if crate::regions::touches_owned(address as usize, bytes) {
        crate::regions::refused(crate::regions::Refused::Write, address as usize, bytes);
    }
    list.defer_write(address as *mut u8, what, bytes);
}

/// The list methods by their slot in older titles' lists (the 2020-era
/// layout): IUnknown 3, object 4, device child 1, list 1, graphics list 96
/// (59 as on PC, then console ones), then versions 1-6 (6 + 1 + 1 + 11 + 3
/// + 13): 140 slots.
const METHODS: [(usize, *const ()); 52] = [
    (0, list_query as *const ()),
    (2, list_release as *const ()),
    (7, object::parent_device as *const ()),      // 0x38
    (8, list_type as *const ()),                  // 0x40
    (9, close as *const ()),                      // 0x48
    (10, reset as *const ()),                     // 0x50
    (12, state::draw as *const ()),               // 0x60 instanced
    (13, state::draw_indexed as *const ()),       // 0x68 indexed
    (14, state::dispatch as *const ()),           // 0x70
    (15, copy_buffer_region as *const ()),        // 0x78
    (16, copy_texture_region as *const ()),       // 0x80
    (17, copy_resource as *const ()),             // 0x88
    (19, resolve as *const ()),                   // 0x98
    (20, state::topology as *const ()),           // 0xa0
    (21, state::viewports as *const ()),          // 0xa8
    (22, state::scissors as *const ()),           // 0xb0
    (23, state::blend_factor as *const ()),       // 0xb8
    (24, state::stencil_ref as *const ()),        // 0xc0
    (25, set_pipeline as *const ()),              // 0xc8
    (26, barrier as *const ()),                   // 0xd0
    (32, state::heaps as *const ()),              // 0x100
    (33, ignored_state as *const ()),             // 0x108 compute root signature
    (34, ignored_state as *const ()),             // 0x110 graphics root signature
    (35, state::compute_table as *const ()),      // 0x118
    (36, state::graphics_table as *const ()),     // 0x120
    (37, state::compute_constant as *const ()),   // 0x128
    (38, state::graphics_constant as *const ()),  // 0x130
    (39, state::compute_constants as *const ()),  // 0x138
    (40, state::graphics_constants as *const ()), // 0x140
    (41, state::compute_view as *const ()),       // 0x148 CBV
    (42, state::graphics_view as *const ()),      // 0x150 CBV
    (43, state::compute_srv as *const ()),        // 0x158 SRV
    (44, state::graphics_srv as *const ()),       // 0x160 SRV
    (45, state::compute_uav as *const ()),        // 0x168 UAV
    (46, state::graphics_uav as *const ()),       // 0x170 UAV
    (47, state::index_buffer as *const ()),       // 0x178
    (48, state::vertex_buffers as *const ()),     // 0x180
    (50, state::targets as *const ()),            // 0x190
    (51, clear_dsv as *const ()),                 // 0x198
    (52, clear_rtv as *const ()),                 // 0x1a0
    (59, execute_indirect as *const ()),          // 0x1d8 indirect
    (60, copy_memory as *const ()),               // 0x1e0
    (68, state::depth_bounds as *const ()),       // 0x220 depth bounds
    (69, write32 as *const ()),                   // 0x228
    (70, write64 as *const ()),                   // 0x230
    (71, wait_value as *const ()),                // 0x238, 32 bits
    (72, wait_value64 as *const ()),              // 0x240, 64 bits
    (73, ignored_state as *const ()),             // 0x248 pixel shader depth order
    (83, copy_texture_region_x as *const ()),     // 0x298
    (84, copy_resource_x as *const ()),           // 0x2a0
    (124, ignored_state as *const ()),            // 0x3e0 shading rate
    (127, state::dispatch_mesh as *const ()),     // 0x3f8 mesh dispatch
];
/// The rest of [`METHODS`], kept apart only to stay readable.
const MORE_METHODS: [(usize, *const ()); 9] = [
    (28, begin_query as *const ()),            // 0xe0 BeginQuery
    (29, end_query as *const ()),              // 0xe8 EndQuery
    (30, resolve_queries as *const ()),        // 0xf0
    (78, dispatch_x as *const ()),             // 0x270
    (98, state::dispatch_mesh_x as *const ()), // 0x310
    (99, driver_hint as *const ()),            // 0x318
    // Pipeline syncs, 0x408 and 0x410 (0x418 and 0x420 on newer lists):
    // a cache action, a wait for earlier work.
    (129, sync_cache as *const ()),
    (130, sync_wait as *const ()),
    (137, reset_x as *const ()), // 0x448
];

/// Newer titles' lists have two more methods in the console part of the
/// base list, after the clears (0x198/0x1a0 as before) and before
/// ExecuteIndirect, which moved from 0x1d8 to 0x1e8: every slot from 0x1d8
/// on is two later (taken here as starting exactly at 0x1d8). Inferred from
/// The title's call shapes: ExecuteIndirect 0x1e8, bottom-of-pipe
/// writes 0x238/0x240, waits 0x248/0x250, depth bounds 0x230, shading rate
/// 0x3f0/0x400, syncs 0x418/0x420, ResetX 0x458 (asserts on failure).
const fn newer_slot(slot: usize) -> usize {
    if slot >= 59 { slot + 2 } else { slot }
}

/// Methods only newer titles' lists have. 0x490: the enhanced barrier
/// `(group count, groups)`, with 16-byte groups `(type, count, barriers)`
/// and 40-byte buffer barriers (title+0x95e0 builds them). 0x470 `(u64)`:
/// the quad sample mask, sixteen bits of sample enables for each pixel of a
/// 2 x 2 quad, in place of the pipeline's sample mask until the next
/// pipeline set; the title sends it from its state flush before a draw, and
/// fades entities and cross-fades levels of detail with it.
/// Kept by the draw state
/// (`crate::draw::State::set_quad_mask`), which draws with a pipeline's
/// variant that kills the pixels it leaves out.
const NEWER_METHODS: [(usize, *const ()); 3] = [
    (142, state::quad_mask as *const ()),
    (146, barrier_groups as *const ()),
    (148, allocate_upload as *const ()),
];

const fn list_table(newer: bool) -> [*const (); 160] {
    let mut f = object::d3d12_object(object::missing_table::<LIST, 160>());
    let mut i = 0;
    while i < METHODS.len() + MORE_METHODS.len() {
        let (slot, method) = if i < METHODS.len() {
            METHODS[i]
        } else {
            MORE_METHODS[i - METHODS.len()]
        };
        f[if newer { newer_slot(slot) } else { slot }] = method;
        i += 1;
    }
    let mut i = 0;
    while newer && i < NEWER_METHODS.len() {
        f[NEWER_METHODS[i].0] = NEWER_METHODS[i].1;
        i += 1;
    }
    f
}

/// Every slot up to the limit exists and logs, for the methods newer
/// titles add.
static LIST_FUNCTIONS: Table<160> = Table(list_table(false));
static NEWER_LIST_FUNCTIONS: Table<160> = Table(list_table(true));
/// Of lists whose calls are written down ([`thin`]).
static THIN_FUNCTIONS: Table<160> = Table(thin::table(false));
static NEWER_THIN_FUNCTIONS: Table<160> = Table(thin::table(true));

mod thin;
pub use thin::{set_stream_topology, update_dstorage_pressure};
pub(crate) use thin::{DetileQueued, WorkerSlot, pack_owner, unpack_owner};

/// Configured Windows priority of the list translators, without starting them.
pub fn translator_priority() -> i32 {
    thin::priority()
}

/// Whether list calls are written down and translated by threads of ours
/// (`LARP_DEFER_LISTS=1`/`auto`).
pub(crate) fn thin_on() -> bool {
    thin::on()
}

/// A frame the title presented (`LARP_DEFER_LISTS=auto` chooses who
/// translates from them).
pub(crate) fn thin_frame(now: std::time::Instant) {
    thin::frame(now);
}

/// The lists to run for a submission of the title's `lists`: with calls
/// written down, the lists of ours they were translated into (waited for).
pub(crate) fn thin_submitted(lists: &[This]) -> Vec<This> {
    thin::submitted(lists)
}

/// Before the title rewrites a global block's table (the caller lets one
/// rewrite run at a time): while the returned guard lives, the persistent
/// tables this thread writes are kept from draws being translated (none unless
/// lists are written down).
pub fn thin_drain() -> Option<impl Sized> {
    thin::drain()
}

/// Held around a draw's reading of persistent table `i` (none unless list
/// calls are written down: `thin`).
pub(crate) fn table_reading(i: u32) -> Option<impl Sized> {
    thin::reading(i)
}

/// Whether this thread is rewriting a global table.
pub(crate) fn tables_rewriting() -> bool {
    thin::rewriting()
}

/// Persistent table `i` is about to be written (`crate::tablefill`).
pub(crate) fn table_writing(i: u32) {
    thin::table_writing(i);
}

/// The list a submission names in place of title list `this` (with calls
/// written down, the list of ours they are translated into; for what is
/// keyed by the list until its submission, `crate::dlssfg`).
pub(crate) fn submitted_as(this: This) -> This {
    if thin::on() { thin::submitted_as(this) } else { this }
}

#[cfg(test)]
mod legacy_tests {
    use super::*;

    #[test]
    fn alias_resolution_commits_both_owners_or_neither() {
        let a = Arc::new(1u8);
        let b = Arc::new(2u8);
        let weak = [Arc::downgrade(&a), Arc::downgrade(&b)];
        let alias = Barrier {
            kind: 1,
            flags: 3,
            first: Arc::as_ptr(&a).cast(),
            second: Arc::as_ptr(&b) as u64,
            last: 7,
        };
        let mut held = Vec::new();
        let mut hold = |owner: Arc<u8>| {
            let ptr = Arc::as_ptr(&owner).cast();
            held.push(owner);
            ptr
        };
        let missing = |r, _| (r == alias.first).then(|| a.clone());
        assert!(legacy_barrier(&alias, missing, &mut hold).is_none());
        assert_eq!(Arc::strong_count(&a), 1);
        let mapped = legacy_barrier(
            &alias,
            |r, uav| {
                assert!(!uav);
                Some(if r == alias.first {
                    a.clone()
                } else {
                    b.clone()
                })
            },
            hold,
        )
        .unwrap();
        assert_eq!(
            (mapped.first, mapped.second, mapped.flags, mapped.last),
            (alias.first, alias.second, 3, 7)
        );
        drop((a, b));
        assert!(weak.iter().all(|w| w.strong_count() == 1));
        drop(held);
        assert!(weak.iter().all(|w| w.upgrade().is_none()));
    }

    #[test]
    fn only_uavs_prefer_the_twin_and_null_operands_stay_global() {
        let twin = Arc::new(1u8);
        let weak = Arc::downgrade(&twin);
        let mut held = None;
        let uav = Barrier {
            first: Arc::as_ptr(&twin).cast(),
            ..UAV_BARRIER
        };
        let mapped = legacy_barrier(
            &uav,
            |_, prefer| prefer.then(|| twin.clone()),
            |owner| {
                let ptr = Arc::as_ptr(&owner).cast();
                held = Some(owner);
                ptr
            },
        )
        .unwrap();
        assert_eq!(mapped.first, uav.first);
        drop(twin);
        assert_eq!(weak.strong_count(), 1);
        drop(held);
        assert!(weak.upgrade().is_none());
        for kind in [1, 2] {
            let global = Barrier {
                kind,
                ..UAV_BARRIER
            };
            let mapped = legacy_barrier(&global, LegacyOperand::resolve, |op| {
                assert!(matches!(op, LegacyOperand::Global));
                std::ptr::null()
            })
            .unwrap();
            assert!(mapped.first.is_null() && mapped.second == 0);
        }
        assert!(legacy_barrier::<()>(&uav, |_, _| None, |_| unreachable!()).is_none());
    }

    #[test]
    #[ignore = "requires an isolated D3D12 device with enhanced barriers"]
    fn depth_uav_retains_only_the_colour_twin_when_the_title_releases_before_submit() {
        use windows::Win32::Graphics::Direct3D12::*;
        use windows::Win32::Graphics::Dxgi::Common::*;
        use windows::core::Interface;

        let host = crate::host::host().unwrap();
        let list = host.new_list().unwrap();
        let mut backing = vec![0u8; 65536];
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: 32,
            Height: 32,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT_D32_FLOAT,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Flags: D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL
                | D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            ..Default::default()
        };
        let mut title = std::ptr::null();
        assert_eq!(
            crate::resource::create_at_address(
                std::ptr::null(),
                backing.as_mut_ptr() as u64,
                (&raw const desc).cast(),
                0,
                std::ptr::null(),
                &PAGEABLE_IIDS[0],
                &mut title,
            ),
            S_OK
        );
        let (depth, twin) = crate::resource::host_side(title).unwrap();
        let twin = twin.unwrap();
        let weak = Arc::downgrade(&twin);
        let ordinary = Arc::downgrade(&depth);
        let alias = Barrier {
            kind: 1,
            first: title,
            ..UAV_BARRIER
        };
        assert!(host_barrier(&list, &alias).unwrap().first.is_null());
        assert_eq!(Arc::strong_count(&twin), 2);
        let uav = Barrier {
            first: title,
            ..UAV_BARRIER
        };
        let native = host_barrier(&list, &uav).unwrap();
        assert_eq!(
            native.first,
            twin.colour.texture.as_raw().cast_const().cast()
        );
        list.note_gpu_work();
        // SAFETY: same borrowed barrier layout as in barrier(), on an open list.
        // The resource owns a live reference and slot 2 is its Release method.
        unsafe {
            list.list
                .ResourceBarrier(std::slice::from_raw_parts((&raw const native).cast(), 1));
            let release: extern "system" fn(This) -> u32 =
                std::mem::transmute(*(*title).table().add(2));
            assert_eq!(release(title), 0);
        }
        drop((depth, twin));
        assert!(ordinary.upgrade().is_none());
        assert_eq!(weak.strong_count(), 1);
        list.close();
        host.execute(&[&list]);
        assert_eq!(weak.strong_count(), 1);
        list.reset();
        assert!(weak.upgrade().is_none());
        list.close();
    }

    #[test]
    #[ignore = "requires a D3D12 adapter with enhanced barriers"]
    fn real_list_retains_legacy_resources_until_completed_or_abandoned_reset() {
        use crate::resource::HostTexture;
        use windows::core::Interface;
        let host = crate::host::host().unwrap();
        let list = host.new_list().unwrap();
        for submit in [false, true] {
            let buffer = host
                .read_back_buffer(crate::hostmem::Pool::Diagnostics, 256)
                .unwrap();
            let raw = buffer.as_raw();
            let copy = Arc::new(HostTexture::own(buffer, 0));
            let weak = Arc::downgrade(&copy);
            assert_eq!(
                LegacyOperand::Copy(copy).hold(&list),
                raw.cast_const().cast()
            );
            list.close();
            assert_eq!(weak.strong_count(), 1);
            if submit {
                host.execute(&[&list]);
                assert_eq!(weak.strong_count(), 1);
            }
            list.reset();
            assert!(weak.upgrade().is_none());
        }
        list.close();
    }
}

#[cfg(test)]
mod wait_tests;

#[cfg(test)]
mod lease_tests {
    use super::*;
    use std::sync::atomic::Ordering::Relaxed;

    pub(super) fn stub() -> Arc<HostLease> {
        Arc::new(HostLease { host: None, sent: false.into(), ran: false.into(), reclaimable: false.into() })
    }

    fn detached(host: Arc<HostLease>) -> Detached {
        Detached { host, _uploads: Vec::new(), _state: None }
    }

    #[test]
    fn taking_payload_marks_only_the_replacement_pristine() {
        let mut list = Recorded::default();
        list.state.set_quad_mask(0x55);
        let (_, old) = list.take_payload();
        assert!(list.pristine);
        assert!(!std::ptr::eq(&*old, &*list.state));
        list.tables_done();
        assert!(!list.pristine);
    }

    #[test]
    #[ignore = "requires an isolated D3D12 device and idle list pool"]
    fn reset_opens_a_released_host_but_clears_a_retained_recording() {
        let mut back = boxed(0, std::ptr::null(), Made::Back);
        let this = (&raw const *back).cast();
        let allocator = std::ptr::dangling();
        let lease = HostLease::repeat(false).unwrap();
        lease.mark(crate::host::Repeat { syncs: true, again: true, worked: true });
        drop(lease);
        let released_id = IDLE.lock().unwrap().lists[0].last().unwrap().0.id();
        assert_eq!(reset(this, allocator, std::ptr::null()), S_OK);
        {
            let list = back.recorded.get_mut().unwrap();
            assert!(!list.pristine);
            let host = list.host.as_ref().unwrap();
            assert_eq!(host.id(), released_id, "opening must not clear twice");
            assert!(!host.released());
            host.bump_indirect_epoch();
            host.note_gpu_work();
        }
        assert_eq!(close(this), S_OK);
        assert_eq!(reset(this, allocator, std::ptr::null()), S_OK);
        {
            let host = back.recorded.get_mut().unwrap().host.as_ref().unwrap();
            assert_ne!(host.id(), released_id);
            assert_eq!(host.indirect_epoch(), 0);
            assert!(!host.has_gpu_work());
        }
        assert_eq!(close(this), S_OK);
    }

    #[test]
    fn a_sent_spare_waits_for_retirement_and_the_last_borrower() {
        let lease = stub();
        lease.reclaimable.store(true, Relaxed);
        let flight = vec![detached(lease.clone())];
        mark_sent(&flight, &[0]);
        assert!(lease.sent.load(Relaxed) && !lease.ran.load(Relaxed));
        recycle(flight, &[0]);
        assert!(lease.ran.load(Relaxed));
        assert_eq!(Arc::strong_count(&lease), 1);
    }

    #[test]
    fn a_detached_draw_state_moves_by_pointer() {
        let mut back = back_list_boxed(0);
        let list = back.recorded.get_mut().unwrap();
        let before = &raw const *list.state;
        let (_, state) = list.take_payload();
        assert!(std::ptr::eq(before, &raw const *state));
        // The list goes on with a state of its own.
        assert!(!std::ptr::eq(before, &raw const *list.state));
        assert_eq!(size_of_val(&state), size_of::<usize>());
        // What made the copies worth avoiding.
        assert!(size_of::<crate::draw::State>() > 1024);
    }

    #[test]
    fn open_or_unsettled_backs_are_not_reclaimable() {
        for (closed, owed) in [(false, 0), (true, 1)] {
            let mut back = back_list_boxed(0);
            let list = back.recorded.get_mut().unwrap();
            let lease = stub();
            list.host = Some(lease.clone());
            list.closed = closed;
            list.state.heap_pass_owed = owed;
            release_back((&raw const *back).cast());
            assert!(!lease.reclaimable.load(Relaxed));
            back.recorded.get_mut().unwrap().state.heap_pass_owed = 0;
        }
    }

    #[test]
    fn release_back_empties_parts_uploads_and_gate() {
        let mut back = boxed(0, std::ptr::null(), Made::Front);
        let list = back.recorded.get_mut().unwrap();
        let part = stub();
        let weak = Arc::downgrade(&part);
        list.earlier.push(Part { waits: Vec::new(), host: part });
        list.uploads.push(vec![1]);
        list.gate.push(ValueWait { address: 0, comparison: 8, reference: 0, mask: None });
        release_back((&raw const *back).cast());
        let list = back.recorded.get_mut().unwrap();
        assert!(list.earlier.is_empty() && list.uploads.is_empty() && list.gate.is_empty());
        assert!(weak.upgrade().is_none());
    }

    #[cfg(debug_assertions)]
    #[test]
    fn premature_lease_drop_trips_the_guard_outside_the_recording_lock() {
        let mut back = boxed(0, std::ptr::null(), Made::Front);
        // Deliberately violate the flight invariant. An in-lock drop would
        // poison the recording mutex as the assertion unwinds.
        let flight = detached(stub());
        mark_sent(std::slice::from_ref(&flight), &[0]);
        let part = Part { waits: Vec::new(), host: flight.host };
        back.recorded.get_mut().unwrap().earlier.push(part);
        let this = (&raw const *back).cast();
        assert!(std::panic::catch_unwind(|| release_back(this)).is_err());
        assert!(back.recorded.try_lock().is_ok());
    }

    #[test]
    fn first_detach_leaves_a_shell_and_only_repeats_request_spares() {
        let mut back = boxed(0, std::ptr::null(), Made::Front);
        let list = back.recorded.get_mut().unwrap();
        list.host = Some(stub());
        list.compute = true;
        let (host, _) = list.take_hosts(|_| panic!("eager spare")).unwrap();
        assert!(list.taken && list.host.is_none());
        assert!(list.take_hosts(|_| None).is_none());
        let spare = stub();
        let (repeat, _) = list.take_hosts(|compute| {
            assert!(compute);
            Some(spare.clone())
        }).unwrap();
        assert!(Arc::ptr_eq(&repeat, &spare));
        let weak = Arc::downgrade(&host);
        let flight = vec![detached(host)];
        mark_sent(&flight, &[0]);
        release_back((&raw const *back).cast());
        assert_eq!(weak.strong_count(), 1);
        let list = back.recorded.get_mut().unwrap();
        assert!(list.taken && list.host.is_none());
        assert_eq!(Arc::strong_count(&spare), 2);
        recycle(flight, &[0]);
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn owned_borrows_survive_concurrent_detach_and_recycle_only_until_drop() {
        let mut back = boxed(0, std::ptr::null(), Made::Front);
        let list = back.recorded.get_mut().unwrap();
        let (part, last) = (stub(), stub());
        let leases = [Arc::downgrade(&part), Arc::downgrade(&last)];
        list.earlier.push(Part { waits: Vec::new(), host: part });
        list.host = Some(last);
        let addr = (&raw const *back) as usize;
        let borrowed = host_lists_of(addr as This);
        assert_eq!(borrowed.len(), 2);
        assert!(!borrowed.spilled());
        std::thread::scope(|scope| {
            scope.spawn(move || {
                // Use the same swap as detach, without allocating a D3D12 spare.
                let (host, earlier) = locked_recording(addr as This).take_hosts(|_| unreachable!()).unwrap();
                let mut flight: Vec<_> = earlier.into_iter().map(|p| detached(p.host)).collect();
                flight.push(detached(host));
                mark_sent(&flight, &[0, 1]);
                recycle(flight, &[0, 1]);
            });
        });
        for (owner, weak) in borrowed.iter().zip(&leases) {
            assert_eq!(weak.as_ptr(), Arc::as_ptr(&owner.0));
            assert_eq!(weak.strong_count(), 1);
            assert!(owner.0.ran.load(Relaxed));
        }
        drop(borrowed);
        assert!(leases.iter().all(|lease| lease.upgrade().is_none()));
        assert!(back.recorded.get_mut().unwrap().taken, "no reset was needed");
    }
}
