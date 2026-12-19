//! Which of the host's processors the title runs on.
//!
//! The console is uniform: eight cores of one kind with two hardware
//! threads each, seven of them the title's, which are the fourteen
//! processors its masks count. The title places its threads by those
//! numbers with `SetThreadGroupAffinity`, its only placement call (the five
//! recording threads share 8 to 12). On the console that only keeps groups
//! of threads apart; it says nothing about which of a host's cores are the
//! better ones, and a host has kinds: cores with a larger shared cache, or
//! cores of a faster class.
//!
//! `LARP_CORES` says what is done:
//! - `fast`, the default: the threads that run the title are bound to the
//!   host's better cores ([`better`]), with the layer's threads that do a
//!   frame's work and the audio workers beside them. The host's scheduler
//!   spreads them over those cores, ignoring the title's masks. Every other
//!   thread runs on all the processors the process was started with, so
//!   that compiles and writes do not take processors from the title's
//!   threads while the others idle: the layer's pipeline workers, its
//!   writers and watchers, storage workers, and the host libraries'
//!   threads (the host D3D12's, the card driver's, the
//!   host's thread pool). The process itself is not bound: a thread's mask
//!   must lie inside its process's. A new thread starts with its process's
//!   mask, not its creator's (on Windows; Wine's server does the same), so
//!   each thread is bound by itself, before it runs anything of its own:
//!   - the title's main thread first thing (`spawn_main`'s start, [`title_thread`]);
//!   - every thread a title image creates: the title's `CreateThread` is
//!     this module's, which creates it suspended and binds it ([`CreateThread`]);
//!   - the layer's threads that run title code (the task queues' workers,
//!     delayed deliveries and completions, input callbacks, suspend
//!     routines) as each starts ([`title_thread`]);
//!   - the layer's frame threads as each starts (`larp_gpu::on_frame_thread`).
//!
//!   A mask a title image gives a thread with `SetThreadAffinityMask` (the
//!   video library's, for its own threads: one console processor) is not
//!   passed on either ([`SetThreadAffinityMask`]): it would take the thread
//!   off those cores, or put it on one processor of them.
//!
//!   A thread the card driver starts from the host's own side under Proton
//!   is not a Windows thread: it takes its creator's mask (Linux), which is
//!   all of the process's processors unless a bound thread created it. A host
//!   whose cores are all alike to the process binds nothing.
//! - `primary`: like `fast`, with one allowed hardware thread per selected core.
//! - `title`: the process is not bound, and a mask of console processors is
//!   translated: each console processor is one host core, taken in the
//!   host's order, and the thread may run on every hardware thread of the
//!   cores its mask names. (The call as it was put the five recording
//!   threads on two cores and a half on Windows, which numbers a core's two
//!   hardware threads next to each other: the other hardware thread of a
//!   recording thread's core busy for 76 to 84% of its running time, kernel
//!   traces.) A host that cannot give each console processor
//!   a core of its own gets no placement.
//! - `free`: nothing is bound and no mask is passed on.
//!
//! `LARP_AUDIO_CORES` defaults to `fast` (follow the frame pool). `primary`
//! avoids SMT siblings for audio alone and `all` leaves layer audio workers unbound.
//! With `LARP_CORES=title`, title audio threads keep their translated masks
//! even when `LARP_AUDIO_CORES=primary` is set.
//! `LARP_AUDIO_MMCSS=1` opts APU, DSP and time-critical title threads into
//! Pro Audio. XMA decoders retain their separate `LARP_AUDIO_PRIORITY` policy.
#![allow(non_snake_case)]
// Title code calls this through its import table, passing pointers the real
// API would trust.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::cell::Cell;
use std::ffi::c_void;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Mutex, OnceLock};

use crate::modules::files::host;
use crate::{HleModule, hle_export};
use windows_sys::Win32::System::Threading::THREAD_PRIORITY_TIME_CRITICAL;

/// `GROUP_AFFINITY`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct GroupAffinity {
    mask: usize,
    group: u16,
    reserved: [u16; 3],
}

/// Processors the console gives a title, numbered from 0.
const CONSOLE_PROCESSORS: usize = 14;

/// Why the host has no core for each console processor.
#[derive(Clone, Copy)]
enum NoCores {
    /// The host would not describe its cores.
    NotTold,
    /// Its processors are in more than one group: a thread's mask names
    /// processors of one group only.
    Groups,
    /// It has this many cores of its fastest kind, fewer than the console
    /// has processors.
    Few(usize),
}

/// The host's cores of its fastest kind in the host's order, as the mask of
/// each core's processors: the first [`CONSOLE_PROCESSORS`] of them, one
/// for each console processor.
fn cores() -> &'static Result<[u64; CONSOLE_PROCESSORS], NoCores> {
    static CORES: OnceLock<Result<[u64; CONSOLE_PROCESSORS], NoCores>> = OnceLock::new();
    CORES.get_or_init(|| {
        let cores = host_cores();
        match &cores {
            Ok(cores) => tracing::info!(
                "thread placement: a console processor is a host core; console processors 0 to {} are the host's \
                 processors {}",
                CONSOLE_PROCESSORS - 1,
                cores.iter().map(|&core| listed(core)).collect::<Vec<_>>().join(", ")
            ),
            Err(why) => tracing::info!(
                "thread placement: the host has no core for each of the console's {CONSOLE_PROCESSORS} processors \
                 ({}); the title's placement of its threads is not passed on",
                match why {
                    NoCores::NotTold => "it would not describe its cores".to_owned(),
                    NoCores::Groups => "its processors are in more than one group".to_owned(),
                    NoCores::Few(cores) => format!("it has {cores} cores of its fastest kind"),
                }
            ),
        }
        cores
    })
}

/// `RelationProcessorCore`.
const CORE: u32 = 0;
/// `RelationCache`.
const CACHE: u32 = 2;

/// The host's description of itself by `relation`
/// (`GetLogicalProcessorInformationEx`): of each entry, its bytes.
fn described(relation: u32) -> Option<Vec<Vec<u8>>> {
    let describe = host!("kernel32.dll", "GetLogicalProcessorInformationEx": extern "system" fn(u32, *mut u8, *mut u32) -> i32);
    let mut len = 0u32;
    describe(relation, std::ptr::null_mut(), &mut len);
    // (In 8-byte words: the entries hold 8-byte masks.)
    let mut words = vec![0u64; (len as usize).div_ceil(8)];
    if len == 0 || describe(relation, words.as_mut_ptr().cast(), &mut len) == 0 {
        return None;
    }
    let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).take(len as usize).collect();
    let mut entries = Vec::new();
    let mut at = 0;
    while at + 8 <= bytes.len() {
        let size = word(&bytes, at + 4, 4) as usize;
        if size < 8 || at + size > bytes.len() {
            return None;
        }
        if word(&bytes, at, 4) as u32 == relation {
            entries.push(bytes[at..at + size].to_vec());
        }
        at += size;
    }
    Some(entries)
}

/// The `n` bytes of `bytes` at `at` as a number.
fn word(bytes: &[u8], at: usize, n: usize) -> u64 {
    bytes[at..at + n].iter().rev().fold(0u64, |v, &b| v << 8 | u64::from(b))
}

/// The host's cores: of each, its efficiency class and its processors.
fn classed_cores() -> Result<Vec<(u8, u64)>, NoCores> {
    /// A `SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX` of a core with one group:
    /// relationship and size, flags, efficiency class, 20 reserved bytes,
    /// the group count at 30, the group's mask at 32 and its number at 40.
    const ENTRY: usize = 48;
    let mut found = Vec::new();
    for entry in described(CORE).ok_or(NoCores::NotTold)? {
        if entry.len() < ENTRY {
            return Err(NoCores::NotTold);
        }
        if word(&entry, 30, 2) != 1 || word(&entry, 40, 2) != 0 {
            return Err(NoCores::Groups);
        }
        found.push((entry[9], word(&entry, 32, 8)));
    }
    Ok(found)
}

/// The processors under the largest L3 cache(s), restricted to the fastest core class.
///
/// On symmetric multi-CCD CPUs, equally sized L3 domains would otherwise be
/// unioned and disable `fast` placement. Pick the lowest-numbered domain only
/// when it can provide all console processors; otherwise preserve the union.
fn largest_cache_mask(caches: &[(u64, u64)], fast: u64) -> u64 {
    let largest = caches
        .iter()
        .filter(|(_, mask)| *mask & fast != 0)
        .map(|(size, _)| *size)
        .max();
    let Some(largest) = largest else {
        return 0;
    };
    let mut masks: Vec<u64> = caches
        .iter()
        .filter(|(size, mask)| *size == largest && *mask & fast != 0)
        .map(|(_, mask)| *mask & fast)
        .collect();
    masks.sort_unstable();
    masks.dedup();
    masks.sort_unstable_by_key(|mask| mask.trailing_zeros());
    if masks.len() > 1
        && let Some(mask) = masks
            .iter()
            .copied()
            .find(|mask| mask.count_ones() >= CONSOLE_PROCESSORS as u32)
    {
        return mask;
    }
    masks.into_iter().fold(0, |all, mask| all | mask)
}

fn fastest_mask(cores: &[(u8, u64)]) -> Option<u64> {
    let fastest = cores.iter().map(|core| core.0).max()?;
    Some(cores.iter().filter(|core| core.0 == fastest).fold(0, |all, core| all | core.1))
}

/// The host's better cores, as a mask of their processors: of its cores of
/// the fastest class, those under the largest third-level cache where cache
/// sizes differ, or one sufficiently large domain when equal-sized L3 caches
/// span multiple CCDs; otherwise all of that class. `None` where the host
/// does not describe its cores or has several processor groups.
fn better(cores: &[(u8, u64)]) -> Option<(u64, u64)> {
    /// A cache's entry: its level at 8, its size at 12, its processors'
    /// mask at 40 and their group at 48.
    const ENTRY: usize = 56;
    let fast = fastest_mask(cores)?;
    // (size, the processors under it) of each third-level cache over them.
    let caches: Vec<(u64, u64)> = described(CACHE)
        .unwrap_or_default()
        .iter()
        .filter(|entry| entry.len() >= ENTRY && entry[8] == 3 && word(entry, 48, 2) == 0)
        .map(|entry| (word(entry, 12, 4), word(entry, 40, 8)))
        .filter(|cache| cache.1 & fast != 0)
        .collect();
    let under = largest_cache_mask(&caches, fast);
    let preferred = if under & fast != 0 { under & fast } else { fast };
    // A second equal-class cache domain is not an efficiency core.
    Some((preferred, fast))
}

/// What `LARP_CORES` asks for (the module's text).
#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Fast,
    Primary,
    Title,
    Free,
}

/// The mode, read when first asked ([`start`]).
fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| {
        let mode = match std::env::var("LARP_CORES").as_deref().map(str::trim) {
            Ok("primary") => Mode::Primary,
            Ok("title") => Mode::Title,
            Ok("free") => Mode::Free,
            Ok("fast") | Err(_) => Mode::Fast,
            Ok(other) => {
                tracing::warn!("thread placement: unknown LARP_CORES={other}, using fast (fast, primary, title or free)");
                Mode::Fast
            }
        };
        if mode == Mode::Free {
            tracing::info!("thread placement: LARP_CORES=free; nothing is bound");
        }
        mode
    })
}

/// Reads the mode and, in fast or primary mode, which processors threads are
/// bound to, and has the layer's frame threads bound as they start. Called
/// once, before any title code runs.
pub fn start() {
    if let Some(mask) = bound_to() {
        larp_gpu::set_frame_threads(mask.count_ones() as usize);
        larp_gpu::on_frame_thread(frame_thread);
        if background_ecores_mask().is_some() {
            larp_gpu::on_background_thread(bind_background_ecores);
        }
        #[cfg(feature = "diagnostics")]
        larp_gpu::on_report(report);
    }
}

static BACKGROUND_MASK: AtomicU64 = AtomicU64::new(0);
fn spare_cores(allowed: u64, fast: u64) -> u64 {
    let slow = allowed & !fast;
    if slow.count_ones() >= 4 && (allowed & fast).count_ones() >= 4 { slow } else { 0 }
}

fn background_ecores_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        !matches!(
            std::env::var("LARP_BG_ECORES").ok().as_deref().map(str::trim),
            Some("0" | "off" | "false" | "OFF" | "FALSE")
        )
    })
}

fn background_ecores_mask() -> Option<usize> {
    if !background_ecores_enabled() {
        return None;
    }
    let bg = BACKGROUND_MASK.load(Relaxed);
    if bg.count_ones() >= 4 {
        Some(bg as usize)
    } else {
        None
    }
}

/// Number of background E-cores available for offload (0 when disabled or non-hybrid).
pub(crate) fn background_ecores_count() -> usize {
    background_ecores_mask().map_or(0, |m| m.count_ones() as usize)
}

/// Binds (`ecores_only = true`) or unbinds (`false`) the current background worker
/// thread onto non-frame E-cores so background decompression/compiles never preempt
/// P-core title/render threads on hybrid CPUs (e.g. i5-14600KF 6P+8E).
pub(crate) fn bind_background_ecores(ecores_only: bool) {
    let Some(bg_mask) = background_ecores_mask() else { return };
    // Restore the worker's original affinity on bulk loads. Its inherited
    // mask may be narrower than the process-wide mask.
    thread_local! { static OLD: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }
    let previous = OLD.get();
    if ecores_only == (previous != 0) { return; }
    let set = host!("kernel32.dll", "SetThreadAffinityMask": extern "system" fn(*mut c_void, usize) -> usize);
    let old = set(current_thread(), if ecores_only { bg_mask } else { previous });
    if old == 0 {
        tracing::debug!("thread placement: background affinity request declined");
        return;
    }
    OLD.set(if ecores_only { old } else { 0 });
    static LOGGED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if ecores_only && !LOGGED.swap(true, Relaxed) {
        tracing::info!(
            ecores = listed(bg_mask as u64),
            count = bg_mask.count_ones(),
            "thread placement: background decompression & in-world pipeline workers offloaded to E-cores (LARP_BG_ECORES=1)"
        );
    }
}

#[derive(Clone, Copy, Default)]
struct Placement {
    bound: Option<usize>,
    primary: Option<usize>,
    physical: usize,
}

fn placement() -> Placement {
    static CHOSEN: OnceLock<Placement> = OnceLock::new();
    *CHOSEN.get_or_init(chosen)
}

fn bound_to() -> Option<usize> {
    placement().bound
}

pub(crate) fn physical_fast_cores() -> usize {
    physical_or_estimate(placement().physical, effective_frame_threads())
}

fn physical_or_estimate(physical: usize, logical: usize) -> usize {
    // Without topology, assume two SMT siblings rather than oversizing the DSP pool.
    if physical == 0 { (logical / 2).max(1) } else { physical }
}

fn select_cores(cores: &[(u8, u64)], allowed: u64, preferred: u64, fast: u64, mode: Mode) -> Placement {
    // A process may have only the second sibling, or only a different L3 domain.
    let mut frame = preferred & allowed;
    if frame == 0 {
        frame = fast & allowed;
    }
    if frame == 0 {
        frame = allowed;
    }
    let primary = cores.iter().fold(0, |all, &(_, siblings)| {
        let available = siblings & frame;
        all | (available & available.wrapping_neg())
    });
    let restrict = |mask: u64| (mask != 0 && mask != allowed).then_some(mask as usize);
    let bound = match mode {
        Mode::Fast => restrict(frame),
        Mode::Primary => restrict(primary).or_else(|| restrict(frame)),
        Mode::Title | Mode::Free => None,
    };
    Placement {
        bound,
        primary: restrict(primary),
        physical: primary.count_ones() as usize,
    }
}

fn chosen() -> Placement {
    let cores = classed_cores().unwrap_or_default();
    if matches!(mode(), Mode::Title | Mode::Free) && !cores.is_empty() {
        larp_gpu::list::set_stream_topology(cores.len(), 0);
    }
    let process = host!("kernel32.dll", "GetCurrentProcess": extern "system" fn() -> *mut c_void)();
    let get = host!("kernel32.dll", "GetProcessAffinityMask": extern "system" fn(*mut c_void, *mut usize, *mut usize) -> i32);
    let (mut allowed, mut system) = (0usize, 0usize);
    if get(process, &mut allowed, &mut system) == 0 {
        tracing::warn!("thread placement: the host would not say the process's processors; nothing is bound");
        return Placement::default();
    }
    let Some((better, fast)) = better(&cores) else {
        tracing::info!("thread placement: the host does not describe its cores in one group; nothing is bound");
        return Placement::default();
    };
    let selected = select_cores(&cores, allowed as u64, better, fast, mode());
    if matches!(mode(), Mode::Title | Mode::Free) {
        return selected;
    }
    let physical = selected.physical;
    let Some(wanted) = selected.bound else {
        larp_gpu::list::set_stream_topology(physical, 0);
        tracing::info!(
            processors = listed(allowed as u64),
            "thread placement: the host's cores are all alike to the process; nothing is bound"
        );
        return selected;
    };
    BACKGROUND_MASK.store(spare_cores(allowed as u64, fast), Relaxed);
    larp_gpu::list::set_stream_topology(physical, background_ecores_count());
    tracing::info!(
        bound = listed(wanted as u64),
        free = listed(allowed as u64),
        background = ?background_ecores_mask().map(|m| listed(m as u64)),
        "thread placement: selected title and background processors"
    );
    selected
}

/// Whose a bound thread is.
#[derive(Clone, Copy)]
enum Side {
    Title,
    Layer,
}

/// Threads bound so far: the title's, the layer's frame threads; and binds
/// the host refused.
static BOUND_THREADS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// Binds `thread` to [`bound_to`]'s processors, if any.
fn bind(thread: *mut c_void, side: Side) {
    let Some(mask) = bound_to() else { return };
    let set = host!("kernel32.dll", "SetThreadAffinityMask": extern "system" fn(*mut c_void, usize) -> usize);
    if set(thread, mask) == 0 {
        if BOUND_THREADS[2].fetch_add(1, Relaxed) == 0 {
            tracing::warn!(
                error = %std::io::Error::last_os_error(),
                "thread placement: the host refused to bind a thread; it runs on all of the process's processors"
            );
        }
        return;
    }
    BOUND_THREADS[side as usize].fetch_add(1, Relaxed);
}

fn current_thread() -> *mut c_void {
    host!("kernel32.dll", "GetCurrentThread": extern "system" fn() -> *mut c_void)()
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum AudioCores {
    Fast,
    Primary,
    All,
}

impl AudioCores {
    fn parse(value: Option<&str>) -> Self {
        match value.map(str::trim) {
            Some("primary") => Self::Primary,
            Some("all") => Self::All,
            _ => Self::Fast,
        }
    }

    fn get() -> Self {
        static POLICY: OnceLock<AudioCores> = OnceLock::new();
        *POLICY.get_or_init(|| Self::parse(std::env::var("LARP_AUDIO_CORES").ok().as_deref()))
    }

    fn mask(self, selected: Placement) -> Option<usize> {
        match self {
            Self::Fast => selected.bound,
            Self::Primary => selected.primary.or(selected.bound),
            Self::All => None,
        }
    }

    fn overrides_title(self, mode: Mode) -> bool {
        self == Self::Primary && mode != Mode::Title
    }
}

fn bind_audio(thread: *mut c_void, policy: AudioCores) {
    if let Some(mask) = policy.mask(placement()) {
        // SAFETY: a host thread handle and a subset of the process mask.
        if unsafe { windows_sys::Win32::System::Threading::SetThreadAffinityMask(thread, mask) } == 0 {
            tracing::debug!("audio: host declined thread affinity");
        }
    }
}

fn disable_thread_power_throttling(thread: *mut c_void) -> bool {
    use windows_sys::Win32::System::Threading::{
        SetThreadInformation, THREAD_POWER_THROTTLING_CURRENT_VERSION,
        THREAD_POWER_THROTTLING_EXECUTION_SPEED, THREAD_POWER_THROTTLING_STATE, ThreadPowerThrottling,
    };
    let keep = THREAD_POWER_THROTTLING_STATE {
        Version: THREAD_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: THREAD_POWER_THROTTLING_EXECUTION_SPEED,
        StateMask: 0,
    };
    // SAFETY: the host borrows the thread handle and the typed state only for this call.
    unsafe {
        SetThreadInformation(thread, ThreadPowerThrottling, (&raw const keep).cast(), size_of_val(&keep) as u32) != 0
    }
}

// The task handle must be reverted by the thread that registered it. Keeping
// the raw pointer in the guard makes it neither Send nor Sync.
pub(crate) struct ProAudio {
    handle: *mut c_void,
    revert: unsafe extern "system" fn(*mut c_void) -> i32,
}

impl Drop for ProAudio {
    fn drop(&mut self) {
        // SAFETY: this guard owns one successful registration on this thread.
        unsafe { (self.revert)(self.handle) };
    }
}

#[cfg(windows)]
fn register_pro_audio() -> Option<ProAudio> {
    type Set = unsafe extern "system" fn(*const u16, *mut u32) -> *mut c_void;
    type Revert = unsafe extern "system" fn(*mut c_void) -> i32;
    // Resolve both exports before acquiring anything. The host caches the DLL.
    static AVRT: OnceLock<Option<(Set, Revert)>> = OnceLock::new();
    let &(set, revert) = AVRT.get_or_init(|| {
        let set = crate::host::function("avrt.dll", "AvSetMmThreadCharacteristicsW")?;
        let revert = crate::host::function("avrt.dll", "AvRevertMmThreadCharacteristics")?;
        // SAFETY: these are the documented signatures of the System32 exports.
        Some(unsafe {
            (std::mem::transmute::<usize, Set>(set), std::mem::transmute::<usize, Revert>(revert))
        })
    }).as_ref()?;
    let mut index = 0;
    // SAFETY: NUL-terminated task name and a writable task index.
    let handle = unsafe { set(windows_sys::w!("Pro Audio"), &mut index) };
    if handle.is_null() {
        None
    } else {
        Some(ProAudio { handle, revert })
    }
}

#[cfg(not(windows))]
fn register_pro_audio() -> Option<ProAudio> {
    None
}

// Keep real-time MMCSS scheduling opt-in on hybrid and small CPUs, where
// boosting more workers can starve the threads they depend on.
pub(crate) fn audio_mmcss() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| priority_opt_in(std::env::var("LARP_AUDIO_MMCSS").ok().as_deref()))
}

/// Keep the returned guard for the whole worker loop. XMA can opt out of
/// priority changes while keeping the console float mode and affinity.
#[must_use]
pub(crate) fn audio_thread(priority: Option<i32>, role: &'static str, mmcss: bool) -> Option<ProAudio> {
    console_float_mode();
    let thread = current_thread();
    bind_audio(thread, AudioCores::get());
    let priority = priority?;
    let high_qos = disable_thread_power_throttling(thread);
    // SAFETY: the pseudo-handle refers to this worker.
    let raised = unsafe { windows_sys::Win32::System::Threading::SetThreadPriority(thread, priority) != 0 };
    let guard = if mmcss { register_pro_audio() } else { None };
    tracing::info!(role, priority, raised, high_qos, mmcss = guard.is_some(), "audio: worker scheduling");
    guard
}

thread_local! {
    static TITLE_ATTEMPTED: Cell<bool> = const { Cell::new(false) };
    static TITLE_AUDIO: Cell<Option<ProAudio>> = const { Cell::new(None) };
}

fn ensure_title_audio(priority: i32, register: impl FnOnce() -> Option<ProAudio>) {
    // GetThreadPriority returns i32::MAX on error. Never promote that case,
    // or retry a refused registration on subsequent priority requests.
    if priority == THREAD_PRIORITY_TIME_CRITICAL && !TITLE_ATTEMPTED.replace(true) {
        let guard = register();
        static LOGGED: OnceLock<()> = OnceLock::new();
        LOGGED.get_or_init(|| tracing::info!(mmcss = guard.is_some(), "audio: title Pro Audio registration"));
        TITLE_AUDIO.set(guard);
    }
}

/// Binds the calling thread, one that runs title code, where the title's
/// threads run and sets the console's floating-point mode. Called first by such a thread.
pub fn title_thread() {
    console_float_mode();
    bind(current_thread(), Side::Title);
}

/// MXCSR's flush-to-zero (results) and denormals-are-zero (inputs) bits.
#[cfg(target_arch = "x86_64")]
const FTZ_DAZ: u32 = 0x8000 | 0x0040;

/// Whether title threads get [`FTZ_DAZ`]: on unless `LARP_DENORMALS=keep`.
fn flush_denormals() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let keep = std::env::var("LARP_DENORMALS").is_ok_and(|v| v.trim().eq_ignore_ascii_case("keep"));
        tracing::info!(
            flush = !keep,
            "title threads: denormal floats flushed to zero as on the console (LARP_DENORMALS=keep turns it off)"
        );
        !keep
    })
}

/// Enables the console's denormal handling to avoid slow subnormal arithmetic
/// in the title's mixer and the XMA decoder.
pub(crate) fn console_float_mode() {
    if !flush_denormals() {
        return;
    }
    #[cfg(target_arch = "x86_64")]
    {
        let mut csr = 0u32;
        // SAFETY: reads and writes this thread's SSE control word; only the
        // two denormal bits change.
        unsafe {
            std::arch::asm!("stmxcsr [{}]", in(reg) &raw mut csr, options(nostack));
            csr |= FTZ_DAZ;
            std::arch::asm!("ldmxcsr [{}]", in(reg) &raw const csr, options(nostack));
        }
    }
}

/// A title thread's start routine and its parameter, for [`title_start`].
struct Start {
    start: extern "system" fn(*mut c_void) -> u32,
    parameter: *mut c_void,
}

/// Where a title image's new thread starts: the console's floating point
/// mode first, then the title's own start routine.
extern "system" fn title_start(start: *mut c_void) -> u32 {
    // SAFETY: made by `CreateThread` below with `Box::into_raw`, for this
    // thread alone.
    let Start { start, parameter } = *unsafe { Box::from_raw(start.cast::<Start>()) };
    console_float_mode();
    // The title sets audio priority on suspended threads before ResumeThread.
    // MMCSS is caller-only. Read our own priority here, avoiding stale thread
    // IDs, a cross-thread handshake and checks in the packet or sleep paths.
    if audio_mmcss() {
        // SAFETY: the pseudo-handle refers to this newly started thread.
        let priority = unsafe { windows_sys::Win32::System::Threading::GetThreadPriority(current_thread()) };
        ensure_title_audio(priority, register_pro_audio);
    }
    let result = start(parameter);
    if TITLE_ATTEMPTED.get() {
        drop(TITLE_AUDIO.take());
    }
    result
}

/// Binds a thread of the layer's that does a frame's work (`larp_gpu::on_frame_thread`).
fn frame_thread() {
    bind(current_thread(), Side::Layer);
}

/// The report's line, when threads were bound since the last one.
#[cfg(feature = "diagnostics")]
fn report() {
    static SAID: Mutex<[u64; 3]> = Mutex::new([0; 3]);
    let now: [u64; 3] = std::array::from_fn(|i| BOUND_THREADS[i].load(Relaxed));
    let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
    if *said == now {
        return;
    }
    *said = now;
    tracing::debug!(
        "thread placement: bound to the better cores so far: {} title threads, {} of the layer's frame threads; \
         {} binds refused",
        now[0],
        now[1],
        now[2]
    );
}

/// `CREATE_SUSPENDED`.
const CREATE_SUSPENDED: u32 = 4;

/// A title image's new thread, bound where the title's threads run (the
/// module's text) before it runs: created suspended, bound, then let go
/// unless the title asked for it suspended.
pub extern "system" fn CreateThread(
    attributes: *const c_void,
    stack: usize,
    start: *const c_void,
    parameter: *mut c_void,
    flags: u32,
    id: *mut u32,
) -> *mut c_void {
    let create = host!("kernel32.dll", "CreateThread": extern "system" fn(*const c_void, usize, *const c_void, *mut c_void, u32, *mut u32) -> *mut c_void);
    let (start, parameter, wrapped) = if !start.is_null() {
        // SAFETY: the title passes a thread start routine with this signature.
        let routine = unsafe { std::mem::transmute::<*const c_void, extern "system" fn(*mut c_void) -> u32>(start) };
        let wrapped = Box::into_raw(Box::new(Start { start: routine, parameter }));
        (title_start as *const c_void, wrapped.cast::<c_void>(), Some(wrapped))
    } else {
        (start, parameter, None)
    };
    let bind_before_start = bound_to().is_some();
    let host_flags = if bind_before_start { flags | CREATE_SUSPENDED } else { flags };
    let thread = create(attributes, stack, start, parameter, host_flags, id);
    if thread.is_null() {
        if let Some(wrapped) = wrapped {
            // SAFETY: Windows did not create a thread to take ownership.
            drop(unsafe { Box::from_raw(wrapped) });
        }
    } else if bind_before_start {
        bind(thread, Side::Title);
        if flags & CREATE_SUSPENDED == 0 {
            host!("kernel32.dll", "ResumeThread": extern "system" fn(*mut c_void) -> u32)(thread);
        }
    }
    thread
}

/// A title image's mask for a thread: in [`Mode::Fast`] not passed on (the
/// module's text; the answer is the mask the thread is taken to have, the
/// better cores); in the other modes the host's call as it is.
pub extern "system" fn SetThreadAffinityMask(thread: *mut c_void, mask: usize) -> usize {
    static SAID: std::sync::Once = std::sync::Once::new();
    match bound_to() {
        Some(bound) => {
            SAID.call_once(|| {
                tracing::debug!(
                    asked = listed(mask as u64),
                    "thread placement: a title image places a thread with SetThreadAffinityMask; not passed on"
                )
            });
            bound
        }
        None => host!("kernel32.dll", "SetThreadAffinityMask": extern "system" fn(*mut c_void, usize) -> usize)(thread, mask),
    }
}

fn host_cores() -> Result<[u64; CONSOLE_PROCESSORS], NoCores> {
    // (efficiency class, the core's processors)
    let found = classed_cores()?;
    // On a host with two kinds of core, the faster kind (the higher class).
    let fastest = found.iter().map(|core| core.0).max().ok_or(NoCores::NotTold)?;
    let mut masks: Vec<u64> = found.iter().filter(|core| core.0 == fastest && core.1 != 0).map(|core| core.1).collect();
    masks.sort_unstable_by_key(|mask| mask.trailing_zeros());
    if masks.len() < CONSOLE_PROCESSORS {
        return Err(NoCores::Few(masks.len()));
    }
    Ok(std::array::from_fn(|k| masks[k]))
}

/// The processors of `mask` as text: "8-12", "0-7, 13".
fn listed(mask: u64) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut n = 0;
    while n < 64 {
        if mask >> n & 1 == 0 {
            n += 1;
            continue;
        }
        let first = n;
        while n < 64 && mask >> n & 1 == 1 {
            n += 1;
        }
        out.push(if n - 1 == first { format!("{first}") } else { format!("{first}-{}", n - 1) });
    }
    out.join(", ")
}

/// What the layer does with a mask the title places a thread with, in
/// [`Mode::Title`].
enum Placed {
    /// A mask of console processors: these host processors.
    Host(u64),
    /// A mask of console processors on a host with no core for each: the
    /// thread is not placed.
    Dropped,
    /// Not console processors (no processor, or one past the console's:
    /// the title's mask of "all", which it makes from the host's own
    /// count): to the host as it is.
    AsItIs,
}

fn placed(mask: u64) -> Placed {
    if mask == 0 || mask >> CONSOLE_PROCESSORS != 0 {
        return Placed::AsItIs;
    }
    match cores() {
        Ok(cores) => Placed::Host(
            (0..CONSOLE_PROCESSORS).filter(|k| mask >> k & 1 == 1).fold(0, |host, k| host | cores[k]),
        ),
        Err(_) => Placed::Dropped,
    }
}

/// Says each mask of console processors the title places threads with once,
/// with what became of it.
fn said(mask: u64, host: Option<u64>, done: bool) {
    static SAID: Mutex<Vec<u64>> = Mutex::new(Vec::new());
    let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
    if said.contains(&mask) {
        return;
    }
    said.push(mask);
    match host {
        Some(host) => tracing::debug!(
            console = listed(mask),
            host = listed(host),
            accepted = done,
            "thread placement: the title places a thread on console processors; it runs on the host's"
        ),
        None => tracing::debug!(console = listed(mask), "thread placement: the title places a thread on console processors; not passed on"),
    }
}

/// The title's placement of a thread: not passed on, or translated from the
/// console's processors to the host's, by the mode (the module's text).
pub extern "system" fn SetThreadGroupAffinity(
    thread: *mut c_void,
    affinity: *const GroupAffinity,
    previous: *mut GroupAffinity,
) -> i32 {
    let set = host!("kernel32.dll", "SetThreadGroupAffinity": extern "system" fn(*mut c_void, *const GroupAffinity, *mut GroupAffinity) -> i32);
    if affinity.is_null() {
        return set(thread, affinity, previous);
    }
    // SAFETY: the title passes a `GROUP_AFFINITY`.
    let asked = unsafe { affinity.read_unaligned() };
    let placed = if mode() == Mode::Title { placed(asked.mask as u64) } else { Placed::Dropped };
    match placed {
        Placed::AsItIs => set(thread, affinity, previous),
        Placed::Host(mask) => {
            // (The group as the title has it: it reads the thread's own
            // first, and the cores are all of group 0.)
            let host = GroupAffinity { mask: mask as usize, ..asked };
            let done = set(thread, &host, previous);
            said(asked.mask as u64, Some(mask), done != 0);
            done
        }
        Placed::Dropped => {
            said(asked.mask as u64, None, true);
            if previous.is_null() {
                return 1;
            }
            // What the thread has, as the call would have told it.
            let get = host!("kernel32.dll", "GetThreadGroupAffinity": extern "system" fn(*mut c_void, *mut GroupAffinity) -> i32);
            get(thread, previous)
        }
    }
}

/// Effective logical processor count available to title and frame threads
/// (the bound P-core / L3-domain pool when fast or primary mode binds, else total
/// logical processors).
pub fn effective_frame_threads() -> usize {
    bound_to()
        .map(|m| m.count_ones() as usize)
        .unwrap_or_else(|| std::thread::available_parallelism().map_or(8, |n| n.get()))
}

/// Caps title thread priority requests on 6-core/12-thread and smaller CPUs
/// (`LARP_TITLE_PRIORITY_MAX`, default `1` = `THREAD_PRIORITY_ABOVE_NORMAL` on
/// <=12 logical processors, unclamped on larger CPUs; MiniXS #501).
fn title_priority_max() -> Option<i32> {
    static MAX: OnceLock<Option<i32>> = OnceLock::new();
    *MAX.get_or_init(|| {
        if let Ok(raw) = std::env::var("LARP_TITLE_PRIORITY_MAX") {
            let s = raw.trim();
            if s.eq_ignore_ascii_case("off") || s.eq_ignore_ascii_case("none") {
                return None;
            }
            if let Ok(v) = s.parse::<i32>() {
                tracing::info!(max_priority = v, "title thread priority cap set via LARP_TITLE_PRIORITY_MAX");
                return Some(v.clamp(-2, 15));
            }
        }
        let logical = effective_frame_threads();
        if logical <= 12 {
            tracing::info!(
                max_priority = 1,
                logical,
                "title thread priority capped at ABOVE_NORMAL (+1) on <=12T bound/logical pool (MiniXS #501; LARP_TITLE_PRIORITY_MAX=off disables)"
            );
            Some(1)
        } else {
            None
        }
    })
}

fn priority_opt_in(value: Option<&str>) -> bool {
    value.is_some_and(|s| {
        let s = s.trim();
        s == "1" || s.eq_ignore_ascii_case("on") || s.eq_ignore_ascii_case("true")
    })
}

/// Opt-in pending timing on this runtime. Adapted from ka1qux/clancy-larp
/// 9be9ccf (GPL-3.0-or-later). Here list resets can be replayed by helpers,
/// so the runner scopes the boost to the title's actual render phases.
pub fn recording_priority_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| priority_opt_in(std::env::var("LARP_RECORD_PRIORITY").ok().as_deref()))
}

/// Preserve the title's priority cap and any priority change during a phase.
/// In particular, a serial phase can run on a thread with other duties.
pub fn with_recording_priority<T>(record: impl FnOnce() -> T) -> T {
    use windows_sys::Win32::System::Threading::{GetCurrentThread, GetThreadPriority, SetThreadPriority};
    if !recording_priority_enabled() {
        return record();
    }
    // SAFETY: the pseudo-handle is used synchronously on the calling thread.
    let thread = unsafe { GetCurrentThread() };
    record_at_priority(
        title_priority_max(),
        || unsafe { GetThreadPriority(thread) },
        |priority| unsafe { SetThreadPriority(thread, priority) != 0 },
        record,
    )
}

fn record_at_priority<T>(
    cap: Option<i32>,
    get: impl Fn() -> i32,
    set: impl Fn(i32) -> bool,
    record: impl FnOnce() -> T,
) -> T {
    use windows_sys::Win32::System::Threading::THREAD_PRIORITY_HIGHEST;
    let target = cap.map_or(THREAD_PRIORITY_HIGHEST, |max| max.min(THREAD_PRIORITY_HIGHEST));
    let before = get();
    // GetThreadPriority returns i32::MAX on failure, which also skips the raise.
    if before >= target || !set(target) {
        return record();
    }
    struct Restore<F: Fn()>(F);
    impl<F: Fn()> Drop for Restore<F> {
        fn drop(&mut self) {
            (self.0)();
        }
    }
    let _restore = Restore(|| {
        if get() == target && !set(before) {
            static WARNED: OnceLock<()> = OnceLock::new();
            WARNED.get_or_init(|| tracing::warn!("thread placement: could not restore priority after recording"));
        }
    });
    record()
}

/// Clamps non-realtime title `SetThreadPriority` requests to [`title_priority_max`]
/// so high-priority Xbox worker threads cannot starve D3D12/submit threads on 6C/12T,
/// while ALWAYS preserving `THREAD_PRIORITY_TIME_CRITICAL` (`>= 15`) so the title's
/// real-time audio mixer never drops below audio priority (fixes v0.5.0 audio crackle).
pub extern "system" fn SetThreadPriority(thread: *mut c_void, priority: i32) -> i32 {
    set_thread_priority(thread, priority, audio_mmcss(), register_pro_audio)
}

fn set_thread_priority(
    thread: *mut c_void,
    priority: i32,
    mmcss: bool,
    register: impl FnOnce() -> Option<ProAudio>,
) -> i32 {
    use windows_sys::Win32::System::Threading::{GetCurrentThreadId, GetThreadId};
    let clamped = if priority >= THREAD_PRIORITY_TIME_CRITICAL {
        priority
    } else {
        match title_priority_max() {
            Some(max_p) if priority > max_p => max_p,
            _ => priority,
        }
    };
    let result = host!("kernel32.dll", "SetThreadPriority": extern "system" fn(*mut c_void, i32) -> i32)(thread, clamped);
    if result == 0 {
        return result;
    }
    if priority == THREAD_PRIORITY_TIME_CRITICAL {
        let eco_qos_disabled = disable_thread_power_throttling(thread);
        if AudioCores::get().overrides_title(mode()) {
            bind_audio(thread, AudioCores::Primary);
        }
        static LOGGED: OnceLock<()> = OnceLock::new();
        LOGGED.get_or_init(|| {
            tracing::info!(eco_qos_disabled, mmcss_opt_in = mmcss, "audio: time-critical title thread")
        });
    }
    // Remote raises after title_start and remote lowerings cannot register or
    // revert MMCSS; both operations must run on the target thread itself.
    // SAFETY: the host accepted this handle. A failed ID query returns zero.
    if mmcss && unsafe { GetThreadId(thread) == GetCurrentThreadId() } {
        if priority < THREAD_PRIORITY_TIME_CRITICAL {
            if TITLE_ATTEMPTED.replace(false) {
                if let Some(guard) = TITLE_AUDIO.take() {
                    drop(guard);
                    // Re-apply the lowered priority in case MMCSS revert restored TIME_CRITICAL.
                    let _ = host!("kernel32.dll", "SetThreadPriority": extern "system" fn(*mut c_void, i32) -> i32)(
                        thread, clamped,
                    );
                }
            }
        } else {
            ensure_title_audio(priority, register);
        }
    }
    result
}

/// Keeps Windows wake boosts active when the title tries to disable them.
pub extern "system" fn SetProcessPriorityBoost(process: *mut c_void, disable: i32) -> i32 {
    static KEEP: OnceLock<bool> = OnceLock::new();
    let keep = *KEEP.get_or_init(|| {
        !std::env::var("LARP_PRIORITY_BOOST")
            .is_ok_and(|value| value.trim() == "0" || value.trim().eq_ignore_ascii_case("allow"))
    });
    if keep && disable != 0 {
        tracing::debug!("priority boost: kept Windows wake boosts enabled");
        return 1;
    }
    host!("kernel32.dll", "SetProcessPriorityBoost": extern "system" fn(*mut c_void, i32) -> i32)(process, disable)
}

pub(crate) fn module() -> HleModule {
    HleModule {
        name: "placement",
        dlls: &[
            "kernel32.dll",
            "kernelbase.dll",
            "api-ms-win-core-processtopology-*",
            "api-ms-win-core-processthreads-*",
        ],
        exports: vec![
            hle_export!(SetThreadGroupAffinity),
            hle_export!(SetThreadAffinityMask),
            hle_export!(CreateThread),
            hle_export!(SetThreadPriority),
            hle_export!(SetProcessPriorityBoost),
        ],
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::{AudioCores, CONSOLE_PROCESSORS, Mode, fastest_mask, largest_cache_mask, select_cores};

    pub(crate) fn frame_counts(physical: usize, smt: bool, efficiency: usize) -> (usize, usize) {
        let width = if smt { 2 } else { 1 };
        let mut cores = (0..physical)
            .map(|i| (1, ((1u64 << width) - 1) << (width * i)))
            .collect::<Vec<_>>();
        cores.extend((0..efficiency).map(|i| (0, 1 << (width * physical + i))));
        let allowed = (1 << (width * physical + efficiency)) - 1;
        let fast = fastest_mask(&cores).unwrap();
        let selected = select_cores(&cores, allowed, fast, fast, Mode::Fast);
        (selected.bound.unwrap_or(allowed as usize).count_ones() as usize, selected.physical)
    }

    #[test]
    fn audio_cores_mode_parsing_defaults_to_fast() {
        for value in [None, Some("fast"), Some("invalid")] {
            assert_eq!(AudioCores::parse(value), AudioCores::Fast);
        }
        assert_eq!(AudioCores::parse(Some(" primary ")), AudioCores::Primary);
        assert_eq!(AudioCores::parse(Some("all")), AudioCores::All);
    }

    #[test]
    fn unknown_topology_estimates_smt_without_overriding_known_core_counts() {
        assert_eq!(super::physical_or_estimate(0, 16), 8);
        assert_eq!(super::physical_or_estimate(0, 1), 1);
        assert_eq!(super::physical_or_estimate(0, 0), 1);
        assert_eq!(super::physical_or_estimate(16, 16), 16);
    }

    #[test]
    fn primary_audio_preserves_translated_title_masks() {
        assert!(!AudioCores::Primary.overrides_title(Mode::Title));
        assert!(AudioCores::Primary.overrides_title(Mode::Fast));
        assert!(!AudioCores::All.overrides_title(Mode::Fast));
    }

    #[test]
    fn primary_mask_extracts_one_logical_cpu_per_physical_fast_core() {
        let uniform: Vec<_> = (0..8).map(|i| (1, 3u64 << (2 * i))).collect();
        let mut hybrid = uniform[..6].to_vec();
        hybrid.extend((12..20).map(|i| (0, 1 << i)));
        let plain: Vec<_> = (0..8).map(|i| (0, 1 << i)).collect();
        for (cores, allowed, fast, primary, physical) in [
            (&uniform, 0xffff, None, Some(0x5555), 8),
            (&hybrid, 0xfffff, Some(0x0fff), Some(0x0555), 6),
            (&plain, 0xff, None, None, 8),
            (&uniform, 0x0002, None, None, 1),
            (&uniform, 0x000e, None, Some(0x0006), 2),
            (&hybrid, 0xff002, Some(2), Some(2), 1),
        ] {
            let mask = fastest_mask(cores).unwrap();
            let selected = select_cores(cores, allowed, mask, mask, Mode::Fast);
            assert_eq!(selected.physical, physical);
            assert_eq!(AudioCores::Fast.mask(selected), fast);
            assert_eq!(AudioCores::Primary.mask(selected), primary);
            assert_eq!(AudioCores::All.mask(selected), None);
            let global = select_cores(cores, allowed, mask, mask, Mode::Primary);
            assert_eq!(global.bound, primary);
            assert_eq!(AudioCores::Fast.mask(global), primary);
            assert_eq!(AudioCores::All.mask(global), None);
        }
        assert_eq!(AudioCores::Primary.mask(Default::default()), None);
    }

    #[test]
    fn title_audio_registers_once_and_reverts_only_successful_registrations() {
        use super::{ProAudio, TITLE_AUDIO, ensure_title_audio};
        use std::ffi::c_void;
        use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
        static REVERTS: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "system" fn revert(_: *mut c_void) -> i32 {
            REVERTS.fetch_add(1, Relaxed);
            1
        }
        for success in [false, true] {
            std::thread::spawn(move || {
                for priority in [2, i32::MAX] {
                    ensure_title_audio(priority, || panic!("unexpected registration"));
                }
                let mut attempts = 0;
                for _ in 0..3 {
                    ensure_title_audio(15, || {
                        attempts += 1;
                        success.then(|| ProAudio { handle: std::ptr::dangling_mut(), revert })
                    });
                }
                assert_eq!(attempts, 1);
                assert_eq!(REVERTS.load(Relaxed), 0);
                drop(TITLE_AUDIO.take());
            }).join().unwrap();
            assert_eq!(REVERTS.load(Relaxed), usize::from(success));
        }
    }

    #[cfg(windows)]
    #[test]
    fn title_audio_mmcss_reverts_on_self_demotion_and_can_register_again() {
        use super::{ProAudio, THREAD_PRIORITY_TIME_CRITICAL, TITLE_ATTEMPTED, current_thread, set_thread_priority};
        use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

        static REVERTS: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "system" fn revert(_: *mut std::ffi::c_void) -> i32 {
            REVERTS.fetch_add(1, Relaxed);
            1
        }

        // Use real Windows priority changes on a disposable thread. Only the
        // AVRT calls are simulated so the test also runs without the service.
        std::thread::spawn(|| {
            let thread = current_thread();
            let set = |priority, enabled| {
                set_thread_priority(thread, priority, enabled, || {
                    assert!(enabled);
                    assert_eq!(priority, THREAD_PRIORITY_TIME_CRITICAL);
                    Some(ProAudio { handle: std::ptr::dangling_mut(), revert })
                })
            };
            for (enabled, before) in [(false, 0), (true, 0), (true, 1)] {
                assert_ne!(set(THREAD_PRIORITY_TIME_CRITICAL, enabled), 0);
                assert_eq!(TITLE_ATTEMPTED.get(), enabled);
                assert_eq!(REVERTS.load(Relaxed), before);
                assert_ne!(set(0, enabled), 0);
                assert!(!TITLE_ATTEMPTED.get());
                assert_eq!(REVERTS.load(Relaxed), before + usize::from(enabled));
            }
        }).join().unwrap();
        assert_eq!(REVERTS.load(Relaxed), 2);
    }

    #[cfg(windows)]
    #[test]
    fn suspended_title_audio_registers_on_the_target_before_its_first_instruction() {
        use std::ptr::{null, null_mut};
        use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
        use windows_sys::Win32::System::Threading::{GetExitCodeThread, ResumeThread, WaitForSingleObject};

        extern "system" fn entry(_: *mut std::ffi::c_void) -> u32 {
            u32::from(super::TITLE_ATTEMPTED.get())
        }

        // Each process reads the opt-in once. Exercise all settings without
        // changing the environment under other tests.
        let Ok(expected) = std::env::var("VODKA_TEST_AUDIO_MMCSS") else {
            for value in [None, Some("0"), Some("1")] {
                let mut child = std::process::Command::new(std::env::current_exe().unwrap());
                child.args(["--exact", std::thread::current().name().unwrap()])
                    .env("VODKA_TEST_AUDIO_MMCSS", value.unwrap_or("0"))
                    .env_remove("LARP_AUDIO_MMCSS");
                if let Some(value) = value {
                    child.env("LARP_AUDIO_MMCSS", value);
                }
                let output = child.output().unwrap();
                let stdout = String::from_utf8_lossy(&output.stdout);
                assert!(
                    output.status.success() && stdout.contains("1 passed;"),
                    "{stdout}{}",
                    String::from_utf8_lossy(&output.stderr)
                );
            }
            return;
        };
        for priority in [0, super::THREAD_PRIORITY_TIME_CRITICAL] {
            let thread = super::CreateThread(
                null(), 0, entry as *const _, null_mut(), super::CREATE_SUSPENDED, null_mut(),
            );
            assert!(!thread.is_null());
            let set = super::SetThreadPriority(thread, priority);
            let mut attempted = 0;
            // SAFETY: this test owns the handle. The entry uses no borrowed data
            // and returns whether it attempted MMCSS, independent of OS support.
            let (resumed, wait, read) = unsafe {
                let resumed = ResumeThread(thread);
                let wait = WaitForSingleObject(thread, 5000);
                let read = GetExitCodeThread(thread, &mut attempted);
                CloseHandle(thread);
                (resumed, wait, read)
            };
            assert_ne!(set, 0);
            assert_eq!(resumed, 1);
            assert_eq!(wait, WAIT_OBJECT_0);
            assert_ne!(read, 0);
            assert_eq!(attempted, u32::from(expected == "1" && priority == super::THREAD_PRIORITY_TIME_CRITICAL));
            assert!(!super::TITLE_ATTEMPTED.get());
        }
    }

    #[test]
    fn recording_priority_and_audio_mmcss_require_explicit_opt_in() {
        for value in [None, Some("0"), Some("off"), Some("false"), Some("other")] {
            assert!(!super::priority_opt_in(value));
        }
        for value in [" 1 ", "ON", "true"] {
            assert!(super::priority_opt_in(Some(value)));
        }
    }

    #[test]
    fn recording_priority_respects_title_cap_and_restores_after_nested_phases() {
        use std::cell::Cell;
        for (cap, expected) in [(None, 2), (Some(15), 2), (Some(1), 1), (Some(0), 0), (Some(-2), -2)] {
            let priority = Cell::new(-2);
            let writes = Cell::new(0);
            let get = || priority.get();
            let set = |p| {
                priority.set(p);
                writes.set(writes.get() + 1);
                true
            };
            let result = super::record_at_priority(cap, get, set, || {
                assert_eq!(get(), expected);
                let nested = super::record_at_priority(cap, get, set, get);
                assert_eq!(get(), expected);
                nested
            });
            assert_eq!(result, expected);
            assert_eq!(get(), -2);
            assert_eq!(writes.get(), if expected == -2 { 0 } else { 2 });
        }
    }

    #[test]
    fn recording_priority_leaves_higher_priorities_and_failed_calls_alone() {
        for existing in [2, 15, i32::MAX] {
            let result = super::record_at_priority(None, || existing, |_| panic!("unexpected write"), || 42);
            assert_eq!(result, 42);
        }
        let result = super::record_at_priority(
            None,
            || 0,
            |p| {
                assert_eq!(p, 2);
                false
            },
            || 42,
        );
        assert_eq!(result, 42);
    }

    #[test]
    fn recording_priority_preserves_a_change_during_the_phase() {
        use std::cell::Cell;
        for changed in [-1, 1, 15, i32::MAX] {
            let priority = Cell::new(0);
            super::record_at_priority(
                None,
                || priority.get(),
                |p| {
                    priority.set(p);
                    true
                },
                || {
                    assert_eq!(priority.get(), 2);
                    priority.set(changed);
                },
            );
            assert_eq!(priority.get(), changed);
        }
    }

    #[test]
    fn background_affinity_respects_classes_and_process_restrictions() {
        assert_eq!(super::spare_cores(0xffff, 0x0fff), 0xf000);
        assert_eq!(super::spare_cores(0x7fff, 0x0fff), 0);
        assert_eq!(super::spare_cores(0xffff, 0xffff), 0);
        assert_eq!(super::spare_cores(0xf001, 0x0fff), 0);
    }

    #[test]
    fn symmetric_l3_domains_choose_one_console_sized_domain() {
        let first = 0xffff;
        let second = 0xffff_0000;
        assert_eq!(
            largest_cache_mask(&[(32, second), (32, first)], first | second),
            first
        );
    }

    #[test]
    fn symmetric_l3_domains_smaller_than_console_keep_the_union() {
        let first = 0x0fff;
        let second = 0x0fff_0000;
        assert_eq!(
            largest_cache_mask(&[(32, first), (32, second)], first | second),
            first | second
        );
    }

    #[test]
    fn symmetric_l3_tie_uses_the_exact_console_processor_threshold() {
        let fourteen = (1u64 << CONSOLE_PROCESSORS) - 1;
        let second_fourteen = fourteen << 16;
        assert_eq!(
            largest_cache_mask(
                &[(32, second_fourteen), (32, fourteen)],
                fourteen | second_fourteen
            ),
            fourteen
        );

        let thirteen = (1u64 << (CONSOLE_PROCESSORS - 1)) - 1;
        let second_thirteen = thirteen << 16;
        assert_eq!(
            largest_cache_mask(
                &[(32, second_thirteen), (32, thirteen)],
                thirteen | second_thirteen
            ),
            thirteen | second_thirteen
        );
    }

    #[test]
    fn unequal_l3_sizes_keep_the_largest_domain() {
        let first = 0xffff;
        let second = 0xffff_0000;
        assert_eq!(
            largest_cache_mask(&[(32, first), (96, second)], first | second),
            second
        );
    }

    #[test]
    fn a_single_largest_l3_domain_keeps_existing_selection() {
        let larger_cache = 0x0fff;
        let smaller_cache = 0xffff_0000;
        assert_eq!(
            largest_cache_mask(
                &[(96, larger_cache), (32, smaller_cache)],
                larger_cache | smaller_cache
            ),
            larger_cache
        );
    }

    #[test]
    fn selected_l3_mask_is_limited_to_the_fastest_class() {
        let first = 0xffff;
        let fastest = 0x00ff;
        assert_eq!(largest_cache_mask(&[(96, first)], fastest), fastest);
    }

    #[test]
    fn no_l3_cache_data_returns_an_empty_mask() {
        assert_eq!(largest_cache_mask(&[], u64::MAX), 0);
    }
}
