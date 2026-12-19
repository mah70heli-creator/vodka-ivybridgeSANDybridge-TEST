//! Optional in-game tick counts. A hook call need not advance the simulation.

use std::sync::OnceLock;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering::{Acquire, Release};
use std::time::{Duration, Instant};

#[derive(Default)]
struct Counts {
    entered: AtomicU64,
    called: AtomicU64,
    returned: AtomicU64,
}

static COUNTS: OnceLock<Counts> = OnceLock::new();

/// Read the switch during hook setup, before any title code runs. The
/// hook only does nonblocking lookups, including when logging is off.
pub fn configure() {
    if std::env::var("LARP_LOG_TICKS").as_deref() == Ok("1") && super::after_s() != 0 {
        let _ = COUNTS.set(Counts::default());
    }
}

/// Entered the detour, before Reflex can sleep.
pub fn entered() {
    if let Some(c) = COUNTS.get() {
        c.entered.fetch_add(1, Release);
    }
}

/// About to call the original title function.
pub fn calling() {
    if let Some(c) = COUNTS.get() {
        c.called.fetch_add(1, Release);
    }
}

/// The original function returned, before the Reflex end marker.
pub fn returned() {
    if let Some(c) = COUNTS.get() {
        c.returned.fetch_add(1, Release);
    }
}

impl Counts {
    fn snapshot(&self) -> [u64; 3] {
        // Read in reverse so a return's preceding call and entry are visible.
        // A tick can still straddle the sample.
        let returned = self.returned.load(Acquire);
        let called = self.called.load(Acquire);
        [self.entered.load(Acquire), called, returned]
    }
}

fn due(last: &mut Instant, now: Instant) -> bool {
    if now.duration_since(*last) < Duration::from_secs(1) {
        return false;
    }
    *last = now;
    true
}

pub(super) fn report(last: &mut Instant, frame: u64) {
    let Some(c) = COUNTS.get() else { return };
    if !due(last, Instant::now()) {
        return;
    }
    let [entered, called, returned] = c.snapshot();
    tracing::info!(
        frame,
        present_calls = crate::queue::presented(),
        tick_observed = entered != 0,
        entered,
        called,
        returned,
        "ticks: in-game hook totals"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_tick_then_entry_call_and_return_are_distinct() {
        let c = Counts::default();
        assert_eq!(c.snapshot(), [0, 0, 0]);
        c.entered.fetch_add(1, Release);
        assert_eq!(c.snapshot(), [1, 0, 0]);
        c.called.fetch_add(1, Release);
        assert_eq!(c.snapshot(), [1, 1, 0]);
        c.returned.fetch_add(1, Release);
        assert_eq!(c.snapshot(), [1, 1, 1]);
        c.entered.fetch_add(1, Release);
        assert_eq!(c.snapshot(), [2, 1, 1]);
    }

    #[test]
    fn delayed_watchdog_does_not_catch_up_in_bursts() {
        let start = Instant::now();
        let mut last = start;
        let mut sample = |ms| due(&mut last, start + Duration::from_millis(ms));
        assert!(!sample(999));
        assert!(sample(1000));
        assert!(sample(5800));
        assert!(!sample(6000));
        assert!(sample(6800));
    }
}
