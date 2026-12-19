//! Per-device memo for the raw DXR prebuild triple. Only the two sizing
//! paths opt in. The empty structure is always sized directly at startup.

use std::collections::HashMap;
use std::hash::{BuildHasher, RandomState};
#[cfg(feature = "diagnostics")]
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

use smallvec::SmallVec;
use windows::Win32::Graphics::Direct3D12::*;

type Inputs = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS;
type Geometry = D3D12_RAYTRACING_GEOMETRY_DESC;
type Info = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO;
type Key = SmallVec<[u64; 10]>;
const CAPACITY: usize = 4096;
const MAX_TRIANGLES: usize = 32;

pub(super) enum Site {
    Title,
    Job,
}

// Encode the effective inputs, after stand-ins and flag policy. Explicit
// 32-bit lanes preserve unknown flag and format bits without hashing padding.
fn pair(low: u32, high: u32) -> u64 {
    u64::from(low) | (u64::from(high) << 32)
}

fn shape(inputs: &Inputs, geometries: &[Geometry]) -> Option<Key> {
    if inputs.DescsLayout != D3D12_ELEMENTS_LAYOUT_ARRAY {
        return None;
    }
    let mut key = Key::new();
    key.push(pair(inputs.Type.0 as u32, inputs.Flags.0 as u32));
    match inputs.Type {
        D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL if geometries.is_empty() => {
            // SAFETY: host_inputs selects InstanceDescs for the top level.
            let present = unsafe { inputs.Anonymous.InstanceDescs != 0 };
            key.push(pair(inputs.NumDescs, u32::from(present)));
        }
        D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL
            if geometries.len() == inputs.NumDescs as usize
                && geometries.len() <= MAX_TRIANGLES =>
        {
            // SAFETY: array layout selects pGeometryDescs. Only key the slice
            // actually passed to the driver, without storing its pointer.
            if unsafe { inputs.Anonymous.pGeometryDescs } != geometries.as_ptr() {
                return None;
            }
            key.push(u64::from(inputs.NumDescs));
            key.reserve(4 * geometries.len());
            for g in geometries {
                if g.Type != D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES {
                    return None;
                }
                // SAFETY: checked the active geometry union member above.
                let t = unsafe { g.Anonymous.Triangles };
                let presence = u32::from(t.Transform3x4 != 0)
                    | (u32::from(t.IndexBuffer != 0) << 1)
                    | (u32::from(t.VertexBuffer.StartAddress != 0) << 2);
                key.extend_from_slice(&[
                    pair(g.Flags.0 as u32, presence),
                    pair(t.IndexFormat.0 as u32, t.VertexFormat.0 as u32),
                    pair(t.IndexCount, t.VertexCount),
                    t.VertexBuffer.StrideInBytes,
                ]);
            }
        }
        _ => return None,
    }
    Some(key)
}

// The map compares full slices, including on hash collisions. The clock
// shares their allocation and can sweep reference bits without rehashing.
#[derive(Default)]
struct Clock<S = RandomState> {
    entries: HashMap<Arc<[u64]>, (Info, usize), S>,
    slots: Vec<(Arc<[u64]>, bool)>,
    hand: usize,
}

impl<S: BuildHasher> Clock<S> {
    fn get(&mut self, key: &[u64]) -> Option<Info> {
        let &(info, slot) = self.entries.get(key)?;
        self.slots[slot].1 = true;
        Some(info)
    }

    // Caller rechecked absence under the same lock.
    fn insert(&mut self, key: &[u64], info: Info) {
        let key: Arc<[u64]> = key.into();
        let slot = if self.slots.len() < CAPACITY {
            self.slots.push((key.clone(), true));
            self.slots.len() - 1
        } else {
            while std::mem::take(&mut self.slots[self.hand].1) {
                self.hand = (self.hand + 1) % CAPACITY;
            }
            let victim = self.hand;
            self.entries.remove(&self.slots[victim].0);
            self.slots[victim] = (key.clone(), true);
            self.hand = (victim + 1) % CAPACITY;
            victim
        };
        self.entries.insert(key, (info, slot));
    }
}

pub(super) struct Memo {
    // None permanently disables reuse on this device after a discrepancy.
    cache: Mutex<Option<Clock>>,
    stats: [Stats; 4],
}

impl Memo {
    pub(super) fn configured() -> Option<Box<Self>> {
        std::env::var_os("LARP_RT_PREBUILD_MEMO")
            .is_some_and(|v| v == "1")
            .then(|| Box::new(Self::new()))
    }

    fn new() -> Self {
        Self {
            cache: Mutex::new(Some(Clock::default())),
            stats: Default::default(),
        }
    }

    fn query(
        &self,
        inputs: &Inputs,
        geometries: &[Geometry],
        site: Site,
        healthy: impl Fn() -> bool,
        driver: impl FnOnce() -> Info,
    ) -> Info {
        let top = inputs.Type == D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL;
        let stats = &self.stats[site as usize * 2 + usize::from(top)];
        let direct = || stats.driver_ns.time(driver);
        let lock = || {
            stats
                .lock_ns
                .time(|| self.cache.lock().unwrap_or_else(|e| e.into_inner()))
        };
        let Some(key) = stats
            .key_ns
            .time(|| shape(inputs, geometries))
            .filter(|_| healthy())
        else {
            stats.bypasses.add(1);
            return direct();
        };
        stats
            .key_bytes
            .add(std::mem::size_of_val(key.as_slice()) as u64);
        let hit = {
            let mut guard = lock();
            let Some(clock) = guard.as_mut() else {
                drop(guard);
                stats.bypasses.add(1);
                return direct();
            };
            clock.get(&key)
        };
        if let Some(info) = hit {
            if !stats.validate_hit() {
                return info;
            }
        } else {
            stats.misses.add(1);
        }

        // Neither driver entry point runs under the mutex. A racing miss
        // can publish first, or a sampled entry can be evicted in the meantime.
        let info = direct();
        let ok = healthy();
        let mut guard = lock();
        let Some(clock) = guard.as_mut() else {
            return info;
        };
        let current = clock.get(&key);
        if let Some(previous) = hit.into_iter().chain(current).find(|&old| old != info) {
            let stale = guard.take();
            drop(guard);
            drop(stale);
            tracing::error!(
                ?previous,
                ?info,
                ?key,
                "RT prebuild sizes disagree, disabling memo on this device"
            );
        } else if !ok || info.ResultDataMaxSizeInBytes == 0 {
            stats.bypasses.add(1);
        } else if current.is_none() {
            clock.insert(&key, info);
        }
        info
    }

    #[cfg(feature = "diagnostics")]
    pub(super) fn report(&self) {
        for (stats, site) in
            self.stats
                .iter()
                .zip(["title BLAS", "title TLAS", "job BLAS", "job TLAS"])
        {
            let hits = stats.hits.0.load(Relaxed);
            let misses = stats.misses.0.load(Relaxed);
            let bypasses = stats.bypasses.0.load(Relaxed);
            if hits + misses + bypasses > 0 {
                tracing::debug!(
                    site,
                    hits,
                    misses,
                    bypasses,
                    hit_rate = hits as f64 / (hits + misses).max(1) as f64,
                    key_bytes = stats.key_bytes.0.load(Relaxed),
                    key_ns = stats.key_ns.0.load(Relaxed),
                    lock_ns = stats.lock_ns.0.load(Relaxed),
                    driver_ns = stats.driver_ns.0.load(Relaxed),
                    "RT prebuild memo totals"
                );
            }
        }
    }
}

// All counters and timers compile away outside diagnostics.
#[derive(Default)]
struct Counter(#[cfg(feature = "diagnostics")] AtomicU64);

impl Counter {
    fn add(&self, _amount: u64) {
        #[cfg(feature = "diagnostics")]
        self.0.fetch_add(_amount, Relaxed);
    }

    fn time<T>(&self, f: impl FnOnce() -> T) -> T {
        #[cfg(feature = "diagnostics")]
        let start = std::time::Instant::now();
        let result = f();
        #[cfg(feature = "diagnostics")]
        self.add(start.elapsed().as_nanos() as u64);
        result
    }
}

#[derive(Default)]
struct Stats {
    #[cfg(feature = "diagnostics")]
    hits: Counter,
    misses: Counter,
    bypasses: Counter,
    key_bytes: Counter,
    key_ns: Counter,
    lock_ns: Counter,
    driver_ns: Counter,
}

impl Stats {
    fn validate_hit(&self) -> bool {
        #[cfg(feature = "diagnostics")]
        {
            self.hits.0.fetch_add(1, Relaxed) % 1024 == 1023
        }
        #[cfg(not(feature = "diagnostics"))]
        {
            false
        }
    }
}

pub(super) fn query_prebuild(
    ready: &super::Ready,
    inputs: &Inputs,
    geometries: &[Geometry],
    site: Site,
) -> Info {
    let direct = || {
        let mut info = Info::default();
        // SAFETY: both callers keep the host_inputs array alive through
        // this synchronous query. The driver reads no GPU addresses.
        unsafe {
            ready
                .device
                .GetRaytracingAccelerationStructurePrebuildInfo(inputs, &mut info)
        };
        info
    };
    let Some(memo) = &ready.prebuild else {
        return direct();
    };
    // SAFETY: the interface belongs to this live Ready.
    let healthy = || unsafe { ready.device.GetDeviceRemovedReason() }.is_ok();
    memo.query(inputs, geometries, site, healthy, direct)
}

#[cfg(test)]
mod tests {
    use super::super::{ALLOW_COMPACTION, ALLOW_UPDATE, PERFORM_UPDATE, host_inputs};
    use super::*;
    use std::cell::Cell;
    use std::hash::{BuildHasherDefault, Hasher};
    use std::sync::Barrier;
    use windows::Win32::Graphics::Dxgi::Common::*;

    fn triangle() -> Geometry {
        Geometry {
            Type: D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES,
            Flags: D3D12_RAYTRACING_GEOMETRY_FLAG_OPAQUE,
            Anonymous: D3D12_RAYTRACING_GEOMETRY_DESC_0 {
                Triangles: D3D12_RAYTRACING_GEOMETRY_TRIANGLES_DESC {
                    Transform3x4: 16,
                    IndexFormat: DXGI_FORMAT_R16_UINT,
                    VertexFormat: DXGI_FORMAT_R32G32B32_FLOAT,
                    IndexCount: 300,
                    VertexCount: 100,
                    IndexBuffer: 32,
                    VertexBuffer: D3D12_GPU_VIRTUAL_ADDRESS_AND_STRIDE {
                        StartAddress: 64,
                        StrideInBytes: 12,
                    },
                },
            },
        }
    }

    fn blas(gs: &[Geometry]) -> Inputs {
        host_inputs(false, 0, 0, gs, 0)
    }

    fn key(gs: &[Geometry]) -> Key {
        shape(&blas(gs), gs).unwrap()
    }

    fn info(result: u64) -> Info {
        Info {
            ResultDataMaxSizeInBytes: result,
            ScratchDataSizeInBytes: 0,
            UpdateScratchDataSizeInBytes: 512,
        }
    }

    #[test]
    fn every_triangle_field_and_descriptor_order_matter() {
        let base = triangle();
        let original = key(&[base]);
        let mut g = base;
        g.Flags.0 ^= i32::MIN;
        assert_ne!(original, key(&[g]));
        assert_ne!(key(&[base, g]), key(&[g, base]));
        assert_ne!(original, key(&[base, base]));
        let mut inputs = blas(std::slice::from_ref(&base));
        inputs.Flags.0 ^= i32::MIN;
        assert_ne!(
            original,
            shape(&inputs, std::slice::from_ref(&base)).unwrap()
        );
        type Change = fn(&mut D3D12_RAYTRACING_GEOMETRY_TRIANGLES_DESC);
        let changes: [Change; 9] = [
            |t| t.Transform3x4 = 0,
            |t| t.IndexBuffer = 0,
            |t| t.VertexBuffer.StartAddress = 0,
            |t| t.IndexFormat = DXGI_FORMAT_R32_UINT,
            |t| t.VertexFormat = DXGI_FORMAT_R32G32_FLOAT,
            |t| t.IndexCount += 3,
            |t| t.VertexCount += 1,
            |t| t.VertexBuffer.StrideInBytes += 4,
            |t| t.VertexBuffer.StrideInBytes += 1 << 32,
        ];
        for (i, change) in changes.into_iter().enumerate() {
            let mut changed = base;
            // SAFETY: triangle() initializes Triangles.
            change(unsafe { &mut changed.Anonymous.Triangles });
            assert_ne!(original, key(&[changed]), "mutation {i}");
        }
        let mut moved = base;
        moved.Anonymous.Triangles.Transform3x4 = 4096;
        moved.Anonymous.Triangles.IndexBuffer = 8192;
        moved.Anonymous.Triangles.VertexBuffer.StartAddress = 16384;
        assert_eq!(original, key(&[moved]));
    }

    #[test]
    fn top_level_uses_count_and_instance_presence_only_for_addresses() {
        let top = |count, addr| shape(&host_inputs(true, 0, count, &[], addr), &[]).unwrap();
        assert_eq!(top(4, 1), top(4, u64::MAX));
        assert_ne!(top(4, 0), top(4, 1));
        assert_ne!(top(4, 1), top(5, 1));
        let mut inputs = host_inputs(true, 0, 0, &[], 0);
        inputs.Flags = blas(&[]).Flags;
        assert_ne!(shape(&inputs, &[]).unwrap(), key(&[]));
        assert!(shape(&inputs, &[triangle()]).is_none());
    }

    #[test]
    fn unsupported_or_mismatched_shapes_always_call_the_driver() {
        let memo = Memo::new();
        let gs = [triangle(); 33];
        assert_eq!(key(&gs[..32]).len(), 130);
        let mut procedural = [triangle()];
        procedural[0].Type = D3D12_RAYTRACING_GEOMETRY_TYPE_PROCEDURAL_PRIMITIVE_AABBS;
        let mut unknown = blas(&gs[..1]);
        unknown.Type.0 = 99;
        let mut layout = blas(&gs[..1]);
        layout.DescsLayout = D3D12_ELEMENTS_LAYOUT_ARRAY_OF_POINTERS;
        for (inputs, geometries) in [
            (blas(&gs), &gs[..]),
            (blas(&procedural), &procedural[..]),
            (unknown, &gs[..1]),
            (layout, &gs[..1]),
            (blas(&gs[..2]), &gs[..1]),
            (blas(&gs[..1]), &gs[1..2]),
        ] {
            assert!(shape(&inputs, geometries).is_none());
            for n in [1, 2] {
                assert_eq!(
                    memo.query(&inputs, geometries, Site::Job, || true, || info(n)),
                    info(n)
                );
            }
        }
        assert!(
            memo.cache
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .entries
                .is_empty()
        );
    }

    #[test]
    fn refit_compaction_and_rehydration_share_only_effective_inputs() {
        let memo = Memo::new();
        let gs = [triangle()];
        let flags = ALLOW_UPDATE | ALLOW_COMPACTION;
        let title = host_inputs(false, flags, 1, &gs, 0);
        assert_eq!(
            memo.query(&title, &gs, Site::Title, || true, || info(4096)),
            info(4096)
        );
        let mut moved = gs;
        moved[0].Anonymous.Triangles.IndexBuffer = 64;
        let job = |flags| host_inputs(false, flags & !PERFORM_UPDATE, 1, &moved, 0);
        // The title floor must never be stored as job scratch.
        for f in [flags, flags | PERFORM_UPDATE] {
            assert_eq!(
                memo.query(&job(f), &moved, Site::Job, || true, || panic!("hit")),
                info(4096)
            );
        }
        for (f, size) in [(ALLOW_UPDATE, 2048), (ALLOW_COMPACTION, 1024)] {
            assert_eq!(
                memo.query(&job(f), &moved, Site::Job, || true, || info(size)),
                info(size)
            );
        }
    }

    #[test]
    fn devices_are_independent_and_failure_cannot_seed_or_serve_a_hit() {
        let a = Memo::new();
        let b = Memo::new();
        let top = host_inputs(true, 0, 3, &[], 1);
        let query =
            |memo: &Memo, healthy, n| memo.query(&top, &[], Site::Job, || healthy, || info(n));
        assert_eq!(query(&a, true, 0), info(0));
        let ok = Cell::new(true);
        assert_eq!(
            a.query(
                &top,
                &[],
                Site::Title,
                || ok.get(),
                || {
                    ok.set(false);
                    info(1)
                }
            ),
            info(1)
        );
        assert!(a.cache.lock().unwrap().as_ref().unwrap().entries.is_empty());
        assert_eq!(query(&a, true, 2), info(2));
        assert_eq!(query(&b, true, 3), info(3));
        assert_eq!(query(&a, false, 4), info(4));
        assert_eq!(query(&a, true, 5), info(2));
        assert_eq!(query(&b, true, 5), info(3));
    }

    #[derive(Default)]
    struct Collide;
    impl Hasher for Collide {
        fn write(&mut self, _: &[u8]) {}
        fn finish(&self) -> u64 {
            0
        }
    }

    #[test]
    fn forced_collisions_compare_the_complete_slice() {
        let mut clock = Clock::<BuildHasherDefault<Collide>>::default();
        clock.insert(&[1, 2, 3], info(1));
        clock.insert(&[1, 2, 4], info(2));
        assert_eq!(clock.get(&[1, 2, 3]), Some(info(1)));
        assert_eq!(clock.get(&[1, 2, 4]), Some(info(2)));
        assert_eq!(clock.get(&[1, 2]), None);
    }

    #[test]
    fn clock_is_bounded_and_gives_recent_hits_a_second_chance() {
        let mut clock: Clock = Clock::default();
        for i in 0..=CAPACITY as u64 {
            clock.insert(&[i], info(i + 1));
        }
        assert_eq!(clock.get(&[0]), None);
        assert_eq!(clock.get(&[1]), Some(info(2)));
        clock.insert(&[CAPACITY as u64 + 1], info(99));
        assert_eq!(clock.get(&[1]), Some(info(2)));
        assert_eq!(clock.get(&[2]), None);
        assert_eq!(clock.slots.len(), CAPACITY);
        assert_eq!(clock.entries.len(), CAPACITY);
    }

    #[test]
    fn racing_misses_recheck_before_publishing() {
        for different in [false, true] {
            let memo = Memo::new();
            let barrier = Barrier::new(2);
            std::thread::scope(|scope| {
                for n in 0..2 {
                    let (memo, barrier) = (&memo, &barrier);
                    scope.spawn(move || {
                        let top = host_inputs(true, 0, 3, &[], 1);
                        let mut value = info(4096);
                        if different {
                            value.UpdateScratchDataSizeInBytes += n;
                        }
                        let answer = memo.query(
                            &top,
                            &[],
                            Site::Job,
                            || true,
                            || {
                                barrier.wait();
                                value
                            },
                        );
                        assert_eq!(answer, value);
                    });
                }
            });
            let guard = memo.cache.lock().unwrap();
            assert_eq!(
                guard.as_ref().map(|c| c.entries.len()),
                (!different).then_some(1)
            );
        }
    }

    #[test]
    fn reentrant_disagreement_disables_even_other_keys() {
        let memo = Memo::new();
        let top = host_inputs(true, 0, 3, &[], 1);
        let answer = memo.query(
            &top,
            &[],
            Site::Job,
            || true,
            || {
                memo.query(&top, &[], Site::Title, || true, || info(1));
                Info {
                    ScratchDataSizeInBytes: 256,
                    ..info(1)
                }
            },
        );
        assert_eq!(answer.ScratchDataSizeInBytes, 256);
        assert!(memo.cache.lock().unwrap().is_none());
        for n in [1, 2] {
            assert_eq!(
                memo.query(&blas(&[]), &[], Site::Job, || true, || info(n)),
                info(n)
            );
        }
    }

    #[cfg(feature = "diagnostics")]
    #[test]
    fn sampled_hit_returns_direct_value_and_disables_on_mismatch() {
        let memo = Memo::new();
        let top = host_inputs(true, 0, 3, &[], 1);
        let query = |n| memo.query(&top, &[], Site::Title, || true, || info(n));
        assert_eq!(query(1), info(1));
        for _ in 1..1024 {
            assert_eq!(query(2), info(1));
        }
        assert_eq!(query(2), info(2));
        assert!(memo.cache.lock().unwrap().is_none());
    }
}
