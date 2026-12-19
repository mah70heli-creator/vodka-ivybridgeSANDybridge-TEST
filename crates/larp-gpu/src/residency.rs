//! Asynchronous paging for committed, read-only textures.
//! Adapted from iPixzl/larp, a0267cf.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;

// Committed read-only textures can be created before paging completes.
// Submitted lists wait on the GPU. A descriptor rewritten in place may
// already be visible to an earlier list, so its writer waits on the CPU.
// Placed resources stay under their heap's existing residency policy.

struct PagingFence {
    fence: ID3D12Fence,
    value: u64,
}

/// Keep the resource alive until its fence signals. Record a wait only
/// once per queue, even across concurrent command list submissions.
struct Pending {
    resource: ID3D12Resource,
    fence: ID3D12Fence,
    value: u64,
    waited: Vec<usize>,
}

struct Paging {
    /// Fences whose last signal came, for the next enqueue (one fence per
    /// enqueue in flight: the paging queue need not signal them in order).
    free: Vec<PagingFence>,
    pending: Vec<Pending>,
}

// VODKA owns one device for the lifetime of the process.
static DEVICE: OnceLock<Option<ID3D12Device3>> = OnceLock::new();
static PAGING: Mutex<Paging> = Mutex::new(Paging {
    free: Vec::new(),
    pending: Vec::new(),
});

/// Entries in [`Paging::pending`]: 0 lets [`gate`] and [`settle`] go by
/// without the lock.
static PENDING: AtomicU64 = AtomicU64::new(0);

/// Textures made resident asynchronously, enqueues refused, CPU waits in
/// [`settle`], queue waits put by [`gate`].
static ASYNC_COUNTS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// Run totals only. Gate time includes any CPU fallback. Never add it
/// to CPU fence waits, which also include waits outside gate in settle.
static TIMING: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
const T_CPU_WAIT_US: usize = 0;
const T_GATE_US: usize = 1;
const T_GATE_BUSY: usize = 2;
const T_PEAK_PENDING: usize = 3;

fn paging() -> std::sync::MutexGuard<'static, Paging> {
    PAGING.lock().unwrap_or_else(|e| e.into_inner())
}

/// A resource created with CREATE_NOT_RESIDENT must be enqueued before
/// publication. Older drivers keep the resident creation path.
pub(crate) fn texture_heap_flag(device: &ID3D12Device) -> D3D12_HEAP_FLAGS {
    let paging = DEVICE.get_or_init(|| {
        if !crate::perf_flags::async_resident() {
            return None;
        }
        device
            .cast::<ID3D12Device3>()
            .map_err(|err| {
                tracing::info!(%err, "ID3D12Device3 unavailable, using synchronous texture residency");
            })
            .ok()
    });
    if paging.is_some() {
        D3D12_HEAP_FLAG_CREATE_NOT_RESIDENT
    } else {
        D3D12_HEAP_FLAG_NONE
    }
}

/// Hands `resource`, created not resident ([`texture_heap_flag`]), to the
/// paging queue. `false` where that was refused: the caller lets it go and
/// creates it resident, as before.
pub(crate) fn enqueue(device: &ID3D12Device, resource: &ID3D12Resource) -> bool {
    let Ok(pageable) = resource.cast::<ID3D12Pageable>() else {
        return false;
    };
    let Some(Some(paging_device)) = DEVICE.get() else {
        return false;
    };
    // Creation and enqueue can enter the driver. Keep them out of the lock
    // used by queue submission. The caller has yet to publish the texture.
    let free = paging().free.pop();
    let mut f = match free {
        Some(f) => f,
        // SAFETY: a plain creation.
        None => match unsafe { device.CreateFence::<ID3D12Fence>(0, D3D12_FENCE_FLAG_NONE) } {
            Ok(fence) => PagingFence { fence, value: 0 },
            Err(_) => {
                ASYNC_COUNTS[1].fetch_add(1, Ordering::Relaxed);
                return false;
            }
        },
    };
    let value = f.value + 1;
    // SAFETY: a live pageable of the device and a fence of ours, used by
    // this enqueue alone; the paging queue signals `value` once it is resident.
    let asked = unsafe { paging_device.EnqueueMakeResident(D3D12_RESIDENCY_FLAG_NONE, &[Some(pageable)], &f.fence, value) };
    let mut p = paging();
    if let Err(e) = asked {
        p.free.push(f);
        ASYNC_COUNTS[1].fetch_add(1, Ordering::Relaxed);
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Ordering::Relaxed) {
            tracing::info!(error = %e, "residency: EnqueueMakeResident refused; that texture made resident at its creation (said once)");
        }
        return false;
    }
    f.value = value;
    p.pending.push(Pending {
        resource: resource.clone(),
        fence: f.fence,
        value,
        waited: Vec::new(),
    });
    PENDING.store(p.pending.len() as u64, Ordering::Release);
    TIMING[T_PEAK_PENDING].fetch_max(p.pending.len() as u64, Ordering::Relaxed);
    ASYNC_COUNTS[0].fetch_add(1, Ordering::Relaxed);
    true
}

/// Takes the entries whose fence came out of the table, their fences back
/// for the next enqueues.
fn prune(p: &mut Paging, retired: &mut Vec<ID3D12Resource>) {
    let mut i = 0;
    while i < p.pending.len() {
        // SAFETY: a plain query (`u64::MAX` once the device is removed).
        if unsafe { p.pending[i].fence.GetCompletedValue() } >= p.pending[i].value {
            let done = p.pending.swap_remove(i);
            retired.push(done.resource);
            p.free.push(PagingFence {
                fence: done.fence,
                value: done.value,
            });
        } else {
            i += 1;
        }
    }
    PENDING.store(p.pending.len() as u64, Ordering::Release);
}

/// Submit a host command list batch behind pending texture paging work.
///
/// # Safety
/// The lists must be closed, valid for this queue, and their resources
/// kept alive until the GPU completes the batch.
pub(crate) unsafe fn execute(queue: &ID3D12CommandQueue, lists: &[Option<ID3D12CommandList>]) {
    gate(queue);
    // SAFETY: the caller meets ExecuteCommandLists' requirements.
    unsafe { queue.ExecuteCommandLists(lists) };
}

// A failed queue wait must remain retryable and keep the fence alive until
// the CPU fallback runs outside the paging lock.
fn wait_once<F: Clone, E>(
    waited: &mut Vec<usize>, key: usize, fence: &F, value: u64,
    fallback: &mut Vec<(F, u64)>, submit: impl FnOnce() -> Result<(), E>,
) -> Result<bool, E> {
    if waited.contains(&key) {
        return Ok(false);
    }
    if let Err(error) = submit() {
        fallback.push((fence.clone(), value));
        return Err(error);
    }
    waited.push(key);
    Ok(true)
}

fn gate(queue: &ID3D12CommandQueue) {
    if PENDING.load(Ordering::Acquire) == 0 {
        return;
    }
    let started = std::time::Instant::now();
    TIMING[T_GATE_BUSY].fetch_add(1, Ordering::Relaxed);
    let mut retired = Vec::new(); // Release COM references outside the paging lock.
    let key = queue.as_raw() as usize;
    let mut p = paging();
    prune(&mut p, &mut retired);
    let mut fallback = Vec::new();
    for e in &mut p.pending {
        let submit = || {
            // SAFETY: our queue and a fence of ours.
            unsafe { queue.Wait(&e.fence, e.value) }
        };
        match wait_once(&mut e.waited, key, &e.fence, e.value, &mut fallback, submit) {
            Ok(true) => {
                ASYNC_COUNTS[3].fetch_add(1, Ordering::Relaxed);
            }
            Ok(false) => {}
            Err(err) => {
                static SAID: AtomicBool = AtomicBool::new(false);
                if !SAID.swap(true, Ordering::Relaxed) {
                    tracing::warn!(error = %err, "residency: a queue could not be told to wait for a texture's residency (said once)");
                }
            }
        }
    }
    drop(p);
    for (fence, value) in fallback {
        wait_for(&fence, value);
    }
    record_elapsed(&TIMING, T_GATE_US, started.elapsed(), crate::host::note_hitch_us);
}

/// Before a view of `resource` is written where a list already sent may
/// read it: waits (on this thread) until the resource is resident, if its
/// residency is still pending.
pub(crate) fn settle(resource: &ID3D12Resource) {
    if PENDING.load(Ordering::Acquire) == 0 {
        return;
    }
    let mut retired = Vec::new();
    let key = resource.as_raw() as usize;
    let wait = {
        let mut p = paging();
        prune(&mut p, &mut retired);
        p.pending
            .iter()
            .find(|e| e.resource.as_raw() as usize == key)
            .map(|e| (e.fence.clone(), e.value))
    };
    if let Some((fence, value)) = wait {
        ASYNC_COUNTS[2].fetch_add(1, Ordering::Relaxed);
        let _zone = larp_tracy::zone!("residency: a view waits for its texture");
        wait_for(&fence, value);
    }
}

fn wait_for(fence: &ID3D12Fence, value: u64) {
    let started = std::time::Instant::now();
    wait_for_untimed(fence, value);
    record_elapsed(&TIMING, T_CPU_WAIT_US, started.elapsed(), crate::host::note_hitch_us);
}

fn record_elapsed(timing: &[AtomicU64; 4], slot: usize, elapsed: std::time::Duration, note: impl FnOnce(usize, u64)) {
    let us = elapsed.as_micros() as u64;
    timing[slot].fetch_add(us, Ordering::Relaxed);
    if slot == T_CPU_WAIT_US {
        note(crate::host::HITCH_RESIDENCY, us);
    }
}

fn wait_for_untimed(fence: &ID3D12Fence, value: u64) {
    // SAFETY: a null event waits synchronously. On failure, poll until
    // completion or device removal (GetCompletedValue returns u64::MAX).
    unsafe {
        if fence
            .SetEventOnCompletion(value, windows::Win32::Foundation::HANDLE::default())
            .is_err()
        {
            while fence.GetCompletedValue() < value {
                std::thread::yield_now();
            }
        }
    }
}

/// For the line of `crate::made`: textures made resident asynchronously,
/// enqueues refused, views that waited, queue waits.
pub(crate) fn async_counts() -> [u64; 4] {
    ASYNC_COUNTS.each_ref().map(|c| c.load(Ordering::Relaxed))
}

/// Instrumentation for the line of `crate::made`: microseconds the CPU
/// blocked on residency, microseconds inside [`gate`], [`gate`] calls that
/// found paging pending, and the most textures pending at once.
pub(crate) fn timing_counts() -> [u64; 4] {
    TIMING.each_ref().map(|c| c.load(Ordering::Relaxed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_queue_wait_keeps_fallback_and_only_deduplicates_success() {
        let mut waited = Vec::new();
        let mut fallback = Vec::new();
        let mut submit = |key, result| wait_once(&mut waited, key, &42, 7, &mut fallback, || result);
        assert_eq!(submit(1, Err(-1)), Err(-1));
        assert_eq!(submit(1, Ok(())), Ok(true));
        assert_eq!(submit(1, Err(-2)), Ok(false));
        assert_eq!(submit(2, Ok(())), Ok(true));
        assert_eq!(waited, [1, 2]);
        assert_eq!(fallback, [(42, 7)]);
    }

    #[test]
    fn inclusive_gate_never_double_charges_the_fallback_to_a_hitch() {
        use std::time::Duration;
        let timing = [const { AtomicU64::new(0) }; 4];
        let mut charges = Vec::new();
        let mut note = |slot, us| charges.push((slot, us));
        record_elapsed(&timing, T_CPU_WAIT_US, Duration::from_micros(5000), &mut note);
        record_elapsed(&timing, T_GATE_US, Duration::from_micros(5200), &mut note);
        record_elapsed(&timing, T_CPU_WAIT_US, Duration::from_micros(300), &mut note);
        assert_eq!(timing[T_GATE_US].load(Ordering::Relaxed), 5200);
        assert_eq!(timing[T_CPU_WAIT_US].load(Ordering::Relaxed), 5300);
        assert_eq!(charges, [(crate::host::HITCH_RESIDENCY, 5000), (crate::host::HITCH_RESIDENCY, 300)]);
    }
}
