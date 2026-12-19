//! Dedicated Opus and convolution workers. LARP_AUDIO_LOGICAL_CAP limits
//! only pool sizing. LARP_AUDIO_TIMING=1 instruments the two queues without
//! changing the normal job layout or reading clocks on the normal path.

use std::sync::mpsc::{Sender, SyncSender, channel, sync_channel};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::modules::placement;

mod producer;
pub(crate) use producer::timed_sleep;

fn timing_flag(value: Option<&str>) -> bool {
    value.is_some_and(|s| s.trim() == "1")
}

pub(crate) fn timing_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| timing_flag(std::env::var("LARP_AUDIO_TIMING").ok().as_deref()))
}

#[derive(Clone, Copy)]
pub(crate) enum Pool {
    Apu,
    Dsp,
}

impl Pool {
    fn count(self, config: &Config) -> usize {
        match self {
            // Keep four Opus workers on 8C/16T. Convolution needs a second
            // queue only when there are at least sixteen physical cores.
            Self::Apu => (config.logical / 4).clamp(1, 4),
            Self::Dsp => (config.physical / 8).clamp(1, 2),
        }
    }
}

struct Config {
    logical: usize,
    physical: usize,
    timing: bool,
}

impl Config {
    fn parse(available: usize, physical: usize, cap: Option<&str>, timing: bool) -> Self {
        let cap = cap
            .and_then(|s| s.trim().parse::<usize>().ok())
            .filter(|&n| n > 0)
            .unwrap_or(usize::MAX);
        Self {
            logical: available.min(cap),
            physical: physical.min(cap),
            timing,
        }
    }

    fn get() -> &'static Self {
        static CONFIG: OnceLock<Config> = OnceLock::new();
        CONFIG.get_or_init(|| {
            let available = placement::effective_frame_threads();
            let physical = placement::physical_fast_cores();
            let cap = std::env::var("LARP_AUDIO_LOGICAL_CAP").ok();
            let config = Self::parse(available, physical, cap.as_deref(), timing_enabled());
            if config.timing || cap.is_some() {
                tracing::info!(
                    available,
                    physical,
                    logical = config.logical,
                    apu = Pool::Apu.count(&config),
                    dsp = Pool::Dsp.count(&config),
                    timing = config.timing,
                    "audio: worker pool sizing"
                );
            }
            config
        })
    }
}

// Sender is already multi-producer. APU holds its connection lock through
// dispatch, and DSP has one submitter per stream. Only timed queues need
// an outer lock to exclude producer contention from the measured interval.
type Queues<J> = Vec<Sender<J>>;

pub(crate) enum Workers<J> {
    Plain(Queues<J>),
    Timed(Vec<Mutex<Sender<(Instant, J)>>>),
}

impl<J: Send + 'static> Workers<J> {
    pub(crate) fn new(pool: Pool, run: impl Fn(J) + Copy + Send + 'static) -> Self {
        let config = Config::get();
        let count = pool.count(config);
        let name = match pool {
            Pool::Apu => "apu",
            Pool::Dsp => "dsp",
        };
        if config.timing
            && let Some(tx) = reporter()
        {
            let queues = spawn(name, count, |worker| {
                let mut window = Window::default();
                move |(sent, job)| {
                    let start = Instant::now();
                    run(job);
                    if let Some(stats) = window.record(sent, start, Instant::now()) {
                        let _ = tx.try_send(Report::Worker(name, worker, stats));
                    }
                }
            });
            return Self::Timed(queues.into_iter().map(Mutex::new).collect());
        }
        Self::Plain(spawn(name, count, |_| run))
    }

    /// A stream always maps to one FIFO. Timestamp after taking the sender
    /// lock so producer-side contention is not charged to the worker queue.
    pub(crate) fn send(&self, stream: usize, job: J) -> Result<(), J> {
        match self {
            Self::Plain(q) => q[stream % q.len()].send(job).map_err(|e| e.0),
            Self::Timed(q) => {
                let queue = q[stream % q.len()].lock().unwrap_or_else(|e| e.into_inner());
                let sent = Instant::now();
                queue.send((sent, job)).map_err(|e| e.0.1)?;
                drop(queue);
                producer::submitted(sent);
                Ok(())
            }
        }
    }
}

fn spawn<J, F>(name: &'static str, count: usize, init: impl Fn(usize) -> F) -> Queues<J>
where
    J: Send + 'static,
    F: FnMut(J) + Send + 'static,
{
    use windows_sys::Win32::System::Threading::THREAD_PRIORITY_HIGHEST;
    (0..count)
        .map(|i| {
            let (tx, rx) = channel();
            let mut run = init(i);
            std::thread::Builder::new()
                .name(format!("larp-{name}-{i}"))
                .spawn(move || {
                    let _audio = placement::audio_thread(Some(THREAD_PRIORITY_HIGHEST), name, placement::audio_mmcss());
                    while let Ok(job) = rx.recv() {
                        run(job);
                    }
                })
                .expect("audio worker thread");
            tx
        })
        .collect()
}

const INTERVAL: Duration = Duration::from_secs(5);
const REPORTS_PER_WORKER: usize = 60;
// A comparison threshold, not an inferred mixer deadline or underrun.
const SLOW: Duration = Duration::from_millis(5);

#[derive(Default)]
struct Stats {
    jobs: u64,
    elapsed: Duration,
    max_queue: Duration,
    max_work: Duration,
    max_total: Duration,
    slow_queue: u64,
    slow_work: u64,
}

#[derive(Default)]
struct Window {
    since: Option<Instant>,
    reports: usize,
    stats: Stats,
}

impl Window {
    fn record(&mut self, sent: Instant, start: Instant, done: Instant) -> Option<Stats> {
        if self.reports >= REPORTS_PER_WORKER {
            return None;
        }
        let queue = start.duration_since(sent);
        let work = done.duration_since(start);
        let s = &mut self.stats;
        s.jobs += 1;
        s.max_queue = s.max_queue.max(queue);
        s.max_work = s.max_work.max(work);
        s.max_total = s.max_total.max(done.duration_since(sent));
        s.slow_queue += u64::from(queue >= SLOW);
        s.slow_work += u64::from(work >= SLOW);
        let elapsed = done.duration_since(*self.since.get_or_insert(sent));
        if elapsed < INTERVAL {
            return None;
        }
        s.elapsed = elapsed;
        self.since = Some(done);
        self.reports += 1;
        Some(std::mem::take(s))
    }
}

// Keep stderr I/O off the audio workers, even when the launcher is slow.
enum Report {
    Worker(&'static str, usize, Stats),
    Producer(std::thread::ThreadId, producer::Sleeps),
}

fn reporter() -> Option<&'static SyncSender<Report>> {
    static REPORTER: OnceLock<Option<SyncSender<Report>>> = OnceLock::new();
    REPORTER
        .get_or_init(|| {
            let (tx, rx) = sync_channel::<Report>(6 * REPORTS_PER_WORKER);
            let started = std::thread::Builder::new()
                .name("larp-audio-timing".into())
                .spawn(move || {
                    while let Ok(report) = rx.recv() {
                        let (pool, worker, s) = match report {
                            Report::Producer(id, sleeps) => {
                                sleeps.log(id);
                                continue;
                            }
                            Report::Worker(pool, worker, s) => (pool, worker, s),
                        };
                        tracing::info!(
                            pool,
                            worker,
                            window_ms = s.elapsed.as_millis() as u64,
                            jobs = s.jobs,
                            max_queue_us = s.max_queue.as_micros() as u64,
                            max_work_us = s.max_work.as_micros() as u64,
                            max_total_us = s.max_total.as_micros() as u64,
                            queue_ge_5ms = s.slow_queue,
                            work_ge_5ms = s.slow_work,
                            "audio: worker timing since last report"
                        );
                    }
                });
            if let Err(error) = started {
                tracing::warn!(%error, "audio: timing reporter unavailable");
                return None;
            }
            Some(tx)
        })
        .as_ref()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pool_sizes_follow_host_unless_capped() {
        let sizes = |available, cap| {
            let config = Config::parse(available, available, cap, false);
            (Pool::Apu.count(&config), Pool::Dsp.count(&config))
        };
        for (logical, expected) in [
            (1, (1, 1)),
            (7, (1, 1)),
            (8, (2, 1)),
            (11, (2, 1)),
            (12, (3, 1)),
            (15, (3, 1)),
            (16, (4, 2)),
            (18, (4, 2)),
            (24, (4, 2)),
            (64, (4, 2)),
        ] {
            assert_eq!(sizes(logical, None), expected);
        }
        assert_eq!(sizes(16, Some(" 8 ")), (2, 1));
        assert_eq!(sizes(24, Some("12")), (3, 1));
        assert_eq!(sizes(8, Some("16")), (2, 1));
        for invalid in ["", "0", "-1", "bad"] {
            assert_eq!(sizes(16, Some(invalid)), (4, 2));
        }
    }

    #[test]
    fn pool_sizing_respects_fast_logical_and_physical_cores() {
        for (cores, smt, efficiency, cap, expected) in [
            (6, false, 0, None, (1, 1)),
            (8, false, 0, None, (2, 1)),
            (6, true, 0, None, (3, 1)),
            (6, false, 8, None, (1, 1)),
            (8, true, 0, None, (4, 1)),
            (6, true, 8, None, (3, 1)),
            (16, true, 0, None, (4, 2)),
            (8, true, 0, Some("4"), (1, 1)),
            (16, true, 0, Some("8"), (2, 1)),
            (16, true, 0, Some("16"), (4, 2)),
        ] {
            let (frame, physical) = placement::tests::frame_counts(cores, smt, efficiency);
            let config = Config::parse(frame, physical, cap, false);
            assert_eq!((Pool::Apu.count(&config), Pool::Dsp.count(&config)), expected);
        }
    }

    #[test]
    fn timing_requires_explicit_opt_in_independent_of_cap() {
        for value in [None, Some("0"), Some(""), Some("bad")] {
            assert!(!Config::parse(16, 8, Some("8"), timing_flag(value)).timing);
        }
        let config = Config::parse(16, 8, None, timing_flag(Some(" 1 ")));
        assert!(config.timing);
        assert_eq!(config.logical, 16);
    }

    #[test]
    fn timing_separates_queue_from_work_and_keeps_paired_total() {
        let mut window = Window::default();
        let base = Instant::now();
        let at = |ms| base + Duration::from_millis(ms);
        assert!(window.record(base, at(9), at(10)).is_none());
        let stats = window.record(at(4993), at(4995), at(5000)).unwrap();
        assert_eq!(stats.jobs, 2);
        assert_eq!(stats.elapsed, INTERVAL);
        assert_eq!(stats.max_queue, Duration::from_millis(9));
        assert_eq!(stats.max_work, Duration::from_millis(5));
        assert_eq!(stats.max_total, Duration::from_millis(10));
        assert_eq!((stats.slow_queue, stats.slow_work), (1, 1));
        let next = window.record(at(9999), at(9999), at(10000)).unwrap();
        assert_eq!(next.jobs, 1);
        assert_eq!(next.max_queue, Duration::ZERO);
        assert_eq!((next.slow_queue, next.slow_work), (0, 0));
    }

    #[test]
    fn reporting_is_bounded_even_across_long_stalls() {
        let mut window = Window::default();
        let mut now = Instant::now();
        for i in 0..REPORTS_PER_WORKER + 2 {
            let end = now + INTERVAL * 2;
            assert_eq!(
                window.record(now, end, end).is_some(),
                i < REPORTS_PER_WORKER
            );
            now = end;
        }
    }

    #[test]
    fn both_modes_route_by_stream_and_return_unsent_job_for_inline_execution() {
        let (a, first) = channel();
        let (b, second) = channel();
        let plain = Workers::Plain(vec![a, b]);
        let (a, timed_first) = channel();
        let (b, timed_second) = channel();
        let timed = Workers::Timed(vec![Mutex::new(a), Mutex::new(b)]);
        for pool in [&plain, &timed] {
            pool.send(3, 1).unwrap();
            pool.send(2, 2).unwrap();
            pool.send(3, 3).unwrap();
        }
        assert_eq!(first.try_recv().unwrap(), 2);
        assert_eq!(timed_first.try_recv().unwrap().1, 2);
        for expected in [1, 3] {
            assert_eq!(second.try_recv().unwrap(), expected);
            assert_eq!(timed_second.try_recv().unwrap().1, expected);
        }
        drop((first, timed_first));
        assert_eq!(plain.send(2, 4), Err(4));
        assert_eq!(timed.send(2, 4), Err(4));
    }
}
