//! F9 performance sampling. Hidden, a present only counts the frame for
//! the advisor and reads the toggle. While visible, the present records
//! frame times and stages a snapshot every 250 ms. The worker queries the
//! system and passes the view to the overlay worker for drawing.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::Instant;

use larp_overlay::perf::{Cpu, Lows};

/// The panel's size: off, simple (FPS, frame time, 1% low), or full.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Size {
    Off = 0,
    Simple = 1,
    Full = 2,
}

impl Size {
    pub fn of(n: u32) -> Size {
        match n % 3 {
            1 => Size::Simple,
            2 => Size::Full,
            _ => Size::Off,
        }
    }
}

/// Presses of F9 so far (`Size::of(TOGGLES)` cycles Off -> Simple -> Full -> Off);
/// [`UNREAD`] until the environment was read.
static TOGGLES: AtomicU32 = AtomicU32::new(UNREAD);
const UNREAD: u32 = u32::MAX;

/// [`TOGGLES`], read from the environment the first time.
fn toggles() -> u32 {
    let t = TOGGLES.load(Ordering::Acquire);
    if t != UNREAD {
        return t;
    }
    let start = match std::env::var("LARP_PERF_OVERLAY").unwrap_or_default().trim().to_ascii_lowercase().as_str() {
        "" | "0" | "off" => Size::Off,
        "mini" | "small" | "simple" => Size::Simple,
        _ => Size::Full,
    };
    let _ = TOGGLES.compare_exchange(UNREAD, start as u32, Ordering::AcqRel, Ordering::Acquire);
    TOGGLES.load(Ordering::Acquire)
}

/// Whether the panel shows (simple or full).
pub(super) fn panel_open() -> bool {
    Size::of(toggles()) != Size::Off
}

/// Cycles the performance overlay: Off -> Simple -> Full -> Off.
pub fn toggle() {
    toggles();
    // Under the sampler's lock, so that a panel being made as it is hidden
    // is not shown after.
    let mut held = sampler::lock();
    let next = TOGGLES.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
    match Size::of(next) {
        Size::Off => {
            *held = None;
            sampler::clear();
            super::hide_corner();
        }
        Size::Simple | Size::Full => {
            // Preserve collected frame history when switching Simple -> Full
            // and force an immediate redraw on the next frame.
            if let Some(s) = held.as_mut() {
                s.switch_session(next);
            }
        }
    }
}

/// Swap chain presents so far, on either path (the title's frames, and
/// frame generation's own with them).
static PRESENTS: AtomicU64 = AtomicU64::new(0);

/// A swap chain present was made.
pub(crate) fn presented() {
    PRESENTS.fetch_add(1, Ordering::Relaxed);
}

/// Frames shown by a present beyond the one it was given: those Streamline's
/// frame generation adds to it.
pub(crate) fn presented_more(n: u64) {
    PRESENTS.fetch_add(n, Ordering::Relaxed);
}

/// The frame line's figures of its last second, as f32 bits (NaN before
/// the first): the card's busy share in percent, and the megabytes of title
/// memory a frame copied.
static BUSY: AtomicU32 = AtomicU32::new(u32::MAX);
static COPIED: AtomicU32 = AtomicU32::new(u32::MAX);

/// The frame line's figures of the second just counted (`host`'s meter).
/// Starts the advisor's worker the first time.
pub(crate) fn second(busy_percent: f64, copied_mb: f64) {
    BUSY.store((busy_percent as f32).to_bits(), Ordering::Relaxed);
    COPIED.store((copied_mb as f32).to_bits(), Ordering::Relaxed);
    super::advisor::start();
}

/// The card's busy share of the last second, percent; `None` before the
/// first.
pub(super) fn gpu_busy() -> Option<f32> {
    Some(f32::from_bits(BUSY.load(Ordering::Relaxed))).filter(|b| !b.is_nan())
}

/// F10 samples on demand, even with F9 off. Count the game's frame starts,
/// so frames added by the swap chain never inflate this rate.
pub fn settings_stats() -> (Option<f32>, Option<larp_overlay::Vram>) {
    use std::sync::Mutex;

    static LAST: Mutex<Option<(Instant, u64)>> = Mutex::new(None);
    let fps = {
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        settings_fps(&mut last, Instant::now(), crate::frame::current())
    };
    let groups = crate::host::host().and_then(|h| h.video_memory_groups());
    (fps, groups.map(|[local, _]| vram(local)))
}

fn settings_fps(last: &mut Option<(Instant, u64)>, now: Instant, frames: u64) -> Option<f32> {
    let (at, count) = last.replace((now, frames))?;
    let seconds = now.duration_since(at).as_secs_f32();
    // Discard a stale sample after the menu was closed.
    (seconds > 0.0 && seconds <= 2.0).then(|| frames.saturating_sub(count) as f32 / seconds)
}

#[test]
fn settings_samples_only_the_intervals_while_open() {
    let mut last = None;
    let start = Instant::now();
    let mut sample = |ms, count| settings_fps(&mut last, start + std::time::Duration::from_millis(ms), count);
    assert_eq!(sample(0, 200), None);
    assert_eq!(sample(500, 230), Some(60.0));
    assert_eq!(sample(8000, 560), None);
    assert_eq!(sample(8500, 580), Some(40.0));
}

fn vram([budget, used, ..]: [u64; 4]) -> larp_overlay::Vram {
    larp_overlay::Vram {
        used,
        target: crate::cardmem::figures().map(|f| f.target()),
        budget,
        pools: pools(&crate::hostmem::now(), used),
    }
}

/// Keep up to six entries, including all omitted bytes in one share.
/// DXGI and the allocator are sampled separately, so either total can lead.
fn pools(account: &crate::hostmem::Account, used: u64) -> Vec<larp_overlay::Pool> {
    use crate::hostmem::{Place, Pool};

    const LIMIT: usize = 6;
    const MIN_BYTES: u64 = (1u64 << 30).div_ceil(10);
    let mut other = used.max(account.total(Place::Card));
    let mut entries = Vec::with_capacity(LIMIT);
    for (pool, bytes) in account.largest(Place::Card) {
        if bytes < MIN_BYTES || entries.len() == LIMIT {
            break;
        }
        let name = match pool {
            Pool::Streamed => "Streamed",
            Pool::Textures => "Textures",
            Pool::Geometry => "Geometry",
            Pool::RayTracing => "Ray tracing",
            Pool::Copies => "Copies",
            Pool::Bind => "Bindings",
            Pool::FrameGen => "Frame generation",
            Pool::Sharpen => "Sharpening",
            Pool::RayReconstruction => "Ray Reconstruction",
            Pool::Upload => "Upload",
            Pool::ReadBack => "Readback",
            Pool::FedHeap | Pool::Diagnostics | Pool::AliasPool => continue,
        };
        entries.push(larp_overlay::Pool { name: name.into(), bytes });
        other -= bytes;
    }
    if other > 0 {
        if entries.len() == LIMIT {
            other += entries.pop().unwrap().bytes;
        }
        let at = entries.partition_point(|p| p.bytes >= other);
        entries.insert(at, larp_overlay::Pool { name: "Other".into(), bytes: other });
    }
    entries
}

/// Thread IDs and kernel + user times from a Windows x64 SystemProcessInformation snapshot.
#[cfg(any(test, all(windows, target_arch = "x86_64")))]
fn process_threads(mut buf: &[u8], me: u32) -> Vec<(u32, u64)> {
    const HEADER: usize = 0x100;
    const THREAD: usize = 0x50;
    while buf.len() >= HEADER {
        let next = u32::from_le_bytes(buf[..4].try_into().unwrap()) as usize;
        let end = if next == 0 { buf.len() } else { next };
        if !(HEADER..=buf.len()).contains(&end) {
            break;
        }
        // UniqueProcessId is at +0x50. +0x68 is the process key (#315).
        let pid = u64::from_le_bytes(buf[0x50..0x58].try_into().unwrap());
        if pid == u64::from(me) {
            let count = u32::from_le_bytes(buf[4..8].try_into().unwrap()) as usize;
            let mut out = Vec::with_capacity(count.min((end - HEADER) / THREAD));
            for thread in buf[HEADER..end].chunks_exact(THREAD).take(count) {
                let tid = u64::from_le_bytes(thread[0x30..0x38].try_into().unwrap()) as u32;
                if tid != 0 {
                    let kernel = i64::from_le_bytes(thread[..8].try_into().unwrap()).max(0) as u64;
                    let user = i64::from_le_bytes(thread[8..16].try_into().unwrap()).max(0) as u64;
                    out.push((tid, kernel + user));
                }
            }
            return out;
        }
        buf = &buf[end..];
    }
    Vec::new()
}

#[cfg(test)]
#[test]
fn thread_sample_matches_the_process_id_and_stays_within_its_record() {
    let mut buf = [0u8; 0x350];
    buf[..4].copy_from_slice(&0x100u32.to_le_bytes());
    buf[0x68..0x70].copy_from_slice(&42u64.to_le_bytes()); // Decoy process key.
    let process = &mut buf[0x100..];
    process[..4].copy_from_slice(&0x150u32.to_le_bytes());
    process[4..8].copy_from_slice(&2u32.to_le_bytes()); // Only one complete thread fits.
    process[0x50..0x58].copy_from_slice(&42u64.to_le_bytes());
    process[0x100..0x108].copy_from_slice(&7i64.to_le_bytes());
    process[0x108..0x110].copy_from_slice(&11i64.to_le_bytes());
    process[0x130..0x138].copy_from_slice(&17u64.to_le_bytes());
    process[0x180..0x188].copy_from_slice(&99u64.to_le_bytes()); // In the next process.
    assert_eq!(process_threads(&buf, 42), [(17, 18)]);
    assert!(process_threads(&buf, 43).is_empty());
}

/// CPU use over the last second or more: this process's and the whole PC's,
/// in percent of all the PC's logical processors, and the busiest thread of
/// this process, in percent of one processor (near 100% that thread is what
/// holds the frame rate back). `None` until two readings a second apart.
/// The thread percentage needs at least one thread common to both readings.
fn cpu_percent() -> Option<Cpu> {
    use std::sync::Mutex;

    /// One reading: when, this process's kernel + user time, and the PC's
    /// idle and kernel + user time (all in 100 ns units).
    #[derive(Clone, Copy)]
    struct Reading {
        at: Instant,
        process: u64,
        idle: u64,
        total: u64,
    }
    /// The last reading, the figures of the last full second, and each
    /// thread's kernel + user time at the last reading.
    static LAST: Mutex<(Option<Reading>, Option<Cpu>, Vec<(u32, u64)>)> = Mutex::new((None, None, Vec::new()));

    /// Each thread of this process: its id and kernel + user time (100 ns units).
    /// Uses `NtQuerySystemInformation(SystemProcessInformation)` directly instead
    /// of `CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD)` so it avoids mapping and
    /// unmapping a kernel section (`ZwUnmapViewOfSection`) and ~100 OpenThread
    /// syscalls every second while the F9 overlay is open.
    #[cfg(all(windows, target_arch = "x86_64"))]
    fn threads() -> Vec<(u32, u64)> {
        use std::ffi::c_void;
        use windows_sys::Win32::System::Threading::GetCurrentProcessId;

        #[link(name = "ntdll", kind = "raw-dylib")]
        unsafe extern "system" {
            fn NtQuerySystemInformation(
                class: u32,
                info: *mut c_void,
                len: u32,
                ret_len: *mut u32,
            ) -> i32;
        }

        const SYSTEM_PROCESS_INFORMATION: u32 = 5;
        const STATUS_INFO_LENGTH_MISMATCH: i32 = -1073741820; // 0xC0000004
        static BUF: Mutex<Vec<u8>> = Mutex::new(Vec::new());
        let mut buf = BUF.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if buf.len() < 256 * 1024 {
            buf.resize(256 * 1024, 0);
        }
        let mut ret_len = 0u32;
        for _ in 0..4 {
            // SAFETY: querying SystemProcessInformation into a reusable buffer.
            let st = unsafe {
                NtQuerySystemInformation(
                    SYSTEM_PROCESS_INFORMATION,
                    buf.as_mut_ptr().cast(),
                    buf.len() as u32,
                    &mut ret_len,
                )
            };
            if st >= 0 {
                // SAFETY: plain process ID query.
                let me = unsafe { GetCurrentProcessId() };
                return process_threads(&buf[..ret_len as usize], me);
            }
            if st == STATUS_INFO_LENGTH_MISMATCH {
                let next_len = (ret_len as usize).max(buf.len() * 2).min(32 * 1024 * 1024);
                buf.resize(next_len, 0);
            } else {
                break;
            }
        }
        Vec::new()
    }
    #[cfg(not(all(windows, target_arch = "x86_64")))]
    fn threads() -> Vec<(u32, u64)> {
        Vec::new()
    }

    #[cfg(windows)]
    fn read() -> Option<Reading> {
        use windows_sys::Win32::Foundation::FILETIME;
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes, GetSystemTimes};
        let ticks = |f: FILETIME| (u64::from(f.dwHighDateTime) << 32) | u64::from(f.dwLowDateTime);
        let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
        let (mut idle, mut sys_kernel, mut sys_user) = (zero, zero, zero);
        // SAFETY: plain queries filling the FILETIMEs given.
        let ok = unsafe {
            GetProcessTimes(GetCurrentProcess(), &mut created, &mut exited, &mut kernel, &mut user) != 0
                && GetSystemTimes(&mut idle, &mut sys_kernel, &mut sys_user) != 0
        };
        // The PC's kernel time includes its idle time.
        ok.then(|| Reading {
            at: Instant::now(),
            process: ticks(kernel) + ticks(user),
            idle: ticks(idle),
            total: ticks(sys_kernel) + ticks(sys_user),
        })
    }
    #[cfg(not(windows))]
    fn read() -> Option<Reading> {
        None
    }

    let mut last = LAST.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let now = read()?;
    match last.0 {
        Some(before) if now.at.duration_since(before.at).as_secs_f32() >= 1.0 => {
            let total = now.total.saturating_sub(before.total);
            let wall = now.at.duration_since(before.at).as_secs_f64() * 1e7;
            let threads = threads();
            if total > 0 {
                let busy = total.saturating_sub(now.idle.saturating_sub(before.idle));
                let process = now.process.saturating_sub(before.process);
                let pct = |part: u64| (part as f64 * 100.0 / total as f64).clamp(0.0, 100.0) as f32;
                let busiest = threads
                    .iter()
                    .filter_map(|&(id, t)| last.2.iter().find(|p| p.0 == id).map(|p| t.saturating_sub(p.1)))
                    .max();
                let one_core = busiest.map(|t| (t as f64 * 100.0 / wall).clamp(0.0, 100.0) as f32);
                last.1 = Some(Cpu { own: pct(process), pc: pct(busy), busiest_thread: one_core });
            }
            last.0 = Some(now);
            last.2 = threads;
        }
        Some(_) => {}
        None => {
            last.0 = Some(now);
            last.2 = threads();
        }
    }
    last.1
}

pub(crate) use sampler::frame;

/// Frame times (ms) for the 1% low, 0.1% low, and longest frame. Uses
/// `select_nth_unstable_by` for the mean duration of the slowest fraction.
fn frame_lows(times: impl ExactSizeIterator<Item = f32>) -> Option<Lows> {
    let count = times.len();
    if count < 100 {
        return None;
    }
    let mut samples: Vec<_> = times.collect();
    let one = count.div_ceil(100);
    let tenth = count.div_ceil(1000);
    let descending = |a: &f32, b: &f32| b.total_cmp(a);
    samples.select_nth_unstable_by(one - 1, descending);
    let tail = &mut samples[..one];
    tail.sort_unstable_by(descending);
    Some(Lows {
        one_percent_ms: tail.iter().sum::<f32>() / one as f32,
        tenth_percent_ms: tail[..tenth].iter().sum::<f32>() / tenth as f32,
        longest_ms: tail[0],
    })
}

#[cfg(test)]
#[test]
fn frame_lows_match_the_sorted_tail_across_cutoffs_and_ties() {
    for n in [0usize, 99, 100, 101, 200, 999, 1000, 1001, 3600] {
        let mut times: Vec<_> = (0..n).map(|i| (i * 37 % 53 + 5) as f32).collect();
        let got = frame_lows(times.iter().copied());
        if n < 100 {
            assert_eq!(got, None);
            continue;
        }
        times.sort_by(|a, b| b.total_cmp(a));
        let mean = |k: usize| times[..k].iter().sum::<f32>() / k as f32;
        assert_eq!(got, Some(Lows {
            one_percent_ms: mean(n.div_ceil(100)),
            tenth_percent_ms: mean(n.div_ceil(1000)),
            longest_ms: times[0],
        }));
    }
}

mod sampler {
    use std::collections::VecDeque;
    use std::sync::{Condvar, Mutex, MutexGuard, OnceLock};
    use std::time::{Duration, Instant};

    use larp_overlay::perf::{FrameGeneration, FrameWarp, Full, Pipelines};
    use larp_overlay::PerfView;

    use crate::overlay::{self, advisor};
    use super::{COPIED, Ordering, PRESENTS, Size, TOGGLES, toggles};

    const GRAPH_OVER_MS: f64 = 12_000.0;
    const GRAPH_MAX: usize = 3072;
    /// How often the panel is made anew.
    const REFRESH: Duration = Duration::from_millis(250);
    /// The frames the rate and the time are of: the last second's.
    const RATE_OVER_MS: f32 = 1000.0;
    /// The frames the lows and the longest frame are of: the last minute's.
    const LOWS_OVER_MS: f64 = 60_000.0;
    /// The samples of the presents' count the presented rate is over (the
    /// last second's, at [`REFRESH`]).
    const PRESENT_SAMPLES: usize = 5;

    /// What the panel is made from, kept while it shows.
    pub(super) struct Sampler {
        /// The [`TOGGLES`] it was started at: shown again, it starts anew.
        toggles: u32,
        last: Instant,
        /// The last twelve seconds of frame times, capped for uncapped menus.
        times: VecDeque<f32>,
        times_ms: f64,
        /// The times of the last [`LOWS_OVER_MS`] of frames, oldest first,
        /// and their sum.
        minute: VecDeque<f32>,
        minute_ms: f64,
        refreshed: Option<Instant>,
        /// The presents' count at the last refreshes, oldest first.
        presents: VecDeque<(Instant, u64)>,
    }

    impl Sampler {
        fn new(toggles: u32, now: Instant) -> Self {
            Self {
                toggles,
                last: now,
                times: VecDeque::with_capacity(GRAPH_MAX + 1),
                times_ms: 0.0,
                minute: VecDeque::new(),
                minute_ms: 0.0,
                refreshed: None,
                presents: VecDeque::with_capacity(PRESENT_SAMPLES + 1),
            }
        }

        fn record(&mut self, ms: f32) {
            self.times.push_back(ms);
            self.times_ms += f64::from(ms);
            // Keep the frame straddling the start of each window.
            while self.times.len() > GRAPH_MAX
                || (self.times.len() > 1 && self.times_ms - f64::from(self.times[0]) >= GRAPH_OVER_MS)
            {
                self.times_ms -= f64::from(self.times.pop_front().unwrap_or(0.0));
            }
            self.minute.push_back(ms);
            self.minute_ms += f64::from(ms);
            while self.minute.len() > 1 && self.minute_ms - f64::from(self.minute[0]) >= LOWS_OVER_MS {
                self.minute_ms -= f64::from(self.minute.pop_front().unwrap_or(0.0));
            }
        }

        pub(super) fn switch_session(&mut self, toggles: u32) {
            self.toggles = toggles;
            // Force refresh on the very next present without discarding samples.
            self.refreshed = Some(self.last.checked_sub(REFRESH).unwrap_or(self.last));
        }

        /// Copies into previously used buffers when the worker has returned them.
        fn copy_from(&mut self, from: &Self) {
            self.toggles = from.toggles;
            self.last = from.last;
            self.times_ms = from.times_ms;
            self.minute_ms = from.minute_ms;
            self.refreshed = from.refreshed;
            self.times.clone_from(&from.times);
            self.minute.clone_from(&from.minute);
            self.presents.clone_from(&from.presents);
        }
    }

    static SAMPLER: Mutex<Option<Sampler>> = Mutex::new(None);

    pub(super) fn lock() -> MutexGuard<'static, Option<Sampler>> {
        SAMPLER.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Coalesce pending snapshots and reuse the previous one's buffers.
    #[derive(Default)]
    struct Work {
        pending: Option<Sampler>,
        spare: Option<Sampler>,
    }

    static WORK: Mutex<Work> = Mutex::new(Work { pending: None, spare: None });
    static WAKE: Condvar = Condvar::new();

    fn start_worker() -> bool {
        static WORKER: OnceLock<bool> = OnceLock::new();
        *WORKER.get_or_init(|| {
            match std::thread::Builder::new().name("larp-perf-overlay".into()).spawn(sample_panels) {
                Ok(_) => true,
                Err(error) => {
                    tracing::warn!(%error, "performance overlay: falling back to sampling on present");
                    false
                }
            }
        })
    }

    pub(super) fn clear() {
        *WORK.lock().unwrap_or_else(|e| e.into_inner()) = Work::default();
    }

    fn stage(sampler: &Sampler) {
        let mut work = WORK.lock().unwrap_or_else(|e| e.into_inner());
        let mut figures = work.pending.take().or_else(|| work.spare.take())
            .unwrap_or_else(|| Sampler::new(sampler.toggles, sampler.last));
        figures.copy_from(sampler);
        work.pending = Some(figures);
        WAKE.notify_one();
    }

    fn sample_panels() {
        loop {
            let figures = {
                let work = WORK.lock().unwrap_or_else(|e| e.into_inner());
                let mut work = WAKE.wait_while(work, |w| w.pending.is_none()).unwrap_or_else(|e| e.into_inner());
                work.pending.take().expect("waited for a snapshot")
            };
            let result = std::panic::catch_unwind(|| figures.view());
            // Serialize publication with clear() so a slow query cannot
            // reopen the panel after F9 hid it or switched sessions.
            let mut work = WORK.lock().unwrap_or_else(|e| e.into_inner());
            if figures.toggles == TOGGLES.load(Ordering::Acquire) {
                match result {
                    Ok(view) => overlay::show_perf(view),
                    Err(_) => tracing::warn!("performance overlay: sampling panicked"),
                }
                work.spare = Some(figures);
            }
        }
    }

    /// One of the title's frames reached the host's present (on either
    /// path). Hidden, this is a counter add and one atomic read.
    pub(crate) fn frame() {
        advisor::frame();
        if Size::of(toggles()) == Size::Off {
            return;
        }
        let mut held = lock();
        let t = TOGGLES.load(Ordering::Acquire);
        if Size::of(t) == Size::Off {
            return;
        }
        let now = Instant::now();
        if held.as_ref().is_none_or(|s| s.toggles != t) {
            *held = Some(Sampler::new(t, now));
        }
        let s = held.as_mut().expect("made above");
        if s.refreshed.is_some() {
            let ms = now.duration_since(s.last).as_secs_f32() * 1000.0;
            s.record(ms);
        }
        s.last = now;
        if s.refreshed.is_some_and(|at| now.duration_since(at) < REFRESH) {
            return;
        }
        s.refreshed = Some(now);
        s.presents.push_back((now, PRESENTS.load(Ordering::Relaxed)));
        if s.presents.len() > PRESENT_SAMPLES {
            s.presents.pop_front();
        }
        if start_worker() {
            stage(s);
        } else {
            overlay::show_perf(s.view());
        }
    }

    /// Frame generation as the panel sees it, from the counters the layer
    /// already keeps (no SDK call): DLSS or FSR's frames generated to each
    /// of the title's, XeSS's pictures shown for each, and the generator.
    #[derive(Clone, Copy, Default)]
    struct FrameGen {
        each: u32,
        xess: Option<u32>,
        running: Option<crate::dlssfg::Generator>,
    }

    impl FrameGen {
        fn now() -> Self {
            Self {
                each: crate::dlssfg::generated_each(),
                xess: crate::xefg::status().map(|(_, shown_each)| shown_each),
                running: crate::dlssfg::running(),
            }
        }

        fn on(self) -> bool {
            self.each > 0 || self.xess.is_some()
        }

        /// What presents the frames: XeSS's proxy swap chain, else the
        /// generator that runs (a stopped one may still own frames in
        /// flight: then it has no name).
        fn backend(self) -> &'static str {
            if self.xess.is_some() {
                "XeSS"
            } else {
                self.running.map_or("", crate::dlssfg::Generator::name)
            }
        }
    }

    /// The estimated ratio under which frame generation counts as paused:
    /// DLSS-G can stand aside frame by frame (no inputs, no camera, a plain
    /// frame, no Reflex frame) while its count and generator stay set, and
    /// then the swap chain shows only the title's own frames. Real ratios
    /// are 2 or more; a window paused for part of the time still shows its
    /// share.
    const FG_PAUSED_BELOW: f64 = 1.1;

    /// Adapted from recompdev/tequila v0.3.0 (49973e7, GPL-3.0).
    fn frame_generation(backend: &str, presented: f64, title: f64) -> Option<FrameGeneration> {
        if !(title.is_finite() && presented.is_finite() && title > 0.0 && presented > 0.0) {
            return None;
        }
        let ratio = presented / title;
        (ratio >= FG_PAUSED_BELOW).then(|| FrameGeneration {
            backend: backend.into(),
            ratio: ratio.min(9.9) as f32,
            fps: presented.min(9999.0) as f32,
        })
    }

    impl Sampler {
        /// The headline's one-second rate is independent of the graph cap.
        fn rate(&self) -> Option<(f64, f32)> {
            let (mut n, mut sum) = (0u32, 0.0f32);
            for &ms in self.minute.iter().rev() {
                if sum >= RATE_OVER_MS {
                    break;
                }
                (n, sum) = (n + 1, sum + ms);
            }
            (sum > 0.0).then(|| (f64::from(n) * 1000.0 / f64::from(sum), sum / n as f32))
        }

        fn generated(&self, fg: FrameGen, title: f64) -> Option<FrameGeneration> {
            let &(t0, c0) = self.presents.front()?;
            let &(t1, c1) = self.presents.back()?;
            if !fg.on() || t1 <= t0 {
                return None;
            }
            // XeSS's proxy presents once per game frame and reports how
            // many pictures it shows. Other backends already count them.
            let rate = (c1 - c0) as f64 / t1.duration_since(t0).as_secs_f64();
            frame_generation(fg.backend(), rate * f64::from(fg.xess.unwrap_or(1)), title)
        }

        fn view(&self) -> PerfView {
            self.view_with(FrameGen::now(), advisor::latest())
        }

        fn view_with(&self, fg: FrameGen, diagnosis: Option<advisor::Diagnosis>) -> PerfView {
            let full = Size::of(self.toggles) == Size::Full;
            let rate = self.rate();
            PerfView {
                version: overlay::version().into(),
                fps: rate.map(|(fps, _)| fps as f32),
                frame_ms: rate.map(|(_, ms)| ms),
                frames_ms: self.times.iter().copied().collect(),
                frame_generation: rate.and_then(|(fps, _)| self.generated(fg, fps)),
                render: crate::dlss::dispatch_sizes().map(|[rw, rh, ow, oh]| ([rw, rh], [ow, oh])),
                lows: super::frame_lows(self.minute.iter().copied()),
                limiter: diagnosis.filter(|d| full || d.is_memory()).and_then(|d| d.limiter()),
                full: full.then(|| Box::new(self.full())),
            }
        }

        fn full(&self) -> Full {
            let copied = f32::from_bits(COPIED.load(Ordering::Relaxed));
            let groups = crate::host::host().and_then(|h| h.video_memory_groups());
            Full {
                gpu_percent: super::gpu_busy(),
                copied_mb: copied.is_finite().then_some(copied),
                cpu: super::cpu_percent(),
                ram: crate::host::private_resident(),
                ram_total: physical_ram(),
                vram: groups.map(|[local, _]| super::vram(local)),
                shared: groups.and_then(|[_, [budget, used, ..]]| (used >= 1 << 29).then_some((used, budget))),
                frame_warp: crate::framewarp::overlay_stats().map(frame_warp),
                pipelines: pipelines(crate::pipeline::host_counts()),
            }
        }
    }

    fn physical_ram() -> u64 {
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        let mut status = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
        // SAFETY: status is writable and its length is set for this query.
        if unsafe { GlobalMemoryStatusEx(&mut status) } != 0 { status.ullTotalPhys } else { 0 }
    }

    fn pipelines([made, loaded, making, waiting]: [u64; 4]) -> Pipelines {
        // Waiting includes the pipelines being made.
        Pipelines { ready: made + loaded, making, queued: waiting.saturating_sub(making) }
    }

    fn frame_warp(fw: crate::framewarp::OverlayStats) -> FrameWarp {
        use crate::framewarp::WarpState;
        let (text, problem) = match fw.state {
            WarpState::Ready => ("Ready", false),
            WarpState::MissingDll => ("Missing Frame Warp library", true),
            WarpState::NgxFailed => ("NVIDIA feature failed", true),
            WarpState::BlockedByFg if !fw.with_fg => ("Off with frame generation", false),
            WarpState::BlockedByFg => ("Incompatible frame generation", true),
            WarpState::FieldRefused => ("Warp rejected", true),
            WarpState::Stretched => ("Off while stretched", false),
            WarpState::CalibratingMouse => ("Calibrating mouse", false),
            WarpState::Active => return FrameWarp::Active {
                input_age_ms: fw.age_ms,
                gpu_ms: fw.gpu_us as f32 / 1000.0,
                degrees: fw.warp_deg,
            },
        };
        FrameWarp::Note { text: text.into(), problem }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::dlssfg::Generator;
        use crate::framewarp::{OverlayStats, WarpState};
        use crate::hostmem::{Account, POOLS, Pool};
        use crate::overlay::advisor::{Diagnosis, VramFix};
        use larp_overlay::perf::Lows;

        #[test]
        fn graph_retains_twelve_seconds_across_rates_and_snapshots() {
            for fps in [60usize, 120] {
                let mut s = Sampler::new(Size::Simple as u32, Instant::now());
                s.record(41.7);
                for _ in 0..14 * fps {
                    s.record(1000.0 / fps as f32);
                }
                assert!(s.times.len().abs_diff(12 * fps) <= 1);
                assert!(s.times_ms >= GRAPH_OVER_MS && s.times_ms - f64::from(s.times[0]) < GRAPH_OVER_MS);
                assert!(!s.times.contains(&41.7));
                assert_eq!(s.minute.front(), Some(&41.7));
                let mut snapshot = Sampler::new(0, s.last);
                snapshot.copy_from(&s);
                assert_eq!(snapshot.times_ms, s.times_ms);
                assert_eq!(s.times, snapshot.view().frames_ms);
            }
        }

        #[test]
        fn graph_caps_fast_frames_and_keeps_a_single_long_stall() {
            let mut s = Sampler::new(Size::Simple as u32, Instant::now());
            s.record(9.0);
            for _ in 0..GRAPH_MAX {
                s.record(1.0);
            }
            assert_eq!(s.times.len(), GRAPH_MAX);
            assert_eq!(s.times_ms, GRAPH_MAX as f64);
            s.record(13_000.0);
            assert_eq!(s.times, [13_000.0]);
            assert_eq!(s.times_ms, 13_000.0);
            assert_eq!(s.minute.len(), GRAPH_MAX + 2);
        }

        #[test]
        fn windows_recover_after_an_overnight_suspend() {
            let mut s = Sampler::new(Size::Simple as u32, Instant::now());
            s.record(16.5);
            s.record(12.0 * 60.0 * 60.0 * 1000.0);
            // At 12 hours, adding 12.5 ms to an f32 total loses 0.5 ms per frame.
            for _ in 0..4_800 {
                s.record(12.5);
            }
            assert_eq!(s.times.len(), 960);
            assert_eq!(s.times_ms, GRAPH_OVER_MS);
            assert_eq!(s.minute.len(), 4_800);
            assert_eq!(s.minute_ms, LOWS_OVER_MS);
        }

        #[test]
        fn headline_uses_a_second_independently_of_the_graph() {
            let mut s = Sampler::new(Size::Simple as u32, Instant::now());
            let view = s.view();
            assert_eq!((view.fps, view.frame_ms, view.lows), (None, None, None));
            s.minute.extend([20.0, 30.0]);
            let view = s.view();
            assert_eq!((view.fps, view.frame_ms), (Some(40.0), Some(25.0)));

            // The outlier before this second affects the lows but not the rate.
            s.minute = VecDeque::from([100.0]);
            s.minute.extend([10.0; 40]);
            s.minute.extend([5.0; 120]);
            let view = s.view();
            assert_eq!((view.fps, view.frame_ms), (Some(160.0), Some(6.25)));
            assert_eq!(view.lows, Some(Lows { one_percent_ms: 55.0, tenth_percent_ms: 100.0, longest_ms: 100.0 }));
            assert!(view.full.is_none());

            s.times.extend((1..=120).map(|n| n as f32));
            let compact = s.view();
            assert_eq!(compact.frames_ms, (1..=120).map(|n| n as f32).collect::<Vec<_>>());
            s.switch_session(Size::Full as u32);
            let expanded = s.view();
            assert!(expanded.full.is_some());
            assert_eq!(expanded.lows, view.lows);
            assert_eq!(expanded.frames_ms, compact.frames_ms);
        }

        #[test]
        fn both_sizes_estimate_generation_from_presents_and_keep_game_lows() {
            let at = Instant::now();
            let off = FrameGen::default();
            let dlss = FrameGen { each: 1, running: Some(Generator::Dlss), ..off };
            let fsr = FrameGen { each: 1, running: Some(Generator::Fsr), ..off };
            let xess = FrameGen { xess: Some(2), ..dlss };
            for size in [Size::Simple, Size::Full] {
                let mut s = Sampler::new(size as u32, at);
                s.minute.extend([10.0; 100]);
                s.presents.push_back((at, 1000));
                assert!(s.view_with(dlss, None).frame_generation.is_none());
                s.presents.push_back((at + Duration::from_secs(1), 1200));
                let plain = s.view_with(off, None);
                assert!(plain.frame_generation.is_none());
                assert!(s.view_with(FrameGen { each: 0, ..dlss }, None).frame_generation.is_none());
                for (fg, backend) in [(dlss, "DLSS"), (fsr, "FSR"), (FrameGen { each: 1, ..off }, "")] {
                    let view = s.view_with(fg, None);
                    assert_eq!(view.lows, plain.lows);
                    assert_eq!(view.fps, Some(100.0));
                    assert_eq!(view.frame_generation, Some(FrameGeneration {
                        backend: backend.into(), fps: 200.0, ratio: 2.0,
                    }));
                }
                // With 100 presents only XeSS's proxy still shows 200 pictures.
                s.presents[1].1 = 1100;
                let paused = s.view_with(dlss, None);
                assert_eq!(paused.lows, plain.lows);
                assert!(paused.frame_generation.is_none());
                assert_eq!(s.view_with(xess, None).frame_generation, Some(FrameGeneration {
                    backend: "XeSS".into(), fps: 200.0, ratio: 2.0,
                }));
            }
        }

        #[test]
        fn generation_omits_paused_and_invalid_windows_and_bounds_outliers() {
            let estimate = |shown, game| frame_generation("DLSS", shown, game).map(|fg| (fg.ratio, fg.fps));
            for (shown, game) in [(109.0, 100.0), (1.0, 0.0), (0.0, 1.0), (f64::NAN, 1.0), (1.0, f64::INFINITY)] {
                assert_eq!(estimate(shown, game), None);
            }
            assert_eq!(estimate(110.0, 100.0), Some((1.1, 110.0)));
            assert_eq!(estimate(1e9, 1e-3), Some((9.9, 9999.0)));
        }

        #[test]
        fn compact_only_shows_memory_problems() {
            let mut s = Sampler::new(Size::Simple as u32, Instant::now());
            let cap = Diagnosis::FrameCap { cap: 60 };
            let fg = FrameGen::default();
            assert!(s.view_with(fg, Some(cap)).limiter.is_none());
            for memory in [
                Diagnosis::VramFull { usage: None, fix: VramFix::TextureDetail },
                Diagnosis::LowMemory { left: 1 << 30, shared: false },
            ] {
                assert!(s.view_with(fg, Some(memory)).limiter.unwrap().urgent);
            }
            s.switch_session(Size::Full as u32);
            assert_eq!(s.view_with(fg, Some(cap)).limiter, cap.limiter());
            assert!(s.view_with(fg, Some(Diagnosis::Measuring)).limiter.is_none());
        }

        #[test]
        fn pools_include_heap_slack_unnamed_and_small_allocations_once() {
            let mb = 1 << 20;
            let mut account = Account { pools: [[0; 2]; POOLS.len()], free: [50 * mb, 0], streamed_free: 20 * mb };
            account.pools[Pool::Textures as usize] = [103 * mb, 0];
            account.pools[Pool::Geometry as usize] = [102 * mb, 0];
            account.pools[Pool::Streamed as usize] = [300 * mb, 0];
            account.pools[Pool::Upload as usize] = [0, 900 * mb];
            let parts = |used| super::super::pools(&account, used).into_iter()
                .map(|p| (p.name, p.bytes / mb)).collect::<Vec<_>>();
            assert_eq!(parts(600 * mb), [("Streamed".into(), 300), ("Other".into(), 197), ("Textures".into(), 103)]);
            // DXGI can lag the live accounts.
            assert_eq!(parts(0), [("Streamed".into(), 300), ("Other".into(), 152), ("Textures".into(), 103)]);
        }

        #[test]
        fn overflow_goes_to_other_and_the_combined_share_is_sorted() {
            let mut account = Account { pools: [[0; 2]; POOLS.len()], free: [0; 2], streamed_free: 0 };
            for pool in [Pool::Streamed, Pool::Textures, Pool::Geometry, Pool::RayTracing, Pool::Copies, Pool::Bind] {
                account.pools[pool as usize][0] = 1 << 30;
            }
            let six = super::super::pools(&account, 6 << 30);
            assert_eq!(six.len(), 6);
            assert!(six.iter().any(|p| p.name == "Bindings"));
            account.pools[Pool::FedHeap as usize][0] = 1 << 30;
            let grouped = super::super::pools(&account, 8 << 30);
            assert_eq!(grouped.len(), 6);
            assert_eq!(grouped[0], larp_overlay::Pool { name: "Other".into(), bytes: 3 << 30 });
            assert_eq!(grouped.iter().map(|p| p.bytes).sum::<u64>(), 8 << 30);
        }

        #[test]
        fn pipeline_queue_excludes_work_already_in_progress() {
            assert_eq!(pipelines([4, 10, 2, 42]), Pipelines { ready: 14, making: 2, queued: 40 });
            assert_eq!(pipelines([0, 0, 2, 1]).queued, 0);
        }

        #[test]
        fn only_active_warp_has_metrics_and_only_an_uncalibrated_mouse_is_learning() {
            let stats = OverlayStats {
                state: WarpState::Active, with_fg: true, gpu_us: 120, age_ms: 21.6, warp_deg: 1.4,
            };
            assert_eq!(frame_warp(stats), FrameWarp::Active { input_age_ms: 21.6, gpu_ms: 0.12, degrees: 1.4 });
            for (state, problem) in [
                (WarpState::Ready, false),
                (WarpState::MissingDll, true),
                (WarpState::NgxFailed, true),
                (WarpState::BlockedByFg, true),
                (WarpState::FieldRefused, true),
                (WarpState::Stretched, false),
                (WarpState::CalibratingMouse, false),
            ] {
                let FrameWarp::Note { text, problem: flagged } = frame_warp(OverlayStats { state, ..stats }) else {
                    panic!("unexpected metrics for {state:?}");
                };
                assert_eq!(flagged, problem);
                assert_eq!(text.contains("Calibrating"), state == WarpState::CalibratingMouse);
                assert_eq!(text == "Ready", state == WarpState::Ready);
            }
            let disabled = OverlayStats { state: WarpState::BlockedByFg, with_fg: false, ..stats };
            assert!(matches!(frame_warp(disabled), FrameWarp::Note { problem: false, .. }));
        }
    }
}
