//! Buffers of streamed memory on the card: pieces of the layer's own
//! buffers, named by addresses of the layer's.
//!
//! **What the title does.** A buffer object (`rage_gpu_buffer`) holds its
//! CPU memory at +0x18 and the address the GPU reads at +0x38 (for bind & 4
//! a constant-view record made from it). The title's `gbuf_create_resource`
//! is the one writer of both for the buffers it creates and those placed in
//! a streamed resource; on the console the two are the same bytes. The
//! streaming allocator's arena (`crate::pager`) holds the system copy of
//! every streamed buffer: the bytes the loader read, final from the place
//! to the release (`crate::streamed`), and a vertex copy's bytes, written
//! at each of its fills.
//!
//! **What is done with it.** The front end replaces `gbuf_create_resource`
//! (`apps/larp` `pieces.rs`): a buffer whose memory lies in the arena
//! gets a piece here ([`make`]), its +0x18 stays the system copy and its
//! +0x38 is the piece's address, and the title's readers of +0x38 as a GPU
//! address (the root view setters, the ray-tracing geometry, its views and
//! resource objects, made from it by the title's own callers) name the
//! piece. Its readers of +0x18 as one are rewritten to read +0x38.
//!
//! - **The address.** A range the front end reserves beside the arena at
//!   start-up, by the same call, and never backs with memory ([`open`]): a
//!   piece's address is a number under the title's 40 bits, held wherever
//!   the title and the layer hold a title address (views, records, the
//!   raw-view directory), told apart by a range test ([`holds`]), and a CPU
//!   access through one faults at once. Each [`LARGE`] bytes of the range
//!   is a slot: a large buffer's, or one of an own buffer's.
//! - **The buffers.** Large buffers: buffers on the card of [`LARGE`]
//!   bytes (one raw-view section, `crate::memory`), which shaders may write
//!   (the compute graph's constants are written by programs), made as they
//!   are needed; pieces take their first [`LARGE`] - [`TAIL`] bytes, so a
//!   read rounded up past a piece at the end (a constant view's size to
//!   256, the packed indices' estimate) stays inside the buffer. A piece
//!   over half of one gets a committed buffer of its own, of its size and
//!   the tail.
//! - **A large buffer's memory** is where its pieces lie. The buffer is a
//!   reserved one (`crate::sparse`, class `Geometry`), its memory mapped in
//!   chunks of [`chunk_size`]: a piece holds the chunks it lies on from its
//!   making until its space is free again, and a chunk no piece holds is
//!   unmapped after the reserved buffers' idle time. So the card holds the
//!   pieces' bytes rounded to chunks. Prefer holes in the fullest occupied
//!   chunks so that lightly used ones can drain and unmap. Where
//!   the host cannot do it (`crate::sparse` has from which tier and why)
//!   the buffer is committed whole.
//! - **A piece** is a range of one: on 256 bytes (a constant view's
//!   alignment), its length the buffer's count times stride rounded up to
//!   256. Free space per large buffer: runs in 256-byte units.
//! - **Bytes up.** At the making the system copy's bytes are read into
//!   upload memory on the making thread (a placed buffer's are final then);
//!   a vertex copy's go up again at each fill ([`filled`]). The copies go
//!   to the copy queue ahead of the next host submission, which runs behind
//!   them (`Host::pieces_send`, [`take_into`]). Upload bytes waiting are bounded
//!   ([`MOST`]): a making past the bound waits for a submission to take
//!   them, at most a second. The table's lock protects the table: upload
//!   memory is made with no lock held and installed under the lock
//!   afterwards ([`upload`]). The ready queue has its own lock. A queued
//!   copy pins its sparse mapping through submission completion.
//! - **A piece lives as long as its buffer object.** It is made where the
//!   title makes the object's resource (`gbuf_create_resource`) and
//!   released where the title ends it: `gbuf_release`, which every buffer
//!   class's destructor reaches while the object has memory or a resource,
//!   and which the title also calls on an object it will make again
//!   ([`ended`], told by the front end's detour). Some placed objects the
//!   title never ends: their headers are file data in a chunk, gone when
//!   the chunk is used again.
//!   Those are released
//!   with the system copy: every piece whose system range meets memory the
//!   streaming allocator takes back, a block or a small page's slots
//!   (`crate::pager`, [`released`]), whatever the memory was handed out
//!   for. A released piece's space, and an own buffer's slots, are free
//!   again once the host submissions started before the release have
//!   finished. The title releases memory and waits for no GPU work, and
//!   nothing of its ties a release to the lists that name the buffer:
//!   a list it recorded before a release and sends after the rest reads
//!   what the space holds by then, as the console's card reads memory the
//!   title has freed.
//! - **Several buffer objects over the same bytes.** The title makes more
//!   than one buffer object over one range, or over a part of another's (a
//!   geometry's vertex buffer and its meshlet descriptors' buffers; the
//!   instance lists of map data, each a part of the data another object
//!   holds). Each object has a piece of its own, with the bytes as they
//!   are at its making: nothing is concluded from two objects' addresses
//!   meeting, as nothing tells whether the earlier one is still the
//!   title's. The title's CPU code writes no placed buffer's bytes after
//!   the load, so the copies are equal; a program's write through one
//!   object is not seen through another (the compute graph's constants,
//!   the one place the title does that, name their source's piece:
//!   [`alias_source`]). The makings over bytes a live piece has are
//!   counted, with those bytes.
//! - **Found** by address (a bind; the layer's reads, [`system`]), by
//!   system range (the release, the fills) and by buffer object (the
//!   compute graph's constants, [`alias_source`]).
//!
//! **A bind.** Each large or own buffer has one host copy object
//! (`Shadow::pieces`), owned (the card's memory is the only holder) and
//! never refreshed; `crate::shadow` `found` answers an address in the range
//! with it ([`answer`]) before anything else, so every path that reaches
//! the card through a title address serves pieces with no change. Shader
//! writes declared into one mark the piece ([`gpu_written`]): it is the
//! GPU's from then on, and nothing is copied back.
//!
//! **Where the layer itself reads or writes memory at an address it was
//! given**, a piece's address is not memory. A read goes to the piece's
//! system copy ([`readable`]), counted when a program was declared to
//! write the piece; a write is refused and counted ([`refused`]); none is
//! expected. A copy to or from a piece is made on the card (`crate::list`
//! `copy_owned`).
//!
//! Diagnostics builds count it in the frame lines ([`report`]), with the
//! title's premises the design rests on.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex, OnceLock, RwLock};

use windows::Win32::Graphics::Direct3D12::ID3D12Resource;

use crate::shadow::Shadow;

/// A large buffer's bytes, and a slot of the address range.
pub(crate) const LARGE: u64 = 256 << 20;
/// The bytes at the end of every buffer no piece takes.
const TAIL: u64 = 1 << 20;
/// A piece's alignment and unit.
const UNIT: u64 = 256;
/// The units of a large buffer pieces may take.
const UNITS: u32 = ((LARGE - TAIL) / UNIT) as u32;
/// A piece over this many bytes gets a buffer of its own.
const OWN: u64 = LARGE / 2;
/// Sparse geometry chunks, in bytes. Both divide LARGE into whole tiles.
pub(crate) const CHUNK_NORMAL: u64 = 4 << 20;
pub(crate) const CHUNK_TIGHT: u64 = 2 << 20;
/// Shorter than the 500 ms sparse idle window under pressure.
const RECENT_EMPTY_MS: u64 = 450;
/// Upload memory is cut from buffers of this size; a request over
/// [`OWN_UPLOAD`] gets a buffer of its own.
const UPLOAD: u64 = 32 << 20;
const OWN_UPLOAD: u64 = 8 << 20;
/// The most upload bytes that wait for a submission before a making waits.
const MOST: u64 = 256 << 20;
/// The arena's bytes one entry of the index by system copy stands for.
const REACH: usize = 1 << 16;

fn parse_chunk_override(raw: &str) -> Option<u64> {
    match raw.trim() {
        "1" => Some(1 << 20),
        "2" => Some(2 << 20),
        "4" => Some(4 << 20),
        _ => None,
    }
}

fn chunk_size_for(tight: bool, override_bytes: Option<u64>) -> u64 {
    override_bytes.unwrap_or(if tight { CHUNK_TIGHT } else { CHUNK_NORMAL })
}

/// Latch the chunk size and heap policy together. A size override does not
/// change how many chunks a heap holds. Do not keep a pre-host default.
pub(crate) fn geometry_sizing() -> (u64, bool) {
    static SIZING: OnceLock<(u64, bool)> = OnceLock::new();
    if let Some(&sizing) = SIZING.get() {
        return sizing;
    }
    let override_bytes = std::env::var("LARP_GEOMETRY_CHUNK_MB").ok().and_then(|raw| {
        let parsed = parse_chunk_override(&raw);
        if parsed.is_none() {
            tracing::warn!("LARP_GEOMETRY_CHUNK_MB expects 1, 2 or 4, using automatic sizing");
        }
        parsed
    });
    if crate::host::host().is_none() {
        return (chunk_size_for(false, override_bytes), false);
    }
    *SIZING.get_or_init(|| {
        let tight = crate::heaps::geometry_tight();
        let size = chunk_size_for(tight, override_bytes);
        tracing::info!(chunk_mb = size >> 20, tight, overridden = override_bytes.is_some(), "pieces: geometry sparse chunk size");
        (size, tight)
    })
}

pub(crate) fn chunk_size() -> u64 {
    geometry_sizing().0
}

fn fullest_first() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    // Opt-in pending further 8 GB fast-drive testing: default-on regressed
    // Geometry pool peak by +164 to +318 MB on 1080q-60 vodka-gate while
    // 2 MiB tight chunks and 8 MiB heaps alone reduced Geometry below v0.7.7.
    *ENABLED.get_or_init(|| {
        std::env::var("LARP_GEOMETRY_FULLEST_FIRST").is_ok_and(|v| {
            matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true" | "yes")
        })
    })
}

/// The reserved range: start and length (0 before [`open`]).
static RANGE: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];

/// The address range `[base, base + len)` was reserved for pieces (by the
/// front end, beside the arena, before the title runs).
pub fn open(base: usize, len: usize) {
    let slots = len as u64 / LARGE;
    RANGE[0].store(base as u64, Relaxed);
    RANGE[1].store(slots * LARGE, Relaxed);
    *SHADOWS.write().unwrap_or_else(|e| e.into_inner()) = vec![None; slots as usize];
    tracing::debug!(
        base = format_args!("{base:#x}"),
        len = format_args!("{:#x}", slots * LARGE),
        slots,
        "pieces: buffers of streamed memory are named by addresses in this range"
    );
}

/// The address range could not be reserved: no buffer gets a piece (said).
pub fn not_reserved(len: usize) {
    tracing::warn!(
        len = format_args!("{len:#x}"),
        "pieces: their address range could not be reserved; streamed buffers are served from title memory"
    );
}

/// Whether `[at, at + len)` starts in the range of pieces' addresses.
#[inline]
pub fn holds(at: u64, len: u64) -> bool {
    let _ = len;
    let (base, size) = (RANGE[0].load(Relaxed), RANGE[1].load(Relaxed));
    at.wrapping_sub(base) < size
}

/// The classes of buffer objects a piece is counted by: the vtables of a
/// buffer placed in a streamed resource (`gbuf_place_from_resource`) and of
/// a vertex buffer (`gbuf_vertex_buffer_create`; in the arena, a vertex
/// copy's). Set by the front end before the title runs.
static CLASSES: [AtomicUsize; 2] = [AtomicUsize::new(0), AtomicUsize::new(0)];

pub fn classes(placed: usize, vertex: usize) {
    CLASSES[0].store(placed, Relaxed);
    CLASSES[1].store(vertex, Relaxed);
}

/// A piece's kind, by its buffer object's class; for the report only.
/// The class of placed buffers is also that of the title's plain buffer
/// objects whose bind has no vertex, index or constant bit.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Placed = 0,
    VertexCopy = 1,
    Other = 2,
}

#[cfg(feature = "diagnostics")]
const KINDS: [&str; 3] = ["placed", "vertex copy", "other"];

fn kind_of(vtable: usize) -> Kind {
    if vtable != 0 && vtable == CLASSES[0].load(Relaxed) {
        Kind::Placed
    } else if vtable != 0 && vtable == CLASSES[1].load(Relaxed) {
        Kind::VertexCopy
    } else {
        Kind::Other
    }
}

struct Piece {
    /// Which making this is (an older upload still preparing cannot publish).
    id: u64,
    /// The slot of its buffer, its offset there and its bytes (on 256).
    slot: u32,
    offset: u64,
    len: u64,
    /// The system copy: the buffer object's memory, and the bytes it uses
    /// (count x stride).
    system: usize,
    used: usize,
    object: usize,
    #[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
    bind: u16,
    #[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
    kind: Kind,
    /// A program was declared to write it.
    written: bool,
    /// The chunks of its buffer it lies on, where the buffer is a reserved
    /// one: they keep their memory while this is held.
    span: Option<Arc<crate::sparse::Span>>,
    /// A bind was answered from it (diagnostics).
    #[cfg(feature = "diagnostics")]
    bound: bool,
}

impl Piece {
    fn meets(&self, a: usize, b: usize) -> bool {
        self.system < b && a < self.system + self.used.max(1)
    }
}

/// A buffer of pieces: a large one (its free units) or one of its own.
struct Buffer {
    resource: ID3D12Resource,
    /// The slots it takes.
    slots: u32,
    /// Only large buffers are suballocated.
    space: Option<Space>,
    /// A large buffer that is a reserved one: its memory follows its
    /// pieces' spans.
    sparse: Option<Arc<crate::sparse::Sparse>>,
}

/// Free runs and occupancy change together under STATE. Resting pieces still
/// occupy their units until settlement. Placement never needs the sparse lock.
struct Space {
    free: BTreeMap<u32, u32>,
    chunk_units: u32,
    chunk_used: Vec<u32>,
    chunk_emptied_ms: Vec<u64>,
}

impl Space {
    fn new(chunk: u64) -> Self {
        let count = (LARGE / chunk) as usize;
        Self {
            free: BTreeMap::from([(0, UNITS)]),
            chunk_units: (chunk / UNIT) as u32,
            chunk_used: vec![0; count],
            chunk_emptied_ms: vec![0; count],
        }
    }

    fn chunk_range(&self, c: usize) -> (u32, u32) {
        let start = c as u32 * self.chunk_units;
        (start, (start + self.chunk_units).min(UNITS))
    }

    fn chunk_cap(&self, c: usize) -> u32 {
        let (start, end) = self.chunk_range(c);
        end.saturating_sub(start)
    }

    fn take(&mut self, first: u32, n: u32) {
        take_range(&mut self.free, first, n);
        self.adjust_chunks(first, n, true, 0);
    }

    /// A rollback passes zero so it cannot advertise a failed mapping as recent.
    fn release(&mut self, first: u32, n: u32, now_ms: u64) {
        give(&mut self.free, first, n);
        self.adjust_chunks(first, n, false, now_ms);
    }

    fn adjust_chunks(&mut self, first: u32, n: u32, add: bool, now_ms: u64) {
        let end = first + n;
        let mut at = first;
        while at < end {
            let c = (at / self.chunk_units) as usize;
            let next = ((c as u32 + 1) * self.chunk_units).min(end);
            let delta = next - at;
            if add {
                self.chunk_used[c] += delta;
                self.chunk_emptied_ms[c] = 0;
            } else {
                self.chunk_used[c] -= delta;
                if self.chunk_used[c] == 0 {
                    self.chunk_emptied_ms[c] = now_ms;
                }
            }
            at = next;
        }
    }
}

/// What waits for the submissions started at a release to finish.
enum Rest {
    /// Units of a large buffer, with the chunks the piece held: a list
    /// started before the release may still read them.
    Units(u32, u32, u32, Option<Arc<crate::sparse::Span>>),
    /// An own buffer's slots.
    Own(u32),
}

struct Upload {
    buffer: ID3D12Resource,
    data: *mut u8,
    used: u64,
}

#[derive(Default)]
struct State {
    /// By first slot.
    buffers: BTreeMap<u32, Buffer>,
    /// Slots taken, by any buffer.
    taken: Vec<bool>,
    /// By address.
    pieces: BTreeMap<u64, Piece>,
    /// By each [`REACH`] bytes of the arena its system copy meets (pieces'
    /// system ranges may meet each other's).
    by_system: HashMap<usize, Vec<u64>>,
    /// A buffer object's piece.
    by_object: HashMap<usize, u64>,
    resting: VecDeque<(u64, Rest)>,
    upload: Option<Upload>,
    next_id: u64,
    large_made: u64,
    own_made: u64,
}
// SAFETY: D3D12 objects are free-threaded; the upload mapping is written
// only by the thread that cut its range.
unsafe impl Send for State {}

static STATE: Mutex<Option<State>> = Mutex::new(None);
/// Only publication nests locks, always STATE then PENDING. In particular
/// a host drain never waits for the piece table to become available.
static PENDING: Mutex<PendingUploads> = Mutex::new(PendingUploads::new());
/// Signalled when a submission or cancellation made room in PENDING.
static DRAINED: Condvar = Condvar::new();

fn state() -> std::sync::MutexGuard<'static, Option<State>> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// The host copy object of each slot (an own buffer's in each of its
/// slots), read at every bind without the state's lock.
static SHADOWS: RwLock<Vec<Option<Arc<Shadow>>>> = RwLock::new(Vec::new());

fn slot_of(address: u64) -> u32 {
    ((address - RANGE[0].load(Relaxed)) / LARGE) as u32
}

fn slot_address(slot: u32) -> u64 {
    RANGE[0].load(Relaxed) + u64::from(slot) * LARGE
}

impl State {
    /// The piece holding `address`.
    fn at(&self, address: u64) -> Option<(&u64, &Piece)> {
        self.pieces.range(..=address).next_back().filter(|(a, p)| address < **a + p.len.max(UNIT))
    }

    fn current(&self, address: u64, id: u64) -> Option<&Piece> {
        self.pieces.get(&address).filter(|p| p.id == id)
    }

    /// Live pieces whose system range meets `[a, b)`, by address.
    fn meeting(&self, a: usize, b: usize) -> Vec<u64> {
        let mut found = Vec::new();
        for part in a / REACH..=(b.max(a + 1) - 1) / REACH {
            let Some(there) = self.by_system.get(&part) else { continue };
            found.extend(there.iter().copied().filter(|address| self.pieces.get(address).is_some_and(|p| p.meets(a, b))));
        }
        found.sort_unstable();
        found.dedup();
        found
    }

    /// The caller releases every returned address under the same lock.
    /// Every piece indexed in a fully returned page overlaps the release.
    /// Take its list once instead of filtering it again for each piece.
    /// `release` still removes crossing pieces from neighbouring pages.
    fn take_for_release(&mut self, a: usize, b: usize) -> Vec<u64> {
        if !a.is_multiple_of(REACH) || !b.is_multiple_of(REACH) {
            return self.meeting(a, b);
        }
        let mut pages = (a / REACH..b / REACH).filter_map(|part| self.by_system.remove(&part));
        let mut found = pages.next().unwrap_or_default();
        for page in pages {
            found.extend(page);
        }
        // Match meeting's order and release a piece spanning pages only once.
        found.sort_unstable();
        found.dedup();
        found
    }

    /// What waited for submissions that have now finished is free again.
    fn settle(&mut self) {
        let finished = crate::host::submissions().1;
        while self.resting.front().is_some_and(|r| r.0 <= finished) {
            let Some((_, rest)) = self.resting.pop_front() else { break };
            add(SETTLED, 1);
            match rest {
                Rest::Units(slot, first, n, span) => {
                    if let Some(space) = self.buffers.get_mut(&slot).and_then(|b| b.space.as_mut()) {
                        space.release(first, n, crate::host::now_ms().max(1));
                    }
                    drop(span);
                }
                Rest::Own(slot) => {
                    if let Some(b) = self.buffers.remove(&slot) {
                        let mut shadows = SHADOWS.write().unwrap_or_else(|e| e.into_inner());
                        for s in slot..slot + b.slots {
                            self.taken[s as usize] = false;
                            if let Some(e) = shadows.get_mut(s as usize) {
                                *e = None;
                            }
                        }
                        // Views staged there answer no more.
                        let start = slot_address(slot);
                        crate::descriptor::stage::changed(start, start + u64::from(b.slots) * LARGE);
                        // Lists not yet run that still hold the host copy
                        // keep the buffer.
                        drop(b);
                    }
                }
            }
        }
    }

    /// The first run of `n` free slots.
    fn free_slots(&self, n: u32) -> Option<u32> {
        let mut run = 0;
        for (i, &t) in self.taken.iter().enumerate() {
            run = if t { 0 } else { run + 1 };
            if run == n {
                return Some(i as u32 + 1 - n);
            }
        }
        None
    }

    /// A buffer of `slots` slots, `size` bytes, its host copy over its
    /// slots' addresses; `large` with all its units free.
    fn new_buffer(&mut self, slots: u32, size: u64, large: bool) -> Option<u32> {
        if self.taken.is_empty() {
            self.taken = vec![false; (RANGE[1].load(Relaxed) / LARGE) as usize];
        }
        let Some(slot) = self.free_slots(slots) else {
            add(NO_SLOT, 1);
            said_once(&SAID_SLOTS, "pieces: their address range is full; buffers made from now on are served from title memory (said once; counted)");
            return None;
        };
        let host = crate::host::host()?;
        // A large buffer is a reserved one where the host can (module
        // comment): in the common state, as a committed one is.
        let chunk = chunk_size();
        let sparse = if large {
            let sparse = crate::sparse::Sparse::new(
                size,
                chunk,
                windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_STATE_COMMON,
                crate::sparse::Class::Geometry,
            );
            if sparse.is_none() {
                crate::sparse::whole(crate::sparse::Class::Geometry);
            }
            sparse
        } else {
            None
        };
        let resource = match &sparse {
            Some(s) => {
                crate::host::note_buffer("streamed geometry's pieces, reserved", s.resource(), size);
                Some(s.resource().clone())
            }
            None => host.uav_buffer(crate::hostmem::Pool::Geometry, size),
        };
        let Some(resource) = resource else {
            add(NO_BUFFER, 1);
            said_once(&SAID_BUFFER, "pieces: no buffer on the card for more pieces; buffers made from now on are served from title memory (said once; counted)");
            return None;
        };
        let start = slot_address(slot);
        crate::host::name(&resource, || {
            format!("pieces {start:#x}+{size:#x}, {}", if large { "large" } else { "a piece's own" })
        });
        let shadow = Arc::new(Shadow::pieces(resource.clone(), start, size));
        {
            let mut shadows = SHADOWS.write().unwrap_or_else(|e| e.into_inner());
            for s in slot..slot + slots {
                self.taken[s as usize] = true;
                if let Some(e) = shadows.get_mut(s as usize) {
                    *e = Some(shadow.clone());
                }
            }
            crate::descriptor::stage::changed(start, start + u64::from(slots) * LARGE);
        }
        let space = large.then(|| Space::new(chunk));
        self.buffers.insert(slot, Buffer { resource, slots, space, sparse });
        if large {
            self.large_made += 1;
            add(LARGE_MADE, 1);
        } else {
            self.own_made += 1;
            add(OWN_MADE, 1);
        }
        Some(slot)
    }

    /// Room for a piece of `len` bytes: its slot and offset, and the chunks
    /// it holds of a reserved buffer. `None` too (counted with no buffer)
    /// where the card has no memory for a chunk it needs.
    fn room(&mut self, len: u64) -> Option<(u32, u64, Option<crate::sparse::Span>)> {
        if len > OWN {
            let size = (len + TAIL).next_multiple_of(1 << 16);
            let slot = self.new_buffer(size.div_ceil(LARGE) as u32, size, false)?;
            return Some((slot, 0, None));
        }
        let n = (len / UNIT) as u32;
        let mut spaces = self.buffers.iter().filter_map(|(&slot, b)| Some((slot, b.space.as_ref()?)));
        let found = if fullest_first() {
            pick_place(spaces, n, crate::host::now_ms())
        } else {
            spaces.find_map(|(slot, s)| {
                let (&first, _) = s.free.iter().find(|&(_, &len)| len >= n)?;
                Some((slot, first))
            })
        };
        let (slot, first) = match found {
            Some(found) => found,
            None => (self.new_buffer(1, LARGE, true)?, 0),
        };
        let offset = u64::from(first) * UNIT;
        let b = self.buffers.get_mut(&slot)?;
        let space = b.space.as_mut()?;
        space.take(first, n);
        let span = match &b.sparse {
            Some(sparse) => match sparse.span(offset, len) {
                Some(span) => Some(span),
                None => {
                    space.release(first, n, 0);
                    add(NO_BUFFER, 1);
                    return None;
                }
            },
            None => None,
        };
        Some((slot, offset, span))
    }

    /// The piece at `address` is released: its space rests until the
    /// submissions started now have finished, and the staged views' entries
    /// of the views the title made of it end
    /// (`crate::descriptor::stage::left`).
    fn release(&mut self, address: u64) {
        let Some(p) = self.pieces.remove(&address) else { return };
        crate::descriptor::stage::left(address, address + p.len.max(1));
        for part in p.system / REACH..=(p.system + p.used.max(1) - 1) / REACH {
            if let Some(there) = self.by_system.get_mut(&part) {
                there.retain(|&a| a != address);
                if there.is_empty() {
                    self.by_system.remove(&part);
                }
            }
        }
        if self.by_object.get(&p.object) == Some(&address) {
            self.by_object.remove(&p.object);
        }
        let started = crate::host::submissions().0;
        let own = self.buffers.get(&p.slot).is_some_and(|b| b.space.is_none());
        let rest = if own { Rest::Own(p.slot) } else { Rest::Units(p.slot, (p.offset / UNIT) as u32, (p.len / UNIT) as u32, p.span) };
        self.resting.push_back((started, rest));
    }

    /// `len` bytes of upload memory, cut from the current upload buffer, or
    /// what must be made first. `made`, memory made for an earlier `Want`
    /// of the same `len`: a buffer of its own is taken; an upload buffer
    /// replaces the current one only if that still lacks room. What is not
    /// used any more (the made buffer, or the one it replaced) is handed
    /// back, to be let go after the lock.
    fn cut(&mut self, len: u64, made: Option<Made>) -> Result<(Cut, Option<Made>), Want> {
        if len > OWN_UPLOAD {
            return match made {
                Some(Made::Own(buffer, data)) => Ok(((buffer, 0, data), None)),
                _ => Err(Want::Own(len)),
            };
        }
        let len16 = len.next_multiple_of(16);
        let spare = if self.upload.as_ref().is_none_or(|a| a.used + len16 > UPLOAD) {
            match made {
                Some(Made::Upload(a)) => self.upload.replace(a).map(Made::Upload),
                _ => return Err(Want::Upload),
            }
        } else {
            made
        };
        let a = self.upload.as_mut().ok_or(Want::Upload)?;
        let at = a.used;
        a.used += len16;
        // SAFETY: inside the upload buffer's mapping (`UPLOAD` bytes).
        Ok(((a.buffer.clone(), at, unsafe { a.data.add(at as usize) }), spare))
    }
}

/// Upload memory a cut lacks ([`State::cut`]): a buffer of its own of that
/// many bytes, or a new upload buffer.
enum Want {
    Own(u64),
    Upload,
}

/// Upload memory made for a [`Want`], with no lock held ([`make_upload`]).
enum Made {
    Own(ID3D12Resource, *mut u8),
    Upload(Upload),
}

/// A cut of upload memory: the buffer, the offset in it, where the CPU
/// writes the bytes.
type Cut = (ID3D12Resource, u64, *mut u8);

/// The upload memory `want` asks for. Called with no lock held: a creation
/// is a driver call.
fn make_upload(want: Want) -> Option<Made> {
    let host = crate::host::host()?;
    Some(match want {
        Want::Own(len) => {
            let (buffer, data) = host.upload_buffer(crate::hostmem::Pool::Upload, len)?;
            Made::Own(buffer, data)
        }
        Want::Upload => {
            let (buffer, data) = host.upload_buffer(crate::hostmem::Pool::Upload, UPLOAD)?;
            crate::host::name(&buffer, || "the pieces' upload memory".into());
            Made::Upload(Upload { buffer, data, used: 0 })
        }
    })
}

/// `len` bytes of upload memory: the buffer, the offset in it, where the
/// CPU writes them. `STATE` protects the table only: memory to be made (a
/// new upload buffer, or a buffer of its own over [`OWN_UPLOAD`]) is made
/// with the lock let go ([`make_upload`]), so that a submission's [`take_into`]
/// is not held up by a creation; then the lock is taken again and the cut
/// made with the new memory, which replaces the current buffer only if that
/// still lacks room (another cut may have made one meanwhile; the spare is
/// let go after the lock).
fn upload(len: u64) -> Option<Cut> {
    let want = {
        let mut g = state();
        match g.get_or_insert_with(State::default).cut(len, None) {
            Ok((cut, _)) => return Some(cut),
            Err(want) => want,
        }
    };
    let made = make_upload(want)?;
    let mut g = state();
    let (cut, spare) = g.get_or_insert_with(State::default).cut(len, Some(made)).ok()?;
    drop(g);
    drop(spare);
    Some(cut)
}

/// Remove a possibly interior range, retaining both free remainders.
fn take_range(free: &mut BTreeMap<u32, u32>, at: u32, n: u32) {
    // First-fit takes the head of a run. Only an interior placement
    // needs a predecessor search and leaves a prefix behind.
    let end = if let Some(len) = free.remove(&at) {
        at + len
    } else {
        let (&start, len) = free.range_mut(..at).next_back().expect("placement in a free run");
        let end = start + *len;
        *len = at - start;
        end
    };
    debug_assert!(at + n <= end);
    if at + n < end {
        free.insert(at + n, end - (at + n));
    }
}

fn first_fit_in_chunk(free: &BTreeMap<u32, u32>, (start, end): (u32, u32), n: u32) -> Option<u32> {
    if end.saturating_sub(start) < n {
        return None;
    }
    if let Some((&a, &len)) = free.range(..start).next_back()
        && a + len >= start + n
    {
        return Some(start);
    }
    free.range(start..=end - n).find_map(|(&a, &len)| (len >= n).then_some(a))
}

/// Search across all slots before falling back to the next tier. Keep the
/// lowest slot and address on ties. Only take the winning range in room().
fn pick_place<'a>(
    spaces: impl Iterator<Item = (u32, &'a Space)> + Clone,
    n: u32,
    now_ms: u64,
) -> Option<(u32, u32)> {
    // 1. Pack the fullest occupied chunk with a contiguous fit.
    let mut best: Option<(u32, u32, u32)> = None;
    for (slot, s) in spaces.clone() {
        if n > s.chunk_units {
            continue;
        }
        for (c, &used) in s.chunk_used.iter().enumerate() {
            if used == 0 || best.is_some_and(|(score, ..)| used <= score) || s.chunk_cap(c) - used < n {
                continue;
            }
            if let Some(first) = first_fit_in_chunk(&s.free, s.chunk_range(c), n) {
                best = Some((used, slot, first));
            }
        }
    }
    if let Some((_, slot, first)) = best {
        return Some((slot, first));
    }

    // 2. Straddle two occupied chunks, maximizing the less occupied side.
    // A free run spanning more than one boundary has an empty middle
    // chunk. With no intra-chunk fit, a qualifying run must straddle.
    for (slot, s) in spaces.clone() {
        if n > s.chunk_units {
            continue;
        }
        for (&first, &len) in &s.free {
            if len < n {
                continue;
            }
            let c = (first / s.chunk_units) as usize;
            if (first + len - 1) / s.chunk_units != c as u32 + 1 {
                continue;
            }
            let score = s.chunk_used[c].min(s.chunk_used[c + 1]);
            if score > 0 && best.is_none_or(|(prev, ..)| score > prev) {
                best = Some((score, slot, first));
            }
        }
    }
    if let Some((_, slot, first)) = best {
        return Some((slot, first));
    }

    // 3. A wholly free chunk is one contiguous fit. Prefer the most
    // recently emptied chunk while it is likely to still be mapped.
    let mut empty: Option<(u64, u32, u32)> = None;
    for (slot, s) in spaces.clone() {
        if n > s.chunk_units {
            continue;
        }
        for (c, &used) in s.chunk_used.iter().enumerate() {
            if used != 0 || s.chunk_cap(c) < n {
                continue;
            }
            let at = s.chunk_emptied_ms[c];
            let score = if now_ms.saturating_sub(at) <= RECENT_EMPTY_MS { at } else { 0 };
            if empty.is_none_or(|(prev, ..)| score > prev) {
                empty = Some((score, slot, s.chunk_range(c).0));
            }
        }
    }
    if let Some((_, slot, first)) = empty {
        return Some((slot, first));
    }

    // 4. For a large or fragmented request minimize new chunks, then total
    // chunks touched. Check the run start and the first aligned alternative.
    let mut multi: Option<((usize, usize), u32, u32)> = None;
    for (slot, s) in spaces {
        for (&start, &len) in &s.free {
            if len < n {
                continue;
            }
            let aligned = start.next_multiple_of(s.chunk_units);
            let extra = (aligned > start && aligned + n <= start + len).then_some(aligned);
            for first in std::iter::once(start).chain(extra) {
                let a = (first / s.chunk_units) as usize;
                let b = ((first + n - 1) / s.chunk_units) as usize;
                let new = s.chunk_used[a..=b].iter().filter(|&&used| used == 0).count();
                let score = (new, b - a + 1);
                if multi.is_none_or(|(prev, ..)| score < prev) {
                    multi = Some((score, slot, first));
                }
            }
        }
    }
    multi.map(|(_, slot, first)| (slot, first))
}

/// Units `[first, first + n)` free again, joined with their neighbours.
fn give(free: &mut BTreeMap<u32, u32>, first: u32, mut n: u32) {
    // Remove the right neighbour once, then extend the left one in place.
    if let Some(right) = free.remove(&(first + n)) {
        n += right;
    }
    if let Some((&left, width)) = free.range_mut(..first).next_back()
        && left + *width == first
    {
        *width += n;
    } else {
        free.insert(first, n);
    }
}

static SAID_SLOTS: std::sync::Once = std::sync::Once::new();
static SAID_BUFFER: std::sync::Once = std::sync::Once::new();
static SAID_UPLOAD: std::sync::Once = std::sync::Once::new();

fn said_once(once: &'static std::sync::Once, text: &'static str) {
    once.call_once(|| tracing::warn!("{text}"));
}

/// The title creates buffer object `object` (its vtable `vtable`, bind
/// `bind`) over `len` bytes of memory at `system` (`gbuf_create_resource`,
/// replaced by the front end). Memory in the arena gets a piece: its
/// address, which the object's +0x38 holds from now on, its bytes as they
/// are now on their way up. None for memory outside the arena, and
/// (counted) when the card or the range has no room: the buffer is then
/// served from title memory as any other.
pub fn make(object: usize, vtable: usize, system: usize, len: usize, bind: u16) -> Option<u64> {
    if RANGE[1].load(Relaxed) == 0 {
        return None;
    }
    if !crate::pager::in_arena(system, len.max(1)) {
        // The object was made before, over memory in the arena, and not
        // ended since: that piece is not its any more.
        if let Some(s) = state().as_mut()
            && let Some(old) = s.by_object.get(&object).copied()
        {
            s.release(old);
            add(REMADE, 1);
        }
        return None;
    }
    let _zone = larp_tracy::zone!("pieces: made");
    #[cfg(feature = "diagnostics")]
    let began = std::time::Instant::now();
    let kind = kind_of(vtable);
    let plen = (len as u64).max(1).next_multiple_of(UNIT);
    let (address, id) = {
        let mut g = state();
        let s = g.get_or_insert_with(State::default);
        s.settle();
        // The same object made again with no end between: its piece is
        // not the title's any more.
        if let Some(&old) = s.by_object.get(&object) {
            s.release(old);
            add(REMADE, 1);
        }
        #[cfg(feature = "diagnostics")]
        {
            let meeting = s.meeting(system, system + len.max(1));
            if !meeting.is_empty() {
                add(OVER_LIVE, 1);
                let twice: usize = meeting
                    .iter()
                    .filter_map(|a| s.pieces.get(a))
                    .map(|p| (system + len).min(p.system + p.used).saturating_sub(system.max(p.system)))
                    .max()
                    .unwrap_or(0);
                add(OVER_BYTES, twice as u64);
                for old in &meeting {
                    if let Some(p) = s.pieces.get(old) {
                        made_over(*old, p, s.next_id, object, vtable, system, len, bind);
                    }
                }
            }
        }
        let Some((slot, offset, span)) = s.room(plen) else {
            add(REFUSED, 1);
            return None;
        };
        let address = slot_address(slot) + offset;
        s.next_id += 1;
        let id = s.next_id;
        s.pieces.insert(
            address,
            Piece {
                id,
                slot,
                offset,
                len: plen,
                system,
                used: len,
                object,
                bind,
                kind,
                written: false,
                span: span.map(Arc::new),
                #[cfg(feature = "diagnostics")]
                bound: false,
            },
        );
        for part in system / REACH..=(system + len.max(1) - 1) / REACH {
            s.by_system.entry(part).or_default().push(address);
        }
        s.by_object.insert(object, address);
        (address, id)
    };
    add(MADE + kind as usize, 1);
    #[cfg(feature = "diagnostics")]
    made_bind(bind, kind, vtable);
    go_up(address, id, system, len, 0);
    add(MADE_BYTES, len as u64);
    #[cfg(feature = "diagnostics")]
    add(MADE_US, began.elapsed().as_micros() as u64);
    Some(address)
}

/// The piece made at `address` was not used after all (the title's
/// creation failed after it): released at once.
pub fn unmade(address: u64) {
    let mut g = state();
    if let Some(s) = g.as_mut() {
        s.release(address);
    }
}

/// The title ends buffer object `object`, whose memory is at `system`
/// (`gbuf_release`, before it runs): its piece is released. An object in
/// the arena with no piece is counted (one refused a piece, or one over a
/// piece's address: the compute graph's).
pub fn ended(object: usize, system: usize) {
    if RANGE[1].load(Relaxed) == 0 {
        return;
    }
    let mut g = state();
    let Some(s) = g.as_mut() else { return };
    match s.by_object.get(&object).copied() {
        Some(address) => {
            s.release(address);
            add(ENDED, 1);
        }
        None if crate::pager::in_arena(system, 1) => add(ENDED_NO_PIECE, 1),
        None => {}
    }
}

/// `len` bytes of the system copy at `system` go up to `at` bytes into the
/// piece `id` at `address`. Only publish if the same piece is still live
/// after preparing the upload.
fn go_up(address: u64, id: u64, system: usize, len: usize, at: u64) {
    if len == 0 {
        return;
    }
    let mut reservation = reserve(&PENDING, &DRAINED, len as u64, || add(WAITS, 1));
    let upload = upload(len as u64);
    let Some((buffer, offset, data)) = upload else {
        add(NO_UPLOAD, 1);
        said_once(&SAID_UPLOAD, "pieces: no upload memory; a piece's bytes did not go up (said once; counted)");
        return;
    };
    // SAFETY: the upload memory cut for these `len` bytes.
    let into = unsafe { std::slice::from_raw_parts_mut(data, len) };
    if !crate::host::read_title(system as *const u8, into) {
        add(UNREADABLE, 1);
    }
    let g = state();
    let Some(s) = g.as_ref() else { return };
    let Some(piece) = s.current(address, id) else { return };
    let Some(destination) = s.buffers.get(&piece.slot) else { return };
    let copy = crate::host::CopyUp {
        class: crate::host::CopyClass::Pieces,
        to: destination.resource.clone(),
        from: buffer,
        offset,
        at: piece.offset + at,
        len: len as u64,
    };
    // Do not let release or reuse intervene between validation and publication.
    reservation.publish(copy, piece.span.clone());
    drop(g);
}

/// Only queued bytes leave with a drain. Other producers may still be
/// preparing uploads outside both locks (#3009).
struct PendingUploads<R = ID3D12Resource, S = crate::sparse::Span> {
    copies: Vec<crate::host::CopyUp<R>>,
    // A resource reference alone cannot prevent an unsent mapping from
    // disappearing when a piece is released before the first drain.
    holds: Vec<Arc<S>>,
    preparing: u64,
    queued: u64,
}

impl<R, S> PendingUploads<R, S> {
    const fn new() -> Self {
        Self { copies: Vec::new(), holds: Vec::new(), preparing: 0, queued: 0 }
    }

    fn outstanding(&self) -> u64 {
        self.preparing.saturating_add(self.queued)
    }

    fn busy(&self, len: u64) -> bool {
        let pending = self.outstanding();
        pending != 0 && pending.saturating_add(len) > MOST
    }
}

/// Declared before the final table guard in go_up. A stale piece, failed
/// upload or unwind cancels the charge after releasing both locks.
struct PreparingGuard<'a, R, S> {
    pending: &'a Mutex<PendingUploads<R, S>>,
    drained: &'a Condvar,
    len: u64,
}

impl<R, S> PreparingGuard<'_, R, S> {
    fn publish(&mut self, copy: crate::host::CopyUp<R>, hold: Option<Arc<S>>) {
        debug_assert_eq!(self.len, copy.len);
        let mut p = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        // Reserve both before appending either, so unwind cannot leave an
        // uncharged copy or a copy without its sparse mapping.
        p.copies.reserve(1);
        if let Some(span) = hold {
            p.holds.reserve(1);
            p.holds.push(span);
        }
        p.copies.push(copy);
        p.preparing -= self.len;
        p.queued += self.len;
        self.len = 0;
    }
}

impl<R, S> Drop for PreparingGuard<'_, R, S> {
    fn drop(&mut self) {
        if self.len != 0 {
            self.pending.lock().unwrap_or_else(|e| e.into_inner()).preparing -= self.len;
            self.drained.notify_all();
        }
    }
}

fn reserve<'a, R, S>(
    pending: &'a Mutex<PendingUploads<R, S>>,
    drained: &'a Condvar,
    len: u64,
    on_wait: impl FnOnce(),
) -> PreparingGuard<'a, R, S> {
    let mut p = pending.lock().unwrap_or_else(|e| e.into_inner());
    if p.busy(len) {
        on_wait();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(1);
        while p.busy(len) {
            let left = until.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                add(WAIT_TIMEOUTS, 1);
                break;
            }
            p = drained.wait_timeout(p, left).unwrap_or_else(|e| e.into_inner()).0;
        }
    }
    p.preparing += len;
    PreparingGuard { pending, drained, len }
}

fn try_settle(table: &Mutex<Option<State>>) {
    let mut g = match table.try_lock() {
        Ok(g) => g,
        Err(std::sync::TryLockError::WouldBlock) => return,
        Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
    };
    if let Some(s) = g.as_mut() {
        s.settle();
    }
}

/// Take every copy published before the swap, even if maintenance had
/// to skip a busy piece table. The caller returns empty scratch vectors.
pub(crate) fn take_into(copies: &mut Vec<crate::host::CopyUp>, holds: &mut Vec<Arc<crate::sparse::Span>>) {
    drain_into(&STATE, &PENDING, &DRAINED, copies, holds);
}

fn drain_into<R, S>(
    table: &Mutex<Option<State>>,
    pending: &Mutex<PendingUploads<R, S>>,
    drained: &Condvar,
    copies: &mut Vec<crate::host::CopyUp<R>>,
    holds: &mut Vec<Arc<S>>,
) {
    debug_assert!(copies.is_empty() && holds.is_empty());
    try_settle(table);
    let bytes = {
        let mut p = pending.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::swap(copies, &mut p.copies);
        std::mem::swap(holds, &mut p.holds);
        std::mem::take(&mut p.queued)
    };
    if bytes != 0 {
        drained.notify_all();
    }
}

#[cfg(test)]
mod upload_tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    type Queue = PendingUploads<u64, ()>;

    fn copy(from: u64, len: u64) -> crate::host::CopyUp<u64> {
        crate::host::CopyUp { class: crate::host::CopyClass::Pieces, to: 42, from, offset: 0, at: 0, len }
    }

    #[test]
    fn submission_only_releases_queued_bytes_while_producer_prepares() {
        let pending = Mutex::new(Queue::new());
        let drained = Condvar::new();
        let slow = reserve(&pending, &drained, 192 << 20, || unreachable!());
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let mut fast = reserve(&pending, &drained, 64 << 20, || unreachable!());
                fast.publish(copy(1, 64 << 20), None);
                {
                    let p = pending.lock().unwrap();
                    assert_eq!(p.outstanding(), MOST);
                    assert!(p.busy(1));
                }
                let mut copies = Vec::new();
                for bytes in [64 << 20, 0] {
                    drain_into(&Mutex::new(None), &pending, &drained, &mut copies, &mut Vec::new());
                    assert_eq!(copies.drain(..).map(|c| c.len).sum::<u64>(), bytes);
                }
                let p = pending.lock().unwrap();
                assert_eq!(p.outstanding(), 192 << 20);
                assert!(!p.busy(64 << 20));
                assert!(p.busy((64 << 20) + 1));
                assert!(p.busy(u64::MAX));
            });
        });
        drop(slow);
        assert_eq!(pending.lock().unwrap().outstanding(), 0);
    }

    #[test]
    fn cancellation_wakes_blocked_producer_on_oom_stale_piece_and_unwind() {
        for reason in ["oom", "stale", "panic"] {
            let pending = Mutex::new(Queue::new());
            let drained = Condvar::new();
            let (waiting, ready) = mpsc::channel();
            let (done, woke) = mpsc::channel();
            std::thread::scope(|scope| {
                let guard = reserve(&pending, &drained, MOST, || unreachable!());
                scope.spawn(|| {
                    let _next = reserve(&pending, &drained, 1, || waiting.send(()).unwrap());
                    done.send(()).unwrap();
                });
                ready.recv_timeout(Duration::from_secs(2)).unwrap();
                let result = std::panic::catch_unwind(move || {
                    let _guard = guard;
                    if reason == "oom" {
                        return;
                    }
                    let table = Mutex::new(State::default());
                    let mut s = table.lock().unwrap();
                    tests::insert(&mut s, UNIT, 0, 1);
                    s.release(UNIT);
                    tests::insert(&mut s, UNIT, 0, 1);
                    s.pieces.get_mut(&UNIT).unwrap().id = UNIT + 1;
                    assert!(s.current(UNIT, UNIT).is_none());
                    assert!(s.current(UNIT, UNIT + 1).is_some());
                    if reason == "panic" {
                        panic!("cancel during preparation");
                    }
                });
                assert_eq!(result.is_err(), reason == "panic");
                woke.recv_timeout(Duration::from_millis(750)).unwrap();
            });
            let p = pending.lock().unwrap();
            assert_eq!((p.preparing, p.queued), (0, 0));
            assert!(p.copies.is_empty() && p.holds.is_empty());
        }
    }

    #[test]
    fn lone_oversize_and_soft_timeout_keep_later_batch_charged() {
        let pending = Mutex::new(Queue::new());
        let drained = Condvar::new();
        let slow = reserve(&pending, &drained, MOST + 1, || unreachable!());
        let mut copies = Vec::new();
        drain_into(&Mutex::new(None), &pending, &drained, &mut copies, &mut Vec::new());
        assert!(copies.is_empty());
        let start = Instant::now();
        let mut later = reserve(&pending, &drained, 1, || {});
        assert!(start.elapsed() >= Duration::from_secs(1));
        later.publish(copy(1, 1), None);
        drop(slow);
        assert_eq!(pending.lock().unwrap().outstanding(), 1);
        assert!(pending.lock().unwrap().busy(MOST));
        drain_into(&Mutex::new(None), &pending, &drained, &mut copies, &mut Vec::new());
        assert_eq!(copies[0].len, 1);
        assert_eq!(pending.lock().unwrap().outstanding(), 0);
    }

    #[test]
    fn paused_table_owner_cannot_block_ready_drain_and_late_publication() {
        let mut s = State::default();
        s.resting.push_back((0, Rest::Units(0, 0, 1, None)));
        s.resting.push_back((u64::MAX, Rest::Units(0, 1, 1, None)));
        let table = Mutex::new(Some(s));
        let pending = Mutex::new(Queue::new());
        let drained = Condvar::new();
        reserve(&pending, &drained, 7, || unreachable!()).publish(copy(1, 7), None);
        let (sent, received) = mpsc::channel();
        std::thread::scope(|scope| {
            let mut late = reserve(&pending, &drained, 9, || unreachable!());
            let g = table.lock().unwrap();
            scope.spawn(|| {
                let mut copies = Vec::with_capacity(16);
                drain_into(&table, &pending, &drained, &mut copies, &mut Vec::new());
                sent.send(copies).unwrap();
            });
            // A blocking maintenance lock would time out here. Unwinding
            // releases the table before the scope joins its worker.
            let first = received.recv_timeout(Duration::from_secs(2)).unwrap();
            assert_eq!(first.len(), 1);
            assert_eq!((first[0].from, first[0].len), (1, 7));
            assert_eq!(g.as_ref().unwrap().resting.len(), 2);
            assert_eq!(pending.lock().unwrap().outstanding(), 9);
            late.publish(copy(2, 9), None);
            drop(g);
        });
        let mut copies = Vec::new();
        drain_into(&table, &pending, &drained, &mut copies, &mut Vec::new());
        assert_eq!(copies.len(), 1);
        assert_eq!((copies[0].from, copies[0].len), (2, 9));
        assert!(copies.capacity() >= 16);
        assert_eq!(pending.lock().unwrap().outstanding(), 0);
        let g = table.lock().unwrap();
        let resting = &g.as_ref().unwrap().resting;
        assert_eq!(resting.len(), 1);
        assert_eq!(resting[0].0, u64::MAX);
    }

    #[test]
    fn empty_drain_reclaims_finished_releases_without_another_make() {
        let mut s = State::default();
        for first in 0..2048 {
            s.resting.push_back((0, Rest::Units(0, first, 1, None)));
        }
        let table = Mutex::new(Some(s));
        let pending = Mutex::new(Queue::new());
        let mut copies = Vec::new();
        drain_into(&table, &pending, &Condvar::new(), &mut copies, &mut Vec::new());
        assert!(copies.is_empty());
        assert!(table.lock().unwrap().as_ref().unwrap().resting.is_empty());
    }

    #[test]
    fn released_sparse_mapping_survives_reuse_and_fifo_drain_until_retirement() {
        let pending = Mutex::new(Queue::new());
        let drained = Condvar::new();
        let old = Arc::new(());
        let mapping = Arc::downgrade(&old);
        let new = Arc::new(());
        std::thread::scope(|scope| {
            scope.spawn(|| {
                reserve(&pending, &drained, 8, || unreachable!()).publish(copy(1, 8), Some(old.clone()));
            });
        });
        drop(old); // Last logical piece released and settled before the first drain.
        assert_eq!(mapping.strong_count(), 1);
        reserve(&pending, &drained, 4, || unreachable!()).publish(copy(2, 4), Some(new.clone()));
        assert_eq!(pending.lock().unwrap().queued, 12);
        let (mut copies, mut holds) = (Vec::new(), Vec::new());
        drain_into(&Mutex::new(None), &pending, &drained, &mut copies, &mut holds);
        assert_eq!(copies.iter().map(|c| (c.to, c.from, c.len)).collect::<Vec<_>>(), [(42, 1, 8), (42, 2, 4)]);
        assert_eq!(pending.lock().unwrap().outstanding(), 0);
        assert_eq!(holds.len(), 2);
        assert!(Arc::ptr_eq(&holds[1], &new));
        drop(copies);
        assert_eq!(mapping.strong_count(), 1);
        drop(holds); // Completion releases the retired batch.
        assert!(mapping.upgrade().is_none());
        assert_eq!(Arc::strong_count(&new), 1);
    }
}

/// The title finished writing a vertex copy whose vertex buffer uses `len`
/// bytes at `system` (`crate::streamed::filled`): those bytes of its pieces
/// go up again.
pub(crate) fn filled(system: usize, len: usize) {
    if RANGE[1].load(Relaxed) == 0 || len == 0 {
        return;
    }
    let found: Vec<(u64, u64, usize, usize, u64)> = {
        let mut g = state();
        let Some(s) = g.as_mut() else { return };
        let (a, b) = (system, system + len);
        let meeting = s.meeting(a, b);
        meeting
            .into_iter()
            .filter_map(|address| {
                let p = s.pieces.get_mut(&address)?;
                #[cfg(feature = "diagnostics")]
                if p.bound {
                    add(FILLED_BOUND, 1);
                    p.bound = false;
                }
                let from = a.max(p.system);
                let to = b.min(p.system + p.used);
                (to > from).then(|| (address, p.id, from, to - from, (from - p.system) as u64))
            })
            .collect()
    };
    if found.is_empty() {
        add(FILLS_NO_PIECE, 1);
    }
    for (address, id, from, n, at) in found {
        go_up(address, id, from, n, at);
        add(FILLS, 1);
        add(FILL_BYTES, n as u64);
    }
}

/// The streaming allocator takes the memory `[system, system + len)` back
/// (`crate::pager`): the pieces whose system copies meet it are released.
pub(crate) fn released(system: usize, len: usize) {
    if RANGE[1].load(Relaxed) == 0 {
        return;
    }
    let mut g = state();
    let Some(s) = g.as_mut() else { return };
    for address in s.take_for_release(system, system + len.max(1)) {
        s.release(address);
        add(RELEASED, 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunk_size_for_selects_2mib_on_tight_and_honors_valid_overrides() {
        for (tight, default) in [(true, 2 << 20), (false, 4 << 20)] {
            assert_eq!(chunk_size_for(tight, None), default);
            for (raw, mib) in [("1", 1), ("2", 2), ("4", 4), (" 2 ", 2)] {
                let chunk = chunk_size_for(tight, parse_chunk_override(raw));
                assert_eq!(chunk, mib << 20);
                assert!(chunk.is_multiple_of(64 << 10) && LARGE.is_multiple_of(chunk));
                let space = Space::new(chunk);
                let last = space.chunk_used.len() - 1;
                assert_eq!(space.chunk_cap(last), ((chunk - TAIL) / UNIT) as u32);
                assert_eq!(space.chunk_range(last).1, UNITS);
            }
            for invalid in ["", "0", "3", "8", "16", "-1", "2MB"] {
                assert_eq!(parse_chunk_override(invalid), None);
                assert_eq!(chunk_size_for(tight, parse_chunk_override(invalid)), default);
            }
        }
    }

    fn pick(s: &Space, n: u32, now_ms: u64) -> Option<u32> {
        pick_place(std::iter::once((0, s)), n, now_ms).map(|(_, first)| first)
    }

    #[test]
    fn fullest_chunk_first_packs_occupied_before_unmapped_and_drains_sparse_chunks() {
        let mut s = Space::new(CHUNK_TIGHT);
        let u = s.chunk_units;
        let piece = u / 10;
        s.take(0, piece);
        s.take(2 * u, u - 2 * piece);
        for expected in [3 * u - 2 * piece, 3 * u - piece] {
            let first = pick(&s, piece, 100).unwrap();
            assert_eq!(first, expected);
            s.take(first, piece);
        }
        assert_eq!(pick(&s, piece, 100), Some(piece));
        assert_eq!(&s.chunk_used[..3], &[piece, 0, u]);

        // The last old piece can settle without a new piece pinning chunk 0.
        s.release(0, piece, 100);
        assert_eq!(s.chunk_used[0], 0);
        s.release(3 * u - piece, piece, 200);
        assert_eq!(pick(&s, piece, 1000), Some(3 * u - piece));
    }

    #[test]
    fn fullest_fit_across_slots_can_start_inside_a_run_but_never_crosses_a_boundary() {
        let mut low = Space::new(CHUNK_TIGHT);
        let mut high = Space::new(CHUNK_TIGHT);
        let u = low.chunk_units;
        low.take(0, 1);
        high.take(u + 32, u - 32);
        assert_eq!(pick_place([(1, &low), (5, &high)].into_iter(), 32, 100), Some((5, u)));
        assert_eq!(pick(&high, 33, 100), Some(0));
        // Two separate holes are not one contiguous fit.
        high.release(u + 64, 16, 100);
        assert_eq!(pick(&high, 40, 100), Some(0));
    }

    #[test]
    fn straddle_only_when_no_intra_chunk_fit_and_prefer_the_fuller_pair() {
        let mut s = Space::new(CHUNK_TIGHT);
        let u = s.chunk_units;
        s.take(0, u - 4);
        s.take(u + 4, u - 4);
        s.take(2 * u, u - 4);
        s.take(3 * u + 4, u - 4);
        s.release(8, 6, 10);
        assert_eq!(pick(&s, 8, 100), Some(3 * u - 4));
        s.release(32, 8, 10);
        assert_eq!(pick(&s, 8, 100), Some(32));
        assert_eq!(pick(&s, 9, 100), Some(4 * u));
    }

    #[test]
    fn empty_chunk_prefers_recently_emptied_within_idle_window() {
        let mut s = Space::new(CHUNK_TIGHT);
        let u = s.chunk_units;
        for (c, at) in [(1, 900), (2, 1000)] {
            s.take(c * u, 1);
            s.release(c * u, 1, at);
        }
        assert_eq!(pick(&s, u, 1100), Some(2 * u));
        assert_eq!(pick(&s, u, 1450), Some(2 * u));
        assert_eq!(pick(&s, u, 1451), Some(0));
        s.take(2 * u, 1);
        assert_eq!(s.chunk_emptied_ms[2], 0);
    }

    #[test]
    fn multi_chunk_piece_aligns_to_chunk_boundary_to_avoid_extra_chunk() {
        let mut s = Space::new(CHUNK_TIGHT);
        let u = s.chunk_units;
        let start = 3 * u / 4;
        let n = 5 * u / 4;
        s.take(0, start);
        s.take(start + 3 * u, UNITS - (start + 3 * u));
        // 1.5 + 2.5 MiB ends exactly at 4 MiB and needs just one new chunk.
        assert_eq!(pick(&s, n, 100), Some(start));
        // One unit later would touch three chunks with the same two new maps.
        s.take(start, 1);
        assert_eq!(pick(&s, n, 100), Some(u));
    }

    #[test]
    fn run_edges_and_bridges_preserve_free_units() {
        let mut free = BTreeMap::from([(2, 8), (14, 4)]);
        take_range(&mut free, 2, 3);
        assert_eq!(free, BTreeMap::from([(5, 5), (14, 4)]));
        take_range(&mut free, 14, 4);
        take_range(&mut free, 8, 2);
        assert_eq!(free, BTreeMap::from([(5, 3)]));
        give(&mut free, 2, 3);
        give(&mut free, 14, 4);
        give(&mut free, 8, 6);
        assert_eq!(free, BTreeMap::from([(2, 16)]));
    }

    #[test]
    fn take_range_splits_middle_of_free_run_and_rollback_restores_chunk_used() {
        let mut s = Space::new(CHUNK_TIGHT);
        s.take(32768, UNITS - 32768);
        s.take(8192, 4096);
        assert_eq!(s.free, BTreeMap::from([(0, 8192), (12288, 20480)]));
        assert_eq!(s.chunk_used[1], 4096);
        s.release(8192, 4096, 0);
        assert_eq!(s.free, BTreeMap::from([(0, 32768)]));
        assert_eq!(s.chunk_used[1], 0);
        assert_eq!(s.chunk_emptied_ms[1], 0);

        s.take(8191, 8194);
        assert_eq!(&s.chunk_used[..3], &[1, 8192, 1]);
        s.release(8191, 8194, 0);
        assert_eq!(&s.chunk_used[..3], &[0; 3]);
        assert_eq!(&s.chunk_emptied_ms[..3], &[0; 3]);
        assert_eq!(s.free, BTreeMap::from([(0, 32768)]));
    }

    pub(super) fn insert(s: &mut State, address: u64, system: usize, used: usize) {
        s.pieces.insert(
            address,
            Piece {
                id: address,
                slot: 0,
                offset: address,
                len: (used as u64).max(1).next_multiple_of(UNIT),
                system,
                used,
                object: address as usize,
                bind: 0,
                kind: Kind::Placed,
                written: false,
                span: None,
                #[cfg(feature = "diagnostics")]
                bound: false,
            },
        );
        s.by_object.insert(address as usize, address);
        for part in system / REACH..=(system + used.max(1) - 1) / REACH {
            s.by_system.entry(part).or_default().push(address);
        }
    }

    #[test]
    fn whole_pages_are_taken_once_in_address_order() {
        let mut s = State::default();
        insert(&mut s, 3 * UNIT, REACH - 1, 2);
        insert(&mut s, UNIT, 2 * REACH - 1, 2);
        insert(&mut s, 2 * UNIT, 2 * REACH, 0);
        insert(&mut s, 4 * UNIT, 3 * REACH, 1);
        let expected = s.meeting(REACH, 3 * REACH);
        assert_eq!(expected, [UNIT, 2 * UNIT, 3 * UNIT]);
        let taken = s.take_for_release(REACH, 3 * REACH);
        assert_eq!(taken, expected);
        assert!(!s.by_system.contains_key(&1));
        assert!(!s.by_system.contains_key(&2));
        assert_eq!(s.by_system[&0], [3 * UNIT]);
        for address in taken {
            s.release(address);
        }
        assert!(!s.by_system.contains_key(&0));
        assert_eq!(s.by_system[&3], [4 * UNIT]);
        assert_eq!(s.by_object.len(), 1);
        let units: Vec<_> = s
            .resting
            .iter()
            .map(|(_, rest)| match rest {
                Rest::Units(_, first, _, _) => *first,
                Rest::Own(_) => panic!("expected a piece of the shared buffer"),
            })
            .collect();
        assert_eq!(units, [1, 2, 3]);
    }

    #[test]
    fn partial_page_release_preserves_unrelated_pieces() {
        let mut s = State::default();
        insert(&mut s, UNIT, 0, 4096);
        insert(&mut s, 32 * UNIT, 4096, 4096);
        insert(&mut s, 64 * UNIT, 8192, 4096);
        assert_eq!(s.take_for_release(0, 4096), [UNIT]);
        assert_eq!(s.take_for_release(8192, REACH), [64 * UNIT]);
        assert_eq!(s.take_for_release(4096, 8192), [32 * UNIT]);
        assert_eq!(s.by_system[&0], [UNIT, 32 * UNIT, 64 * UNIT]);
    }

    #[test]
    fn dense_and_empty_pages_select_the_same_pieces_as_meeting() {
        let mut s = State::default();
        for i in (0..2048).rev() {
            insert(&mut s, (i as u64 + 1) * UNIT, REACH + 32 * i, 32);
        }
        let expected = s.meeting(0, 3 * REACH);
        assert_eq!(expected.len(), 2048);
        assert_eq!(s.take_for_release(0, 3 * REACH), expected);
        assert!(s.by_system.is_empty());
        for address in expected {
            s.release(address);
        }
        assert_eq!(s.resting.len(), 2048);
        assert!(s.take_for_release(0, 3 * REACH).is_empty());
    }
}

/// The host copy object of the buffer that holds `address`, a piece's
/// address (`crate::shadow` `found`, before anything else); None outside the
/// range or in a slot with no buffer.
#[track_caller]
pub(crate) fn answer(address: u64) -> Option<Arc<Shadow>> {
    if !holds(address, 1) {
        return None;
    }
    let shadow = SHADOWS.read().unwrap_or_else(|e| e.into_inner()).get(slot_of(address) as usize)?.clone();
    #[cfg(feature = "diagnostics")]
    {
        ANSWERED.note(std::panic::Location::caller(), 1);
        if let Some(s) = state().as_mut()
            && let Some(address) = s.at(address).map(|(a, _)| *a)
            && let Some(p) = s.pieces.get_mut(&address)
        {
            p.bound = true;
        }
    }
    shadow
}

/// Diagnostics: an address of the arena reached the card with no piece
/// behind it (`crate::shadow` `found`): answered as any title memory, and
/// counted with its asker.
#[cfg(feature = "diagnostics")]
pub(crate) fn arena_asked(address: u64, at: &'static std::panic::Location<'static>) {
    ARENA_ASKERS.note(at, 1);
    let mut first = FIRST_ARENA.lock().unwrap_or_else(|e| e.into_inner());
    if first.len() < 8 && !first.contains(&(address >> 16)) {
        first.push(address >> 16);
    }
}

/// The system copy of piece address `address`: where the CPU finds the
/// bytes the piece was made from. None for an address with no live piece.
pub fn system(address: u64) -> Option<u64> {
    if !holds(address, 1) {
        return None;
    }
    let g = state();
    let (a, p) = g.as_ref()?.at(address)?;
    Some(p.system as u64 + (address - a))
}

/// Who reads at an address it was given ([`readable`]).
#[derive(Clone, Copy)]
pub(crate) enum Reader {
    /// A fill of constants or of a list's scratch memory (`HostList::defer_fill`).
    Fill = 0,
    /// A table's constant view off 256 bytes inside a piece (`crate::draw`).
    Constants = 1,
    /// Rectangle expansion (`crate::draw`).
    Rects = 2,
    /// The ray-tracing input's vertex header (`crate::rt`).
    Header = 3,
    /// The packed indices of format 53 (`crate::bvh`).
    PackedIndices = 4,
    /// A `Map` of a resource object at a piece (`crate::resource`).
    Map = 5,
}

#[cfg(feature = "diagnostics")]
const READERS: [&str; 6] = ["fills", "constant views", "rectangles", "vertex headers", "packed indices", "maps"];

/// Where the layer reads `[at, at + len)` (an address it was given): a
/// piece's system copy for a piece's address (counted by reader, and apart
/// where a program was declared to write the piece: its bytes on the card
/// are not the system copy's), else `at`.
pub(crate) fn readable(at: u64, len: u64, reader: Reader) -> u64 {
    if !holds(at, len) {
        return at;
    }
    let g = state();
    let Some((a, p)) = g.as_ref().and_then(|s| s.at(at)) else {
        add(READ_NO_PIECE, 1);
        return at;
    };
    add(READS + reader as usize, 1);
    if p.written {
        add(READS_WRITTEN + reader as usize, 1);
    }
    p.system as u64 + (at - a)
}

/// [`readable`] for a piece no program was declared to write: None for
/// the address of one that was (its bytes on the card are not the system
/// copy's).
pub(crate) fn readable_unwritten(at: u64, len: u64, reader: Reader) -> Option<u64> {
    if !holds(at, len) {
        return Some(at);
    }
    let g = state();
    let Some((a, p)) = g.as_ref().and_then(|s| s.at(at)) else {
        add(READ_NO_PIECE, 1);
        return Some(at);
    };
    if p.written {
        return None;
    }
    add(READS + reader as usize, 1);
    Some(p.system as u64 + (at - a))
}

/// Shaders were declared to write `[address, address + len)`, piece
/// addresses (`Shadow::gpu_writes`): the piece is the GPU's from now on.
/// Counted by asker, kind and bind.
#[track_caller]
pub(crate) fn gpu_written(address: u64, len: u64) {
    let mut g = state();
    let Some(s) = g.as_mut() else { return };
    let Some(a) = s.at(address).map(|(a, _)| *a) else {
        add(WRITES_NO_PIECE, 1);
        return;
    };
    let Some(p) = s.pieces.get_mut(&a) else { return };
    p.written = true;
    #[cfg(feature = "diagnostics")]
    {
        WRITERS.note(std::panic::Location::caller(), 1);
        add(WRITES + p.kind as usize, 1);
        add(WRITE_BYTES, len);
        let bind = p.bind;
        drop(g);
        let mut binds = WRITE_BINDS.lock().unwrap_or_else(|e| e.into_inner());
        *binds.entry(bind).or_default() += 1;
    }
    #[cfg(not(feature = "diagnostics"))]
    let _ = len;
}

/// A write the layer would make itself at a piece's address.
#[derive(Clone, Copy)]
pub(crate) enum Refused {
    /// The ray-tracing post-build size (`crate::rt`).
    PostBuild = 0,
    /// A list's write of a value (`crate::list` `defer_write_on`).
    ListWrite = 1,
    /// A title copy made in memory, to or from a piece (`crate::host`
    /// `copy_mapped`).
    TitleCopy = 2,
}

const REFUSALS: [&str; 3] = ["post-build sizes", "list writes", "title copies in memory"];

/// A write at a piece's address is refused: counted, the first of each
/// kind said.
pub(crate) fn refused(what: Refused, at: u64, len: u64) {
    add(REFUSED_WRITES + what as usize, 1);
    static SAID: [std::sync::Once; 3] = [const { std::sync::Once::new() }; 3];
    SAID[what as usize].call_once(|| {
        tracing::warn!(
            at = format_args!("{at:#x}"),
            len,
            "pieces: a write of the layer's own at a piece's address is refused ({}; said once per kind, counted)",
            REFUSALS[what as usize]
        )
    });
}

/// A write of ours into title memory the layer makes for the card's work.
#[cfg(feature = "diagnostics")]
#[derive(Clone, Copy)]
pub(crate) enum Ours {
    /// A list's bottom-of-pipe write (`crate::queue`).
    BottomOfPipe = 0,
    /// A title copy carried out in memory (`crate::host` `copy_mapped`).
    TitleCopy = 1,
}

/// Diagnostics: a write of ours into `[at, at + len)` that meets a live
/// piece's system copy is counted (none expected: the piece does not see
/// it).
#[cfg(feature = "diagnostics")]
pub(crate) fn ours(at: usize, len: usize, kind: Ours) {
    if RANGE[1].load(Relaxed) == 0 || !crate::pager::in_arena(at, len.max(1)) {
        return;
    }
    let meets = state().as_ref().is_some_and(|s| !s.meeting(at, at + len.max(1)).is_empty());
    if meets {
        add(OURS + kind as usize, 1);
    }
}

/// The compute graph's source object `object` (`gbuf_uav_alias_slot_create_q`,
/// replaced by the front end) asks for `size` bytes over its buffer: its
/// piece's address, the memory the title's new buffer is made at. None
/// (counted) for a source with no piece; a size past the piece's end is
/// counted and the piece's address given.
pub fn alias_source(object: usize, size: u64) -> Option<u64> {
    if RANGE[1].load(Relaxed) == 0 {
        return None;
    }
    let g = state();
    let s = g.as_ref()?;
    let Some(&address) = s.by_object.get(&object) else {
        add(ALIAS_NO_PIECE, 1);
        return None;
    };
    if s.at(address).is_some_and(|(a, p)| address - a + size > p.len) {
        add(ALIAS_PAST_END, 1);
    }
    Some(address)
}

/// Diagnostics: the ray-tracing input reads the 32 bytes before the vertex
/// buffer at `vb` from `header` (`crate::rt`): counted when `vb` is a
/// piece's and the header lies outside that piece (the format's header is
/// shorter than the input reads).
pub(crate) fn header(header: u64, vb: u64) {
    if !holds(vb, 1) {
        return;
    }
    let g = state();
    let Some(s) = g.as_ref() else { return };
    let same = match (s.at(header), s.at(vb)) {
        (Some((a, _)), Some((b, _))) => a == b,
        _ => false,
    };
    if !same {
        add(HEADER_OUTSIDE, 1);
    }
}

// ---- counts (diagnostics) ----

mod at {
    pub(super) const MADE: usize = 0; // by kind, 3
    pub(super) const MADE_BYTES: usize = 3;
    #[cfg(feature = "diagnostics")]
    pub(super) const MADE_US: usize = 4;
    #[cfg(feature = "diagnostics")]
    pub(super) const OVER_LIVE: usize = 5;
    pub(super) const REFUSED: usize = 6;
    pub(super) const NO_SLOT: usize = 7;
    pub(super) const NO_BUFFER: usize = 8;
    pub(super) const LARGE_MADE: usize = 9;
    pub(super) const OWN_MADE: usize = 10;
    pub(super) const RELEASED: usize = 11;
    pub(super) const SETTLED: usize = 12;
    pub(super) const FILLS: usize = 13;
    pub(super) const FILL_BYTES: usize = 14;
    pub(super) const FILLS_NO_PIECE: usize = 15;
    #[cfg(feature = "diagnostics")]
    pub(super) const FILLED_BOUND: usize = 16;
    pub(super) const NO_UPLOAD: usize = 17;
    pub(super) const UNREADABLE: usize = 18;
    pub(super) const WAITS: usize = 19;
    pub(super) const WAIT_TIMEOUTS: usize = 20;
    pub(super) const READS: usize = 21; // by reader, 6
    pub(super) const READS_WRITTEN: usize = 27; // by reader, 6
    pub(super) const READ_NO_PIECE: usize = 33;
    #[cfg(feature = "diagnostics")]
    pub(super) const WRITES: usize = 34; // by kind, 3
    #[cfg(feature = "diagnostics")]
    pub(super) const WRITE_BYTES: usize = 37;
    pub(super) const WRITES_NO_PIECE: usize = 38;
    pub(super) const REFUSED_WRITES: usize = 39; // by kind, 3
    #[cfg(feature = "diagnostics")]
    pub(super) const OURS: usize = 42; // by kind, 2
    pub(super) const ALIAS_NO_PIECE: usize = 44;
    pub(super) const ALIAS_PAST_END: usize = 45;
    pub(super) const HEADER_OUTSIDE: usize = 46;
    #[cfg(feature = "diagnostics")]
    pub(super) const VERTEX_CONSTANT: usize = 47;
    pub(super) const UPLOADED: usize = 48;
    pub(super) const UPLOADED_BYTES: usize = 49;
    pub(super) const REMADE: usize = 50;
    #[cfg(feature = "diagnostics")]
    pub(super) const OVER_BYTES: usize = 51;
    pub(super) const ENDED: usize = 52;
    pub(super) const ENDED_NO_PIECE: usize = 53;
    pub(super) const COPY_WAITS: usize = 54;
    pub(super) const RECTS_GONE: usize = 55;
    pub(super) const COUNTS: usize = 56;
}
use at::*;

static FRAME: [AtomicU64; COUNTS] = [const { AtomicU64::new(0) }; COUNTS];

#[inline]
fn add(i: usize, n: u64) {
    #[cfg(feature = "diagnostics")]
    FRAME[i].fetch_add(n, Relaxed);
    #[cfg(not(feature = "diagnostics"))]
    let _ = (i, n, &FRAME);
}

/// The copy queue was told to wait for tile mappings of the pieces'
/// buffers before a submission's copies (`Host::copies_behind_tiles`).
pub(crate) fn copies_waited() {
    add(COPY_WAITS, 1);
}

/// The rectangle expansion found a piece's system copy gone at submission
/// (`crate::draw`): its vertices were zeroed.
pub(crate) fn rects_gone() {
    add(RECTS_GONE, 1);
}

/// The copies a submission sent up (`Host::pieces_send`).
pub(crate) fn sent(copies: &[crate::host::CopyUp]) {
    add(UPLOADED, copies.len() as u64);
    add(UPLOADED_BYTES, copies.iter().map(|c| c.len).sum());
}

/// Counts by where in our code they were asked: the place (a `&'static
/// Location` as an address, 0 while free) and its count. No lock.
#[cfg(feature = "diagnostics")]
struct Askers([(AtomicUsize, AtomicU64); 32]);

#[cfg(feature = "diagnostics")]
impl Askers {
    const fn new() -> Askers {
        Askers([const { (AtomicUsize::new(0), AtomicU64::new(0)) }; 32])
    }

    fn note(&self, at: &'static std::panic::Location<'static>, n: u64) {
        let key = std::ptr::from_ref(at) as usize;
        for slot in &self.0 {
            let held = slot.0.load(Relaxed);
            let ours = held == key
                || (held == 0 && slot.0.compare_exchange(0, key, Relaxed, Relaxed).map_or_else(|now| now == key, |_| true));
            if ours {
                slot.1.fetch_add(n, Relaxed);
                return;
            }
        }
    }

    /// The counts since the last take, largest first, as "where n".
    fn take(&self, frames: f64) -> (f64, String) {
        let mut v: Vec<(String, u64)> = self
            .0
            .iter()
            .filter_map(|slot| {
                let (key, n) = (slot.0.load(Relaxed), slot.1.swap(0, Relaxed));
                // SAFETY: a key is the address of the `&'static Location` it was stored from.
                (key != 0 && n > 0).then(|| (unsafe { &*(key as *const std::panic::Location<'static>) }.to_string(), n))
            })
            .collect();
        v.sort_by(|x, y| y.1.cmp(&x.1));
        let all = v.iter().map(|a| a.1).sum::<u64>() as f64 / frames;
        let named = v.iter().take(8).map(|(at, n)| format!("{at} {:.1}", *n as f64 / frames)).collect::<Vec<_>>().join(", ");
        (all, named)
    }
}

#[cfg(feature = "diagnostics")]
static ANSWERED: Askers = Askers::new();
#[cfg(feature = "diagnostics")]
static ARENA_ASKERS: Askers = Askers::new();
#[cfg(feature = "diagnostics")]
static WRITERS: Askers = Askers::new();
/// The first 64 KiB blocks of the arena asked for with no piece since the
/// last line.
#[cfg(feature = "diagnostics")]
static FIRST_ARENA: Mutex<Vec<u64>> = Mutex::new(Vec::new());
/// Pieces made by bind bit, since the last line.
#[cfg(feature = "diagnostics")]
static BIND_BITS: [AtomicU64; 16] = [const { AtomicU64::new(0) }; 16];
/// Shader writes declared by the piece's bind, since the last line.
#[cfg(feature = "diagnostics")]
static WRITE_BINDS: Mutex<BTreeMap<u16, u64>> = Mutex::new(BTreeMap::new());
/// The classes of the pieces of kind "other" seen, each named once.
#[cfg(feature = "diagnostics")]
static OTHER_CLASSES: Mutex<Vec<usize>> = Mutex::new(Vec::new());

/// Diagnostics, since the start: buffer objects made over bytes of a live
/// piece, by whether the bytes are the first object's exactly or only meet
/// them, and by whether the first object's header is still as it was made.
#[cfg(feature = "diagnostics")]
static OVER: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
/// The first of them, named.
#[cfg(feature = "diagnostics")]
static OVER_NAMED: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Diagnostics: buffer object `object` is made over bytes of the live
/// piece `old` at `address`: counted by what the two are, the first 24
/// named with the title's chain at the second making. A live piece's
/// object was not ended by the title (`ended`); whether it is still there
/// is read from its header: its memory (+0x18) the piece's system copy
/// and, unless it is a constant buffer (whose +0x38 is a view record), its
/// +0x38 the piece's address. A header that changed is a placed object
/// whose chunk was used again with no end.
#[cfg(feature = "diagnostics")]
#[allow(clippy::too_many_arguments)]
fn made_over(address: u64, old: &Piece, made: u64, object: usize, vtable: usize, system: usize, len: usize, bind: u16) {
    let word = |at: usize| {
        let mut held = [0u8; 8];
        crate::host::read_title((old.object + at) as *const u8, &mut held).then(|| u64::from_le_bytes(held))
    };
    let as_made = word(0x18) == Some(old.system as u64) && (old.bind & 4 != 0 || word(0x38) == Some(address));
    let same_bytes = old.system == system && old.used == len;
    let case = usize::from(!same_bytes) * 2 + usize::from(!as_made);
    OVER[case].fetch_add(1, Relaxed);
    static NAMED: AtomicU64 = AtomicU64::new(0);
    if NAMED.fetch_add(1, Relaxed) < 24 {
        OVER_NAMED.lock().unwrap_or_else(|e| e.into_inner()).push(format!(
            "first: object {:#x} {:?} bind {:#x} memory {:#x}+{:#x} made {} makings ago, its header {}; second: \
             object {object:#x} {:?} bind {bind:#x} memory {system:#x}+{len:#x}; by {}",
            old.object,
            old.kind,
            old.bind,
            old.system,
            old.used,
            made.saturating_sub(old.id),
            if as_made { "as it was made" } else { "changed" },
            kind_of(vtable),
            crate::writers::chain_text(&crate::writers::title_chain()),
        ));
    }
}

/// Diagnostics: a piece made with bind `bind`: counted by bit; one with a
/// vertex or index bit and the constant-buffer bit (its +0x38 a record,
/// which the rewritten loads would bind as an address) is named once; a
/// class of kind "other" is named once.
#[cfg(feature = "diagnostics")]
fn made_bind(bind: u16, kind: Kind, vtable: usize) {
    for (bit, n) in BIND_BITS.iter().enumerate() {
        if bind >> bit & 1 != 0 {
            n.fetch_add(1, Relaxed);
        }
    }
    if bind & 3 != 0 && bind & 4 != 0 {
        add(VERTEX_CONSTANT, 1);
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::warn!(
                bind = format_args!("{bind:#x}"),
                vtable = format_args!("{vtable:#x}"),
                "pieces: a buffer with a vertex or index bind and the constant-buffer bit has a piece; its +0x38 is a \
                 view record, which the root view loads take for an address (said once; counted)"
            )
        });
    }
    if kind == Kind::Other {
        let mut seen = OTHER_CLASSES.lock().unwrap_or_else(|e| e.into_inner());
        if !seen.contains(&vtable) {
            seen.push(vtable);
            tracing::debug!(
                vtable = format_args!("{vtable:#x}"),
                bind = format_args!("{bind:#x}"),
                "pieces: a piece of a buffer object of another class than placed buffers and vertex buffers (said once \
                 per class)"
            );
        }
    }
}

/// The frame lines (diagnostics), with the range open.
#[cfg(feature = "diagnostics")]
pub(crate) fn report(frames: f64) {
    if RANGE[1].load(Relaxed) == 0 {
        return;
    }
    let c: [u64; COUNTS] = std::array::from_fn(|i| FRAME[i].swap(0, Relaxed));
    let per = |i: usize| c[i] as f64 / frames;
    let mb = |i: usize| c[i] as f64 / 1e6 / frames;
    let (live, live_bytes, large, own, resting) = state().as_ref().map_or((0, 0, 0, 0, 0), |s| {
        (
            s.pieces.len(),
            s.pieces.values().map(|p| p.len).sum::<u64>(),
            s.buffers.values().filter(|b| b.space.is_some()).count(),
            s.buffers.values().filter(|b| b.space.is_none()).count(),
            s.resting.len(),
        )
    });
    let waiting = PENDING.lock().unwrap_or_else(|e| e.into_inner()).outstanding();
    tracing::debug!(
        "  pieces per frame: made {:.2} placed, {:.2} vertex copies, {:.2} other ({:.2} MB, {:.2} ms on the making \
         threads); vertex copies' fills {:.2} ({:.3} MB), fills with no piece {:.2}; copies sent up {:.2} ({:.2} MB); \
         released by the allocator {:.2}, at their object's end {:.2} (ends of objects in the arena with no piece \
         {:.2}), at their object's making again {:.2}; spaces free again once the submissions started at their \
         release finished {:.2}; buffer objects made over bytes a live piece has {:.2} ({:.3} MB of such bytes); large \
         buffers made {:.3}, own buffers made {:.3}; now \
         {live} pieces ({} MB), {large} large buffers, {own} own buffers, {resting} spaces waiting, {:.1} MB up \
         waiting; refused (served from title memory) {}: no slot {}, no buffer {}; upload memory refused {}, reads \
         not all there {}, waits for upload memory {:.2} ({:.2} gave up after 1 s)",
        per(MADE),
        per(MADE + 1),
        per(MADE + 2),
        mb(MADE_BYTES),
        c[MADE_US] as f64 / 1e3 / frames,
        per(FILLS),
        mb(FILL_BYTES),
        per(FILLS_NO_PIECE),
        per(UPLOADED),
        mb(UPLOADED_BYTES),
        per(RELEASED),
        per(ENDED),
        per(ENDED_NO_PIECE),
        per(REMADE),
        per(SETTLED),
        per(OVER_LIVE),
        mb(OVER_BYTES),
        per(LARGE_MADE),
        per(OWN_MADE),
        live_bytes >> 20,
        waiting as f64 / 1e6,
        c[REFUSED],
        c[NO_SLOT],
        c[NO_BUFFER],
        c[NO_UPLOAD],
        c[UNREADABLE],
        per(WAITS),
        per(WAIT_TIMEOUTS),
    );
    let n = crate::sparse::counts(crate::sparse::Class::Geometry);
    let mib = |b: u64| b as f64 / (1 << 20) as f64;
    // What the live pieces would hold with memory in steps of each size:
    // the steps any piece lies on (the pieces are in address order).
    const STEPS: [u64; 5] = [64 << 10, 256 << 10, 1 << 20, CHUNK_TIGHT, CHUNK_NORMAL];
    let on_steps = state().as_ref().map_or([0; STEPS.len()], |s| {
        let mut held = [0u64; STEPS.len()];
        let mut next = [0u64; STEPS.len()];
        for (&address, p) in &s.pieces {
            for (i, step) in STEPS.iter().enumerate() {
                let first = (address / step).max(next[i]);
                let end = (address + p.len).div_ceil(*step);
                if end > first {
                    held[i] += (end - first) * step;
                    next[i] = end;
                }
            }
        }
        held
    });
    tracing::debug!(
        "  pieces, the large buffers as reserved buffers with memory where pieces lie (tiled resources tier {}; from \
         tier 2): {} alive ({:.0} MB reserved, {:.1} MB with memory in {} chunks of {} MiB mapped); per frame: chunks mapped \
         {:.2}, unmapped {:.2}, the copy queue told to wait for mappings {:.2}; since the start: pieces refused for \
         want of a chunk's memory {} (expected 0), large buffers made whole instead {}; the live pieces lie on {:.0} \
         MB in steps of 64 KiB, {:.0} of 256 KiB, {:.0} of 1 MiB, {:.0} of 2 MiB, {:.0} of 4 MiB (own buffers with them)",
        n.tier,
        n.buffers,
        mib(n.reserved),
        mib(n.held),
        n.mapped,
        chunk_size() >> 20,
        n.maps as f64 / frames,
        n.unmaps as f64 / frames,
        per(COPY_WAITS),
        n.refused,
        n.whole,
        mib(on_steps[0]),
        mib(on_steps[1]),
        mib(on_steps[2]),
        mib(on_steps[3]),
        mib(on_steps[4]),
    );
    let (answered, answerers) = ANSWERED.take(frames);
    let (arena, arena_askers) = ARENA_ASKERS.take(frames);
    let first: Vec<u64> = std::mem::take(&mut *FIRST_ARENA.lock().unwrap_or_else(|e| e.into_inner()));
    tracing::debug!(
        "  pieces per frame, lookups answered from pieces {answered:.0} ({answerers}; a bind kept by a draw's memo or \
         a staged view asks once); arena addresses with no piece \
         answered as title memory {arena:.1} ({arena_askers}; the first blocks: {})",
        first.iter().map(|b| format!("{:#x}", b << 16)).collect::<Vec<_>>().join(", "),
    );
    let (writes, writers) = WRITERS.take(frames);
    let binds: BTreeMap<u16, u64> = std::mem::take(&mut *WRITE_BINDS.lock().unwrap_or_else(|e| e.into_inner()));
    tracing::debug!(
        "  pieces per frame, shader writes declared into pieces {writes:.2} ({writers}; {:.2} MB), by kind {}, by bind \
         {}; into the range with no piece {:.2}",
        mb(WRITE_BYTES),
        KINDS.iter().enumerate().map(|(i, k)| format!("{k} {:.2}", per(WRITES + i))).collect::<Vec<_>>().join(", "),
        binds.iter().map(|(b, n)| format!("{b:#x} {:.2}", *n as f64 / frames)).collect::<Vec<_>>().join(", "),
        per(WRITES_NO_PIECE),
    );
    tracing::debug!(
        "  pieces per frame, the layer's reads at a piece's address, from its system copy: {}; of pieces a program was \
         declared to write (the card's bytes differ): {}; at an address of the range with no piece {:.2}; rectangles \
         whose system copy was gone at submission (not drawn) {:.2}; writes of ours refused (expected 0): {}; \
         writes of ours into a live piece's system copy (expected 0): bottom-of-pipe \
         {:.2}, title copies {:.2}",
        READERS.iter().enumerate().map(|(i, r)| format!("{r} {:.2}", per(READS + i))).collect::<Vec<_>>().join(", "),
        READERS
            .iter()
            .enumerate()
            .map(|(i, r)| format!("{r} {:.2}", per(READS_WRITTEN + i)))
            .collect::<Vec<_>>()
            .join(", "),
        per(READ_NO_PIECE),
        per(RECTS_GONE),
        REFUSALS.iter().enumerate().map(|(i, r)| format!("{r} {:.2}", per(REFUSED_WRITES + i))).collect::<Vec<_>>().join(", "),
        per(OURS),
        per(OURS + 1),
    );
    let bits: Vec<String> = BIND_BITS
        .iter()
        .enumerate()
        .filter_map(|(bit, n)| {
            let n = n.swap(0, Relaxed);
            (n > 0).then(|| format!("{:#x} {:.2}", 1u32 << bit, n as f64 / frames))
        })
        .collect();
    tracing::debug!(
        "  pieces per frame, the title's premises: pieces made by bind bit {}; with a vertex or index bit and the \
         constant-buffer bit {:.2} (expected 0); vertex copies filled again after a lookup answered from them {:.2} (expected 0); \
         ray-tracing vertex headers outside the vertex buffer's piece {:.2}; compute graph sources with no piece \
         {:.2}, asking past their piece's end {:.2}",
        if bits.is_empty() { "none".to_owned() } else { bits.join(", ") },
        per(VERTEX_CONSTANT),
        per(FILLED_BOUND),
        per(HEADER_OUTSIDE),
        per(ALIAS_NO_PIECE),
        per(ALIAS_PAST_END),
    );
    let over: Vec<u64> = OVER.iter().map(|n| n.load(Relaxed)).collect();
    if over.iter().any(|&n| n > 0) {
        tracing::debug!(
            "  pieces, buffer objects made over bytes of a live piece since the start: over the same bytes, the first \
             object's header as it was made {}, changed {}; over other bytes that meet them, as it was made {}, \
             changed {}",
            over[0],
            over[1],
            over[2],
            over[3],
        );
        for line in std::mem::take(&mut *OVER_NAMED.lock().unwrap_or_else(|e| e.into_inner())).iter() {
            tracing::debug!("  pieces, a buffer object made over bytes of a live piece: {line}");
        }
    }
}
