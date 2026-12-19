//! Sub-allocator for small CPU-visible VRAM (`GPU_UPLOAD`) buffers.
//!
//! Adapted from LMB v0.6.3. Pack small uploaded and taken buffers into shared
//! 4 MiB resources instead of paying a 64 KiB allocation per buffer.
//!
//! - `1536 = LCM(512, 256, 16, 12, 8, 4, 2, 1)`, so every slice base offset
//!   and rounded slice length simultaneously satisfies CBV 256-byte alignment,
//!   `CopyTextureRegion` 512-byte placed footprint alignment, 12-byte
//!   `R32G32B32` typed views, and 16-byte/4-byte structured/raw views.
//! - Uploaded buffer objects (`PoolKind::Uploaded`) and taken WC buffers
//!   (`PoolKind::Taken`) use separate slab pools so different lifetimes do not
//!   interleave and pin each other's `4 MiB` slabs.
//! - Freed slices are held in a fence-gated retire queue until
//!   `host::finished() >= retired_at` before returning to their slab's free
//!   list. Reused slices are zero-initialized on the CPU (followed by
//!   `_mm_sfence()` for write-combined memory) before handover so D3D12's
//!   zero-initialized buffer invariant holds identically.
//! - Completely empty `4 MiB` slabs (`live == 0 && retiring == 0`) are dropped
//!   immediately outside the pool lock, returning VRAM to WDDM.

use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::ID3D12Resource;

/// Alignment of every slice base offset and length:
/// `LCM(512, 256, 16, 12, 8, 4, 2, 1) = 1536` bytes.
pub(crate) const ALIGN: u64 = 1536;

/// Size of each backing `GPU_UPLOAD` committed buffer (`4 MiB`, multiple of 64 KiB).
const SLAB_SIZE: u64 = 4 << 20;

/// Largest usable extent inside a slab that is an exact multiple of [`ALIGN`].
const USABLE: u64 = (SLAB_SIZE / ALIGN) * ALIGN;

/// Largest allocation including typed view slack (`48 KiB = 32 * 1536`).
/// Larger buffers already achieve >= 75% efficiency in their own 64 KiB committed
/// allocation and would fragment `4 MiB` slabs.
const MAX_SLICE: u64 = 48 << 10;

/// The typed view tail (#5522) must stay inside the slice, even at the cap.
pub(crate) const MAX_PAYLOAD: u64 = MAX_SLICE - crate::descriptor::host::VIEW_SLACK;

// memory.rs builds page-wide views with resource and copy bases both at zero.
const _: () = assert!(MAX_SLICE < crate::pager::PAGE as u64);

/// Lifetime-separated pool tag.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PoolKind {
    Uploaded,
    Taken,
}

/// Pure free-span tracker for a single slab (coalesces adjacent spans).
#[derive(Default)]
struct FreeRuns {
    /// Offset -> length, strictly disjoint and non-adjacent.
    spans: BTreeMap<u64, u64>,
    bytes: u64,
}

impl FreeRuns {
    fn take(&mut self, len: u64) -> Option<u64> {
        if self.bytes < len {
            return None;
        }
        let (&at, &span_len) = self.spans.iter().find(|&(_, &n)| n >= len)?;
        self.spans.remove(&at);
        if span_len > len {
            self.spans.insert(at + len, span_len - len);
        }
        self.bytes -= len;
        Some(at)
    }

    fn give(&mut self, mut at: u64, mut len: u64) {
        let added = len;
        if let Some((&prev_at, &prev_len)) = self.spans.range(..at).next_back()
            && prev_at + prev_len == at
        {
            self.spans.remove(&prev_at);
            at = prev_at;
            len += prev_len;
        }
        if let Some(&next_len) = self.spans.get(&(at + len)) {
            self.spans.remove(&(at + len));
            len += next_len;
        }
        self.spans.insert(at, len);
        self.bytes += added;
    }
}

struct Slab {
    buffer: ID3D12Resource,
    data: *mut u8,
    gpu: u64,
    ranges: SlabRanges,
}

#[derive(Default)]
struct SlabRanges {
    /// Bytes past this offset have never been used.
    bump: u64,
    free: FreeRuns,
    live: u32,
    retiring: u32,
}

impl SlabRanges {
    fn take(&mut self, len: u64) -> Option<(u64, bool)> {
        let slice = if let Some(at) = self.free.take(len) {
            (at, true)
        } else if self.bump + len <= USABLE {
            let at = self.bump;
            self.bump += len;
            (at, false)
        } else {
            return None;
        };
        self.live += 1;
        Some(slice)
    }

    fn retire(&mut self) {
        self.live -= 1;
        self.retiring += 1;
    }

    /// Returns whether the slab is empty, once this retirement is complete.
    fn reclaim(&mut self, offset: u64, len: u64) -> bool {
        self.retiring -= 1;
        self.free.give(offset, len);
        self.live == 0 && self.retiring == 0
    }
}

// SAFETY: D3D12 resources are free-threaded; `data` is a persistent write-combined
// mapping where each live slice owns an exclusively disjoint `[offset..offset+len)`.
unsafe impl Send for Slab {}

struct Retired {
    slab_id: u64,
    offset: u64,
    len: u64,
    retired_at: u64,
}

impl Retired {
    fn ready(&self, finished: u64) -> bool {
        self.retired_at <= finished
    }
}

struct SlabPool {
    next_id: u64,
    slabs: BTreeMap<u64, Slab>,
    retired: VecDeque<Retired>,
}

impl SlabPool {
    const fn new() -> Self {
        Self {
            next_id: 1,
            slabs: BTreeMap::new(),
            retired: VecDeque::new(),
        }
    }

    /// Drains all fence-completed retired slices back into their slabs and
    /// extracts any completely empty slabs to be dropped outside the lock.
    fn drain_retired(&mut self, finished: u64, dropped: &mut Vec<Slab>) {
        // Fence numbers are sampled under the same lock as insertion.
        // Stop at the first busy slice instead of rescanning every pending
        // retirement on each new allocation.
        while self.retired.front().is_some_and(|item| item.ready(finished)) {
            let item = self.retired.pop_front().expect("queued direct slab slice");
            let slab = self.slabs.get_mut(&item.slab_id).expect("retiring direct slab");
            if slab.ranges.reclaim(item.offset, item.len) {
                dropped.push(self.slabs.remove(&item.slab_id).expect("empty direct slab"));
            }
        }
    }

    /// Tries to allocate `alloc_len` from an existing slab (oldest first so
    /// newest slabs empty and release first). Returns `(slab_id, offset,
    /// buffer, data, gpu, needs_zero)`.
    fn try_take(&mut self, alloc_len: u64) -> Option<(u64, u64, ID3D12Resource, *mut u8, u64, bool)> {
        for (&slab_id, slab) in &mut self.slabs {
            if let Some((offset, needs_zero)) = slab.ranges.take(alloc_len) {
                return Some((
                    slab_id,
                    offset,
                    slab.buffer.clone(),
                    slab.data,
                    slab.gpu + offset,
                    needs_zero,
                ));
            }
        }
        None
    }
}

static UPLOADED: Mutex<SlabPool> = Mutex::new(SlabPool::new());
static TAKEN: Mutex<SlabPool> = Mutex::new(SlabPool::new());

fn pool_for(kind: PoolKind) -> &'static Mutex<SlabPool> {
    match kind {
        PoolKind::Uploaded => &UPLOADED,
        PoolKind::Taken => &TAKEN,
    }
}

/// The last owner retires this slice behind the next submission so a
/// command list still being recorded cannot race reuse.
pub(crate) struct DirectLease {
    kind: PoolKind,
    slab_id: u64,
    offset: u64,
    alloc_len: u64,
}

impl Drop for DirectLease {
    fn drop(&mut self) {
        let mut pool = pool_for(self.kind).lock().unwrap_or_else(|e| e.into_inner());
        let slab = pool.slabs.get_mut(&self.slab_id).expect("live direct slab");
        slab.ranges.retire();
        // The command list being recorded may not yet have incremented
        // started(). Keep the range until that next submission finishes.
        pool.retired.push_back(Retired {
            slab_id: self.slab_id,
            offset: self.offset,
            len: self.alloc_len,
            retired_at: crate::host::started().saturating_add(1),
        });
    }
}

/// Result of a successful sub-allocation from [`alloc`].
pub(crate) struct DirectAlloc {
    pub(crate) buffer: ID3D12Resource,
    pub(crate) gpu: u64,
    pub(crate) base_offset: u64,
    pub(crate) alloc_len: u64,
    pub(crate) lease: Arc<DirectLease>,
}

// A staged descriptor can outlive its Shadow. Capture the exact lease used
// to form the GPU address, even if resolving the view again finds a new copy.
thread_local! {
    static VIEW_LEASE: RefCell<Option<Option<Arc<DirectLease>>>> = const { RefCell::new(None) };
}

struct ViewLeaseScope(Option<Option<Arc<DirectLease>>>);

impl Drop for ViewLeaseScope {
    fn drop(&mut self) {
        let _ = VIEW_LEASE.replace(self.0.take());
    }
}

pub(crate) fn capture_view_lease<R>(make: impl FnOnce() -> R) -> (R, Option<Arc<DirectLease>>) {
    // The first view can itself allocate the first slice.
    if ENABLED.get() == Some(&false) {
        return (make(), None);
    }
    let _scope = ViewLeaseScope(VIEW_LEASE.replace(Some(None)));
    let result = make();
    (result, VIEW_LEASE.take().flatten())
}

pub(crate) fn note_view_lease(lease: &Arc<DirectLease>) {
    VIEW_LEASE.with_borrow_mut(|capture| {
        if let Some(held) = capture {
            if held.as_ref().is_some_and(|previous| Arc::ptr_eq(previous, lease)) {
                return;
            }
            debug_assert!(held.is_none(), "a buffer descriptor refers to one direct slab slice");
            *held = Some(lease.clone());
        }
    });
}

static ENABLED: OnceLock<bool> = OnceLock::new();

fn enabled(host: &crate::host::Host) -> bool {
    *ENABLED.get_or_init(|| {
        let asked = match std::env::var("LARP_FED_DIRECT").as_deref() {
            Ok("1") => Some(true),
            Ok("0") => Some(false),
            _ => None,
        };
        enabled_for(asked, host.adapter_memory()) && host.card_mapped_supported()
    })
}

fn enabled_for(asked: Option<bool>, dedicated: u64) -> bool {
    // Match heaps::heap_size_for. A lower launch budget alone should
    // not opt a card with 10 GiB or more into sub-allocation.
    asked.unwrap_or(dedicated != 0 && dedicated < (10 << 30))
}

/// Rounded slice length for a title buffer of `len` bytes, or `None` if it
/// exceeds [`MAX_SLICE`] and should use a standalone buffer.
#[inline]
fn slice_len(len: u64) -> Option<u64> {
    if len > MAX_PAYLOAD {
        return None;
    }
    Some((len + crate::descriptor::host::VIEW_SLACK).next_multiple_of(ALIGN))
}

/// Sub-allocates a zero-initialized CPU-visible VRAM slice for a small title
/// buffer (`len <= MAX_PAYLOAD`). Returns `None` if the padded size exceeds the cap or if the
/// host does not expose CPU-visible VRAM (`GPU_UPLOAD`).
pub(crate) fn alloc(kind: PoolKind, len: u64, readback: bool) -> Option<DirectAlloc> {
    let alloc_len = eligible_slice(len, readback)?;
    let host = crate::host::host()?;
    if !enabled(host) || !crate::cardmem::share_pool() {
        return None;
    }
    alloc_slice(host, kind, alloc_len)
}

fn eligible_slice(len: u64, readback: bool) -> Option<u64> {
    (!readback).then(|| slice_len(len)).flatten()
}

fn alloc_slice(host: &crate::host::Host, kind: PoolKind, alloc_len: u64) -> Option<DirectAlloc> {
    let finished = crate::host::finished();
    let mut dropped = Vec::new();
    let hit = {
        let mut pool = pool_for(kind).lock().unwrap_or_else(|e| e.into_inner());
        pool.drain_retired(finished, &mut dropped);
        pool.try_take(alloc_len)
    };
    drop(dropped);

    let (slab_id, offset, buffer, slab_data, gpu, needs_zero) = match hit {
        Some(h) => h,
        None => {
            // Allocate a fresh 4 MiB GPU_UPLOAD buffer outside the pool lock.
            let (buf, data) = host
                .direct_slab_buffer(SLAB_SIZE)
                .filter(|(_, data)| !data.is_null())?;
            crate::host::name(&buf, || match kind {
                PoolKind::Uploaded => "direct slab: uploaded buffer objects (4 MiB)".into(),
                PoolKind::Taken => "direct slab: taken WC buffers (4 MiB)".into(),
            });
            // SAFETY: a live buffer.
            let base_gpu = unsafe { buf.GetGPUVirtualAddress() };
            let mut pool = pool_for(kind).lock().unwrap_or_else(|e| e.into_inner());
            // Another recording thread may have created a slab while the
            // device call ran. Pack into it and drop our unused buffer after
            // unlocking rather than pinning 4 MiB with a single live slice.
            if let Some(hit) = pool.try_take(alloc_len) {
                hit
            } else {
                let slab_id = pool.next_id;
                pool.next_id += 1;
                let ret_buf = buf.clone();
                pool.slabs.insert(
                    slab_id,
                    Slab {
                        buffer: buf,
                        data,
                        gpu: base_gpu,
                        ranges: SlabRanges {
                            bump: alloc_len,
                            live: 1,
                            ..SlabRanges::default()
                        },
                    },
                );
                (slab_id, 0, ret_buf, data, base_gpu, false)
            }
        }
    };

    // SAFETY: `offset + alloc_len <= USABLE <= SLAB_SIZE`; the slice is
    // exclusively owned by this `DirectAlloc` (either fresh from bump or
    // reclaimed only after `finished >= retired_at`).
    if needs_zero {
        let slice_ptr = unsafe { slab_data.add(offset as usize) };
        // SAFETY: exclusively owned write-combined slice; flush WC buffers so
        // the GPU observes zeroes before any shader reads tail padding or
        // untouched bytes.
        unsafe { zero_slice(slice_ptr, alloc_len as usize) };
    }

    Some(DirectAlloc {
        buffer,
        gpu,
        base_offset: offset,
        alloc_len,
        lease: Arc::new(DirectLease {
            kind,
            slab_id,
            offset,
            alloc_len,
        }),
    })
}

/// SAFETY: the caller owns `len` writable bytes at `data`, with no pending GPU access.
unsafe fn zero_slice(data: *mut u8, len: usize) {
    // SAFETY: by the contract. The fence flushes the write-combined mapping.
    unsafe {
        std::ptr::write_bytes(data, 0, len);
        #[cfg(target_arch = "x86_64")]
        std::arch::x86_64::_mm_sfence();
    }
}

/// Reclaims fence-completed retired slices and drops completely empty `4 MiB`
/// slabs across both pools (called periodically from submission trim).
pub(crate) fn reclaim() {
    let finished = crate::host::finished();
    let mut dropped = Vec::new();
    for kind in [PoolKind::Uploaded, PoolKind::Taken] {
        if let Ok(mut pool) = pool_for(kind).try_lock() {
            pool.drain_retired(finished, &mut dropped);
        }
    }
    drop(dropped);
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use windows::Win32::Graphics::Direct3D12::{D3D12_HEAP_PROPERTIES, D3D12_HEAP_TYPE_GPU_UPLOAD};

    #[test]
    fn alignment_satisfies_all_d3d12_view_and_footprint_requirements() {
        for req in [512u64, 256, 16, 12, 8, 4, 2, 1] {
            assert_eq!(ALIGN % req, 0, "{req} must divide ALIGN={ALIGN}");
        }
        assert_eq!(MAX_SLICE % ALIGN, 0);
        assert_eq!(USABLE % ALIGN, 0);
        const { assert!(USABLE <= SLAB_SIZE && SLAB_SIZE - USABLE < ALIGN) };
    }

    #[test]
    fn slice_len_rounds_up_and_rejects_oversized_buffers() {
        for len in 0..=MAX_PAYLOAD {
            let width = slice_len(len).unwrap();
            assert_eq!(width % ALIGN, 0);
            assert!(width <= MAX_SLICE);
            assert!((4096..4096 + ALIGN).contains(&(width - len)));
        }
        assert_eq!(slice_len(MAX_PAYLOAD), Some(MAX_SLICE));
        assert_eq!(slice_len(MAX_PAYLOAD + 1), None);
        assert_eq!(slice_len(u64::MAX), None);
    }

    #[test]
    fn free_runs_coalesce_left_right_and_both_neighbors() {
        let mut f = FreeRuns::default();
        // Give three adjacent spans out of order: left, right, middle.
        f.give(0, ALIGN);
        f.give(2 * ALIGN, ALIGN);
        assert_eq!(f.spans.len(), 2);
        assert_eq!(f.bytes, 2 * ALIGN);

        f.give(ALIGN, ALIGN);
        assert_eq!(f.spans.len(), 1);
        assert_eq!(f.spans.get(&0), Some(&(3 * ALIGN)));
        assert_eq!(f.bytes, 3 * ALIGN);

        // Take a 2-unit slice and verify remainder.
        assert_eq!(f.take(2 * ALIGN), Some(0));
        assert_eq!(f.spans.len(), 1);
        assert_eq!(f.spans.get(&(2 * ALIGN)), Some(&ALIGN));
        assert_eq!(f.bytes, ALIGN);

        // Take the final unit.
        assert_eq!(f.take(ALIGN), Some(2 * ALIGN));
        assert!(f.spans.is_empty());
        assert_eq!(f.bytes, 0);
        assert_eq!(f.take(ALIGN), None);
    }

    #[test]
    fn packing_stops_before_the_unaligned_tail() {
        let mut ranges = SlabRanges::default();
        for at in (0..USABLE).step_by(ALIGN as usize) {
            assert_eq!(ranges.take(ALIGN), Some((at, false)));
        }
        assert_eq!(ranges.take(ALIGN), None);
        assert_eq!(ranges.bump, USABLE);
        ranges.retire();
        assert!(!ranges.reclaim(ALIGN, ALIGN));
        assert_eq!(ranges.take(ALIGN), Some((ALIGN, true)));
    }

    #[test]
    fn readback_and_large_copies_do_not_take_a_slice() {
        assert_eq!(eligible_slice(MAX_PAYLOAD, false), Some(MAX_SLICE));
        assert_eq!(eligible_slice(MAX_PAYLOAD, true), None);
        assert_eq!(eligible_slice(MAX_PAYLOAD + 1, false), None);
    }

    #[test]
    fn slab_ranges_reuse_only_fence_retired_slices_and_detect_empty() {
        let mut ranges = SlabRanges::default();
        assert_eq!(ranges.take(ALIGN), Some((0, false)));
        assert_eq!(ranges.take(ALIGN), Some((ALIGN, false)));
        ranges.retire();
        let entry = Retired {
            slab_id: 1,
            offset: 0,
            len: ALIGN,
            retired_at: 4,
        };
        assert!(!entry.ready(3));
        assert_eq!(ranges.take(ALIGN), Some((2 * ALIGN, false)));
        assert!(entry.ready(4));
        assert!(!ranges.reclaim(entry.offset, entry.len));
        assert_eq!(ranges.take(ALIGN), Some((0, true)));

        for _ in 0..3 {
            ranges.retire();
        }
        assert!(!ranges.reclaim(2 * ALIGN, ALIGN));
        assert!(!ranges.reclaim(ALIGN, ALIGN));
        assert!(ranges.reclaim(0, ALIGN));
    }

    #[test]
    fn zeroing_a_reused_slice_preserves_its_neighbors() {
        let mut bytes = [0xA5u8; 3 * ALIGN as usize];
        let start = ALIGN as usize;
        // SAFETY: this slice is private to the test.
        unsafe { zero_slice(bytes[start..].as_mut_ptr(), start) };
        assert!(bytes[..start].iter().all(|&value| value == 0xA5));
        assert!(bytes[start..2 * start].iter().all(|&value| value == 0));
        assert!(bytes[2 * start..].iter().all(|&value| value == 0xA5));
    }

    #[test]
    fn default_policy_requires_low_dedicated_vram_with_an_explicit_override() {
        assert!(enabled_for(None, 8 << 30));
        assert!(enabled_for(None, (10 << 30) - 1));
        assert!(!enabled_for(None, 10 << 30));
        assert!(!enabled_for(None, 0));
        assert!(enabled_for(Some(true), 24 << 30));
        assert!(!enabled_for(Some(false), 8 << 30));
    }

    pub(crate) fn gpu_reads_pattern(host: &crate::host::Host, buffer: &ID3D12Resource, offset: u64, byte: u8) {
        let out = host
            .read_back_buffer(crate::hostmem::Pool::ReadBack, ALIGN)
            .expect("readback buffer");
        let list = host.new_list().expect("copy list");
        list.note_gpu_work();
        // SAFETY: an open list; the source and destination ranges are live.
        unsafe { list.list.CopyBufferRegion(&out, 0, buffer, offset, ALIGN) };
        list.close();
        host.execute(&[&list]);
        let mut data = std::ptr::null_mut();
        // SAFETY: the synchronous submission finished, and the mapped
        // readback buffer is at least ALIGN bytes.
        unsafe {
            out.Map(0, None, Some(&mut data)).expect("map readback");
            let matches = std::slice::from_raw_parts(data.cast::<u8>(), ALIGN as usize)
                .iter()
                .all(|&actual| actual == byte);
            out.Unmap(0, None);
            assert!(matches, "expected byte {byte:#x} across the entire slice");
        }
    }

    pub(crate) fn finish_submission(host: &crate::host::Host) {
        let list = host.new_list().expect("advance retirement fence");
        list.note_gpu_work();
        list.close();
        host.execute(&[&list]);
    }

    pub(crate) fn isolated_gpu_test(test: impl FnOnce(&crate::host::Host)) {
        // Isolate global pools and enable the same path on larger test adapters.
        const CHILD: &str = "LARP_TEST_DIRECTSLAB_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--ignored", "--exact", std::thread::current().name().unwrap()])
                .env(CHILD, "1")
                .env("LARP_FED_DIRECT", "1")
                .env("LARP_ALIAS_SHARE", "1")
                .env("LARP_OBJECT_DIRECT", "0")
                .status()
                .unwrap();
            assert!(status.success());
        } else {
            test(crate::host::host().expect("D3D12 host"));
        }
    }

    #[test]
    #[ignore = "requires a D3D12 adapter with GPU_UPLOAD support"]
    fn d3d12_directslab_gpu_upload_zero_and_reclaim() {
        isolated_gpu_test(|host| {
            assert!(host.card_mapped_supported());
            assert!(crate::cardmem::share_pool());
            let anchor = alloc(PoolKind::Taken, ALIGN, false).expect("anchor slice");
            let first = alloc(PoolKind::Taken, ALIGN, false).expect("slice to recycle");
            let mut properties = D3D12_HEAP_PROPERTIES::default();
            // SAFETY: the slice keeps this committed resource alive.
            unsafe { first.buffer.GetHeapProperties(Some(&mut properties), None) }.expect("slab heap type");
            assert_eq!(properties.Type, D3D12_HEAP_TYPE_GPU_UPLOAD);
            assert_eq!(first.base_offset, anchor.base_offset + anchor.alloc_len);
            assert_eq!(
                first.gpu - unsafe { first.buffer.GetGPUVirtualAddress() },
                first.base_offset
            );
            let mut data = std::ptr::null_mut();
            // SAFETY: this test owns the disjoint slice, and the slab
            // resource is CPU-visible for writes.
            unsafe {
                first.buffer.Map(0, None, Some(&mut data)).expect("GPU_UPLOAD mapping");
                std::ptr::write_bytes(data.cast::<u8>().add(first.base_offset as usize), 0xAF, ALIGN as usize);
                #[cfg(target_arch = "x86_64")]
                std::arch::x86_64::_mm_sfence();
                first.buffer.Unmap(0, None);
            }
            gpu_reads_pattern(host, &first.buffer, first.base_offset, 0xAF);
            let list = host.new_list().expect("same-slab copy list");
            list.note_gpu_work();
            // SAFETY: both leases are live and the ranges are disjoint.
            unsafe {
                list.list.CopyBufferRegion(&anchor.buffer, anchor.base_offset, &first.buffer, first.base_offset, ALIGN);
            }
            list.close();
            host.execute(&[&list]);
            gpu_reads_pattern(host, &anchor.buffer, anchor.base_offset, 0xAF);
            let first_at = first.base_offset;
            let (_, held_view) = capture_view_lease(|| note_view_lease(&first.lease));
            let held_view = held_view.expect("the staged view holds its slice");
            drop(first);
            finish_submission(host);
            let other = alloc(PoolKind::Taken, ALIGN, false).expect("slice while first is still held by a view");
            assert_eq!(other.base_offset, first_at + anchor.alloc_len);
            drop(held_view);
            let before_fence = alloc(PoolKind::Taken, ALIGN, false).expect("slice before fence");
            assert_eq!(before_fence.base_offset, first_at + 2 * anchor.alloc_len);
            finish_submission(host);
            let reused = alloc(PoolKind::Taken, ALIGN, false).expect("reused slice");
            assert_eq!(reused.base_offset, first_at);
            gpu_reads_pattern(host, &reused.buffer, reused.base_offset, 0);
            drop((anchor, other, before_fence, reused));
            finish_submission(host);
            reclaim();
            let pool = TAKEN.lock().unwrap();
            assert!(pool.retired.is_empty());
            assert!(pool.slabs.is_empty(), "the empty slab is released");
        });
    }
}
