//! A late return from Sleep on an audio producer can predate every job
//! in a worker queue. Observe short waits only on the thread that actually
//! submitted work recently. This does not identify an endpoint underrun.
use super::{INTERVAL, REPORTS_PER_WORKER, Report, reporter};
use std::cell::Cell;
use std::time::{Duration, Instant};

// Several four-block convolution periods, short enough to expire when a
// thread stops feeding the queues or goes back to unrelated work.
const RECENT: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, Default)]
pub(super) struct Sleeps {
    elapsed: Duration,
    calls: u64,
    over_one_ms: u64,
    over_block: u64,
    worst: Option<(Duration, u32, u32)>,
}

impl Sleeps {
    fn record(&mut self, place: usize, ms: u32, actual: Duration) {
        self.calls += 1;
        let excess = actual.saturating_sub(Duration::from_millis(ms.into()));
        self.over_one_ms += u64::from(excess >= Duration::from_millis(1));
        // One 256-sample period at 48 kHz. A comparison scale only.
        self.over_block += u64::from(actual.as_nanos() * 48_000 >= 256_000_000_000);
        if self.worst.is_none_or(|(previous, _, _)| excess > previous) {
            self.worst = Some((excess, ms, u32::try_from(place).unwrap_or(0)));
        }
    }

    pub(super) fn log(self, id: std::thread::ThreadId) {
        let (excess, requested, site) = self.worst.unwrap_or_default();
        tracing::info!(
            producer = ?id,
            window_ms = self.elapsed.as_millis() as u64,
            calls = self.calls,
            late_ge_1ms = self.over_one_ms,
            elapsed_ge_block = self.over_block,
            worst_excess_us = excess.as_micros() as u64,
            requested_ms = requested,
            site = format_args!("+0x{site:x}"),
            "audio: short title sleeps on a recent queue producer"
        );
    }
}

#[derive(Clone, Copy)]
struct Producer {
    since: Instant,
    last: Instant,
    reports: usize,
    sleeps: Sleeps,
}

impl Producer {
    fn new(now: Instant) -> Self {
        Self {
            since: now,
            last: now,
            reports: 0,
            sleeps: Sleeps::default(),
        }
    }

    fn active(&self, now: Instant) -> bool {
        self.reports < REPORTS_PER_WORKER && now.duration_since(self.last) <= RECENT
    }

    fn submit(&mut self, now: Instant) -> Option<Sleeps> {
        self.last = now;
        let elapsed = now.duration_since(self.since);
        if elapsed < INTERVAL || self.reports >= REPORTS_PER_WORKER {
            return None;
        }
        self.since = now;
        self.reports += 1;
        self.sleeps.elapsed = elapsed;
        Some(std::mem::take(&mut self.sleeps))
    }
}

thread_local! {
    static PRODUCER: Cell<Option<Producer>> = const { Cell::new(None) };
}

pub(super) fn submitted(sent: Instant) {
    let mut producer = PRODUCER.get().unwrap_or_else(|| Producer::new(sent));
    let report = producer.submit(sent);
    PRODUCER.set(Some(producer));
    if let Some(sleeps) = report
        && let Some(tx) = reporter()
    {
        let _ = tx.try_send(Report::Producer(std::thread::current().id(), sleeps));
    }
}

pub(crate) fn timed_sleep(place: usize, ms: u32, sleep: impl FnOnce()) {
    if !(1..=5).contains(&ms) {
        return sleep();
    }
    let Some(mut producer) = PRODUCER.get() else {
        return sleep();
    };
    let start = Instant::now();
    if !producer.active(start) {
        return sleep();
    }
    sleep();
    producer.sleeps.record(place, ms, start.elapsed());
    PRODUCER.set(Some(producer));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actual_period_and_excess_are_distinct_and_keep_the_worst_call_paired() {
        let now = Instant::now();
        let mut producer = Producer::new(now);
        producer
            .sleeps
            .record(1, 5, Duration::from_nanos(5_333_333));
        producer
            .sleeps
            .record(2, 5, Duration::from_nanos(5_333_334));
        producer.sleeps.record(3, 1, Duration::from_millis(2));
        producer.sleeps.record(4, 4, Duration::from_millis(8));
        producer.sleeps.record(5, 2, Duration::from_micros(1900));
        let s = producer.submit(now + INTERVAL).unwrap();
        assert_eq!((s.calls, s.over_one_ms, s.over_block), (5, 2, 2));
        assert_eq!(s.worst, Some((Duration::from_millis(4), 4, 4)));
        assert_eq!(producer.submit(now + 2 * INTERVAL).unwrap().calls, 0);
    }

    #[test]
    fn only_recent_producers_record_short_sleeps_and_each_call_runs_once() {
        PRODUCER.set(None);
        let mut calls = 0;
        timed_sleep(1, 4, || calls += 1);
        assert!(PRODUCER.get().is_none());
        let stale = Instant::now() - 2 * RECENT;
        submitted(stale);
        timed_sleep(2, 4, || calls += 1);
        // Keep this independent of test-runner descheduling between calls.
        submitted(Instant::now() + Duration::from_secs(60));
        for ms in [0, 1, 4, 5, 6, u32::MAX] {
            timed_sleep(3, ms, || calls += 1);
        }
        assert_eq!(calls, 8);
        let mut p = PRODUCER.take().unwrap();
        assert_eq!(p.sleeps.calls, 3);
        assert!(p.active(p.last + RECENT));
        assert!(!p.active(p.last + RECENT + Duration::from_nanos(1)));
        p.reports = REPORTS_PER_WORKER;
        assert!(!p.active(p.last));
        assert!(p.submit(p.last + INTERVAL).is_none());
    }
}
