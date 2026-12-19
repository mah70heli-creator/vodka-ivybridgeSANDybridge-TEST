//! CPU elapsed time of completed waits. Threads can overlap and a wait can
//! span several presents. Only the present following completion collects it.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

/// Called during hook setup so waiters only read the cached switch.
pub fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var("LARP_LOG_FENCE_WAITS").as_deref() == Ok("1"))
}

// Keep count and elapsed microseconds in one swap so a racing present
// cannot split a sample. Saturate each half independently.
#[derive(Default)]
struct Total(AtomicU64);

impl Total {
    fn record(&self, elapsed: Duration) {
        let us = elapsed.as_micros().min(u128::from(u32::MAX)) as u32;
        let _ = self.0.fetch_update(Relaxed, Relaxed, |old| {
            let count = ((old >> 32) as u32).saturating_add(1);
            Some((u64::from(count) << 32) | u64::from((old as u32).saturating_add(us)))
        });
    }

    fn drain(&self) -> (u32, u32) {
        let packed = self.0.swap(0, Relaxed);
        ((packed >> 32) as u32, packed as u32)
    }
}

static TITLE: Total = Total(AtomicU64::new(0));
static NULL_EVENT: Total = Total(AtomicU64::new(0));

/// Start after the last spin. Finish before logging or calling the original.
pub fn start_title() -> impl FnOnce() {
    let start = enabled().then(Instant::now);
    move || {
        if let Some(start) = start {
            TITLE.record(start.elapsed());
        }
    }
}

pub(super) struct NullEvent {
    enabled: bool,
    start: Option<Instant>,
}

impl NullEvent {
    pub(super) fn new() -> Self {
        Self {
            enabled: enabled(),
            start: None,
        }
    }

    // Settlement may already have satisfied the predicate. Start only on
    // the first real wait, retaining the timestamp across spurious wakes.
    pub(super) fn observe(&mut self, pending: bool) {
        if pending && self.enabled {
            self.start.get_or_insert_with(Instant::now);
        }
    }

    pub(super) fn finish(self) {
        if let Some(start) = self.start {
            NULL_EVENT.record(start.elapsed());
        }
    }
}

pub(crate) fn drain() -> Option<[(u32, u32); 2]> {
    enabled().then(|| [TITLE.drain(), NULL_EVENT.drain()])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn satisfied_predicate_never_starts_a_timer() {
        let mut timer = NullEvent {
            enabled: true,
            start: None,
        };
        timer.observe(false);
        assert!(timer.start.is_none());
    }

    #[test]
    fn completed_waits_drain_once() {
        let total = Total::default();
        assert_eq!(total.drain(), (0, 0));
        total.record(Duration::ZERO);
        total.record(Duration::from_micros(13));
        total.record(Duration::from_micros(29));
        assert_eq!(total.drain(), (3, 42));
        assert_eq!(total.drain(), (0, 0));
    }

    #[test]
    fn elapsed_saturation_does_not_carry_into_count() {
        let total = Total::default();
        total.record(Duration::MAX);
        total.record(Duration::from_micros(1));
        assert_eq!(total.drain(), (2, u32::MAX));
    }
}
