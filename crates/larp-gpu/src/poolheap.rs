//! The title's alias pool on the host: its resources' host copies share
//! memory where the title has them share physical pages.
//!
//! The title's render targets, the other textures its passes write and its
//! pass-lifetime buffers lie in one reservation, the alias pool, whose
//! address pages show few physical pages: resources whose passes do not
//! overlap are given the same pages.
//! A drive as a Series S had 1,739 MiB of addresses over 360 MiB of pages.
//! A host copy of memory of its own for each resource holds what the
//! addresses come to, not what the pages do: 1,072 MiB for the 530
//! resources used in one run, 1,645 for all 644.
//!
//! Here the pool's resources are placed in one heap, and two of them
//! overlap in it only if the title has them share a physical page. That
//! restriction is what makes the title's own records enough: the title
//! takes a resource into use by a barrier from the undefined layout, with
//! the discard flag or a clear behind it for a texture, and at that barrier
//! puts every resource that shares a page with it back to undefined
//! (`crate::barriers` passes them unchanged), which is what D3D12 asks of
//! resources that share memory. Two resources the title does not have
//! share get no such barriers between them, however far apart their passes
//! are, so they never overlap here. The title's pages cannot be followed
//! page by page: it gives a resource pages that are not next to each
//! other, and a placed resource is one range of its heap. So the layer
//! packs them itself under the restriction, which came to 387 MiB for
//! those 530 resources and 476 for the 644.
//!
//! **Tiled.** A placed resource is one range of its heap, so the packing
//! above held 476-499 MB for 272 MB of the title's pages. Where the host
//! has one heap for any resource and tiled resources of the second tier,
//! the copies are reserved instead and their 64 KiB tiles mapped to the
//! heap's tiles as the title maps its pages ([`tile_layout`], [`map`]):
//! a heap tile for each of the title's pages, each copy's tiles over its
//! pages in address order. The restriction holds tile by tile: a heap tile
//! represents one exact guest page, or one private host expansion tile.
//! Resources the host refuses to reserve (depth and stencil) are placed
//! whole in the same heap, sharing only matching pages. The mappings
//! go to the graphics queue ahead of the next submission's lists
//! ([`send`]).
//! (larpcity/larp#5693).
//!
//! **The members** are the title's objects at addresses in the pool
//! ([`member`], at `crate::resource` `create_at_address`; [`gone`] at their
//! end). The title places the pool and creates every object of it before
//! any is used, at start-up and again at a frame reset, where it frees the
//! reservation and takes a new one.
//!
//! **The layout** of a reservation is made at the first host copy asked
//! for in it ([`texture`], [`buffer`]): each member's size and alignment
//! from the device, the physical pages under it from `larp_hle`
//! (`crate::regions::pool_pages`), the members packed under the sharing
//! restrictions above, and a heap of what that comes to. A host whose
//! heaps hold one kind of resource gets a heap for targets, one for
//! other textures and one for buffers. A member made after the layout,
//! or whose description is not the one laid out, gets memory of its own
//! as before (counted).
//!
//! A placed resource holds its heap (private data), so a layout whose
//! reservation the title freed is dropped here and its heap goes with the
//! last resource in it.
//!
//! Sharing is for a card that has no room for a host copy each
//! (`crate::cardmem::share_pool`); with room, nothing here is used.
//! Even when sharing, the previous scene colour sampled by water gets
//! disjoint memory by default where the budget permits ([`AliasPolicy`]).
//!
//! Lock order: [`STATE`] is taken under a texture's own lock
//! (`crate::resource` `hosted`); a buffer's copy asks for its place with no
//! lock of `crate::shadow`'s held. Under it only the reservations' lock
//! (`crate::regions`) is taken, and `larp_hle`'s table of pages is
//! asked without waiting for it. A place is fixed per member and nothing
//! is reserved by asking: a copy made and let go unused (another thread's
//! was stored first) leaves nothing behind.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{
    AtomicBool, AtomicU64,
    Ordering::{Acquire, Relaxed, Release},
};
use std::sync::{Arc, Mutex};

use windows::Win32::Graphics::Direct3D12::{
    D3D12_FEATURE_D3D12_OPTIONS, D3D12_FEATURE_DATA_D3D12_OPTIONS, D3D12_HEAP_DESC, D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
    D3D12_HEAP_FLAG_ALLOW_ONLY_NON_RT_DS_TEXTURES, D3D12_HEAP_FLAG_ALLOW_ONLY_RT_DS_TEXTURES, D3D12_HEAP_FLAG_NONE,
    D3D12_HEAP_FLAGS, D3D12_HEAP_PROPERTIES, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESIDENCY_PRIORITY_HIGH, D3D12_RESOURCE_DESC,
    D3D12_RESOURCE_DIMENSION_BUFFER, D3D12_RESOURCE_DIMENSION_TEXTURE3D, D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL,
    D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, D3D12_RESOURCE_HEAP_TIER_2, D3D12_TEXTURE_LAYOUT_64KB_UNDEFINED_SWIZZLE,
    D3D12_TILE_MAPPING_FLAG_NONE, D3D12_TILE_REGION_SIZE, D3D12_TILED_RESOURCE_COORDINATE,
    D3D12_TILED_RESOURCES_TIER_2, D3D12_TILED_RESOURCES_TIER_3, ID3D12Device1, ID3D12Heap, ID3D12Pageable, ID3D12Resource,
};
use windows::core::Interface;

const PAGE: usize = 64 << 10;

/// A title object at an address of the pool.
struct Member {
    /// The object (several may be made at one address; the last is the
    /// member).
    object: usize,
    placement: u64,
    /// Identity of the layout that assigned this object a place.
    layout: Option<u64>,
    /// The end of its title memory.
    end: usize,
    /// Its host copy's description (a buffer's: its bytes on 64 KiB), and
    /// the formats a texture's host copy is made castable to
    /// (`crate::formatviews::casts_for`).
    desc: D3D12_RESOURCE_DESC,
    casts: Box<[u32]>,
}

impl Member {
    fn fits(&self, placement: u64, end: usize) -> bool {
        self.placement == placement && self.end <= end
    }
}

/// Where a member's host copy lies.
struct Place {
    heap: usize,
    offset: u64,
    desc: D3D12_RESOURCE_DESC,
    /// In a layout of tiles: the heap tile of each of its tiles.
    tiles: Option<Arc<[u32]>>,
}

/// Where a host copy goes ([`texture`], [`buffer_where`]): placed in a heap at an
/// offset, or reserved with its tiles mapped to the heap's tiles named
/// ([`map`]) (larpcity/larp#5693).
pub(crate) enum Where {
    Placed(ID3D12Heap, u64),
    Tiled(ID3D12Heap, Arc<[u32]>),
}

/// A reservation's layout.
struct Layout {
    id: u64,
    range: (usize, usize),
    /// Placement alone cannot distinguish layouts replaced after a cut.
    placement: u64,
    heaps: Vec<ID3D12Heap>,
    places: HashMap<usize, Place>,
    /// Object-view keys (index AND generation), never host pointers or COM
    /// references. The layout and its heaps can still drop immediately.
    released: HashSet<u64>,
}

#[derive(Default)]
struct State {
    /// By address.
    members: BTreeMap<usize, Member>,
    layouts: Vec<Layout>,
    /// Displaced objects still awaiting Drop. No heap, view or resource holds.
    late: HashMap<(usize, usize), u64>,
    /// Reservations (with their placement) no heap could be made for: not
    /// tried again.
    refused: Vec<(usize, usize, u64)>,
    reset: ResetViews,
}
// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for State {}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn state() -> std::sync::MutexGuard<'static, Option<State>> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

fn let_go() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| crate::enabled_by_default("LARP_ALIAS_LET_GO"))
}

impl State {
    fn add_member(&mut self, address: usize, member: Member, track: bool) {
        if let Some(old) = self.members.insert(address, member)
            && track && let Some(id) = old.layout
        {
            self.late.insert((old.object, address), id);
        }
    }

    /// Record the exact owner of each place at publication. A buffer can
    /// already have a shadow by the time its first descriptor is made.
    fn publish(&mut self, layout: Layout) {
        for address in layout.places.keys() {
            let member = self.members.get_mut(address).expect("laid out under STATE");
            debug_assert!(member.layout.is_none());
            member.layout = Some(layout.id);
        }
        self.layouts.push(layout);
    }

    fn remove_member(&mut self, object: usize, address: usize) -> Option<u64> {
        if let Some(id) = self.late.remove(&(object, address)) {
            return Some(id);
        }
        self.members.get(&address).filter(|m| m.object == object)?;
        self.members.remove(&address)?.layout
    }

    fn release_views(&mut self, id: u64, keys: Vec<u64>, frame: u64) {
        if let Some(layout) = self.layouts.iter_mut().find(|l| l.id == id) {
            layout.released.extend(keys);
        } else {
            // Eviction can race the unlocked view lookup, even after a drain.
            self.reset.enqueue(keys, frame);
        }
    }

    fn prune(
        &mut self, placement: u64, ranges: &[(usize, usize)], frame: u64, track: bool, retired: &mut Vec<Layout>,
    ) {
        self.refused.retain(|r| r.2 == placement && ranges.contains(&(r.0, r.1)));
        for i in (0..self.layouts.len()).rev() {
            let layout = &self.layouts[i];
            if layout.placement == placement && ranges.contains(&layout.range) {
                continue;
            }
            let mut layout = self.layouts.swap_remove(i);
            for &address in layout.places.keys() {
                if self.members.get(&address).is_some_and(|m| m.layout == Some(layout.id)) {
                    let old = self.members.remove(&address).unwrap();
                    if track {
                        self.late.insert((old.object, address), layout.id);
                    }
                }
            }
            self.reset.enqueue(layout.released.drain(), frame);
            retired.push(layout);
        }
    }
}

/// Keys from retired layouts only. As in slotfree, allow three submit
/// frames for lists recorded before a reset to reach the queues. The host
/// must still drain those queues before changing any shader-visible slot.
#[derive(Default)]
struct ResetViews {
    after: u64,
    keys: HashSet<u64>,
}

impl ResetViews {
    fn enqueue(&mut self, keys: impl IntoIterator<Item = u64>, frame: u64) {
        let mut keys = keys.into_iter();
        if let Some(first) = keys.next() {
            self.keys.insert(first);
            self.keys.extend(keys);
            // Even a duplicate arrival needs its full recording grace period.
            self.after = self.after.max(frame.saturating_add(3));
        }
    }

    fn take(&mut self, frame: u64, (started, finished): (u64, u64)) -> Option<HashSet<u64>> {
        if self.keys.is_empty() || frame < self.after || started != finished {
            return None;
        }
        Some(std::mem::take(self).keys)
    }
}

/// Fast negative check at each submission. Only written under STATE.
static RESET_AFTER: AtomicU64 = AtomicU64::new(0);

pub(crate) fn reset_due() -> bool {
    let after = RESET_AFTER.load(Acquire);
    after != 0 && crate::frame::current() >= after
}

/// Under the submission lock after settling. Another reset may have
/// extended the wait since reset_due, so recheck while taking the keys.
pub(crate) fn reset_views() -> Option<HashSet<u64>> {
    let mut g = state();
    let keys = g.as_mut()?.reset.take(crate::frame::current(), crate::host::submissions())?;
    RESET_AFTER.store(0, Release);
    Some(keys)
}

/// Called only after releasing every heap's slot locks.
pub(crate) fn retry_views(keys: HashSet<u64>) {
    if keys.is_empty() {
        return;
    }
    let mut g = state();
    let s = g.get_or_insert_with(State::default);
    s.reset.enqueue(keys, crate::frame::current());
    RESET_AFTER.store(s.reset.after, Release);
}

/// Also run without another placement request. A bare free is invisible to
/// regions, so only observed cuts and new placements can retire layouts.
pub(crate) fn trim_layouts() {
    let mut retired = Vec::new();
    let mut g = state();
    let Some(s) = g.as_mut() else { return };
    if s.layouts.is_empty() && s.refused.is_empty() {
        return;
    }
    let (placement, ranges) = crate::regions::pool_snapshot();
    s.prune(placement, &ranges, crate::frame::current(), let_go(), &mut retired);
    RESET_AFTER.store(s.reset.after, Release);
    drop(g);
    drop(retired);
}

// Since the start.
const LAID_OUT: usize = 0;
const PLACED_TEXTURES: usize = 1;
const PLACED_BUFFERS: usize = 2;
/// A host copy asked for at a pool address that the layout does not have
/// (made after it), and one whose description is not the one laid out.
const LATE: usize = 3;
const UNLIKE: usize = 4;
/// The pages could not be asked without waiting; a heap was refused; a
/// placement was refused (the caller then makes the copy on its own).
const BUSY: usize = 5;
const NO_HEAP: usize = 6;
const REFUSED: usize = 7;
/// A reserved copy with more tiles than laid out (or that could not hold
/// its heap): made on its own.
const MORE_TILES: usize = 8;
const COUNTS: usize = 9;
static COUNT: [AtomicU64; COUNTS] = [const { AtomicU64::new(0) }; COUNTS];
/// Of the layout made last: members, the bytes of a host copy each, the
/// heaps' bytes.
static LAST: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// The title made `object`, of host description `desc`, at `[address,
/// end)` (a buffer's: its bytes on 64 KiB): a member, if the address is in
/// the pool.
/// `casts`: the formats a texture's host copy is made castable to.
pub(crate) fn member(object: usize, address: usize, end: usize, desc: D3D12_RESOURCE_DESC, casts: Box<[u32]>) {
    let Some((placement, range)) = crate::regions::pool_at(address) else { return };
    let mut g = state();
    if end > range.1 || crate::regions::pool_at(address) != Some((placement, range)) {
        return;
    }
    let member = Member { object, placement, layout: None, end, desc, casts };
    g.get_or_insert_with(State::default).add_member(address, member, let_go());
}

/// Resource::drop calls us before descriptor::forget invalidates the views.
pub(crate) fn gone(object: usize, address: usize) {
    let id = state().as_mut().and_then(|s| s.remove_member(object, address));
    let Some(id) = id.filter(|_| let_go()) else { return };
    // Never take the view table lock under STATE.
    let keys = crate::descriptor::pool_view_keys(object);
    if !keys.is_empty() && let Some(s) = state().as_mut() {
        s.release_views(id, keys, crate::frame::current());
        RESET_AFTER.store(s.reset.after, Release);
    }
}

/// Where the host copy of the texture at `address`, of host description
/// `desc`, goes: placed in a heap or reserved with its tiles mapped
/// (larpcity/larp#5693). `None`: it is made with memory of its own.
pub(crate) fn texture(address: usize, desc: &D3D12_RESOURCE_DESC) -> Option<Where> {
    let found = place(address, desc);
    if found.is_some() {
        COUNT[PLACED_TEXTURES].fetch_add(1, Relaxed);
    }
    found
}

/// As [`texture`], for the host copy of the buffer at `address` of `size`
/// bytes (on 64 KiB) (larpcity/larp#5693).
pub(crate) fn buffer_where(address: usize, size: u64) -> Option<Where> {
    let found = place(address, &buffer_desc(size));
    if found.is_some() {
        COUNT[PLACED_BUFFERS].fetch_add(1, Relaxed);
    }
    found
}

/// A placement the host refused: the caller made the copy on its own.
pub(crate) fn refused() {
    COUNT[REFUSED].fetch_add(1, Relaxed);
}

/// `resource`, placed in `heap`, holds it until the host destroys it.
/// `false` where it cannot be made to (said once): the caller lets the
/// resource go and makes the copy on its own.
pub(crate) fn hold(resource: &ID3D12Resource, heap: &ID3D12Heap) -> bool {
    // {8E0B2F64-6C1D-4E57-9A33-51D0C7A4E2B9}
    const KEY: windows::core::GUID = windows::core::GUID::from_u128(0x8e0b2f64_6c1d_4e57_9a33_51d0c7a4e2b9);
    // SAFETY: a plain call on a live object; the host takes a reference of
    // its own to the heap and releases it when it destroys the resource.
    match unsafe { resource.SetPrivateDataInterface(&KEY, heap) } {
        Ok(()) => true,
        Err(e) => {
            static SAID: std::sync::Once = std::sync::Once::new();
            SAID.call_once(|| tracing::warn!(error = %e, "alias pool: a resource placed in its heap could not be made to hold the heap: made on its own (said once)"));
            false
        }
    }
}

/// The description of a host buffer of `size` bytes, as
/// `Host::uav_buffer_from` makes it.
pub(crate) fn buffer_desc(size: u64) -> D3D12_RESOURCE_DESC {
    use windows::Win32::Graphics::Direct3D12::{D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_TEXTURE_LAYOUT_ROW_MAJOR};
    use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: size.max(1),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    }
}

fn same(a: &D3D12_RESOURCE_DESC, b: &D3D12_RESOURCE_DESC) -> bool {
    (a.Dimension, a.Width, a.Height, a.DepthOrArraySize, a.MipLevels, a.Format, a.SampleDesc.Count, a.SampleDesc.Quality, a.Flags)
        == (b.Dimension, b.Width, b.Height, b.DepthOrArraySize, b.MipLevels, b.Format, b.SampleDesc.Count, b.SampleDesc.Quality, b.Flags)
}

fn place(address: usize, desc: &D3D12_RESOURCE_DESC) -> Option<Where> {
    let (placement, range) = crate::regions::pool_at(address)?;
    if !crate::cardmem::share_pool() {
        return None;
    }
    // Declared before the guard so every early return releases heaps outside STATE.
    let mut retired = Vec::new();
    let mut g = state();
    let object = g.as_ref()?.members.get(&address)?.object;
    let s = loop {
        let s = g.as_mut()?;
        let member = s.members.get(&address)?;
        if member.object != object || !member.fits(placement, range.1)
            || crate::regions::pool_at(address) != Some((placement, range))
        {
            return None;
        }
        if !same(&member.desc, desc) {
            COUNT[UNLIKE].fetch_add(1, Relaxed);
            return None;
        }
        if s.layouts.iter().any(|l| l.range == range && l.placement == placement) {
            break s;
        }
        let (now, live) = crate::regions::pool_snapshot();
        if now != placement || !live.contains(&range) {
            return None;
        }
        s.prune(placement, &live, crate::frame::current(), let_go(), &mut retired);
        RESET_AFTER.store(s.reset.after, Release);
        if !retired.is_empty() {
            // Release the old heaps before budgeting a new layout. Recheck
            // the reservation and owner after dropping and retaking STATE.
            drop(g);
            retired.clear();
            g = state();
            continue;
        }
        if s.refused.contains(&(range.0, range.1, placement)) {
            return None;
        }
        let result = lay_out(&s.members, range, placement);
        if crate::regions::pool_at(address) != Some((placement, range)) {
            retired.extend(result);
            return None;
        }
        match result {
            Ok(layout) => s.publish(layout),
            Err(Why::Busy) => {
                COUNT[BUSY].fetch_add(1, Relaxed);
                return None;
            }
            Err(Why::NoHeap) => {
                COUNT[NO_HEAP].fetch_add(1, Relaxed);
                s.refused.push((range.0, range.1, placement));
                return None;
            }
        }
        break s;
    };
    let layout = s.layouts.iter().find(|l| l.range == range && l.placement == placement)?;
    let Some(place) = layout.places.get(&address) else {
        COUNT[LATE].fetch_add(1, Relaxed);
        return None;
    };
    if !same(&place.desc, desc) {
        COUNT[UNLIKE].fetch_add(1, Relaxed);
        return None;
    }
    let member = s.members.get_mut(&address)?;
    if member.layout.is_some_and(|id| id != layout.id) {
        return None;
    }
    member.layout = Some(layout.id);
    let heap = layout.heaps[place.heap].clone();
    Some(match &place.tiles {
        Some(tiles) => Where::Tiled(heap, tiles.clone()),
        None => Where::Placed(heap, place.offset),
    })
}

/// The bytes a reserved texture of `desc` takes in tiles (as the host lays
/// it out in 64 KiB tiles of undefined swizzle).
fn tiled_size(host: &crate::host::Host, desc: &D3D12_RESOURCE_DESC) -> Option<u64> {
    let desc = reserved_desc(desc);
    // SAFETY: a plain query on a live device.
    let info = unsafe { host.device.GetResourceAllocationInfo(0, &[desc]) };
    (info.SizeInBytes != u64::MAX && info.Alignment != 0).then_some(info.SizeInBytes)
}

/// `desc` as a reserved resource is made: a texture in 64 KiB tiles.
pub(crate) fn reserved_desc(desc: &D3D12_RESOURCE_DESC) -> D3D12_RESOURCE_DESC {
    let mut desc = *desc;
    if desc.Dimension != D3D12_RESOURCE_DIMENSION_BUFFER {
        desc.Layout = D3D12_TEXTURE_LAYOUT_64KB_UNDEFINED_SWIZZLE;
    }
    desc.Alignment = 0;
    desc
}

/// Mappings to send ahead of the next submission's lists ([`send`]): each
/// resource, its heap, the heap's tile ranges (first, count) its tiles go
/// to in order, and its tiles.
struct Mapping {
    resource: ID3D12Resource,
    heap: ID3D12Heap,
    // recompdev/tequila 49973e7 (GPL-3.0). Build both D3D12 arrays
    // before submission so frame resets do no splitting under the lock.
    starts: Vec<u32>,
    counts: Vec<u32>,
    tiles: u32,
}
// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Mapping {}

static MAPPINGS: Mutex<Vec<Mapping>> = Mutex::new(Vec::new());
static MAPPINGS_DUE: AtomicBool = AtomicBool::new(false);

/// The heap tiles `tiles` names, as ranges of tiles next to each other.
fn ranges(tiles: &[u32]) -> (Vec<u32>, Vec<u32>) {
    let mut starts: Vec<u32> = Vec::new();
    let mut counts: Vec<u32> = Vec::new();
    for &t in tiles {
        match (starts.last(), counts.last_mut()) {
            (Some(first), Some(count)) if first.checked_add(*count) == Some(t) => *count += 1,
            _ => {
                starts.push(t);
                counts.push(1);
            }
        }
    }
    (starts, counts)
}

/// Reserved `resource` ([`Where::Tiled`]) gets its tiles mapped to `heap`'s
/// tiles `tiles` names, on the graphics queue ahead of the next
/// submission's lists ([`send`]), and holds the heap ([`hold`]). `false`
/// where it has more tiles than laid out, or cannot hold the heap: the
/// caller lets it go and makes the copy on its own.
pub(crate) fn map(resource: &ID3D12Resource, heap: &ID3D12Heap, tiles: &[u32]) -> bool {
    let Some(host) = crate::host::host() else { return false };
    let mut count = 0u32;
    // SAFETY: a plain query on a live reserved resource; only the count is
    // asked for.
    unsafe { host.device.GetResourceTiling(resource, Some(&mut count), None, None, None, 0, std::ptr::null_mut()) };
    if count == 0 || count as usize > tiles.len() || !hold(resource, heap) {
        COUNT[MORE_TILES].fetch_add(1, Relaxed);
        return false;
    }
    let (starts, counts) = ranges(&tiles[..count as usize]);
    let mapping = Mapping { resource: resource.clone(), heap: heap.clone(), starts, counts, tiles: count };
    MAPPINGS.lock().unwrap_or_else(|e| e.into_inner()).push(mapping);
    MAPPINGS_DUE.store(true, Release);
    true
}

/// The mappings made since the last submission ([`map`]), on the graphics
/// queue ahead of this one's lists (`Host::submit`, as `crate::sparse`'s):
/// new mappings, which nothing sent before reaches.
pub(crate) fn send(host: &crate::host::Host) {
    if !MAPPINGS_DUE.swap(false, Acquire) {
        return;
    }
    let mappings = std::mem::take(&mut *MAPPINGS.lock().unwrap_or_else(|e| e.into_inner()));
    if mappings.is_empty() {
        return;
    }
    host.tiles_send(false, |queue| {
        for m in &mappings {
            let first = [D3D12_TILED_RESOURCE_COORDINATE::default()];
            let size = [D3D12_TILE_REGION_SIZE { NumTiles: m.tiles, UseBox: false.into(), ..Default::default() }];
            // SAFETY: our queue, a live reserved resource and heap; one
            // region of every tile of the resource, from its first, in the
            // resource's tile order; ranges as many as their arrays, inside
            // the heap (laid out so).
            unsafe {
                queue.UpdateTileMappings(
                    &m.resource,
                    1,
                    Some(first.as_ptr()),
                    Some(size.as_ptr()),
                    &m.heap,
                    m.starts.len() as u32,
                    None,
                    Some(m.starts.as_ptr()),
                    Some(m.counts.as_ptr()),
                    D3D12_TILE_MAPPING_FLAG_NONE,
                );
            }
        }
    });
    // Signal `tiles_fence` on the graphics queue after all alias-pool tile
    // mappings so the copy queue (`Host::copies_behind_tiles` in `small_send`)
    // waits for both the tile mappings and any earlier graphics flights using
    // those physical tiles before copying into a newly mapped tiled buffer.
    host.geometry_tiles_sent();
}

enum Why {
    Busy,
    NoHeap,
}

// Exact-page placement makes a blanket full-overlap threshold unnecessary.
// LARP_ALIAS_SHARE_MIN can still tighten sharing on either packer.
const TILED_MIN: f64 = 0.0;

/// Adapted from ka1qux/clancy-larp adae0edb (GPL-3.0). Even a whole-page overlap
/// can destroy the previous frame's R11G11B10 scene colour. Keep the
/// format separate on both packers, without disabling sharing globally.
/// The existing byte and HDR limits can only restrict sharing further.
#[derive(Clone, Debug)]
struct AliasPolicy {
    own: Vec<i32>,
    whole: Vec<i32>,
    min: f64,
    automatic: bool,
}

impl AliasPolicy {
    fn new(own: Option<&str>, whole: Option<&str>, min: Option<&str>) -> Self {
        use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R11G11B10_FLOAT;
        let formats = |text: &str| {
            text.split(|c: char| c == ',' || c.is_whitespace()).filter_map(|v| v.parse::<i32>().ok()).collect()
        };
        Self {
            // Explicitly empty disables just this rule, leaving the older safeguards intact.
            own: own.map_or_else(|| vec![DXGI_FORMAT_R11G11B10_FLOAT.0], formats),
            whole: whole.map_or_else(Vec::new, formats),
            // VODKA already gives each member its own memory on roomy cards.
            // Do not raise the global overlap threshold on tight budgets.
            min: min.and_then(|v| v.trim().parse::<f64>().ok()).filter(|v| v.is_finite()).unwrap_or(TILED_MIN).clamp(0.0, 1.0),
            automatic: own.is_none(),
        }
    }

    fn current() -> &'static Self {
        static POLICY: std::sync::LazyLock<AliasPolicy> = std::sync::LazyLock::new(|| {
            AliasPolicy::new(
                std::env::var("LARP_ALIAS_OWN").ok().as_deref(),
                std::env::var("LARP_ALIAS_WHOLE").ok().as_deref(),
                std::env::var("LARP_ALIAS_SHARE_MIN").ok().as_deref(),
            )
        });
        &POLICY
    }

    /// Count distinct shared guest pages against the smaller member's
    /// original page count. The tile packer also indexes pages directly,
    /// so denying a pair in the matrix alone would not keep it apart.
    fn sharing(
        &self,
        formats: &[i32],
        pages: &mut [Vec<[usize; 2]>],
        by_page: &HashMap<[usize; 2], Vec<usize>>,
        tiled: bool,
    ) -> Vec<Vec<bool>> {
        let n = pages.len();
        let mut shares = vec![vec![false; n]; n];
        let own: Vec<_> = formats.iter().map(|f| self.own.contains(f)).collect();
        if self.min == 0.0 && self.whole.is_empty() {
            // Usual path. Preserve the original page walk without
            // calculating fractions or looking up each member's pages.
            for there in by_page.values() {
                for &i in there {
                    if own[i] {
                        if tiled {
                            pages[i].clear();
                        }
                    } else {
                        for &j in there {
                            shares[i][j] = i != j && !own[j];
                        }
                    }
                }
            }
            return shares;
        }
        let whole: Vec<_> = formats.iter().map(|f| self.whole.contains(f)).collect();
        let mut detach = own.clone();
        let mut counts = vec![0usize; n];
        for i in 0..n {
            if own[i] {
                continue;
            }
            counts.fill(0);
            for page in &pages[i] {
                for &j in &by_page[page] {
                    counts[j] += 1;
                }
            }
            for j in i + 1..n {
                if own[j] || counts[j] == 0 {
                    continue;
                }
                let smaller = if pages[i].len() <= pages[j].len() { i } else { j };
                let fraction = counts[j] as f64 / pages[smaller].len() as f64;
                let min = if whole[i] || whole[j] { 1.0 } else { self.min };
                if fraction >= min {
                    shares[i][j] = true;
                    shares[j][i] = true;
                } else {
                    detach[smaller] = true;
                }
            }
        }
        if tiled {
            for (indices, detach) in pages.iter_mut().zip(detach) {
                if detach {
                    indices.clear();
                }
            }
        }
        shares
    }

    // recompdev/tequila 49973e7 (GPL-3.0). Only the isolated members
    // can add to the base heap, which both attempts have to allocate.
    fn protected_bytes(&self, members: impl Iterator<Item = (i32, u64)>) -> u64 {
        members.filter_map(|(format, size)| self.own.contains(&format).then_some(size)).sum()
    }

    fn fits(&self, memory: Option<crate::cardmem::Figures>, bytes: u64) -> bool {
        !self.automatic || memory.is_some_and(|f| {
            bytes <= f.target().saturating_sub(f.used).saturating_sub(f.reserve())
        })
    }
}

/// Which heap a resource of `desc` goes in on a host whose heaps hold one
/// kind: targets, other textures, buffers.
fn kind(desc: &D3D12_RESOURCE_DESC) -> usize {
    if desc.Dimension == D3D12_RESOURCE_DIMENSION_BUFFER {
        2
    } else if (desc.Flags & (D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET | D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL)).0 != 0 {
        0
    } else {
        1
    }
}

/// The layout of reservation `range`, the pool's `placement`th, for
/// `members` (module comment).
fn lay_out(members: &BTreeMap<usize, Member>, range: (usize, usize), placement: u64) -> Result<Layout, Why> {
    let policy = AliasPolicy::current();
    match try_layout(members, range, placement, policy) {
        Err(Why::NoHeap) if policy.automatic
            && members.range(range.0..range.1)
                .any(|(_, m)| m.fits(placement, range.1) && policy.own.contains(&m.desc.Format.0)) =>
        {
            // Retry before publishing any places. Never fall straight to
            // a committed allocation for *every* member on an 8 GiB card.
            tracing::warn!("alias pool: retrying without automatic R11G11B10 isolation");
            let fallback = AliasPolicy { own: Vec::new(), automatic: false, ..policy.clone() };
            try_layout(members, range, placement, &fallback)
        }
        result => result,
    }
}

fn try_layout(
    members: &BTreeMap<usize, Member>,
    range: (usize, usize),
    placement: u64,
    policy: &AliasPolicy,
) -> Result<Layout, Why> {
    let host = crate::host::host().ok_or(Why::NoHeap)?;
    let pages = crate::regions::pool_pages(range.0, range.1).ok_or(Why::Busy)?;
    // (The pages come in address order.)
    let under = |from: usize, to: usize| {
        let first = pages.partition_point(|p| p.0 < from & !(PAGE - 1));
        pages[first..].iter().take_while(move |p| p.0 < to).map(|p| p.1)
    };
    struct One {
        address: usize,
        desc: D3D12_RESOURCE_DESC,
        size: u64,
        alignment: u64,
        heap: usize,
        /// Console byte span and per-page sub-ranges (`larpcity/larp#1816`).
        bytes: u64,
        spans: Vec<([usize; 2], usize, usize)>,
    }
    let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS::default();
    // SAFETY: a plain query into a structure of the size given.
    let one_heap = unsafe {
        host.device.CheckFeatureSupport(
            D3D12_FEATURE_D3D12_OPTIONS,
            (&raw mut options).cast(),
            size_of::<D3D12_FEATURE_DATA_D3D12_OPTIONS>() as u32,
        )
    }
    .is_ok()
        && options.ResourceHeapTier.0 >= D3D12_RESOURCE_HEAP_TIER_2.0;
    // Tiles (module comment, "Tiled"): one heap of any resource, every tile
    // of a reserved texture mapped (3D textures need the third tier).
    let tier = options.TiledResourcesTier.0;
    let tiled = alias_tiled(crate::vendor::policy().tiled_alias_allowed, one_heap, tier);
    let mut ones: Vec<One> = Vec::new();
    let mut by_page: HashMap<[usize; 2], Vec<usize>> = HashMap::new();
    // Each member's pages, in address order, each once.
    let mut pages_of: Vec<Vec<[usize; 2]>> = Vec::new();
    for (&address, m) in members.range(range.0..range.1) {
        if !m.fits(placement, range.1) {
            continue;
        }
        // One the title gave no pages has no memory of the pool's.
        let mut its: Vec<[usize; 2]> = Vec::new();
        for page in under(address, m.end) {
            if !its.contains(&page) {
                its.push(page);
            }
        }
        if its.is_empty() {
            continue;
        }
        let (size, alignment) = if m.desc.Dimension == D3D12_RESOURCE_DIMENSION_BUFFER {
            (m.desc.Width.next_multiple_of(PAGE as u64), PAGE as u64)
        } else {
            // SAFETY: a plain query on a live device.
            let info = unsafe { host.device.GetResourceAllocationInfo(0, &[m.desc]) };
            if info.SizeInBytes == u64::MAX || info.Alignment == 0 {
                continue;
            }
            // What it takes made castable, where the host says: no less
            // than that; and laid out in tiles, where tiles are used.
            let castable = castable_info(host, &m.desc, &m.casts);
            let in_tiles = tiled.then(|| tiled_size(host, &m.desc)).flatten();
            (
                info.SizeInBytes.max(castable.map_or(0, |c| c.0)).max(in_tiles.unwrap_or(0)),
                info.Alignment.max(castable.map_or(0, |c| c.1)).max(PAGE as u64),
            )
        };
        for &page in &its {
            by_page.entry(page).or_default().push(ones.len());
        }
        pages_of.push(its);
        let first = pages.partition_point(|p| p.0 < address & !(PAGE - 1));
        let spans = pages[first..]
            .iter()
            .take_while(|p| p.0 < m.end)
            .map(|p| (p.1, address.max(p.0) - p.0, m.end.min(p.0 + PAGE) - p.0))
            .collect();
        ones.push(One {
            address,
            desc: m.desc,
            size,
            alignment,
            heap: if one_heap { 0 } else { kind(&m.desc) },
            bytes: (m.end - address) as u64,
            spans,
        });
    }
    let formats: Vec<_> = ones.iter().map(|o| o.desc.Format.0).collect();
    let mut shares = policy.sharing(&formats, &mut pages_of, &by_page, tiled);
    // Issue #215 / larpcity #1816 (hasmangreg, ivorycrayon): two alias-pool members
    // that share a console physical page usually overlap on only part of their bytes,
    // and the title reads retained bytes from the non-overlapping part even across an
    // UNDEFINED barrier. Allowing arbitrary host overlap overwrote those bytes and
    // produced bright red/blue/purple outlines along water edges and silhouettes over
    // water. Limit host overlap to each pair's common console bytes scaled to host size.
    //
    // PR #443 (rison1337, issues #295 / #322): even with exact guest page overlap,
    // the shoreline RGBA32F UAV and R11G11B10_FLOAT RT+UAV have incompatible opaque
    // native layouts when only partially overlapping. Keep them disjoint on both
    // the tiled (#5693) and placed packers.
    let limit_overlap = !tiled && alias_overlap_limit();
    let common_bytes = |a: &One, b: &One| -> u64 {
        let mut total = 0u64;
        for &(pa, a0, a1) in &a.spans {
            for &(pb, b0, b1) in &b.spans {
                if pa == pb && a1.min(b1) > a0.max(b0) {
                    total += (a1.min(b1) - a0.max(b0)) as u64;
                }
            }
        }
        total
    };
    let mut isolated = 0usize;
    for i in 0..ones.len() {
        for j in (i + 1)..ones.len() {
            if !shares[i][j] {
                continue;
            }
            let (a, b) = (&ones[i], &ones[j]);
            let conflict = if tiled {
                incompatible_tiled_2d_pair((&a.desc, a.bytes), (&b.desc, b.bytes), || common_bytes(a, b))
            } else {
                is_shoreline_float_pair(&a.desc, &b.desc)
                    && incompatible_float_alias((&a.desc, a.bytes), (&b.desc, b.bytes), common_bytes(a, b))
            };
            if !conflict {
                continue;
            }
            shares[i][j] = false;
            shares[j][i] = false;
            if tiled {
                // Detach the smaller partner from the shared page indices.
                // Later comparisons use spans, so we can clear its pages once here.
                let smaller = if a.size <= b.size { i } else { j };
                if !pages_of[smaller].is_empty() {
                    pages_of[smaller].clear();
                    isolated += 1;
                }
            }
        }
    }
    if isolated != 0 {
        tracing::info!(isolated, "alias pool: separated partially overlapping HDR textures in the tiled heap");
    }
    let common: Vec<Vec<u64>> = if limit_overlap {
        let mut on_page: HashMap<[usize; 2], Vec<(usize, usize, usize)>> = HashMap::new();
        for (i, one) in ones.iter().enumerate() {
            for &(page, lo, hi) in &one.spans {
                on_page.entry(page).or_default().push((i, lo, hi));
            }
        }
        let mut c = vec![vec![0u64; ones.len()]; ones.len()];
        for there in on_page.values() {
            for &(i, a0, a1) in there {
                for &(j, b0, b1) in there {
                    if i != j && a1.min(b1) > a0.max(b0) {
                        c[i][j] += (a1.min(b1) - a0.max(b0)) as u64;
                    }
                }
            }
        }
        c
    } else {
        Vec::new()
    };
    let heaps_n = if one_heap { 1 } else { 3 };
    let mut tile_maps: Vec<Option<Arc<[u32]>>> = vec![None; ones.len()];
    let (offsets, placed) = if tiled {
        // Tiles (module comment, "Tiled"): what cannot be reserved (depth
        // and stencil, which the host refuses in tiles; a 3D texture under
        // the third tier) is placed whole in the same heap
        // (larpcity/larp#5693).
        let whole: Vec<bool> = ones
            .iter()
            .map(|o| {
                (o.desc.Flags & D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL).0 != 0
                    || (o.desc.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE3D && tier < D3D12_TILED_RESOURCES_TIER_3.0)
            })
            .collect();
        let sizes: Vec<(u64, u64)> = ones.iter().map(|o| (o.size, o.alignment)).collect();
        let (offsets, maps, top) = tile_layout(&sizes, &whole, &pages_of, &shares);
        let mut placed: Vec<(u64, u64, usize)> =
            (0..ones.len()).filter(|&i| whole[i]).map(|i| (offsets[i], offsets[i] + ones[i].size, i)).collect();
        for (i, map) in maps.into_iter().enumerate() {
            tile_maps[i] = map.map(Into::into);
        }
        placed.push((0, top * PAGE as u64, usize::MAX));
        (offsets, vec![placed])
    } else if limit_overlap {
        // Largest first, each at the lowest offset (0, or the end of one
        // placed) where everything placed that it would overlap shares a page
        // with it, by no more than the common-byte limit above.
        let allow = |i: usize, j: usize| -> u64 {
            let (a, b) = (&ones[i], &ones[j]);
            let common = common[i][j];
            if incompatible_float_alias((&a.desc, a.bytes), (&b.desc, b.bytes), common) {
                return 0;
            }
            allowed_overlap(common, a.bytes, a.size, b.bytes, b.size)
        };
        let mut order: Vec<usize> = (0..ones.len()).collect();
        order.sort_by_key(|&i| (std::cmp::Reverse(ones[i].size), ones[i].address));
        let mut placed: Vec<Vec<(u64, u64, usize)>> = vec![Vec::new(); heaps_n];
        let mut ends: Vec<Vec<u64>> = vec![vec![0]; heaps_n];
        let mut offsets = vec![0u64; ones.len()];
        for &i in &order {
            let one = &ones[i];
            let there = &mut placed[one.heap];
            let at = ends[one.heap]
                .iter()
                .map(|&end| end.next_multiple_of(one.alignment))
                .find(|&at| {
                    there.iter().all(|&(from, to, j)| {
                        to <= at
                            || from >= at + one.size
                            || (shares[i][j] && to.min(at + one.size) - from.max(at) <= allow(i, j))
                    })
                })
                .unwrap_or(0);
            offsets[i] = at;
            there.push((at, at + one.size, i));
            let end = at + one.size;
            let ends = &mut ends[one.heap];
            if let Err(spot) = ends.binary_search(&end) {
                ends.insert(spot, end);
            }
        }
        // Opt in until the hardware and visual gates pass. Set LARP_UHD_PACK=0
        // to restrict the search to small pools, LARP_POOL_PACK=0 to roll back.
        static PACK: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
            std::env::var("LARP_POOL_PACK").is_ok_and(|v| v.trim() == "1")
        });
        static UHD: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| crate::enabled_by_default("LARP_UHD_PACK"));
        let large = ones.len() > 256 && ones.len() <= 1024 && *UHD;
        let size_ordered = (offsets, placed);
        if *PACK && (ones.len() <= 256 || large) {
            // The physical hint is each member's first console byte in
            // the pool's pages laid end to end (address order).
            let mut unique: Vec<[usize; 2]> = by_page.keys().copied().collect();
            unique.sort_unstable();
            let page_off: HashMap<[usize; 2], u64> =
                unique.iter().enumerate().map(|(k, &page)| (page, k as u64 * PAGE as u64)).collect();
            let phys_hint: Vec<u64> = ones
                .iter()
                .map(|o| {
                    o.spans
                        .iter()
                        .filter_map(|&(page, lo, _)| page_off.get(&page).map(|&base| base + lo as u64))
                        .min()
                        .unwrap_or(0)
                })
                .collect();
            let expanded: Vec<bool> = ones.iter().map(|o| o.size > o.bytes).collect();
            let packed: Vec<Packed> = ones
                .iter()
                .map(|o| Packed { size: o.size, alignment: o.alignment, heap: o.heap, address: o.address })
                .collect();
            multi_order_pack(&packed, heaps_n, &order, &phys_hint, &expanded, &shares, allow, large, size_ordered)
        } else {
            size_ordered
        }
    } else {
        let packed: Vec<Packed> = ones
            .iter()
            .map(|o| Packed { size: o.size, alignment: o.alignment, heap: o.heap, address: o.address })
            .collect();
        pack(&packed, &shares, heaps_n)
    };
    let flags: [D3D12_HEAP_FLAGS; 3] = if one_heap {
        [D3D12_HEAP_FLAG_NONE; 3]
    } else {
        [D3D12_HEAP_FLAG_ALLOW_ONLY_RT_DS_TEXTURES, D3D12_HEAP_FLAG_ALLOW_ONLY_NON_RT_DS_TEXTURES, D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS]
    };
    let protected_bytes = policy.protected_bytes(ones.iter().map(|o| (o.desc.Format.0, o.size)));
    if protected_bytes != 0 && policy.automatic {
        let memory = crate::cardmem::fresh_figures();
        if !policy.fits(memory, protected_bytes) {
            tracing::info!(protected_bytes, ?memory, "alias pool: isolated layout cannot confirm streaming headroom");
            return Err(Why::NoHeap);
        }
    }
    let mut heaps: Vec<ID3D12Heap> = Vec::new();
    let mut held = 0u64;
    for (n, there) in placed.iter().enumerate() {
        let (size, alignment) = heap_dimensions(there.iter().map(|&(_, end, i)| {
            // The tiled layout has a sentinel for the highest mapped tile.
            (end, ones.get(i).map_or(PAGE as u64, |o| o.alignment))
        }));
        let desc = D3D12_HEAP_DESC {
            SizeInBytes: size,
            Properties: D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
            Alignment: alignment,
            Flags: flags[n],
        };
        let mut heap: Option<ID3D12Heap> = None;
        // SAFETY: plain creation.
        let made = unsafe { host.device.CreateHeap(&desc, &mut heap) };
        let Some(heap) = made.as_ref().ok().and(heap) else {
            tracing::warn!(
                error = ?made.err(),
                bytes = desc.SizeInBytes,
                "alias pool: could not allocate the shared heap"
            );
            return Err(Why::NoHeap);
        };
        crate::hostmem::heap(crate::hostmem::Pool::AliasPool, &heap);
        crate::host::name(&heap, || format!("the alias pool {:#x}+{:#x}, heap {n}", range.0, range.1 - range.0));
        // larpcity #3789 / #4650: the pool's members are the title's render targets and
        // depth buffers. Left at WDDM's default priority on cards under 10 GiB, this heap
        // (about 0.5 GiB) is the first thing the system moves to PC memory when a new heap
        // needs room, and the wait for the card then stays at ~100 ms a frame (#4650:
        // 25.9 -> 7.7 fps without it, 26.5 -> 18-20 fps with it). Keep it at HIGH, as
        // LarpCity does since v1.3.1-rc.2 (`LARP_RESIDENCY_ALIAS_POOL`, default on, `0`
        // turns it off).
        if alias_pool_high()
            && let Ok(dev1) = host.device.cast::<ID3D12Device1>()
            && let Ok(pageable) = heap.cast::<ID3D12Pageable>()
        {
            let objects = [Some(pageable)];
            let priorities = [D3D12_RESIDENCY_PRIORITY_HIGH];
            // SAFETY: single valid heap pageable and matching priority pointer.
            let _ = unsafe { dev1.SetResidencyPriority(1, objects.as_ptr(), priorities.as_ptr()) };
        }
        held += desc.SizeInBytes;
        heaps.push(heap);
    }
    let own: u64 = ones.iter().map(|o| o.size).sum();
    COUNT[LAID_OUT].fetch_add(1, Relaxed);
    LAST[0].store(ones.len() as u64, Relaxed);
    LAST[1].store(own, Relaxed);
    LAST[2].store(held, Relaxed);
    // Once a layout (a few a run): at info, as the card memory summary.
    tracing::info!(
        own_formats = ?policy.own, whole_formats = ?policy.whole, minimum = policy.min, protected_bytes,
        "alias pool: {:#x}+{:#x} laid out on the host: {} members of {} with pages under them, {} MB with memory of its \
         own each, {} MB in {} heap(s) of {} (the title's pages: {} MB), members overlapping only where the title has \
         them share a page",
        range.0,
        range.1 - range.0,
        ones.len(),
        members.range(range.0..range.1).count(),
        own >> 20,
        held >> 20,
        heaps.len(),
        if tiled { "tiles" } else { "placed resources" },
        (by_page.len() * PAGE) >> 20,
    );
    let places = ones
        .iter()
        .zip(tile_maps)
        .enumerate()
        .map(|(i, (o, tiles))| (o.address, Place { heap: o.heap, offset: offsets[i], desc: o.desc, tiles }))
        .collect();
    static NEXT_ID: AtomicU64 = AtomicU64::new(1);
    let id = NEXT_ID.fetch_update(Relaxed, Relaxed, |n| n.checked_add(1)).expect("layout IDs exhausted");
    Ok(Layout { id, range, placement, heaps, places, released: HashSet::new() })
}

/// The layout of a heap of tiles for members of `sizes` (bytes, alignment),
/// the title's pages under each (`pages_of`, in address order, each once)
/// and which share a page (`shares`): each member's offset (of one placed
/// `whole`, else 0), each other one's heap tile for each of its tiles, and
/// the heap's tiles.
///
/// Exact-page packing adapted from recompdev/tequila 49973e7 / 56824e2
/// (GPL-3.0). Place contiguous members first. An occupied tile can be
/// reused only for the very same guest page, even between two whole
/// members. Host expansion and detached members have no page to share.
fn tile_layout(
    sizes: &[(u64, u64)],
    whole: &[bool],
    pages_of: &[Vec<[usize; 2]>],
    shares: &[Vec<bool>],
) -> (Vec<u64>, Vec<Option<Vec<u32>>>, u64) {
    let tile = PAGE as u64;
    let n = sizes.len();
    let tiles_of = |i: usize| sizes[i].0.div_ceil(tile) as usize;
    // Only whole members need a placement search. After that, the first
    // occurrence of a page is its canonical tile for reserved resources.
    let mut index: HashMap<[usize; 2], u32> = HashMap::new();
    let mut on: Vec<Vec<usize>> = Vec::new();
    let mut offsets = vec![0u64; n];
    let mut wholes: Vec<usize> = (0..n).filter(|&i| whole[i]).collect();
    wholes.sort_by_key(|&i| (std::cmp::Reverse(sizes[i].0), i));
    for i in wholes {
        let (count, step) = (tiles_of(i), (sizes[i].1 / tile).max(1) as usize);
        let pages = &pages_of[i];
        let takes = |at: usize| {
            (0..count).all(|k| {
                let t = at + k;
                on.get(t).is_none_or(|there| {
                    there.iter().all(|&j| {
                        // Two missing pages are private tails, never a match.
                        let other = t - (offsets[j] / tile) as usize;
                        shares[i][j] && pages.get(k).is_some_and(|p| pages_of[j].get(other) == Some(p))
                    })
                })
            })
        };
        let mut at = 0;
        while !takes(at) {
            at += step;
        }
        if on.len() < at + count {
            on.resize(at + count, Vec::new());
        }
        for k in 0..count {
            on[at + k].push(i);
            if let Some(&page) = pages.get(k) {
                index.entry(page).or_insert((at + k) as u32);
            }
        }
        offsets[i] = at as u64 * tile;
    }
    // Policy and format exclusions have detached a partner by clearing
    // its pages. Every remaining distinct page gets its own tile, in
    // deterministic page order, even if another page of the pair overlaps.
    let mut rest = Vec::new();
    for i in (0..n).filter(|&i| !whole[i]) {
        rest.extend(pages_of[i].iter().take(tiles_of(i)).filter(|p| !index.contains_key(*p)).copied());
    }
    rest.sort_unstable();
    rest.dedup();
    let mut top = on.len() as u32;
    for page in rest {
        index.insert(page, top);
        top += 1;
    }
    let mut maps = vec![None; n];
    for i in (0..n).filter(|&i| !whole[i]) {
        let mut map = Vec::with_capacity(tiles_of(i));
        map.extend(pages_of[i].iter().take(tiles_of(i)).map(|p| index[p]));
        while map.len() < tiles_of(i) {
            map.push(top);
            top += 1;
        }
        maps[i] = Some(map);
    }
    (offsets, maps, u64::from(top))
}

/// A member (or its tiles of its own) as [`pack`] lays it out.
struct Packed {
    size: u64,
    alignment: u64,
    heap: usize,
    address: usize,
}

/// The offsets of `ones` in `heaps_n` heaps, and each heap's members (from,
/// to, member): largest first, each at the lowest offset (0, or the end of
/// one placed) where everything placed that it would overlap shares a page
/// with it (`shares`). Those of no bytes are left at 0, in no heap.
fn pack(ones: &[Packed], shares: &[Vec<bool>], heaps_n: usize) -> (Vec<u64>, Vec<Vec<(u64, u64, usize)>>) {
    let mut order: Vec<usize> = (0..ones.len()).filter(|&i| ones[i].size > 0).collect();
    order.sort_by_key(|&i| (std::cmp::Reverse(ones[i].size), ones[i].address));
    let mut placed: Vec<Vec<(u64, u64, usize)>> = vec![Vec::new(); heaps_n];
    let mut ends: Vec<Vec<u64>> = vec![vec![0]; heaps_n];
    let mut offsets = vec![0u64; ones.len()];
    for &i in &order {
        let one = &ones[i];
        let there = &mut placed[one.heap];
        let at = ends[one.heap]
            .iter()
            .map(|&end| end.next_multiple_of(one.alignment))
            .find(|&at| there.iter().all(|&(from, to, j)| to <= at || from >= at + one.size || shares[i][j]))
            .unwrap_or(0);
        offsets[i] = at;
        there.push((at, at + one.size, i));
        let end = at + one.size;
        let ends = &mut ends[one.heap];
        if let Err(spot) = ends.binary_search(&end) {
            ends.insert(spot, end);
        }
    }
    (offsets, placed)
}

// Adapted from nerofrizzy/Whiskey 86cb4e1 via recompdev/tequila 49973e7 (GPL-3.0).
/// A heap's members: (from, to, member).
type Heaps = Vec<Vec<(u64, u64, usize)>>;

/// Use the same page and alignment rounding to score and allocate heaps.
fn heap_dimensions(members: impl Iterator<Item = (u64, u64)>) -> (u64, u64) {
    let page = PAGE as u64;
    let (top, alignment) = members.fold((page, page), |(top, align), (end, a)| (top.max(end), align.max(a)));
    (top.next_multiple_of(page).next_multiple_of(alignment), alignment)
}

fn heaps_bytes(ones: &[Packed], placed: &Heaps) -> u64 {
    placed.iter().map(|there| {
        heap_dimensions(there.iter().map(|&(_, end, i)| (end, ones[i].alignment))).0
    }).sum()
}

/// Whether in `placed` every member is on its alignment and every two
/// members overlap by no more than `allow`, and only where `shares` permits.
fn layout_respects(
    ones: &[Packed],
    offsets: &[u64],
    placed: &Heaps,
    shares: &[Vec<bool>],
    allow: impl Fn(usize, usize) -> u64,
) -> bool {
    placed.iter().all(|there| {
        there.iter().enumerate().all(|(k, &(a0, a1, i))| {
            offsets[i] == a0
                && a0 % ones[i].alignment.max(1) == 0
                && there[k + 1..].iter().all(|&(b0, b1, j)| {
                    let overlap = a1.min(b1).saturating_sub(a0.max(b0));
                    overlap == 0 || (shares[i][j] && shares[j][i] && overlap <= allow(i, j).min(allow(j, i)))
                })
        })
    })
}

/// Placed alias-pool packing in several orders (`LARP_POOL_PACK`, up to
/// 256 members; `LARP_UHD_PACK`, up to 1024; ported from VODKA v0.7.1),
/// each member at the lowest aligned offset where it overlaps everything
/// placed by no more than `allow` and only what it `shares` a page with
/// ([`pack_offset`]). The layout whose heaps come to the fewest bytes is
/// kept, `fallback` (the size-ordered one made before) unless one is
/// strictly smaller; every candidate is checked against the same limits
/// ([`layout_respects`]) before it can be kept.
#[allow(clippy::too_many_arguments)]
fn multi_order_pack(
    ones: &[Packed],
    heaps_n: usize,
    by_size: &[usize],
    phys_hint: &[u64],
    expanded: &[bool],
    shares: &[Vec<bool>],
    allow: impl Fn(usize, usize) -> u64,
    large: bool,
    fallback: (Vec<u64>, Heaps),
) -> (Vec<u64>, Heaps) {
    let n = ones.len();
    let mut candidates = Vec::new();
    let mut run = |order: &[usize], hinted: bool| -> (Vec<u64>, Heaps) {
        let mut placed: Heaps = vec![Vec::new(); heaps_n];
        let mut offsets = vec![0u64; n];
        for &i in order {
            let one = &ones[i];
            let there = &mut placed[one.heap];
            let hint = hinted.then(|| phys_hint[i]);
            let at = pack_offset(one.size, one.alignment, hint, there, &mut candidates, |j| shares[i][j], |j| allow(i, j));
            offsets[i] = at;
            there.push((at, at + one.size, i));
        }
        (offsets, placed)
    };
    let mut trials: Vec<((Vec<u64>, Heaps), &'static str)> = Vec::new();
    trials.push((run(by_size, false), "size"));
    let mut by_phys: Vec<usize> = (0..n).collect();
    by_phys.sort_by_key(|&i| (expanded[i], phys_hint[i], std::cmp::Reverse(ones[i].size), ones[i].address));
    trials.push((run(&by_phys, true), "physical"));
    by_phys.sort_by_key(|&i| (expanded[i], std::cmp::Reverse(ones[i].size), phys_hint[i], ones[i].address));
    trials.push((run(&by_phys, true), "physical, largest first"));
    // Hard-to-place members first: each strategy re-sorts the last order
    // (stably), as the reference does.
    let mut order = by_size.to_vec();
    order.sort_by_key(|&i| std::cmp::Reverse(ones[i].alignment));
    let strategies = if large && n > 256 { 7 } else { 3 };
    for strategy in 0..strategies {
        match strategy {
            1 => order.sort_by_cached_key(|&i| shares[i].iter().filter(|&&b| b).count()),
            2 => order.sort_by_key(|&i| phys_hint[i]),
            3 => order.sort_by_key(|&i| std::cmp::Reverse(phys_hint[i])),
            4 => order.sort_by_key(|&i| ones[i].address),
            5 => order.sort_by_key(|&i| std::cmp::Reverse(ones[i].address)),
            6 => order.sort_by_cached_key(|&i| {
                // Large, poorly shareable members have the fewest options.
                let others = shares[i].iter().filter(|&&b| b).count() as u64;
                std::cmp::Reverse((ones[i].size / (1 + others), ones[i].size))
            }),
            _ => {}
        }
        trials.push((run(&order, false), "alignment/sharing"));
    }
    let before = heaps_bytes(ones, &fallback.1);
    let mut best = fallback;
    let mut best_total = before;
    let mut kind = "size (greedy)";
    for (trial, name) in trials {
        let bytes = heaps_bytes(ones, &trial.1);
        if bytes < best_total {
            if layout_respects(ones, &trial.0, &trial.1, shares, &allow) {
                best = trial;
                best_total = bytes;
                kind = name;
            } else {
                // (Never expected: `pack_offset` places under the same limits.)
                tracing::warn!(order = name, "alias pool packing: a candidate broke the overlap limits; not used");
            }
        }
    }
    tracing::info!(members = n, before, best_total, saved = before - best_total, order = kind, "alias pool packing");
    best
}

/// The lowest `alignment`-aligned offset for a member of `size` bytes that
/// overlaps every placed `(from, to, j)` by no more than `allow(j)`, and
/// only those it `shares` a page with (ported from VODKA v0.7.1). With
/// `phys_hint` (from the console's page map laid end to end), the hint on
/// its alignment is tried first, up then down, so staggered console
/// members keep their console layout where that is allowed.
fn pack_offset(
    size: u64,
    alignment: u64,
    phys_hint: Option<u64>,
    there: &[(u64, u64, usize)],
    candidates: &mut Vec<(u64, u64)>,
    shares: impl Fn(usize) -> bool,
    allow: impl Fn(usize) -> u64,
) -> u64 {
    let align = alignment.max(1);
    let fits = |at: u64| {
        there.iter().all(|&(from, to, j)| {
            to <= at || from >= at + size || (shares(j) && to.min(at + size) - from.max(at) <= allow(j))
        })
    };
    if let Some(hint) = phys_hint {
        let up = hint.next_multiple_of(align);
        if fits(up) {
            return up;
        }
        let down = (hint / align) * align;
        if down != up && fits(down) {
            return down;
        }
    }
    // Each placed [from, to) excludes one interval of starts: the overlap
    // passes `a` exactly when both lengths pass `a`, start + size > from + a
    // and start < to - a. One sweep over those intervals, sorted, finds
    // the first aligned start in none of them.
    candidates.clear();
    for &(from, to, j) in there {
        let a = if shares(j) { allow(j) } else { 0 };
        if a < size && a < to - from {
            candidates.push(((from + a + 1).saturating_sub(size), to - a));
        }
    }
    candidates.sort_unstable();
    let mut at = 0;
    for &(start, end) in candidates.iter() {
        if at < start {
            break;
        }
        if at < end {
            at = end.next_multiple_of(align);
        }
    }
    debug_assert!(fits(at));
    at
}

/// The size and alignment of a texture of `desc` made castable to `casts`,
/// where there are any and the host has the call that says.
fn castable_info(host: &crate::host::Host, desc: &D3D12_RESOURCE_DESC, casts: &[u32]) -> Option<(u64, u64)> {
    use windows::Win32::Graphics::Direct3D12::{D3D12_MIP_REGION, D3D12_RESOURCE_DESC1, ID3D12Device12};
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT;
    use windows::core::Interface;
    if casts.is_empty() {
        return None;
    }
    let device: ID3D12Device12 = host.device.cast().ok()?;
    let desc1 = D3D12_RESOURCE_DESC1 {
        Dimension: desc.Dimension,
        Alignment: desc.Alignment,
        Width: desc.Width,
        Height: desc.Height,
        DepthOrArraySize: desc.DepthOrArraySize,
        MipLevels: desc.MipLevels,
        Format: desc.Format,
        SampleDesc: desc.SampleDesc,
        Layout: desc.Layout,
        Flags: desc.Flags,
        SamplerFeedbackMipRegion: D3D12_MIP_REGION::default(),
    };
    let formats: Vec<DXGI_FORMAT> = casts.iter().map(|&f| DXGI_FORMAT(f as i32)).collect();
    let (count, list) = (formats.len() as u32, formats.as_ptr());
    // SAFETY: one description, its one list of `count` formats.
    let info = unsafe { device.GetResourceAllocationInfo3(0, 1, &desc1, Some(&count), Some(&list), None) };
    (info.SizeInBytes != u64::MAX && info.Alignment != 0).then_some((info.SizeInBytes, info.Alignment))
}

/// The diagnostics report's line.
#[cfg(feature = "diagnostics")]
pub(crate) fn report() {
    let c: [u64; COUNTS] = std::array::from_fn(|i| COUNT[i].load(Relaxed));
    let members = state().as_ref().map_or(0, |s| s.members.len());
    tracing::debug!(
        "memory of the alias pool, shared on the host (on: {}): {members} title objects in it now; layouts made {}, the last \
         of {} members, {} MB with memory of its own each, {} MB in its heaps; host copies placed in a heap since the start: \
         {} textures, {} buffers; made with memory of their own: {} not in the layout (made after it), {} of another \
         description than laid out, {} whose placement the host refused, {} with more tiles than laid out (each \
         expected 0); layouts put off because the pages' table was busy {}, heaps refused {}",
        u8::from(crate::cardmem::share_pool()),
        c[LAID_OUT],
        LAST[0].load(Relaxed),
        LAST[1].load(Relaxed) >> 20,
        LAST[2].load(Relaxed) >> 20,
        c[PLACED_TEXTURES],
        c[PLACED_BUFFERS],
        c[LATE],
        c[UNLIKE],
        c[REFUSED],
        c[MORE_TILES],
        c[BUSY],
        c[NO_HEAP],
    );
}

/// Even an explicit opt-in needs a mixed heap and Tier 2 tiled resources.
fn alias_tiled(allowed: bool, one_heap: bool, tier: i32) -> bool {
    allowed && one_heap && tier >= D3D12_TILED_RESOURCES_TIER_2.0
}

/// Whether the alias pool's heaps are kept at `D3D12_RESIDENCY_PRIORITY_HIGH`
/// (`LARP_RESIDENCY_ALIAS_POOL`: unset or anything but `0` is on), on every card.
fn alias_pool_high() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var_os("LARP_RESIDENCY_ALIAS_POOL")
            .is_none_or(|v| v.to_str().map(str::trim) != Some("0"));
        tracing::info!(on, "alias pool: heaps at HIGH residency priority (LARP_RESIDENCY_ALIAS_POOL)");
        on
    })
}

/// Whether alias-pool host overlaps are bounded to each pair's common console bytes
/// (`LARP_ALIAS_OVERLAP_LIMIT`: unset or anything but `0` is on; issue #215 / larpcity #1816).
fn alias_overlap_limit() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var_os("LARP_ALIAS_OVERLAP_LIMIT")
            .is_none_or(|v| v.to_str().map(str::trim) != Some("0"));
        tracing::info!(on, "alias pool: common-byte overlap limit (LARP_ALIAS_OVERLAP_LIMIT)");
        on
    })
}

/// Quick format/dimension/flag check for the shoreline RGBA32F UAV and
/// R11G11B10_FLOAT RT+UAV pair (PR #443, rison1337; issues #295 / #322).
fn is_shoreline_float_pair(a: &D3D12_RESOURCE_DESC, b: &D3D12_RESOURCE_DESC) -> bool {
    use windows::Win32::Graphics::Direct3D12::{
        D3D12_RESOURCE_DIMENSION_TEXTURE2D, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
    };
    use windows::Win32::Graphics::Dxgi::Common::{
        DXGI_FORMAT_R11G11B10_FLOAT, DXGI_FORMAT_R32G32B32A32_FLOAT,
    };
    let (storage, target) = match (a.Format, b.Format) {
        (DXGI_FORMAT_R32G32B32A32_FLOAT, DXGI_FORMAT_R11G11B10_FLOAT) => (a, b),
        (DXGI_FORMAT_R11G11B10_FLOAT, DXGI_FORMAT_R32G32B32A32_FLOAT) => (b, a),
        _ => return false,
    };
    storage.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D
        && target.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D
        && storage.Flags == D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS
        && target.Flags == (D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET | D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS)
}

/// The shoreline pass writes an RGBA32F UAV (691c456b95e4519f) and later
/// samples it (ee153b918d4ef2c9). A packed-float render target aliases
/// part of it on the console. On D3D12 those textures have opaque native
/// layouts: even matching the guest page offsets left a blue fringe (#322).
fn incompatible_float_alias(
    (a, bytes_a): (&D3D12_RESOURCE_DESC, u64),
    (b, bytes_b): (&D3D12_RESOURCE_DESC, u64),
    common: u64,
) -> bool {
    if common >= bytes_a && common >= bytes_b {
        return false;
    }
    is_shoreline_float_pair(a, b)
}

/// Cross-format HDR writes through partially shared tiles can leave bright
/// fringes on foliage and water (#729, adwen-007). Check the descriptors
/// before walking the page spans. Only equal-sized allocations can fully overlap.
fn incompatible_tiled_2d_pair(
    (a, bytes_a): (&D3D12_RESOURCE_DESC, u64),
    (b, bytes_b): (&D3D12_RESOURCE_DESC, u64),
    common: impl FnOnce() -> u64,
) -> bool {
    use windows::Win32::Graphics::Direct3D12::{
        D3D12_RESOURCE_DIMENSION_TEXTURE2D, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
        D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
    };
    use windows::Win32::Graphics::Dxgi::Common::{
        DXGI_FORMAT_R11G11B10_FLOAT, DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_FORMAT_R32G32B32A32_FLOAT,
    };
    if a.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D || b.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D {
        return false;
    }
    if a.Format == b.Format {
        return false;
    }
    let rw = D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET | D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
    let is_hdr_float_rw = |d: &D3D12_RESOURCE_DESC| {
        (d.Flags & rw).0 != 0
            && matches!(
                d.Format,
                DXGI_FORMAT_R11G11B10_FLOAT
                    | DXGI_FORMAT_R16G16B16A16_FLOAT
                    | DXGI_FORMAT_R32G32B32A32_FLOAT
            )
    };
    is_hdr_float_rw(a) && is_hdr_float_rw(b) && (bytes_a != bytes_b || common() < bytes_a)
}

/// Maximum host byte overlap allowed between two alias-pool members that share `common`
/// console bytes, scaled to the smaller of each member's host size fraction.
fn allowed_overlap(common: u64, bytes_a: u64, size_a: u64, bytes_b: u64, size_b: u64) -> u64 {
    let scaled = |bytes: u64, size: u64| {
        (common.min(bytes) as u128 * size as u128 / bytes.max(1) as u128) as u64
    };
    scaled(bytes_a, size_a).min(scaled(bytes_b, size_b))
}

#[cfg(test)]
mod alias_policy_tests {
    use super::*;
    use crate::cardmem::Figures;

    fn fixture(policy: AliasPolicy, tiled: bool) -> (Vec<Vec<[usize; 2]>>, Vec<Vec<bool>>) {
        // The first two share all their pages. The third shares only
        // one, and the last is disjoint from all the others.
        let mut pages = vec![
            vec![[0, 1], [0, 2]],
            vec![[0, 1], [0, 2]],
            vec![[0, 2], [0, 3]],
            vec![[1, 2]],
        ];
        let mut by_page = HashMap::new();
        for (i, here) in pages.iter().enumerate() {
            for &page in here {
                by_page.entry(page).or_insert_with(Vec::new).push(i);
            }
        }
        let shares = policy.sharing(&[26, 10, 28, 28], &mut pages, &by_page, tiled);
        (pages, shares)
    }

    #[test]
    fn tiled_opt_in_never_bypasses_hardware_requirements() {
        let tier = D3D12_TILED_RESOURCES_TIER_2.0;
        assert!(!alias_tiled(false, true, tier));
        assert!(!alias_tiled(true, false, tier));
        assert!(!alias_tiled(true, true, tier - 1));
        assert!(alias_tiled(true, true, tier));
        assert!(alias_tiled(true, true, D3D12_TILED_RESOURCES_TIER_3.0));
    }

    #[test]
    fn water_copy_is_disjoint_in_placed_and_tiled_layouts() {
        let policy = AliasPolicy::new(None, None, None);
        assert_eq!(policy.own, [26]);
        assert!(policy.automatic);
        let p = PAGE as u64;
        let (_, placed) = fixture(policy.clone(), false);
        assert!(placed[0].iter().all(|&v| !v));
        assert!(placed.iter().all(|row| !row[0]));
        assert!(placed[1][2] && placed[2][1]);
        let sizes = [(2 * p, p), (2 * p, p), (2 * p, p), (p, p)];
        let packed: Vec<_> = sizes.iter().enumerate().map(|(address, &(size, alignment))| {
            Packed { size, alignment, heap: 0, address }
        }).collect();
        let (offsets, _) = pack(&packed, &placed, 1);
        assert_eq!(offsets, [0, 2 * p, 2 * p, 4 * p]);
        let (pages, tiled) = fixture(policy, true);
        assert_eq!(tiled, placed);
        for whole in [[false; 4], [false, true, false, false], [true, false, false, false]] {
            let (offsets, maps, _) = tile_layout(&sizes, &whole, &pages, &tiled);
            let tiles = |i: usize| {
                maps[i].clone().unwrap_or_else(|| {
                    let from = (offsets[i] / p) as u32;
                    (from..from + (sizes[i].0 / p) as u32).collect()
                })
            };
            let water = tiles(0);
            for i in 1..4 {
                assert!(tiles(i).iter().all(|t| !water.contains(t)));
            }
        }
    }

    #[test]
    fn empty_own_restores_sharing_and_explicit_lists_override_the_default() {
        let (pages, baseline) = fixture(AliasPolicy::new(Some(""), None, None), true);
        assert!(pages.iter().all(|p| !p.is_empty()));
        assert!(baseline[0][1] && baseline[0][2] && baseline[1][2]);
        assert!(baseline[3].iter().all(|&v| !v));
        let policy = AliasPolicy::new(Some("10, 28  invalid"), Some("26"), None);
        assert_eq!(policy.own, [10, 28]);
        let (_, shares) = fixture(policy, true);
        assert!(shares.iter().flatten().all(|&v| !v));
        let (_, forced) = fixture(AliasPolicy::new(Some("26"), Some("26"), Some("0")), true);
        assert!(!forced[0][1] && forced[1][2]);
    }

    #[test]
    fn whole_and_fraction_thresholds_use_the_original_guest_page_counts() {
        let (pages, shares) = fixture(AliasPolicy::new(Some(""), Some("26"), None), true);
        assert!(shares[0][1] && !shares[0][2] && shares[1][2]);
        assert!(pages[0].is_empty() || pages[2].is_empty());
        for (setting, partial) in [("0.5", true), ("0.51", false), ("2", false), ("-1", true), ("NaN", true)] {
            let (_, shares) = fixture(AliasPolicy::new(Some(""), None, Some(setting)), true);
            assert!(shares[0][1]);
            assert_eq!(shares[0][2], partial);
            assert_eq!(shares[1][2], partial);
            assert!(shares[3].iter().all(|&v| !v));
        }
    }

    #[test]
    fn automatic_isolation_keeps_streaming_reserve_on_an_eight_gib_card() {
        let auto = AliasPolicy::new(None, None, None);
        let memory = Figures { system: 8 << 30, budget: 7 << 30, used: 5 << 30 };
        let room = memory.target() - memory.used - memory.reserve();
        let members = [(28, 2 << 30), (26, 32 << 20), (10, 1 << 30), (26, 16 << 20)];
        let protected = auto.protected_bytes(members.into_iter());
        assert_eq!(protected, 48 << 20);
        assert!(auto.fits(Some(memory), protected));
        assert!(!auto.fits(Some(memory), members.iter().map(|m| m.1).sum()));
        assert!(!auto.fits(Some(Figures { used: memory.used + room - protected + 1, ..memory }), protected));
        assert!(auto.fits(Some(memory), room));
        assert!(!auto.fits(Some(memory), room + 1));
        assert!(!auto.fits(Some(Figures { used: 8 << 30, ..memory }), 1));
        assert!(!auto.fits(None, 1));
        let forced = AliasPolicy::new(Some("26"), None, None);
        assert!(forced.fits(None, 1));
    }
}

#[cfg(test)]
mod reset_tests {
    use super::*;

    fn layout(id: u64, placement: u64) -> Layout {
        let place = Place { heap: 0, offset: 0, desc: buffer_desc(PAGE as u64), tiles: None };
        Layout {
            id, placement, range: (0, PAGE), heaps: Vec::new(),
            places: HashMap::from([(0, place)]), released: HashSet::new(),
        }
    }

    fn member_of(object: usize, id: u64) -> Member {
        Member {
            object, placement: 1, layout: Some(id), end: PAGE,
            desc: buffer_desc(PAGE as u64), casts: Box::default(),
        }
    }

    #[test]
    fn reset_views_require_both_recording_grace_and_completed_submissions() {
        let mut reset = ResetViews::default();
        reset.enqueue([42], 10);
        assert!(reset.take(12, (50, 50)).is_none());
        assert!(reset.take(13, (60, 59)).is_none());
        assert_eq!(reset.take(14, (60, 60)), Some(HashSet::from([42])));
        assert!(reset.take(15, (61, 61)).is_none());
    }

    #[test]
    fn rapid_resets_and_retries_extend_grace_even_for_duplicate_keys() {
        let mut reset = ResetViews::default();
        let next = (1 << 32) | 11;
        reset.enqueue([11, next], 10);
        reset.enqueue([11, 11], 12);
        reset.enqueue([next], 11);
        assert!(reset.take(14, (60, 60)).is_none());
        assert_eq!(reset.take(15, (60, 60)), Some(HashSet::from([11, next])));
        reset.enqueue([11], u64::MAX - 1);
        assert!(reset.take(u64::MAX - 1, (61, 61)).is_none());
        assert_eq!(reset.take(u64::MAX, (61, 61)), Some(HashSet::from([11])));
    }

    #[test]
    fn a_cut_retires_without_another_placement_and_late_drop_starts_new_grace() {
        let mut s = State::default();
        let mut retired = Vec::new();
        let mut member = member_of(17, 7);
        member.layout = None;
        assert!(!member.fits(2, PAGE));
        assert!(!member.fits(1, PAGE - 1));
        s.add_member(0, member, true);
        s.publish(layout(7, 1));
        assert_eq!(s.members[&0].layout, Some(7));
        s.release_views(7, vec![42, 42], 9);
        s.prune(1, &[(0, PAGE)], 10, true, &mut retired);
        assert!(retired.is_empty() && s.reset.keys.is_empty());
        s.prune(1, &[(0, PAGE - 1)], 11, true, &mut retired);
        assert_eq!(retired.len(), 1);
        assert!(s.layouts.is_empty());
        assert_eq!(s.reset.take(14, (30, 30)), Some(HashSet::from([42])));
        let id = s.remove_member(17, 0).unwrap();
        assert!(s.remove_member(17, 0).is_none());
        s.release_views(id, vec![43], 15);
        assert!(s.reset.take(17, (35, 35)).is_none());
        assert_eq!(s.reset.take(18, (35, 35)), Some(HashSet::from([43])));
    }

    #[test]
    fn replacement_and_eviction_during_lookup_cannot_capture_the_new_layout() {
        let mut s = State::default();
        s.layouts.push(layout(1, 1));
        s.add_member(0, member_of(10, 1), true);
        s.add_member(0, member_of(11, 1), true);
        let id = s.remove_member(10, 0).unwrap();
        assert_eq!(s.members[&0].object, 11);
        // STATE is unlocked for descriptor lookup. Even the address and
        // placement of a newly published layout can match the old ones.
        s.prune(1, &[], 7, true, &mut Vec::new());
        s.layouts.push(layout(2, 1));
        s.add_member(0, member_of(12, 2), true);
        s.release_views(id, vec![100], 8);
        assert_eq!(s.remove_member(11, 0), Some(1));
        assert!(s.remove_member(11, 0).is_none());
        assert_eq!(s.remove_member(12, 0), Some(2));
        s.release_views(2, vec![200], 9);
        assert_eq!(s.layouts[0].released, HashSet::from([200]));
        assert_eq!(s.reset.keys, HashSet::from([100]));
        assert!(s.late.is_empty());
    }

    #[test]
    fn tracking_is_bounded_by_outstanding_objects_and_optional() {
        for track in [false, true] {
            let mut s = State::default();
            for i in 1..=128 {
                s.layouts.push(layout(i, 1));
                s.add_member(0, member_of(1, i), track);
                s.add_member(0, member_of(2, i), track);
                s.prune(2, &[(0, PAGE)], i, track, &mut Vec::new());
                assert_eq!(s.late.len(), if track { 2 } else { 0 });
                for object in [1, 2] {
                    assert_eq!(s.remove_member(object, 0), track.then_some(i));
                }
                assert!(s.members.is_empty() && s.late.is_empty());
            }
            s.add_member(0, member_of(3, 1), track);
            s.remove_member(3, 0);
            assert!(s.members.is_empty());
        }
    }
}

#[cfg(test)]
mod overlap_tests {
    use super::{allowed_overlap, incompatible_float_alias, incompatible_tiled_2d_pair, tile_layout, PAGE};

    #[test]
    fn shoreline_float_views_cannot_share_a_partial_allocation() {
        use windows::Win32::Graphics::Direct3D12::*;
        use windows::Win32::Graphics::Dxgi::Common::*;
        let storage = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Format: DXGI_FORMAT_R32G32B32A32_FLOAT,
            Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            ..Default::default()
        };
        let target = D3D12_RESOURCE_DESC {
            Format: DXGI_FORMAT_R11G11B10_FLOAT,
            Flags: storage.Flags | D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
            ..storage
        };
        let full = 4 << 20;
        let part = 960 << 10;
        assert!(incompatible_float_alias((&storage, full), (&target, part), part));
        assert!(incompatible_float_alias((&target, part), (&storage, full), part));
        assert!(!incompatible_float_alias((&storage, full), (&target, full), full));
        assert!(incompatible_tiled_2d_pair((&storage, full), (&target, part), || part));
        assert!(!incompatible_tiled_2d_pair((&storage, full), (&target, full), || full));
        let mask = D3D12_RESOURCE_DESC { Format: DXGI_FORMAT_R8_UNORM, ..target };
        assert!(!incompatible_float_alias((&storage, full), (&mask, part), part));
        let sampled = D3D12_RESOURCE_DESC { Flags: D3D12_RESOURCE_FLAG_NONE, ..target };
        assert!(!incompatible_float_alias((&storage, full), (&sampled, part), part));
    }

    #[test]
    fn tiled_hdr_float_cross_format_pairs_cannot_partially_alias() {
        use windows::Win32::Graphics::Direct3D12::*;
        use windows::Win32::Graphics::Dxgi::Common::*;
        let hdr16 = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
            Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
            ..Default::default()
        };
        let hdr11 = D3D12_RESOURCE_DESC {
            Format: DXGI_FORMAT_R11G11B10_FLOAT,
            Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            ..hdr16
        };
        let hdr32 = D3D12_RESOURCE_DESC {
            Format: DXGI_FORMAT_R32G32B32A32_FLOAT,
            Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            ..hdr16
        };
        let full = 4 << 20;
        let part = 1 << 20;
        assert!(incompatible_tiled_2d_pair((&hdr16, full), (&hdr11, part), || panic!("unequal sizes")));
        assert!(incompatible_tiled_2d_pair((&hdr11, part), (&hdr16, full), || part));
        assert!(incompatible_tiled_2d_pair((&hdr32, full), (&hdr16, part), || part));
        assert!(incompatible_tiled_2d_pair((&hdr32, full), (&hdr11, full), || part));
        // Full overlap or same-format pairs are still allowed to share tiles.
        assert!(!incompatible_tiled_2d_pair((&hdr16, full), (&hdr11, full), || full));
        assert!(!incompatible_tiled_2d_pair((&hdr16, full), (&hdr16, part), || part));
        // HDR paired with non-HDR UNORM stays shared to keep the tiled heap compact.
        let r8 = D3D12_RESOURCE_DESC { Format: DXGI_FORMAT_R8G8B8A8_UNORM, ..hdr11 };
        let sampled = D3D12_RESOURCE_DESC { Flags: D3D12_RESOURCE_FLAG_NONE, ..hdr11 };
        let volume = D3D12_RESOURCE_DESC { Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE3D, ..hdr11 };
        for other in [r8, sampled, volume] {
            assert!(!incompatible_tiled_2d_pair((&hdr16, full), (&other, full), || panic!("unneeded page scan")));
        }
        // Placed heaps retain the narrower shoreline rule.
        assert!(!incompatible_float_alias((&hdr16, full), (&hdr11, part), part));
    }

    #[test]
    fn detached_tiled_partner_gets_disjoint_tiles_when_shares_cleared() {
        let p = PAGE as u64;
        let sizes = [(4 * p, p), (2 * p, p)];
        let whole = [false, false];
        // Member 1 detached from shared guest page indices and `shares` cleared.
        let pages_of = vec![vec![[0, 0], [0, 1], [0, 2], [0, 3]], Vec::new()];
        let shares = vec![vec![false; 2]; 2];
        let (_offsets, maps, top) = tile_layout(&sizes, &whole, &pages_of, &shares);
        let a = maps[0].as_ref().unwrap();
        let b = maps[1].as_ref().unwrap();
        assert_eq!(a.len(), 4);
        assert_eq!(b.len(), 2);
        assert!(b.iter().all(|t| !a.contains(t)), "incompatible pair must not share tiles: {a:?} vs {b:?}");
        assert_eq!(top, 6);
    }

    #[test]
    fn allowed_overlap_scales_common_console_bytes_to_host_size() {
        // 1 MiB shared out of a 4 MiB (host 4 MiB) and 2 MiB (host 3 MiB) member -> min(1 MiB, 1.5 MiB) = 1 MiB.
        assert_eq!(allowed_overlap(1 << 20, 4 << 20, 4 << 20, 2 << 20, 3 << 20), 1 << 20);
        // Zero common bytes allows zero host overlap even if pages touch.
        assert_eq!(allowed_overlap(0, 4 << 20, 4 << 20, 2 << 20, 2 << 20), 0);
        // Full overlap caps at the smaller member's host size.
        assert_eq!(allowed_overlap(2 << 20, 4 << 20, 4 << 20, 2 << 20, 2 << 20), 2 << 20);
    }
}

#[cfg(test)]
mod tiled_layout_tests {
    // Ported from larpcity/larp#5693.
    use super::*;

    #[test]
    fn a_resources_tiles_go_to_the_heap_in_runs() {
        assert_eq!(ranges(&[4, 5, 6, 0, 1, 9]), (vec![4, 0, 9], vec![3, 2, 1]));
        assert_eq!(ranges(&[]), (vec![], vec![]));
        assert_eq!(ranges(&[7, 7]), (vec![7, 7], vec![1, 1]));
        assert_eq!(ranges(&[u32::MAX, 0]), (vec![u32::MAX, 0], vec![1, 1]));
    }

    #[test]
    fn members_overlap_only_where_they_share_a_page() {
        let one = |size: u64, address: usize| Packed { size, alignment: 1, heap: 0, address };
        // A (8) shares with C (4); B (6) with none; D has no bytes.
        let ones = [one(8, 0), one(6, 1), one(4, 2), one(0, 3)];
        let mut shares = vec![vec![false; 4]; 4];
        shares[0][2] = true;
        shares[2][0] = true;
        let (offsets, placed) = pack(&ones, &shares, 1);
        assert_eq!(offsets[..3], [0, 8, 0]);
        assert_eq!(placed[0].iter().map(|p| p.1).max(), Some(14));
        assert_eq!(placed[0].len(), 3);
    }

    #[test]
    fn a_heap_tile_holds_only_members_that_share_a_page() {
        const T: u64 = PAGE as u64;
        let page = |n: usize| [1, n];
        // 0: placed whole (depth), two tiles over pages 1 and 2. 1: three
        // tiles over page 1 alone; shares with 0. 2: one tile over page 3.
        let sizes = [(2 * T, T), (3 * T, T), (T, T)];
        let whole = [true, false, false];
        let pages_of = vec![vec![page(1), page(2)], vec![page(1)], vec![page(3)]];
        let mut shares = vec![vec![false; 3]; 3];
        shares[0][1] = true;
        shares[1][0] = true;
        let (offsets, maps, top) = tile_layout(&sizes, &whole, &pages_of, &shares);
        // Only the first page is shared. The two overflow tiles are private.
        assert_eq!(offsets[0], 0);
        assert!(maps[0].is_none());
        assert_eq!(maps[1].as_deref(), Some(&[0, 3, 4][..]));
        assert_eq!(maps[2].as_deref(), Some(&[2][..]));
        assert_eq!(top, 5);
        // Sound: no tile holds two members that do not share.
        let mut on = vec![Vec::new(); top as usize];
        for t in 0..2 {
            on[t].push(0);
        }
        for (i, map) in maps.iter().enumerate() {
            for &t in map.iter().flatten() {
                on[t as usize].push(i);
            }
        }
        assert!(on.iter().all(|there| there.iter().all(|&i| there.iter().all(|&j| i == j || shares[i][j]))));
    }

    #[test]
    fn reserved_pages_and_host_expansion_cannot_borrow_unrelated_tiles() {
        let t = PAGE as u64;
        let pages = [vec![[0, 1], [0, 2]], vec![[0, 1], [0, 3]], vec![[0, 1], [0, 3]]];
        let shares = vec![vec![true; 3]; 3];
        let (offsets, maps, top) = tile_layout(&[(3 * t, t); 3], &[true, false, false], &pages, &shares);
        assert_eq!(offsets[0], 0);
        // Both reserved members map the same two pages, one on the whole
        // member and one new. All three members have a private third tile.
        assert_eq!(maps[1].as_deref(), Some(&[0, 3, 4][..]));
        assert_eq!(maps[2].as_deref(), Some(&[0, 3, 5][..]));
        assert_eq!(top, 6);
    }

    #[test]
    fn whole_members_require_the_same_page_at_every_overlapping_tile() {
        let t = PAGE as u64;
        let shares = vec![vec![false, true], vec![true, false]];
        let check = |second, tiles, expected| {
            let pages = [vec![[0, 1], [0, 2]], second];
            let (offsets, _, top) = tile_layout(&[(tiles * t, t); 2], &[true; 2], &pages, &shares);
            assert_eq!(offsets, [0, expected * t]);
            assert_eq!(top, expected + tiles);
        };
        check(vec![[0, 1], [0, 3]], 2, 2); // matching prefix, different suffix
        check(vec![[0, 2], [0, 3]], 2, 1); // exact shifted overlap
        check(vec![[0, 1], [0, 2]], 2, 0); // identical pages
        check(vec![[0, 1], [0, 2]], 3, 3); // identical pages but private tails
        check(vec![], 2, 2); // detached despite a stale pairwise permission
    }

    #[test]
    fn random_pools_never_put_members_that_share_nothing_on_one_tile() {
        const T: u64 = PAGE as u64;
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut rnd = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        for _ in 0..200 {
            let n = 2 + rnd(30) as usize;
            let pool = 4 + rnd(60) as usize;
            let mut sizes = Vec::new();
            let mut whole = Vec::new();
            let mut pages_of: Vec<Vec<[usize; 2]>> = Vec::new();
            for _ in 0..n {
                let count = 1 + rnd(8) as usize;
                let mut its: Vec<[usize; 2]> = Vec::new();
                for _ in 0..count {
                    let page = [0, rnd(pool as u64) as usize];
                    if !its.contains(&page) {
                        its.push(page);
                    }
                }
                // Host copies larger or smaller than the title's pages.
                let tiles = (its.len() as u64 + rnd(4)).saturating_sub(1).max(1);
                sizes.push((tiles * T, T << rnd(2)));
                whole.push(rnd(4) == 0);
                pages_of.push(its);
            }
            let mut shares = vec![vec![false; n]; n];
            for i in 0..n {
                for j in 0..n {
                    shares[i][j] = i != j && pages_of[i].iter().any(|p| pages_of[j].contains(p));
                }
            }
            let (offsets, maps, top) = tile_layout(&sizes, &whole, &pages_of, &shares);
            let mut on: Vec<Vec<usize>> = vec![Vec::new(); top as usize];
            let mut occupants = HashMap::new();
            for i in 0..n {
                for k in 0..sizes[i].0 / T {
                    let t = maps[i].as_ref().map_or(offsets[i] / T + k, |m| u64::from(m[k as usize]));
                    let page = pages_of[i].get(k as usize);
                    if let Some(previous) = occupants.insert(t, page) {
                        assert!(page.is_some(), "host-only tile reused");
                        assert_eq!(page, previous, "unrelated pages placed on tile {t}");
                    }
                }
            }
            for i in 0..n {
                if whole[i] {
                    assert!(maps[i].is_none());
                    assert_eq!(offsets[i] % sizes[i].1, 0, "a whole one keeps its alignment");
                    for t in offsets[i] / T..(offsets[i] + sizes[i].0).div_ceil(T) {
                        on[t as usize].push(i);
                    }
                } else {
                    let map = maps[i].as_ref().unwrap();
                    assert_eq!(map.len() as u64, sizes[i].0 / T, "every tile mapped");
                    let mut seen = map.clone();
                    seen.sort_unstable();
                    seen.dedup();
                    assert_eq!(seen.len(), map.len(), "no two of a member's tiles on one heap tile");
                    for &t in map {
                        on[t as usize].push(i);
                    }
                }
            }
            for there in &on {
                for &i in there {
                    for &j in there {
                        assert!(i == j || shares[i][j], "members {i} and {j} share no page but a tile");
                    }
                }
            }
        }
    }

    #[test]
    fn a_reserved_texture_is_made_in_tiles_and_a_buffer_as_it_is() {
        let texture = D3D12_RESOURCE_DESC {
            Dimension: windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Alignment: 65536,
            ..Default::default()
        };
        assert_eq!(reserved_desc(&texture).Layout, D3D12_TEXTURE_LAYOUT_64KB_UNDEFINED_SWIZZLE);
        assert_eq!(reserved_desc(&texture).Alignment, 0);
        let buffer = buffer_desc(1 << 16);
        assert_eq!(reserved_desc(&buffer).Layout, buffer.Layout);
    }
}

#[cfg(test)]
mod packing_tests {
    use super::*;

    #[test]
    fn partial_overlap_beats_greedy_but_never_overlaps_protected_formats() {
        let p = PAGE as u64;
        let ones = [0, 1, 2].map(|address| Packed { size: 4 * p, alignment: p, heap: 0, address });
        let shares = vec![vec![false, true, false], vec![true, false, false], vec![false; 3]];
        let fallback = (vec![0, 4 * p, 8 * p], vec![vec![(0, 4 * p, 0), (4 * p, 8 * p, 1), (8 * p, 12 * p, 2)]]);
        let (offsets, heaps) = multi_order_pack(
            &ones, 1, &[0, 1, 2], &[0, 2 * p, 0], &[false; 3], &shares, |_, _| 2 * p, false, fallback,
        );
        assert_eq!(offsets, [0, 2 * p, 6 * p]);
        assert!(layout_respects(&ones, &offsets, &heaps, &shares, |_, _| 2 * p));
        assert!(!layout_respects(&ones, &offsets, &heaps, &shares, |_, _| p));
    }

    #[test]
    fn interval_packer_returns_first_legal_aligned_start() {
        let mut seed = 917u32;
        let mut next = |n| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            u64::from(seed) % n
        };
        for _ in 0..4096 {
            let mut entries = Vec::new();
            let mut limits = Vec::new();
            for i in 0..12 {
                let start = next(160);
                entries.push((start, start + 1 + next(37), i));
                limits.push(next(24));
            }
            let size = 1 + next(60);
            let alignment = 1 << next(5);
            let shares = |j: usize| j % 3 != 0;
            let at = pack_offset(size, alignment, None, &entries, &mut Vec::new(), shares, |j| limits[j]);
            let expected = (0u64..=256).step_by(alignment as usize).find(|&x| {
                entries.iter().all(|&(lo, hi, j)| {
                    let used = hi.min(x + size).saturating_sub(lo.max(x));
                    used == 0 || (shares(j) && used <= limits[j])
                })
            });
            assert_eq!(Some(at), expected);
        }
    }

    #[test]
    fn pack_offset_packs_partially_overlapping_members_tightly() {
        const MB: u64 = 1 << 20;
        const ALIGN: u64 = 64 << 10;
        // A = 32 MiB at 0; B = 24 MiB may overlap A by 20 MiB: at 12 MiB.
        let mut there = vec![(0, 32 * MB, 0)];
        let mut candidates = Vec::new();
        let at_b = pack_offset(24 * MB, ALIGN, None, &there, &mut candidates, |_| true, |_| 20 * MB);
        assert_eq!(at_b, 12 * MB);
        there.push((at_b, at_b + 24 * MB, 1));
        // C = 24 MiB, 16 MiB with A and 20 MiB with B: at 16 MiB.
        let cap = |j: usize| if j == 0 { 16 * MB } else { 20 * MB };
        let at_c = pack_offset(24 * MB, ALIGN, None, &there, &mut candidates, |_| true, cap);
        assert_eq!(at_c, 16 * MB);
        for &(from, to, j) in &there {
            let overlap = to.min(at_c + 24 * MB).saturating_sub(from.max(at_c));
            assert!(overlap <= cap(j), "overlap {overlap} exceeded cap for member {j}");
        }
        // Physical hints keep staggered console offsets [0..64], [32..96], [64..128].
        let mut phys = Vec::new();
        let at0 = pack_offset(64 * MB, ALIGN, Some(0), &phys, &mut candidates, |_| true, |_| 0);
        assert_eq!(at0, 0);
        phys.push((at0, at0 + 64 * MB, 0));
        let at1 = pack_offset(64 * MB, ALIGN, Some(32 * MB), &phys, &mut candidates, |_| true, |_| 32 * MB);
        assert_eq!(at1, 32 * MB);
        phys.push((at1, at1 + 64 * MB, 1));
        let at2 = pack_offset(64 * MB, ALIGN, Some(64 * MB), &phys, &mut candidates, |j| j == 1, |j| {
            if j == 1 { 32 * MB } else { 0 }
        });
        assert_eq!(at2, 64 * MB);
    }

    #[test]
    fn every_packing_order_respects_nonsharing_and_alignment() {
        for order in [[0, 1, 2], [2, 0, 1], [1, 2, 0]] {
            let mut placed = Vec::new();
            for i in order {
                let alignment = [4, 16, 8][i];
                let size = [20, 48, 32][i];
                let at = pack_offset(size, alignment, None, &placed, &mut Vec::new(), |j| i + j == 2, |_| 4);
                assert_eq!(at % alignment, 0);
                for &(start, end, j) in &placed {
                    let overlap = end.min(at + size).saturating_sub(start.max(at));
                    assert!(overlap <= if i + j == 2 { 4 } else { 0 });
                }
                placed.push((at, at + size, i));
            }
        }
    }

    /// Random pools: the multi-order layout never breaks a pair's limit,
    /// never puts two members that share nothing over one byte, and never
    /// comes to more heap bytes than the size-ordered greedy layout.
    #[test]
    fn multi_order_layouts_are_legal_and_never_larger() {
        let p = PAGE as u64;
        let mut seed = 0x5eed_u32;
        let mut next = |n: u64| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            u64::from(seed >> 8) % n
        };
        for round in 0..300 {
            // Exercise all ten orders for a pool above the small-pool cutoff.
            let n = if round == 0 { 257 } else { 2 + next(40) as usize };
            let heaps_n = if round % 3 == 0 { 3 } else { 1 };
            let ones: Vec<Packed> = (0..n)
                .map(|address| Packed {
                    size: (1 + next(32)) * p,
                    alignment: if next(4) == 0 { 4 * p } else { p },
                    heap: next(heaps_n as u64) as usize,
                    address,
                })
                .collect();
            let mut shares = vec![vec![false; n]; n];
            let mut limit = vec![vec![0u64; n]; n];
            for i in 0..n {
                for j in i + 1..n {
                    if next(3) != 0 {
                        shares[i][j] = true;
                        shares[j][i] = true;
                        let l = next(ones[i].size.min(ones[j].size) + 1);
                        limit[i][j] = l;
                        limit[j][i] = l;
                    }
                }
            }
            let allow = |i: usize, j: usize| limit[i][j];
            let mut order: Vec<usize> = (0..n).collect();
            order.sort_by_key(|&i| (std::cmp::Reverse(ones[i].size), ones[i].address));
            // Also compare against an interval-packed size order.
            let mut placed: Heaps = vec![Vec::new(); heaps_n];
            let mut offsets = vec![0u64; n];
            for &i in &order {
                let one = &ones[i];
                let there = &mut placed[one.heap];
                let at = pack_offset(one.size, one.alignment, None, there, &mut Vec::new(), |j| shares[i][j], |j| allow(i, j));
                offsets[i] = at;
                there.push((at, at + one.size, i));
            }
            assert!(layout_respects(&ones, &offsets, &placed, &shares, allow));
            let before = heaps_bytes(&ones, &placed);
            let hints: Vec<u64> = (0..n).map(|_| next(64) * p).collect();
            let expanded: Vec<bool> = (0..n).map(|_| next(2) == 0).collect();
            let (o, best) =
                multi_order_pack(&ones, heaps_n, &order, &hints, &expanded, &shares, allow, round % 2 == 0, (offsets, placed));
            assert!(layout_respects(&ones, &o, &best, &shares, allow));
            assert_eq!(best.iter().map(Vec::len).sum::<usize>(), n);
            let after = heaps_bytes(&ones, &best);
            assert!(after <= before);
        }
    }
}
