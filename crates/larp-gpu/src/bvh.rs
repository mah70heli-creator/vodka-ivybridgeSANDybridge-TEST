//! The console's ray-tracing structure builder (`XboxBvhBuilder.dll`) at its API boundary:
//! the title's calls into it, hooked at the title's imports (`apps/larp` places them), and
//! the two title functions every block of structure memory comes from and goes back through
//! (`xmem_alloc_wc_256_or_break`, `xmem_free_bvh`), detoured beside them. The DLL's prebuild,
//! build, rehydrate and copy are not called while the host has ray tracing: the prebuild is
//! answered with the host device's sizes, so every size the title holds for a structure and
//! its scratch is the host's, and the other three with host structures alone (`crate::rt`).
//! The title's structure memory is then the layer's buffers on the card: each block the title
//! asks for is a host buffer and its card address ([`structure_block`]), and a free of one
//! releases it ([`structure_freed`]); the title's own allocator over its arena's block runs
//! unchanged, over a card address. Of the DLL only its constructor, its destructor and
//! `Set64BitMortonCodes` run. Without host ray tracing the prebuild is the DLL's own and the two
//! memory functions run as they were: the title then sizes, allocates and calls as on the
//! console, and the calls make nothing. The imports and the two detours are placed together
//! or not at all (`apps/larp` `bvh_builder`); without them nothing builds the title's
//! structures, and the builder's own programs never run (`crate::pipeline`, `of_builder`).

#[cfg(feature = "diagnostics")]
use crate::copystat::CommandTiming;
#[cfg(feature = "diagnostics")]
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

/// Set once the four are in place (see [`hooked`]).
static HOOKED: AtomicBool = AtomicBool::new(false);

/// The DLL's `GetRaytracingAccelerationStructurePrebuildInfo`, as the title's import was bound.
static CONSOLE_PREBUILD: AtomicUsize = AtomicUsize::new(0);

/// Whether the calls are hooked: only then are host structures built.
pub(crate) fn hooked() -> bool {
    HOOKED.load(Ordering::Relaxed)
}

/// Reads a `T` of title memory at `at` (any title address); None if it is
/// not readable. Uses VEH-protected in-place copy (`safecopy::copy_known`)
/// first to avoid `ReadProcessMemory` kernel transitions on hot RT arena checks.
#[inline]
fn read<T: Copy + Default>(at: u64) -> Option<T> {
    if at == 0 {
        return None;
    }
    let mut v = T::default();
    // SAFETY: `v` is plain data of that many bytes; `copy_known` is VEH-guarded.
    if crate::safecopy::copy_known(at as *const u8, (&raw mut v).cast::<u8>(), size_of::<T>()) {
        return Some(v);
    }
    let bytes = unsafe { std::slice::from_raw_parts_mut((&raw mut v).cast::<u8>(), size_of::<T>()) };
    crate::host::read_into(at as *const u8, bytes).then_some(v)
}

/// The bytes of an index buffer in the console's packed format (DXGI
/// format 53 in a geometry description), at `ib`, as the builder's
/// triangle loaders read it (`ReloadTriangles.ll`, `LoadTriangles.ll`): a
/// 12-byte header whose first dword's low 17 bits count 16-byte block
/// records after it, then a dword per triangle (the second header dword
/// counts them), then 16-bit indices, which a block record places at up
/// to 2 × 0x1FFFF bytes and a triangle's dword up to 254 bytes further.
/// The end is taken from the block records (all of them read: #2282); 0
/// if the header cannot be read. The bytes are read from the system copy
/// of a piece's address.
pub(crate) fn packed_indices(ib: u64) -> u64 {
    // A piece's address is not memory: its system copy is read
    // (`crate::pieces`).
    let ib = crate::pieces::readable(ib, 12, crate::pieces::Reader::PackedIndices);
    let (Some(d0), Some(d1)) = (read::<u32>(ib), read::<u32>(ib + 4)) else {
        return 0;
    };
    packed_len_read(d0, d1, |records| read_records((ib + 12) as *const u8, records))
}

/// [`packed_indices`] for header dwords `d0`, `d1`, its block records read
/// by `read` into this thread's scratch ([`with_records_scratch`]). Records
/// that cannot be read, whatever part of them `read` wrote before it failed,
/// are not used: the furthest placement is then the format's furthest.
fn packed_len_read(d0: u32, d1: u32, read: impl FnOnce(&mut [u8]) -> bool) -> u64 {
    let len = (u64::from(d0 & 0x1FFFF) * 16) as usize;
    with_records_scratch(len, |records| {
        let read = len != 0 && read(records);
        packed_indices_len(d0, d1, if read { records } else { &[] })
    })
}

/// Retained capacity of [`RECORDS_SCRATCH`] between calls: a geometry with
/// more block records (up to 2 MiB) borrows a larger buffer once and gives
/// the excess back, so an outlier does not pin it on every builder thread.
const RECORDS_SCRATCH_KEEP: usize = 256 << 10;

thread_local! {
    /// The block records of [`packed_indices`], reused across calls on
    /// this thread (one per packed-index geometry of every build).
    static RECORDS_SCRATCH: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Runs `f` over a `len`-byte scratch slice of this thread's
/// [`RECORDS_SCRATCH`] (a fresh one if it is in use: a nested call), its
/// capacity trimmed to [`RECORDS_SCRATCH_KEEP`] afterwards. The bytes are
/// whatever the last call left: the caller overwrites them all or reads none.
fn with_records_scratch<R>(len: usize, f: impl FnOnce(&mut [u8]) -> R) -> R {
    RECORDS_SCRATCH.with(|cell| match cell.try_borrow_mut() {
        Ok(mut scratch) => {
            if scratch.len() < len {
                scratch.resize(len, 0);
            }
            let out = f(&mut scratch[..len]);
            if scratch.capacity() > RECORDS_SCRATCH_KEEP {
                scratch.truncate(RECORDS_SCRATCH_KEEP);
                scratch.shrink_to(RECORDS_SCRATCH_KEEP);
            }
            out
        }
        Err(_) => f(&mut vec![0u8; len]),
    })
}

/// Reads the block records at `src` into `dst`: in place through the
/// VEH-guarded copy first (as [`read`]), else through the kernel.
fn read_records(src: *const u8, dst: &mut [u8]) -> bool {
    read_records_with(src, dst, crate::safecopy::copy_known, |src, dst| crate::host::read_into(src, dst))
}

/// [`read_records`] with its two readers: `in_place` first, then `kernel`
/// over the whole of `dst` (what a failed in-place copy wrote is overwritten
/// or, if both fail, not used: [`packed_len_read`]).
fn read_records_with(
    src: *const u8,
    dst: &mut [u8],
    in_place: impl FnOnce(*const u8, *mut u8, usize) -> bool,
    kernel: impl FnOnce(*const u8, &mut [u8]) -> bool,
) -> bool {
    in_place(src, dst.as_mut_ptr(), dst.len()) || kernel(src, dst)
}

/// [`packed_indices`]'s arithmetic, for header dwords `d0`, `d1` and the
/// block records read (none: there are none or they could not be read,
/// and the furthest placement is the format's furthest).
fn packed_indices_len(d0: u32, d1: u32, records: &[u8]) -> u64 {
    let blocks = u64::from(d0 & 0x1FFFF);
    let triangles = 12 + 16 * blocks;
    let indices = triangles + 4 * u64::from(d1);
    let mut furthest = 0u64;
    for r in records.chunks_exact(16) {
        let x = u32::from_le_bytes([r[0], r[1], r[2], r[3]]);
        let y = u32::from_le_bytes([r[4], r[5], r[6], r[7]]);
        furthest = furthest.max(u64::from(((x << 2) & 0x1_0000) | (y & 0xFFFF)));
    }
    if records.is_empty() {
        furthest = 0x1FFFF;
    }
    indices + 2 * furthest + 256 + 4
}

/// The address a view of a ray-tracing structure names, for a shader that takes it as
/// numbers (`draw.rs` `host_word`) or for the host structure mapped there (`crate::rt`): a
/// shader resource view of dimension
/// `D3D12_SRV_DIMENSION_RAYTRACING_ACCELERATION_STRUCTURE` (11), no resource, its `Location`
/// in the description's dwords 4 and 5. Only with the builder's calls hooked: without them no
/// structure is built, and a program is given 0.
pub(crate) fn structure_view(view: &crate::descriptor::View) -> Option<u64> {
    if !hooked() {
        return None;
    }
    crate::descriptor::structure_address(view).filter(|&at| at != 0)
}

/// In place of `XboxBvhBuilder::GetRaytracingAccelerationStructurePrebuildInfo(inputs,
/// stream, info)`: `info` (result, scratch and update scratch sizes, 24 bytes) is the host's
/// answer for the D3D12 inputs at `inputs` (`crate::rt`). With `LARP_RT=off` the inputs
/// get minimal bookkeeping sizes. If hardware mode is unavailable the DLL answers.
pub extern "system" fn prebuild(this: usize, inputs: *const u8, stream: *const u8, info: *mut u8) {
    let _zone = larp_tracy::zone!("ray tracing: the title asks a structure's sizes");
    match crate::rt::prebuild(inputs as u64, stream as u64) {
        Some(sizes) if !info.is_null() => {
            // SAFETY: the title's out-parameter, 24 bytes it gave for the answer.
            unsafe { info.cast::<[u64; 3]>().write_unaligned(sizes) };
        }
        Some(_) => {}
        None => {
            // SAFETY: the DLL's function as the title's import was bound (set before any call
            // reaches this hook), called as the title calls it.
            let console: extern "system" fn(usize, *const u8, *const u8, *mut u8) =
                unsafe { std::mem::transmute(CONSOLE_PREBUILD.load(Ordering::Acquire)) };
            console(this, inputs, stream, info);
        }
    }
}

/// In place of `XboxBvhBuilder::BuildRaytracingAccelerationStructureBatched2X(
/// list, count, descs)`: the host structures alone.
pub extern "system" fn build(_this: usize, list: usize, count: u32, descs: *const u8) {
    let _zone = larp_tracy::zone!("ray tracing: the title builds structures");
    crate::rt::built(list, count, descs);
}

/// In place of `XboxBvhBuilder::RehydrateRaytracingAccelerationStructureBatched2X(
/// list, count, descs, cpu addresses of the sources)`: the host structures alone. The DLL's
/// call is an HRESULT (E_INVALIDARG for a source that is not dehydrated); the host
/// build does not read the source, and answers S_OK.
pub extern "system" fn rehydrate(_this: usize, list: usize, count: u32, descs: *const u8, cpu: *const u64) -> i32 {
    let _zone = larp_tracy::zone!("ray tracing: the title rehydrates structures");
    crate::rt::rehydrated(list, count, descs, cpu);
    0
}

/// In place of `XboxBvhBuilder::CopyRaytracingAccelerationStructure(list, destination,
/// source, mode)` (the title compacts with it): the host structures alone (a compaction
/// compacts the host's).
pub extern "system" fn copy(_this: usize, list: usize, dest: u64, source: u64, mode: u32) {
    let _zone = larp_tracy::zone!("ray tracing: the title copies a structure");
    crate::rt::copied(list, dest, source, mode);
}

/// In place of `xmem_alloc_wc_256_or_break(size)`: a block of structure memory of `size`
/// bytes, a host buffer's card address (`crate::rt::block`); the title's own function (`title`)
/// makes it without host ray tracing, or where no buffer could be made.
pub fn structure_block(size: u64, title: impl FnOnce(u64) -> u64) -> u64 {
    crate::rt::block(size, title)
}

/// In place of `xmem_free_bvh(memory)`: the title gives back the structure memory at `at`
/// (`crate::rt::freed`). True: the title's own function is to run as well (a range its arena
/// handed out goes back to the arena; memory the layer did not make goes where the title sends
/// it).
pub fn structure_freed(at: u64) -> bool {
    crate::rt::freed(at)
}

/// The hooks are in place (`apps/larp` detoured the two memory functions, then wrote the
/// title's imports); `console_prebuild` is what the prebuild's import was bound to, called when
/// the host has no ray tracing. Before this, the detoured memory functions run as they were.
pub fn now_hooked(console_prebuild: usize) {
    CONSOLE_PREBUILD.store(console_prebuild, Ordering::Release);
    HOOKED.store(true, Ordering::Release);
    tracing::info!(
        "ray-tracing structure builder: the title's calls into it are hooked (prebuild, build, rehydrate, copy), \
         and its structure memory's two functions (a block, a free); the host answers them while it has ray tracing"
    );
}

/// The title's global that holds its ray-tracing structure arena (`g_mem_bvh_arena_q`, an
/// allocator object or null), in the image (0: not known for this build).
static ARENA: AtomicUsize = AtomicUsize::new(0);

/// The title's allocation-failure counts of structure memory (`g_mem_bvh_alloc_fail_count_q`,
/// two qwords), in the image (0: not known for this build).
static FAILURES: AtomicUsize = AtomicUsize::new(0);

/// The addresses of the title's `g_mem_bvh_arena_q` and `g_mem_bvh_alloc_fail_count_q`.
pub fn arena_at(global: usize, failures: Option<usize>) {
    ARENA.store(global, Ordering::Release);
    FAILURES.store(failures.unwrap_or(0), Ordering::Release);
}

/// The title's arena object and its vtable entry at `slot`; `None` without one (not known for
/// this build, none made yet, or after the device's end).
#[inline]
fn arena_entry(slot: u64) -> Option<(u64, u64)> {
    static CACHED_ARENA: AtomicU64 = AtomicU64::new(0);
    static CACHED_48: AtomicU64 = AtomicU64::new(0);
    static CACHED_C0: AtomicU64 = AtomicU64::new(0);
    let global = ARENA.load(Ordering::Acquire) as u64;
    let arena = read::<u64>(global).filter(|&a| a != 0)?;
    if CACHED_ARENA.load(Ordering::Acquire) == arena {
        let cached = match slot {
            0x48 => CACHED_48.load(Ordering::Relaxed),
            0xC0 => CACHED_C0.load(Ordering::Relaxed),
            _ => 0,
        };
        if cached != 0 {
            return Some((arena, cached));
        }
    }
    let vtable = read::<u64>(arena)?;
    let entry = read::<u64>(vtable + slot).filter(|&f| f != 0)?;
    if slot == 0x48 || slot == 0xC0 {
        let e48 = if slot == 0x48 { entry } else { read::<u64>(vtable + 0x48).unwrap_or(0) };
        let ec0 = if slot == 0xC0 { entry } else { read::<u64>(vtable + 0xC0).unwrap_or(0) };
        CACHED_48.store(e48, Ordering::Relaxed);
        CACHED_C0.store(ec0, Ordering::Relaxed);
        CACHED_ARENA.store(arena, Ordering::Release);
    }
    Some((arena, entry))
}

/// The size of the range the title's structure arena handed out at `at` (on its 256 bytes), 0
/// for an address it did not hand out or without an arena. By the allocator's own size entry
/// (its vtable's +0x48, (this, address)), which takes a lock of the title's: call it with no
/// lock of the layer held.
pub(crate) fn handed_out(at: u64) -> u64 {
    let Some((arena, entry)) = arena_entry(0x48) else { return 0 };
    // SAFETY: the title's allocator's size entry, called as the title calls it.
    let size: extern "system" fn(u64, u64) -> u64 = unsafe { std::mem::transmute(entry as usize) };
    size(arena, at)
}

/// Whether `at` lies in the title's structure arena's block (its vtable's +0xC0, (this,
/// address), what `xmem_free_bvh` asks); false without an arena. A title lock, as
/// [`handed_out`].
pub(crate) fn in_arena(at: u64) -> bool {
    let Some((arena, entry)) = arena_entry(0xC0) else { return false };
    // SAFETY: the title's allocator's owns entry, called as `xmem_free_bvh` calls it.
    let owns: extern "system" fn(u64, u64) -> u8 = unsafe { std::mem::transmute(entry as usize) };
    owns(arena, at) != 0
}

/// The title's count of failed allocations of structure memory since its start (the larger of
/// its two qwords: `rt_scene_render_update` copies the one into the other at each update and
/// the allocators add to one); `None` where not known for this build.
#[cfg(feature = "diagnostics")]
pub(crate) fn alloc_failures() -> Option<u64> {
    let at = FAILURES.load(Ordering::Acquire) as u64;
    if at == 0 {
        return None;
    }
    Some(read::<u64>(at)?.max(read::<u64>(at + 8)?))
}

/// Binds since the last report of each program that walks structures ([`walker_bound`]).
#[cfg(feature = "diagnostics")]
static WALKS: Mutex<Vec<(String, u64)>> = Mutex::new(Vec::new());

/// A compute program that reads title memory by address, or traces a host structure, is bound for a dispatch (diagnostics): one of the title's programs with a node
/// test, the only ones that do either (64 of them; [`WALKERS`] names the 13 read so far).
/// Counted by program for the report.
#[cfg(feature = "diagnostics")]
pub(crate) fn walker_bound(hash: &str) {
    let mut w = WALKS.lock().unwrap_or_else(|e| e.into_inner());
    match w.iter_mut().find(|e| e.0 == hash) {
        Some(e) => e.1 += 1,
        None => w.push((hash.to_owned(), 1)),
    }
}

/// The frame line (diagnostics).
#[cfg(feature = "diagnostics")]
pub(crate) fn report(frames: f64) {
    let mut walks = std::mem::take(&mut *WALKS.lock().unwrap_or_else(|e| e.into_inner()));
    if !walks.is_empty() {
        walks.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let text: Vec<String> = walks
            .iter()
            .map(|(hash, n)| {
                let name = WALKERS.iter().find(|w| w.0 == hash).map_or("", |w| w.1);
                format!("{hash} {name} {:.2}", *n as f64 / frames)
            })
            .collect();
        tracing::debug!(
            "  programs that walk structures, binds for a dispatch per frame ({} programs): {}",
            walks.len(),
            text.join(", ")
        );
    }
    crate::memory::report(frames);
}

/// The title's programs that walk structures (`image_bvh*`): larp hash,
/// name.
#[cfg(feature = "diagnostics")]
const WALKERS: [(&str, &str); 13] = [
    ("0873f80dd84a3c5c", "RaytraceShadows_Mixed"),
    ("17829ac71aab4e8d", "RTDistantShadowTraceTemporalUpsample4X32_Tiled"),
    ("32ed072b9f845048", "LaserLightShadowRaytracing"),
    ("3592426e3e9142d8", "Primary_GatherVBuffer_WithFar"),
    ("36f04a4ed0ad1d9b", "GatherAlphaVBuffer_WithFar"),
    ("559d9f0184e15fe3", "TraceShadowRays_Checkerboard"),
    ("6d7fe7745ab9c6d8", "RaytraceVBuffer_RayBinning_ShaderBinning_Mixed_WithFar"),
    ("a1b20bc47e3c9597", "RTDistantShadowTrace32_Tiled"),
    ("afeea48bbb9913ad", "RTDistantShadowTraceLeakPlugTemporalUpsample4X32_Tiled"),
    ("b58eb3ca6ee46427", "IrradianceCache_GatherVBuffer_WithFar"),
    ("e8c962358d862e3f", "RTDistantShadowTraceLeakPlug32_Tiled"),
    ("f22a76fcb967ee59", "ScreenProbes_TraceRays_RayBinning_BVH_Mixed_ShaderBinning_WithFar"),
    ("f607780aa8e502d0", "IrradianceCache_ShadowTrace_WithFar"),
];

/// In the timing run (`LARP_GPU_TIMING`): the card's time of each program that walks
/// structures (diagnostics). `by`: the commands' time by what they ran (`copystat.rs`).
#[cfg(feature = "diagnostics")]
pub(crate) fn timing_line(by: &[(String, CommandTiming)], frames: f64) {
    let hash_of = |what: &str| -> Option<String> {
        let at = what.find("[compute ")? + "[compute ".len();
        Some(what[at..].chars().take(16).collect())
    };
    let mut all = CommandTiming::default();
    let mut walks: Vec<(&'static str, CommandTiming)> = Vec::new();
    for (what, timing) in by {
        let Some(hash) = hash_of(what) else { continue };
        if let Some((_, name)) = WALKERS.iter().find(|(h, _)| *h == hash) {
            all.merge(*timing);
            match walks.iter_mut().find(|w| w.0 == *name) {
                Some(w) => w.1.merge(*timing),
                None => walks.push((name, *timing)),
            }
        }
    }
    walks.sort_by_key(|(_, timing)| std::cmp::Reverse(timing.ns));
    let walk_text: Vec<String> = walks
        .iter()
        .map(|(name, timing)| {
            format!(
                "{name} {:.2} ms in {:.1} (longest {:.2} ms)",
                timing.ms_per_frame(frames),
                timing.calls as f64 / frames,
                timing.longest_ms()
            )
        })
        .collect();
    tracing::debug!(
        "  the card's time (timing run), ray tracing: the programs that walk structures {:.1} ms a frame: {}",
        all.ms_per_frame(frames),
        if walk_text.is_empty() { "none".to_owned() } else { walk_text.join(", ") },
    );
}

#[cfg(test)]
mod tests {
    use super::{
        RECORDS_SCRATCH, RECORDS_SCRATCH_KEEP, packed_indices, packed_indices_len, packed_len_read, read_records,
        read_records_with, with_records_scratch,
    };

    /// A 16-byte block record: `x` and `y` as the loaders read them.
    fn record(x: u32, y: u32) -> [u8; 16] {
        let mut r = [0u8; 16];
        r[0..4].copy_from_slice(&x.to_le_bytes());
        r[4..8].copy_from_slice(&y.to_le_bytes());
        r
    }

    /// Within the old 4096-record window the length is what it was.
    #[test]
    fn packed_indices_len_preserved_within_old_cap() {
        let (blocks, d1) = (100u32, 50u32);
        let mut records = Vec::new();
        for i in 0..blocks {
            records.extend_from_slice(&record(0, if i == 30 { 0x1234 } else { 0 }));
        }
        let expected = 12 + 16 * u64::from(blocks) + 4 * u64::from(d1) + 2 * 0x1234 + 256 + 4;
        assert_eq!(packed_indices_len(blocks, d1, &records), expected);
    }

    /// The furthest placement in record 4500, past the old window: the
    /// capped scan gave 120272, under-sizing the host copy (#2282).
    #[test]
    fn packed_indices_len_scans_past_4096_records() {
        let (blocks, d1) = (5000u32, 10000u32);
        let mut records = Vec::new();
        for i in 0..blocks {
            records.extend_from_slice(&record(0, if i == 4500 { 0xFFFF } else { 0 }));
        }
        let expected = 12 + 16 * u64::from(blocks) + 4 * u64::from(d1) + 2 * 0xFFFF + 256 + 4;
        assert_eq!(expected, 251342);
        assert_eq!(packed_indices_len(blocks, d1, &records), expected);
    }

    /// Records that cannot be read (or none): the format's furthest.
    #[test]
    fn packed_indices_len_falls_back_without_records() {
        assert_eq!(packed_indices_len(3, 2, &[]), 12 + 16 * 3 + 4 * 2 + 2 * 0x1FFFF + 256 + 4);
    }

    /// The thread's scratch is reused across calls: same allocation, no
    /// fresh `Vec` per packed-index geometry.
    #[test]
    fn records_scratch_reuses_one_buffer_per_thread() {
        std::thread::spawn(|| {
            let first = with_records_scratch(4096, |r| r.as_ptr() as usize);
            let second = with_records_scratch(1024, |r| {
                assert_eq!(r.len(), 1024);
                r.as_ptr() as usize
            });
            assert_eq!(first, second);
            RECORDS_SCRATCH.with(|c| assert!(c.borrow().capacity() >= 4096));
        })
        .join()
        .unwrap();
    }

    /// An outlier (up to 2 MiB of records) is served whole, and the
    /// retained capacity is trimmed back afterwards.
    #[test]
    fn records_scratch_trims_outliers() {
        std::thread::spawn(|| {
            let big = 2 << 20;
            assert_eq!(with_records_scratch(big, |r| r.len()), big);
            RECORDS_SCRATCH.with(|c| assert!(c.borrow().capacity() <= RECORDS_SCRATCH_KEEP));
            assert_eq!(with_records_scratch(16, |r| r.len()), 16);
        })
        .join()
        .unwrap();
    }

    /// A nested call (the scratch already borrowed) gets its own buffer.
    #[test]
    fn records_scratch_nested_call_gets_its_own_buffer() {
        with_records_scratch(64, |outer| {
            outer.fill(0xAB);
            with_records_scratch(64, |inner| {
                assert_ne!(inner.as_ptr(), outer.as_ptr());
                inner.fill(0);
            });
            assert!(outer.iter().all(|&b| b == 0xAB));
        });
    }

    /// Records read through the scratch (in place, then kernel fallback)
    /// give the same length as a fresh read, and stale bytes from a longer
    /// earlier call never reach a shorter one.
    #[test]
    fn packed_records_through_scratch_match_fresh_read() {
        std::thread::spawn(|| {
            let mut big = Vec::new();
            for i in 0..300u32 {
                big.extend_from_slice(&record(0, if i == 299 { 0xFFFF } else { 0 }));
            }
            let mut small = Vec::new();
            for i in 0..8u32 {
                small.extend_from_slice(&record(0, if i == 3 { 0x40 } else { 0 }));
            }
            let len_of = |src: &[u8], blocks: u32| {
                with_records_scratch(src.len(), |r| {
                    assert!(read_records(src.as_ptr(), r));
                    packed_indices_len(blocks, 7, r)
                })
            };
            assert_eq!(len_of(&big, 300), packed_indices_len(300, 7, &big));
            assert_eq!(len_of(&small, 8), packed_indices_len(8, 7, &small));
        })
        .join()
        .unwrap();
    }

    /// The in-place copy cannot serve the read (it faults part way, having
    /// written some bytes): the kernel reads the whole range again, and the
    /// records are the source's exactly.
    #[test]
    fn records_fall_back_to_the_kernel_when_the_in_place_copy_fails() {
        let mut src = Vec::new();
        for i in 0..6u32 {
            src.extend_from_slice(&record(0, if i == 4 { 0x300 } else { 0 }));
        }
        let mut dst = vec![0u8; src.len()];
        let mut kernel_called = false;
        let ok = read_records_with(
            src.as_ptr(),
            &mut dst,
            |_, dst, len| {
                // SAFETY: `dst` is `len` writable bytes: a partial, wrong copy.
                unsafe { std::ptr::write_bytes(dst, 0xEE, len / 2) };
                false
            },
            |src, dst| {
                kernel_called = true;
                // SAFETY: `src` is `dst.len()` readable bytes (the test's own).
                unsafe { std::ptr::copy_nonoverlapping(src, dst.as_mut_ptr(), dst.len()) };
                true
            },
        );
        assert!(ok && kernel_called);
        assert_eq!(dst, src);
        // The in-place copy served: the kernel is not asked.
        let ok = read_records_with(src.as_ptr(), &mut dst, |_, _, _| true, |_, _| panic!("kernel read"));
        assert!(ok);
    }

    /// Both readers fail after writing part of the scratch: none of those
    /// bytes is used (the format's furthest), and the next call, which reads
    /// all its records, sees only its own.
    #[test]
    fn failed_record_reads_discard_partial_bytes() {
        std::thread::spawn(|| {
            let (d0, d1) = (8u32, 5u32);
            let fallback = packed_indices_len(d0, d1, &[]);
            let len = packed_len_read(d0, d1, |records| {
                read_records_with(
                    std::ptr::null(),
                    records,
                    |_, dst, len| {
                        // SAFETY: `dst` is `len` writable bytes.
                        unsafe { std::ptr::write_bytes(dst, 0xFF, len) };
                        false
                    },
                    |_, dst| {
                        dst[..16].copy_from_slice(&record(0, 0xFFFF));
                        false
                    },
                )
            });
            assert_eq!(len, fallback);
            let mut good = Vec::new();
            for i in 0..8u32 {
                good.extend_from_slice(&record(0, if i == 2 { 0x10 } else { 0 }));
            }
            let read = packed_len_read(d0, d1, |records| read_records(good.as_ptr(), records));
            assert_eq!(read, packed_indices_len(d0, d1, &good));
            assert!(read < fallback);
        })
        .join()
        .unwrap();
    }

    /// Through real memory: records that end in a page with no access fail
    /// both readers (the in-place copy faults, the kernel reads part) and the
    /// length is the format's furthest; the same records within the readable
    /// page give their own length.
    #[test]
    fn packed_indices_over_an_unreadable_page_takes_the_format_furthest() {
        use windows_sys::Win32::System::Memory::{
            MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_NOACCESS, PAGE_READWRITE, VirtualAlloc, VirtualFree, VirtualProtect,
        };
        const PAGE: usize = 4096;
        // SAFETY: two committed pages of ours; the second made inaccessible.
        let base = unsafe { VirtualAlloc(std::ptr::null(), 2 * PAGE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) }.cast::<u8>();
        assert!(!base.is_null());
        let mut old = 0;
        // SAFETY: the second page of the allocation above.
        assert_ne!(unsafe { VirtualProtect(base.add(PAGE).cast(), PAGE, PAGE_NOACCESS, &mut old) }, 0);
        let (blocks, d1) = (8u32, 5u32);
        let header = |at: *mut u8| {
            // SAFETY: 12 writable bytes at `at` in the first page.
            unsafe {
                std::ptr::copy_nonoverlapping(blocks.to_le_bytes().as_ptr(), at, 4);
                std::ptr::copy_nonoverlapping(d1.to_le_bytes().as_ptr(), at.add(4), 4);
            }
        };
        let mut records = Vec::new();
        for i in 0..blocks {
            records.extend_from_slice(&record(0, if i == 1 { 0x20 } else { 0 }));
        }
        // Header readable, records run 64 bytes into the inaccessible page.
        let cut = PAGE - 12 - (records.len() - 64);
        // SAFETY: the header and the records' readable part, in the first page.
        let ib = unsafe { base.add(cut) };
        header(ib);
        // SAFETY: as above.
        unsafe { std::ptr::copy_nonoverlapping(records.as_ptr(), ib.add(12), records.len() - 64) };
        assert_eq!(packed_indices(ib as u64), packed_indices_len(blocks, d1, &[]));
        // Wholly readable: the records' own length.
        // SAFETY: well inside the first page.
        let ib = unsafe { base.add(256) };
        header(ib);
        // SAFETY: as above.
        unsafe { std::ptr::copy_nonoverlapping(records.as_ptr(), ib.add(12), records.len()) };
        assert_eq!(packed_indices(ib as u64), packed_indices_len(blocks, d1, &records));
        // SAFETY: the allocation above, released whole.
        unsafe { VirtualFree(base.cast(), 0, MEM_RELEASE) };
    }
}
