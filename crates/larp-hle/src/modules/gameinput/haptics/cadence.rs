//! LARP_MIXER_CADENCE=1 observes the first live group with an output object
//! through the existing haptics hook. It never requests a hook or a player.
//! The title can skip inactive groups. Even a long gap between visits to this
//! group says nothing by itself about spatial render passes or underruns.

use super::{FRAME, GROUP_OUTPUT, RATE};
use std::sync::atomic::{AtomicI64, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use windows_sys::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;

// Five minutes at nominal cadence. Single-use slots keep the callback
// independent of slow reports, even if two mixer threads overlap.
const LIMIT: usize = 300 * RATE as usize / FRAME;
static PROBE: OnceLock<Probe> = OnceLock::new();

#[derive(Default)]
struct Slot {
    qpc: AtomicI64,
    output: AtomicUsize,
    tid: AtomicU32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Visit {
    qpc: i64,
    output: usize,
    tid: u32,
}

#[derive(Default)]
struct Gaps {
    ticks: Vec<i64>,
    worst: Option<(i64, Visit)>,
}

impl Gaps {
    fn add(&mut self, before: Visit, after: Visit) {
        if before.tid != after.tid || before.output != after.output || after.qpc < before.qpc {
            return;
        }
        let ticks = after.qpc - before.qpc;
        self.ticks.push(ticks);
        if self.worst.is_none_or(|(max, _)| ticks > max) {
            self.worst = Some((ticks, before));
        }
    }
}

struct Probe {
    hz: i64,
    group: AtomicUsize,
    next: AtomicUsize,
    slots: Box<[Slot]>,
}

impl Probe {
    fn new(hz: i64, limit: usize) -> Self {
        Self {
            hz,
            group: AtomicUsize::new(0),
            next: AtomicUsize::new(0),
            slots: (0..limit).map(|_| Slot::default()).collect(),
        }
    }

    fn record(
        &self,
        group: usize,
        output: impl FnOnce() -> usize,
        stamp: impl FnOnce() -> (i64, u32),
    ) {
        let selected = self.group.load(Ordering::Relaxed);
        if (selected != 0 && selected != group)
            || self.next.load(Ordering::Relaxed) >= self.slots.len()
        {
            return;
        }
        let output = output();
        if output == 0 {
            return;
        }
        if selected == 0
            && let Err(winner) =
                self.group
                    .compare_exchange(0, group, Ordering::Relaxed, Ordering::Relaxed)
            && winner != group
        {
            return;
        }
        let Some(slot) = self.slots.get(self.next.fetch_add(1, Ordering::Relaxed)) else {
            return;
        };
        let (qpc, tid) = stamp();
        slot.qpc.store(qpc, Ordering::Relaxed);
        slot.output.store(output, Ordering::Relaxed);
        // Publish last. The reporter stops at the first unfinished reservation.
        slot.tid.store(tid, Ordering::Release);
    }

    fn read(&self, index: usize) -> Option<Visit> {
        let slot = self.slots.get(index)?;
        let tid = slot.tid.load(Ordering::Acquire);
        (tid != 0).then(|| Visit {
            qpc: slot.qpc.load(Ordering::Relaxed),
            output: slot.output.load(Ordering::Relaxed),
            tid,
        })
    }

    fn window(&self, cursor: &mut usize) -> Option<(Visit, Visit, Gaps)> {
        let first = self.read(*cursor)?;
        let mut gaps = Gaps::default();
        if let Some(previous) = cursor.checked_sub(1).and_then(|i| self.read(i)) {
            gaps.add(previous, first);
        }
        let mut last = first;
        *cursor += 1;
        while let Some(current) = self.read(*cursor) {
            gaps.add(last, current);
            last = current;
            *cursor += 1;
        }
        Some((first, last, gaps))
    }
}

// install() runs once before the title starts. Report its outcome here, never
// from the mixer callback, even if the hook could not be installed.
pub(super) fn on_hook(hook: Result<(), &'static str>) {
    let requested = super::super::playstation::env_flag("LARP_MIXER_CADENCE");
    if let Err(reason) = start_if_requested(requested, hook, arm) {
        tracing::warn!(
            reason,
            "audio: mixer cadence unavailable (LARP_MIXER_CADENCE=1)"
        );
    }
}

fn start_if_requested(
    requested: bool,
    hook: Result<(), &'static str>,
    arm: impl FnOnce() -> Result<(), &'static str>,
) -> Result<(), &'static str> {
    if requested {
        hook?;
        arm()?;
    }
    Ok(())
}

fn arm() -> Result<(), &'static str> {
    let mut hz = 0;
    // SAFETY: writable frequency result, queried once before the title runs.
    if unsafe { QueryPerformanceFrequency(&mut hz) } == 0 || hz <= 0 {
        return Err("performance counter frequency unavailable");
    }
    if PROBE.set(Probe::new(hz, LIMIT)).is_ok() {
        larp_gpu::on_report(report);
        tracing::info!(
            samples = FRAME,
            rate_hz = RATE,
            limit = LIMIT,
            "audio: mixer cadence armed"
        );
    }
    Ok(())
}

/// # Safety
/// `group` is a live mixer group at the original output step.
pub(super) unsafe fn observe(group: usize) {
    let Some(probe) = PROBE.get() else { return };
    probe.record(
        group,
        || {
            // SAFETY: same field as the original prologue. Never follow it or read samples.
            unsafe { std::ptr::read_volatile((group + GROUP_OUTPUT) as *const usize) }
        },
        || {
            let mut qpc = 0;
            // SAFETY: writable counter result and the calling thread's native ID.
            unsafe {
                QueryPerformanceCounter(&mut qpc);
                (qpc, GetCurrentThreadId())
            }
        },
    );
}

// Only the GPU diagnostics reporter reads the slots. Keep the preceding visit
// across report boundaries, but never time across a thread or output change.
fn report() {
    static CURSOR: Mutex<usize> = Mutex::new(0);
    let Some(probe) = PROBE.get() else { return };
    let mut cursor = CURSOR.lock().unwrap_or_else(|e| e.into_inner());
    let start = *cursor;
    let Some((first, last, Gaps { mut ticks, worst })) = probe.window(&mut cursor) else {
        return;
    };
    let end = *cursor;
    drop(cursor);
    ticks.sort_unstable();
    let us = |ticks: i64| ticks as f64 * 1e6 / probe.hz as f64;
    let median_us = (!ticks.is_empty())
        .then(|| (us(ticks[(ticks.len() - 1) / 2]) + us(ticks[ticks.len() / 2])) / 2.0);
    tracing::info!(
        group = format_args!("{:#x}", probe.group.load(Ordering::Relaxed)),
        first_seq = start,
        visits = end - start,
        complete = end == LIMIT,
        qpc_hz = probe.hz,
        first_qpc = first.qpc,
        first_tid = first.tid,
        last_qpc = last.qpc,
        last_tid = last.tid,
        intervals = ticks.len(),
        ?median_us,
        max_us = ?worst.map(|w| us(w.0)),
        max_start_qpc = ?worst.map(|(_, visit)| visit.qpc),
        max_end_qpc = ?worst.map(|(gap, visit)| visit.qpc + gap),
        max_tid = ?worst.map(|(_, visit)| visit.tid),
        "audio: mixer group visits (inactive groups may be skipped)"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_or_unhooked_probe_never_arms() {
        let unavailable = Err("hook disabled");
        for hook in [Ok(()), unavailable] {
            assert_eq!(start_if_requested(false, hook, || unreachable!()), Ok(()));
        }
        assert_eq!(
            start_if_requested(true, unavailable, || unreachable!()),
            unavailable
        );
    }

    #[test]
    fn requested_probe_reports_startup_failure_after_hooking() {
        let failure = Err("no counter");
        assert_eq!(start_if_requested(true, Ok(()), || failure), failure);
        assert_eq!(start_if_requested(true, Ok(()), || Ok(())), Ok(()));
    }

    #[test]
    fn pins_one_output_group_without_sampling_other_groups_or_exceeding_the_limit() {
        let probe = Probe::new(48_000, 2);
        probe.record(1, || 0, || panic!("no output"));
        probe.record(2, || 42, || (100, 7));
        probe.record(3, || panic!("other group"), || unreachable!());
        probe.record(2, || 0, || panic!("detached"));
        probe.record(2, || 42, || (356, 7));
        probe.record(2, || panic!("full"), || unreachable!());
        assert_eq!(probe.group.load(Ordering::Relaxed), 2);
        assert_eq!(probe.next.load(Ordering::Relaxed), 2);
        let mut cursor = 0;
        let (first, last, gaps) = probe.window(&mut cursor).unwrap();
        assert_eq!((first.qpc, last.qpc), (100, 356));
        assert_eq!(gaps.ticks, [256]);
        assert!(probe.window(&mut cursor).is_none());
    }

    #[test]
    fn gaps_span_reports_but_never_bridge_threads_outputs_or_reversed_timestamps() {
        let probe = Probe::new(48_000, 6);
        let mut cursor = 0;
        probe.record(2, || 42, || (100, 7));
        let (first, _, gaps) = probe.window(&mut cursor).unwrap();
        assert!(gaps.worst.is_none());
        assert!(probe.window(&mut cursor).is_none());
        for (qpc, tid, output) in [
            (48_100, 7, 42),
            (48_200, 8, 42),
            (48_300, 8, 43),
            (48_299, 8, 43),
            (48_555, 8, 43),
        ] {
            probe.record(2, || output, || (qpc, tid));
        }
        let (_, _, gaps) = probe.window(&mut cursor).unwrap();
        assert_eq!(gaps.ticks, [48_000, 256]);
        assert_eq!(gaps.worst, Some((48_000, first)));
    }

    #[test]
    fn reporter_waits_for_a_reserved_slot_to_be_published() {
        let probe = Probe::new(48_000, 2);
        let mut cursor = 0;
        probe.record(
            2,
            || 42,
            || {
                probe.record(2, || 42, || (356, 7));
                assert!(probe.window(&mut cursor).is_none());
                (100, 7)
            },
        );
        assert_eq!(probe.window(&mut cursor).unwrap().2.ticks, [256]);
    }
}
