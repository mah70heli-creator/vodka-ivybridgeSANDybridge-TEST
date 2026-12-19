use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock, TryLockError};

use windows::Win32::Graphics::Direct3D12::{D3D12_RESOURCE_DESC, D3D12_RESOURCE_DIMENSION_BUFFER, ID3D12Resource};

fn enabled(var: &str) -> bool {
    // The other render options remain opt-in. They are independent of slot locking.
    std::env::var(var).is_ok_and(|v| matches!(v.trim(), "1" | "on" | "true"))
}

pub(crate) fn release_held() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| enabled("LARP_OPT_RELEASE_HELD"))
}

// Streaming bursts can touch several thousand descriptors in one drain.
// Allocate the padded locks directly on the heap (256 KiB at most).
const STRIPES: usize = 4096;

#[inline]
fn stripe_at(index: u32, len: usize) -> usize {
    if len == STRIPES {
        (index.wrapping_mul(0x9e37_79b1) >> (u32::BITS - STRIPES.ilog2())) as usize
    } else {
        index as usize % len
    }
}

#[repr(align(64))]
struct Stripe(Mutex<()>);

pub(crate) struct Striped {
    locks: Box<[Stripe]>,
    keys: Box<[AtomicU64]>,
}

/// The record keys of a host heap. All changes to a slot go through its
/// guard, which also protects the D3D12 descriptor and its registry state.
pub(crate) enum Made {
    Single(Mutex<Vec<u64>>),
    Striped(Box<Striped>),
}

pub(crate) enum MadeSlot<'a> {
    Single(MutexGuard<'a, Vec<u64>>, usize),
    Striped {
        _lock: MutexGuard<'a, ()>,
        key: &'a AtomicU64,
    },
}

impl Made {
    pub(crate) fn new(count: usize) -> Self {
        // Zooming rewrites thousands of texture views while the submission
        // thread drains earlier writes. Serialize by slot, so an unrelated
        // view cannot block the whole heap. Keep the old path for A/B tests.
        static STRIPED: OnceLock<bool> = OnceLock::new();
        let striped = *STRIPED.get_or_init(|| {
            !std::env::var("LARP_VIEW_STRIPES").is_ok_and(|v| matches!(v.trim(), "0" | "off" | "false"))
        });
        Self::with_stripes(count, striped)
    }

    fn with_stripes(count: usize, striped: bool) -> Self {
        if striped {
            Self::Striped(Box::new(Striped {
                locks: (0..count.min(STRIPES)).map(|_| Stripe(Mutex::new(()))).collect(),
                keys: (0..count).map(|_| AtomicU64::new(0)).collect(),
            }))
        } else {
            Self::Single(Mutex::new(vec![0; count]))
        }
    }

    pub(crate) fn lock(&self, index: u32) -> MadeSlot<'_> {
        match self {
            Self::Single(keys) => MadeSlot::Single(lock(keys), index as usize),
            Self::Striped(table) => MadeSlot::Striped {
                _lock: lock(&table.locks[stripe_at(index, table.locks.len())].0),
                key: &table.keys[index as usize],
            },
        }
    }

    pub(crate) fn try_lock(&self, index: u32) -> Option<MadeSlot<'_>> {
        match self {
            Self::Single(keys) => Some(MadeSlot::Single(try_lock(keys)?, index as usize)),
            Self::Striped(table) => Some(MadeSlot::Striped {
                _lock: try_lock(&table.locks[stripe_at(index, table.locks.len())].0)?,
                key: &table.keys[index as usize],
            }),
        }
    }
}

impl MadeSlot<'_> {
    pub(crate) fn get(&self) -> u64 {
        match self {
            Self::Single(keys, index) => keys[*index],
            Self::Striped { key, .. } => key.load(Relaxed),
        }
    }

    pub(crate) fn set(&mut self, value: u64) {
        match self {
            Self::Single(keys, index) => keys[*index] = value,
            Self::Striped { key, .. } => key.store(value, Relaxed),
        }
    }
}

#[cfg(test)]
mod made_tests {
    use super::{Made, STRIPES, stripe_at};

    #[test]
    fn hashed_4096_stripes_spread_power_of_two_strides_and_match_lock_try_lock() {
        for stride in [64, 4096] {
            let mut seen = [false; STRIPES];
            for i in 0..256 {
                seen[stripe_at(i * stride, STRIPES)] = true;
            }
            assert!(seen.into_iter().filter(|&hit| hit).count() > 200);
        }
        for len in [17, STRIPES + 1] {
            let made = Made::with_stripes(len, true);
            for i in 0..len as u32 {
                let guard = made.lock(i);
                assert!(made.try_lock(i).is_none());
                drop(guard);
                assert!(made.try_lock(i).is_some());
            }
        }
    }

    #[test]
    fn unrelated_slots_can_progress_without_exposing_a_write_in_flight() {
        let made = Made::with_stripes(STRIPES + 1, true);
        let mut first = made.lock(0);
        first.set(0x1234_5678_9abc_def0);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                assert!(made.try_lock(0).is_none());
                assert!(made.try_lock(STRIPES as u32).is_some());
                made.try_lock(1).expect("independent slot").set(123);
            });
        });
        drop(first);
        made.lock(STRIPES as u32).set(456);
        assert_eq!(made.lock(0).get(), 0x1234_5678_9abc_def0);
        assert_eq!(made.lock(1).get(), 123);
        assert_eq!(made.lock(STRIPES as u32).get(), 456);
    }

    #[test]
    fn single_lock_still_serializes_slots_and_preserves_keys() {
        let made = Made::with_stripes(2, false);
        let mut first = made.lock(0);
        first.set(42);
        std::thread::scope(|scope| {
            scope.spawn(|| assert!(made.try_lock(1).is_none()));
        });
        drop(first);
        assert_eq!(made.lock(0).get(), 42);
        assert_eq!(made.lock(1).get(), 0);
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

fn try_lock<T>(mutex: &Mutex<T>) -> Option<MutexGuard<'_, T>> {
    match mutex.try_lock() {
        Ok(guard) => Some(guard),
        Err(TryLockError::Poisoned(e)) => Some(e.into_inner()),
        Err(TryLockError::WouldBlock) => None,
    }
}

/// State shared by the slot locks. A buffer word can contain bits from
/// several stripes, so membership changes are atomic.
pub(crate) struct Mirror {
    strides: Box<[AtomicU32]>,
    buffers: Box<[AtomicU64]>,
}

impl Mirror {
    pub(crate) fn new(words: usize, slots: usize) -> Option<Box<Self>> {
        static ENABLED: OnceLock<bool> = OnceLock::new();
        ENABLED
            .get_or_init(|| enabled("LARP_OPT_VIEW_MIRROR"))
            .then(|| Box::new(Self::allocate(words, slots)))
    }

    pub(crate) fn allocate(words: usize, slots: usize) -> Self {
        Self {
            strides: (0..words).map(|_| AtomicU32::new(0)).collect(),
            buffers: (0..slots.div_ceil(64)).map(|_| AtomicU64::new(0)).collect(),
        }
    }

    /// Only the slot's holder writes its word, both here and in the WC mapping.
    pub(crate) fn stride_changes(&self, index: u32, value: u32) -> bool {
        let cached = &self.strides[index as usize];
        if cached.load(Relaxed) == value {
            return false;
        }
        cached.store(value, Relaxed);
        true
    }

    pub(crate) fn is_buffer(&self, index: u32) -> bool {
        self.buffers[index as usize / 64].load(Relaxed) & (1 << (index % 64)) != 0
    }

    pub(crate) fn set_buffer(&self, index: u32, on: bool) {
        let word = &self.buffers[index as usize / 64];
        let bit = 1 << (index % 64);
        if on {
            word.fetch_or(bit, Relaxed);
        } else {
            word.fetch_and(!bit, Relaxed);
        }
    }
}

const MOST_OBJECTS: usize = 16_384;
const MOST_BYTES: u64 = 64 << 20;
const SLICE: usize = 256;

pub(crate) struct Reaped {
    resource: ID3D12Resource,
    bytes: u64,
}
// SAFETY: D3D12 resources are free-threaded. The worker drops these references.
unsafe impl Send for Reaped {}

struct Backlog {
    pending: VecDeque<Reaped>,
    objects: usize,
    bytes: u64,
}

static BACKLOG: Mutex<Backlog> = Mutex::new(Backlog {
    pending: VecDeque::new(),
    objects: 0,
    bytes: 0,
});
static WAKE: Condvar = Condvar::new();

impl Reaped {
    pub(crate) fn new(resource: ID3D12Resource, desc: &D3D12_RESOURCE_DESC) -> Self {
        let bytes = if crate::host::references(&resource) != 1 {
            0
        } else if desc.Dimension == D3D12_RESOURCE_DIMENSION_BUFFER {
            desc.Width
        } else {
            let texels = desc.Width * u64::from(desc.Height) * u64::from(desc.DepthOrArraySize);
            texels * 4 * if desc.MipLevels > 1 { 4 } else { 3 } / 3
        };
        Self { resource, bytes }
    }
}

fn reaper() {
    use windows::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
    };
    // SAFETY: sets the priority of this worker only.
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
    let mut slice = Vec::with_capacity(SLICE);
    loop {
        {
            let mut backlog = lock(&BACKLOG);
            while backlog.pending.is_empty() {
                backlog = WAKE.wait(backlog).unwrap_or_else(|e| e.into_inner());
            }
            let count = backlog.pending.len().min(SLICE);
            slice.extend(backlog.pending.drain(..count));
        }
        let count = slice.len();
        let bytes: u64 = slice.iter().map(|r: &Reaped| r.bytes).sum();
        for item in slice.drain(..) {
            drop(item.resource);
        }
        {
            let mut backlog = lock(&BACKLOG);
            backlog.objects -= count;
            backlog.bytes -= bytes;
        }
        std::thread::yield_now();
    }
}

/// Drop fence-complete resources on the worker whenever its backlog has
/// room. A full backlog or unavailable worker falls back to dropping here.
pub(crate) fn reap(items: Vec<Reaped>) {
    static STARTED: OnceLock<bool> = OnceLock::new();
    if !*STARTED.get_or_init(|| {
        std::thread::Builder::new()
            .name("larp-reaper".into())
            .spawn(reaper)
            .inspect_err(
                |e| tracing::warn!(error = %e, "could not start the D3D12 resource reaper"),
            )
            .is_ok()
    }) {
        return;
    }
    let mut overflow = Vec::new();
    let mut backlog = lock(&BACKLOG);
    for item in items {
        if backlog.objects == MOST_OBJECTS || item.bytes > MOST_BYTES - backlog.bytes {
            overflow.push(item);
            continue;
        }
        backlog.objects += 1;
        backlog.bytes += item.bytes;
        backlog.pending.push_back(item);
    }
    let wake = !backlog.pending.is_empty();
    drop(backlog);
    if wake {
        WAKE.notify_one();
    }
    drop(overflow);
}
