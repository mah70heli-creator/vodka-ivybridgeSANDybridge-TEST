//! Frame pacing: the title sets a frame interval and waits for each frame
//! to begin. Event clocks start together and share an interval, but a missed
//! blocking wait can shift one clock. The token is the frame number. Each kind
//! (origin, vblank, flip) happens once per tick, so two waits for the same
//! kind never end on the same tick: the title polls the origin
//! with "token on time-out" (starting its next frame at once) and is paced
//! by a blocking wait for the flip before each present.
//!
//! shortcut: event offsets are ignored (every event is at the tick); tie
//! the clock to presentation if a title paces by them.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::sync::{Mutex, OnceLock};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::object::{HRESULT, S_FALSE, S_OK, This};

pub mod mip_limits;

/// What a wait returns when its time is up first.
const TIMEOUT: HRESULT = S_FALSE;
/// The frame-origin event: the one that starts frames and makes tokens.
const ORIGIN: u32 = 0;
/// Make the frame's token even if the wait times out (the title starts the
/// frame early).
const TOKEN_ON_TIMEOUT: u32 = 2;
const SIXTIETH: Duration = Duration::from_micros(16_667);
/// Final spin-wait margin before a frame-wait deadline (`1.5 ms`), absorbing
/// Windows `sleep()` timer overshoot (~0.5-1.5 ms) for smooth 30/40/60/120 FPS
/// cap frame pacing.
const SPIN_MARGIN: Duration = Duration::from_micros(1500);

/// Splits a wait duration into `(coarse_sleep, spin_tail)`: sleeps up to
/// [`SPIN_MARGIN`] before the deadline and spins the remaining tail.
fn sleep_spin_split(wait: Duration) -> (Duration, Duration) {
    if wait.is_zero() {
        return (Duration::ZERO, Duration::ZERO);
    }
    if wait > SPIN_MARGIN {
        (wait - SPIN_MARGIN, SPIN_MARGIN)
    } else {
        (Duration::ZERO, wait)
    }
}

/// Measure actual blocking against the original target, including coarse overshoot.
fn wait_until(deadline: Instant, mut now: impl FnMut() -> Instant, sleep: impl FnOnce(Duration)) -> (Duration, Duration) {
    let began = now();
    let (coarse, _) = sleep_spin_split(deadline.saturating_duration_since(began));
    if !coarse.is_zero() {
        sleep(coarse);
    }
    let mut end = began;
    if end < deadline {
        end = now();
        while end < deadline {
            std::hint::spin_loop();
            end = now();
        }
    }
    (end.saturating_duration_since(began), end.saturating_duration_since(deadline))
}

#[derive(Clone, Copy)]
struct Clock {
    start: Instant,
    /// The tick number at `start` (ticks go on across interval changes).
    first: u64,
}

/// Mip streaming samples the shared cap. Each event tracks its own phase.
struct Timer {
    interval: Duration,
    clocks: [Clock; LAST.len()],
}

impl Timer {
    fn new(start: Instant, interval: Duration, first: u64) -> Self {
        Self { interval, clocks: [Clock { start, first }; LAST.len()] }
    }
}

/// A live F10 cap and the commit window that protects it.
#[derive(Clone, Copy)]
struct Live {
    interval: Duration,
    /// The last frame of the window.
    until: u64,
    /// The interval before the change: the stale value the title may still
    /// ask for in the window. `None` when no clock ran yet.
    stale: Option<Duration>,
}

// Change the cap and restart the clock under the same lock. A concurrent
// SetFrameIntervalX must not restore an interval chosen before an F10 edit.
#[derive(Default)]
struct FrameClock {
    timer: Option<Timer>,
    configured_fps: Option<u32>,
    live: Option<Live>,
    mip_sample: Option<mip_limits::Sample>,
}

static CLOCK: Mutex<FrameClock> = Mutex::new(FrameClock {
    timer: None,
    configured_fps: None,
    live: None,
    mip_sample: None,
});
static FRAME: AtomicU64 = AtomicU64::new(0);
static INTERVAL_US: AtomicU32 = AtomicU32::new(0);

/// Effective base interval at the last wait, or zero before the first wait.
pub(crate) fn interval_us() -> u32 {
    INTERVAL_US.load(Ordering::Relaxed)
}

/// Remember the effective setting at boot without starting the title's clock.
pub fn configure_fps(fps: Option<u32>) {
    clock().configured_fps = fps;
}

/// Apply a live F10 cap immediately, including the title's commit window.
pub fn apply_live_fps(fps: Option<u32>) {
    clock().apply(fps, None, current());
}

/// Returning to the title's own value still needs the brief commit
/// protection, but must not leave a configured cap behind.
pub fn restore_title_fps(fps: Option<u32>) {
    clock().apply(None, fps, current());
}

impl FrameClock {
    fn timer_at(&mut self, now: Instant) -> &mut Timer {
        self.timer.get_or_insert_with(|| Timer::new(now, SIXTIETH, 0))
    }

    fn apply(&mut self, configured: Option<u32>, title: Option<u32>, frame: u64) {
        self.configured_fps = configured;
        let Some(fps) = configured.or(title).filter(|&f| f > 0) else {
            self.live = None;
            return;
        };
        let interval = interval_of(fps);
        // The title reads the previous value just before committing the
        // changed settings block. Absorb stale requests for four frames (#219).
        let stale = self.timer.as_ref().map(|clock| clock.interval);
        self.live = Some(Live { interval, until: frame.saturating_add(4), stale });
        self.restart(interval);
        tracing::info!(fps, ?interval, "frame interval: applied live frame_rate setting");
    }

    fn restart(&mut self, interval: Duration) {
        // A new interval starts from now, after the last tick handed out.
        let first = LAST.iter().map(|t| t.load(Ordering::Relaxed)).max().unwrap_or(0);
        self.timer = Some(Timer::new(Instant::now(), interval, first));
    }

    fn apply_title_interval(&mut self, asked_us: u32, frame: u64) -> Duration {
        let interval = self.effective_interval_us(asked_us, frame);
        if self.timer.as_ref().is_none_or(|clock| clock.interval != interval) {
            self.restart(interval);
        }
        interval
    }

    fn effective_interval_us(&self, asked_us: u32, frame: u64) -> Duration {
        if let Some(live) = self.live && frame <= live.until {
            // Absorb every request in the window (#219). Under a cap above 60
            // (120) alone, a slower request that is neither the previous value
            // nor the title's 60 Hz commit (a 30 FPS cutscene right after
            // choosing 120) is the title's own; caps up to 60 keep the rule.
            let asked = Duration::from_micros(u64::from(asked_us));
            let own = live.interval < SIXTIETH
                && asked > live.interval
                && asked_us != 16_667
                && live.stale.is_some_and(|old| old != asked);
            if !own {
                return live.interval;
            }
        }
        // Adapted from @Anon0ne's #1073. Series S can request 60 Hz for a
        // configured 40 FPS at boot and on later display commits (#1023).
        // The same 60 Hz requests can arrive under a configured cap above 60
        // (120). Keep that cap instead of falling back to 60 after a commit.
        match (asked_us, self.configured_fps) {
            (16_667, Some(40)) => Duration::from_micros(25_000),
            (16_667, Some(fps)) if fps > 60 => interval_of(fps),
            (0, _) => SIXTIETH,
            (us, _) => Duration::from_micros(u64::from(us)),
        }
    }
}

/// The interval of a cap of `fps` frames a second (> 0), rounded to the
/// nearest microsecond: 8_333 at 120.
fn interval_of(fps: u32) -> Duration {
    Duration::from_micros((1_000_000u64 + u64::from(fps) / 2) / u64::from(fps))
}

fn clock() -> std::sync::MutexGuard<'static, FrameClock> {
    CLOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// Device method: a frame every `length` microseconds. The period is how
/// many intervals a frame may take to reach the display (pipeline depth),
/// not part of the rate.
pub(crate) extern "system" fn set_interval(
    _: This,
    _output: This,
    length: u32,
    _period: u32,
    _flags: u32,
) -> HRESULT {
    let interval = clock().apply_title_interval(length, current());
    tracing::info!(?interval, asked_us = length, "frame interval: asked by the title");
    S_OK
}

#[cfg(feature = "replay")]
fn unpaced() -> bool {
    static ACTIVE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ACTIVE.get_or_init(|| {
        let active = std::env::var("LARP_REPLAY_UNPACED").as_deref() == Ok("1");
        if active {
            tracing::warn!("CPU diagnostic: bypassing blocking frame-event waits, title simulation unchanged");
        }
        active
    })
}

/// Device method: events are scheduled at every tick.
pub(crate) extern "system" fn schedule(
    _: This,
    _kind: u32,
    _offset: u32,
    _list: *const u8,
    _flags: u32,
) -> HRESULT {
    S_OK
}

/// Frames begun so far (frame waits that ended).
pub fn current() -> u64 {
    FRAME.load(Ordering::Relaxed)
}

/// Per event kind (origin, vblank, flip and later kinds): the last tick a
/// wait for it ended on.
static LAST: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

fn parse_flip_rebase(value: Option<&str>) -> bool {
    !value.is_some_and(|v| {
        let v = v.trim();
        v == "0" || v.eq_ignore_ascii_case("off") || v.eq_ignore_ascii_case("false") || v.eq_ignore_ascii_case("no")
    })
}

fn flip_rebase() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| parse_flip_rebase(std::env::var("LARP_FLIP_REBASE").ok().as_deref()))
}

fn parse_catch_up(value: Option<&str>) -> bool {
    value.is_some_and(|v| v.trim() == "1")
}

fn catch_up() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        let enabled = parse_catch_up(std::env::var("LARP_FRAME_CATCH_UP").ok().as_deref());
        if enabled {
            tracing::info!("frame pacing: LARP_FRAME_CATCH_UP=1, short waits can take the latest missed tick");
        }
        enabled
    })
}

#[derive(Clone, Copy)]
struct Pacing {
    replay: bool,
    rebase: bool,
    catch_up: bool,
}

#[derive(Debug)]
struct Plan {
    tick: u64,
    poll: bool,
    hr: HRESULT,
    target: Duration,
    planned: Duration,
}

fn plan(elapsed: Duration, interval: Duration, first: u64, last: u64, limit: Duration, pacing: Pacing) -> Option<Plan> {
    let period = interval.as_nanos().max(1);
    let poll = limit < interval;
    let after = last.checked_add(1)?;
    let next = first.checked_add(u64::try_from(elapsed.as_nanos() / period).ok()?)?.checked_add(1)?.max(after);
    let at = u128::from(next - first).checked_mul(period)?;
    let remaining = at.saturating_sub(elapsed.as_nanos());
    // By default even a missed tick requires enough time to reach the next one.
    // Opted-in polls can take the latest passed tick once, skipping any backlog.
    let (tick, hr, planned) = if next > after && (pacing.catch_up || limit.as_nanos() >= remaining) {
        (next - 1, S_OK, Duration::ZERO)
    } else if pacing.replay && !poll {
        (next, S_OK, Duration::ZERO)
    } else if remaining > limit.as_nanos() {
        (next, TIMEOUT, limit)
    } else {
        (next, S_OK, Duration::from_nanos(u64::try_from(remaining).ok()?))
    };
    Some(Plan { tick, poll, hr, target: elapsed.checked_add(planned)?, planned })
}

impl Clock {
    /// Adapted from `recompdev/tequila` cbae3eddce (GPL-3.0). A late frame
    /// returns immediately, then the next tick is a full interval away.
    fn plan_with_rebase(
        &mut self, now: Instant, interval: Duration, last: u64, limit: Duration, pacing: Pacing,
    ) -> Plan {
        let elapsed = now.saturating_duration_since(self.start);
        let Some(p) = plan(elapsed, interval, self.first, last, limit, pacing) else {
            return Plan { tick: last, poll: limit < interval, hr: TIMEOUT, target: elapsed, planned: Duration::ZERO };
        };
        // Outside unpaced replay, only the missed-tick branch succeeds with zero wait.
        if pacing.rebase && !pacing.replay && !p.poll && p.hr == S_OK && p.planned.is_zero() {
            self.start = now;
            self.first = p.tick;
        }
        p
    }
}

fn issues_token(kind: u32, hr: HRESULT, flags: u32) -> bool {
    kind == ORIGIN && (hr == S_OK || flags & TOKEN_ON_TIMEOUT != 0)
}

/// Device method: blocks until the next tick (or the time-out); an origin
/// wait then hands out the new frame's token. Other events keep the token
/// the title passes. Each kind keeps its phase between missed blocking waits.
pub(crate) extern "system" fn wait(
    _: This,
    kind: u32,
    timeout_ms: u32,
    _list: *const u8,
    flags: u32,
    token: *mut u64,
) -> HRESULT {
    larp_tracy::title_thread_name("title: waits for frame events");
    let _zones = crate::submitzones::enter(crate::submitzones::Place::FrameWait);
    let limit = Duration::from_millis(u64::from(timeout_ms));
    #[cfg(feature = "replay")]
    let replay = unpaced();
    #[cfg(not(feature = "replay"))]
    let replay = false;
    let pacing = Pacing { replay, rebase: flip_rebase(), catch_up: catch_up() };
    let index = (kind as usize).min(LAST.len() - 1);
    let (start, interval, plan) = {
        let mut clock = clock();
        let now = Instant::now();
        let timer = clock.timer_at(now);
        let interval = timer.interval;
        let c = &mut timer.clocks[index];
        let previous = LAST[index].load(Ordering::Relaxed);
        (c.start, interval, c.plan_with_rebase(now, interval, previous, limit, pacing))
    };
    INTERVAL_US.store(interval.as_micros().min(u128::from(u32::MAX)) as u32, Ordering::Relaxed);
    let Plan { tick, poll, mut hr, target, planned } = plan;
    let _timed = crate::framewaits::call(if poll {
        crate::framewaits::Call::EventPoll
    } else {
        crate::framewaits::Call::EventWait
    });
    let (blocked, _late) = if planned.is_zero() {
        (Duration::ZERO, Duration::ZERO)
    } else if let Some(deadline) = start.checked_add(target) {
        if kind != ORIGIN && !poll {
            crate::reflex::submit_end_before_pace();
        }
        wait_until(deadline, Instant::now, std::thread::sleep)
    } else {
        hr = TIMEOUT;
        (Duration::ZERO, Duration::ZERO)
    };
    if hr == S_OK {
        LAST[index].fetch_max(tick, Ordering::Relaxed);
    }
    let wait_us = blocked.as_micros() as u64;
    crate::framewaits::slept(wait_us);
    crate::host::note_hitch_us(crate::host::HITCH_FRAME_WAIT, wait_us);
    #[cfg(feature = "diagnostics")]
    {
        use crate::copystat::{C, add};
        add(C::PaceWaits, 1);
        add(C::PaceUs, wait_us);
    }
    // A frame begun on a time-out takes no tick: its flip still does.
    if issues_token(kind, hr, flags) {
        // Tokens count frames (consecutive), not ticks.
        let frame = FRAME.fetch_add(1, Ordering::Relaxed) + 1;
        // The title's frame as it begins one: the origin event's new token.
        larp_tracy::frame_mark_named!("title frame (origin event)");
        crate::host::tick();
        crate::cardmem::pressure_tick(frame);
        mip_limits::frame();
        crate::stall::start();
        crate::reflex::submit_begin();
        if !token.is_null() {
            // SAFETY: checked non-null; the title passes its token.
            unsafe { token.write(frame) };
        }
    }
    #[cfg(feature = "diagnostics")]
    tracing::trace!(
        kind,
        timeout_ms,
        flags,
        hr,
        tick,
        planned_us = planned.as_micros() as u64,
        blocked_us = wait_us,
        late_us = _late.as_micros() as u64,
        frame = current(),
        "frame wait: returned"
    );
    hr
}

/// Device method: no statistics are kept, so none are returned.
pub(crate) extern "system" fn statistics(
    _: This,
    _token: u64,
    _kinds: u32,
    count: *mut u32,
    _out: *mut u8,
) -> HRESULT {
    if !count.is_null() {
        // SAFETY: checked non-null.
        unsafe { count.write(0) };
    }
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    const PACED: Pacing = Pacing { replay: false, rebase: true, catch_up: false };

    #[test]
    fn deadlines_survive_preemption_and_coarse_overshoot() {
        let epoch = Instant::now();
        let us = Duration::from_micros;
        for (limit, delay, blocked, hr) in [
            (16000, 0, 8000, S_OK), (16000, 2000, 6000, S_OK), (16000, 6900, 1100, S_OK),
            (16000, 10000, 0, S_OK), (3000, 1000, 2000, TIMEOUT), (3000, 9000, 0, TIMEOUT),
            (8000, 0, 8000, S_OK),
        ] {
            let p = plan(us(8000), us(16000), 0, 0, us(limit), PACED).unwrap();
            assert_eq!(p.hr, hr);
            let now = std::cell::Cell::new(epoch + us(8000 + delay));
            let (actual, late) = wait_until(epoch + p.target, || {
                let t = now.get();
                now.set(t + us(1));
                t
            }, |d| now.set(now.get() + d));
            assert_eq!(actual, us(blocked));
            assert_eq!(late, us(delay).saturating_sub(p.planned));
        }
        let time = std::cell::Cell::new(epoch);
        assert_eq!(wait_until(epoch + us(8000), || time.get(), |d| time.set(epoch + d + us(2000))),
            (us(8500), us(500)));
    }

    #[test]
    fn polls_catch_up_replay_and_tokens() {
        let ms = Duration::from_millis;
        let check = |t, last, limit, replay| {
            let p = plan(ms(t), ms(10), 0, last, ms(limit), Pacing { replay, ..PACED }).unwrap();
            (p.tick, p.hr, p.poll, p.planned)
        };
        assert_eq!(check(19, 0, 0, true), (2, TIMEOUT, true, ms(0)));
        assert_eq!(check(19, 0, 1, false), (1, S_OK, true, ms(0)));
        assert_eq!(check(97, 0, 10, true), (9, S_OK, false, ms(0)));
        assert_eq!(check(1, 2, 10, false), (3, TIMEOUT, false, ms(10)));
        assert_eq!(check(1, 2, 10, true), (3, S_OK, false, ms(0)));
        assert_eq!(check(1, 2, 29, false), (3, S_OK, false, ms(29)));
        assert!(issues_token(ORIGIN, S_OK, 0));
        assert!(!issues_token(ORIGIN, TIMEOUT, 0));
        assert!(issues_token(ORIGIN, TIMEOUT, TOKEN_ON_TIMEOUT));
        assert!(!issues_token(1, S_OK, TOKEN_ON_TIMEOUT));
        assert!(plan(ms(1), ms(1), u64::MAX, 0, ms(1), PACED).is_none());
        assert!(plan(ms(1), ms(1), 0, u64::MAX, ms(1), PACED).is_none());
    }

    #[test]
    fn missed_ticks_with_short_timeouts_require_explicit_opt_in() {
        let ms = Duration::from_millis;
        for (value, enabled) in [
            (None, false), (Some("0"), false), (Some("true"), false), (Some(""), false),
            (Some("1"), true), (Some(" 1 "), true),
        ] {
            let pacing = Pacing { catch_up: parse_catch_up(value), ..PACED };
            for (t, limit, replay) in [(19, 0, false), (19, 0, true), (12, 5, false)] {
                let p = plan(ms(t), ms(10), 0, 0, ms(limit), Pacing { replay, ..pacing }).unwrap();
                assert!(p.poll);
                if enabled {
                    assert_eq!((p.tick, p.hr, p.planned, p.target), (1, S_OK, ms(0), ms(t)));
                } else {
                    assert_eq!((p.tick, p.hr, p.planned, p.target), (2, TIMEOUT, ms(limit), ms(t + limit)));
                }
            }
        }
    }

    #[test]
    fn catch_up_skips_backlog_once_and_keeps_flip_rebase_independent() {
        let ms = Duration::from_millis;
        let start = Instant::now();
        let late = start + ms(97);
        let pacing = Pacing { catch_up: true, ..PACED };
        let mut timer = Timer::new(start, ms(10), 12);
        let origin = &mut timer.clocks[ORIGIN as usize];
        let p = origin.plan_with_rebase(late, ms(10), 15, ms(0), pacing);
        assert_eq!((p.tick, p.hr, p.planned), (21, S_OK, ms(0)));
        assert_eq!((origin.start, origin.first), (start, 12));
        let poll = origin.plan_with_rebase(late, ms(10), p.tick, ms(0), pacing);
        assert_eq!(poll.hr, TIMEOUT);
        let next = origin.plan_with_rebase(late, ms(10), p.tick, ms(10), pacing);
        assert_eq!((next.tick, next.hr, next.planned), (22, S_OK, ms(3)));

        let flip = &mut timer.clocks[2];
        let p = flip.plan_with_rebase(late, ms(10), 15, ms(10), pacing);
        assert_eq!((p.tick, p.hr, p.planned), (21, S_OK, ms(0)));
        assert_eq!((flip.start, flip.first), (late, 21));
        let next = flip.plan_with_rebase(late, ms(10), p.tick, ms(10), pacing);
        assert_eq!((next.tick, next.hr, next.planned), (22, S_OK, ms(10)));
    }

    #[test]
    fn parse_flip_rebase_defaults_on_except_explicit_opt_out() {
        assert!(parse_flip_rebase(None));
        for value in ["1", "on", "true", "", "unknown"] {
            assert!(parse_flip_rebase(Some(value)), "{value:?}");
        }
        for value in ["0", "off", "OFF", "false", "FALSE", " off "] {
            assert!(!parse_flip_rebase(Some(value)), "{value:?}");
        }
    }

    #[test]
    fn missed_blocking_wait_rebases_clock_without_short_catchup_frame() {
        let start = Instant::now();
        let interval = interval_of(30);
        let mut c = Clock { start, first: 0 };
        let late = start + Duration::from_millis(77);
        let p = c.plan_with_rebase(late, interval, 0, interval, PACED);
        assert_eq!((p.tick, p.hr, p.planned), (2, S_OK, Duration::ZERO));
        assert_eq!((c.start, c.first), (late, 2));
        let p = c.plan_with_rebase(late + Duration::from_millis(10), interval, p.tick, interval, PACED);
        assert_eq!((p.tick, p.hr, p.planned), (3, S_OK, Duration::from_micros(23_333)));
        assert_eq!(c.start + p.target, late + interval);
    }

    #[test]
    fn below_cap_every_late_frame_still_returns_immediately() {
        let start = Instant::now();
        let interval = interval_of(30);
        let mut c = Clock { start, first: 0 };
        for tick in 1..=100 {
            let now = start + Duration::from_millis(40 * tick);
            let p = c.plan_with_rebase(now, interval, tick - 1, interval, PACED);
            assert_eq!((p.tick, p.hr, p.planned), (tick, S_OK, Duration::ZERO));
            assert_eq!((c.start, c.first), (now, tick));
        }
    }

    #[test]
    fn poll_and_timeout_never_rebase_clock() {
        let start = Instant::now();
        let ms = Duration::from_millis;
        let mut c = Clock { start, first: 5 };
        for (elapsed, last, limit, replay, expected) in [
            (19, 5, 1, false, (6, S_OK, true, ms(0))),
            (19, 5, 0, false, (7, TIMEOUT, true, ms(0))),
            (1, 7, 10, false, (8, TIMEOUT, false, ms(10))),
            // Unpaced replay can take either the catch-up or bypass branch.
            (19, 5, 10, true, (6, S_OK, false, ms(0))),
            (1, 7, 10, true, (8, S_OK, false, ms(0))),
        ] {
            let p = c.plan_with_rebase(start + ms(elapsed), ms(10), last, ms(limit), Pacing { replay, ..PACED });
            assert_eq!((p.tick, p.hr, p.poll, p.planned), expected);
            assert_eq!((c.start, c.first), (start, 5));
        }
    }

    #[test]
    fn rebase_disabled_preserves_fixed_grid_catchup() {
        let start = Instant::now();
        let interval = interval_of(30);
        let mut c = Clock { start, first: 0 };
        let pacing = Pacing { rebase: false, ..PACED };
        let p = c.plan_with_rebase(start + Duration::from_millis(77), interval, 0, interval, pacing);
        assert_eq!((p.tick, p.hr, p.planned), (2, S_OK, Duration::ZERO));
        let p = c.plan_with_rebase(start + Duration::from_millis(87), interval, p.tick, interval, pacing);
        assert_eq!((p.tick, p.hr, p.planned), (3, S_OK, Duration::from_micros(12_999)));
        assert_eq!(p.target, interval * 3);
        assert_eq!((c.start, c.first), (start, 0));
    }

    #[test]
    fn rebasing_flip_does_not_shift_origin_clock() {
        let mut clock = FrameClock::default();
        let start = Instant::now();
        let late = start + Duration::from_millis(20);
        let flip = &mut clock.timer_at(start).clocks[2];
        let p = flip.plan_with_rebase(late, SIXTIETH, 0, SIXTIETH, PACED);
        assert_eq!((p.tick, flip.start, flip.first), (1, late, 1));
        assert_eq!(clock.apply_title_interval(16_667, 1), SIXTIETH);
        for kind in [ORIGIN as usize, 1] {
            let other = &mut clock.timer_at(late).clocks[kind];
            assert_eq!((other.start, other.first), (start, 0));
            let p = other.plan_with_rebase(late, SIXTIETH, 1, SIXTIETH, PACED);
            assert_eq!(other.start + p.target, start + SIXTIETH * 2);
        }
        assert_eq!(clock.timer_at(late).clocks[2].start, late);
    }

    #[test]
    fn caps_stay_on_the_original_phase() {
        for hz in [30, 40, 60, 120, 240] {
            let interval = Duration::from_micros((1_000_000 + hz / 2) / hz);
            for i in 0..500 {
                let p = plan(interval * i + Duration::from_micros(300), interval, 12, 12 + u64::from(i), interval, PACED).unwrap();
                assert_eq!((p.hr, p.target, p.tick), (S_OK, interval * (i + 1), 13 + u64::from(i)));
            }
        }
    }

    #[test]
    fn sleep_spin_split_keeps_zero_overhead_and_caps_spin_tail_at_1500us() {
        assert_eq!(sleep_spin_split(Duration::ZERO), (Duration::ZERO, Duration::ZERO));
        assert_eq!(
            sleep_spin_split(Duration::from_micros(500)),
            (Duration::ZERO, Duration::from_micros(500))
        );
        assert_eq!(
            sleep_spin_split(Duration::from_micros(1500)),
            (Duration::ZERO, Duration::from_micros(1500))
        );
        assert_eq!(
            sleep_spin_split(Duration::from_micros(1501)),
            (Duration::from_micros(1), Duration::from_micros(1500))
        );
        assert_eq!(
            sleep_spin_split(SIXTIETH),
            (Duration::from_micros(16_667 - 1500), Duration::from_micros(1500))
        );

    }

    #[test]
    fn repeated_title_requests_keep_the_effective_interval_anchored() {
        let start = Instant::now() - Duration::from_secs(1);
        let mut clock = FrameClock {
            configured_fps: Some(40),
            timer: Some(Timer::new(start, Duration::from_millis(25), 12)),
            ..Default::default()
        };
        for asked in [16_667, 25_000] {
            assert_eq!(clock.apply_title_interval(asked, 20), Duration::from_millis(25));
            for event in clock.timer.as_ref().unwrap().clocks {
                assert_eq!((event.start, event.first), (start, 12));
            }
        }
        assert_eq!(clock.apply_title_interval(33_333, 21), Duration::from_micros(33_333));
        let timer = clock.timer.as_ref().unwrap();
        assert_eq!(timer.interval, Duration::from_micros(33_333));
        let origin = timer.clocks[ORIGIN as usize];
        assert!(origin.start > start);
        for event in timer.clocks {
            assert_eq!((event.start, event.first), (origin.start, origin.first));
        }
    }

    #[test]
    fn live_fps_override_absorbs_stale_title_set_interval_during_commit() {
        let mut clock = FrameClock::default();
        clock.apply(Some(60), None, 100);
        let stale = Instant::now() - Duration::from_secs(1);
        clock.timer.as_mut().unwrap().clocks[0].start = stale;
        assert_eq!(clock.apply_title_interval(33_333, 100), SIXTIETH);
        assert_eq!(clock.timer.as_ref().unwrap().clocks[0].start, stale);
        clock.apply(Some(30), None, 100);
        let start = clock.timer.as_ref().unwrap().clocks[0].start;
        assert!(start > stale);
        assert_eq!(clock.apply_title_interval(16_667, 104), Duration::from_micros(33_333));
        assert_eq!(clock.timer.as_ref().unwrap().clocks[0].start, start);
        assert_eq!(clock.apply_title_interval(25_000, 105), Duration::from_millis(25));
    }

    #[test]
    fn configured_40_corrects_only_the_reported_interval_at_boot_and_later() {
        let clock = FrameClock { configured_fps: Some(40), ..Default::default() };
        assert!(clock.timer.is_none());
        assert_eq!(clock.effective_interval_us(16_667, 0), Duration::from_millis(25));
        assert_eq!(clock.effective_interval_us(0, 1), SIXTIETH);
        for us in [8_333, 16_666, 20_000, 25_000, 33_333, 50_000] {
            assert_eq!(clock.effective_interval_us(us, 100), Duration::from_micros(u64::from(us)));
        }
        assert_eq!(clock.effective_interval_us(16_667, 200), Duration::from_millis(25));
        for configured_fps in [None, Some(0), Some(20), Some(30), Some(45), Some(60)] {
            let clock = FrameClock { configured_fps, ..Default::default() };
            assert_eq!(clock.effective_interval_us(16_667, 0), SIXTIETH);
        }
    }

    #[test]
    fn configured_120_keeps_its_interval_over_the_titles_60_hz_requests() {
        let tick = Duration::from_micros(8_333);
        assert_eq!(interval_of(120), tick);
        assert_eq!(interval_of(60), SIXTIETH);
        let clock = FrameClock { configured_fps: Some(120), ..Default::default() };
        assert_eq!(clock.effective_interval_us(16_667, 0), tick);
        assert_eq!(clock.effective_interval_us(8_333, 0), tick);
        // Other title requests (a 30 FPS cutscene, no interval) stay as asked.
        assert_eq!(clock.effective_interval_us(33_333, 0), Duration::from_micros(33_333));
        assert_eq!(clock.effective_interval_us(0, 0), SIXTIETH);

        let mut clock = FrameClock::default();
        clock.apply(Some(120), None, 100);
        assert_eq!(clock.timer.as_ref().unwrap().interval, tick);
        let start = clock.timer.as_ref().unwrap().clocks[0].start;
        // Within and after the commit window a 60 Hz request keeps 120.
        assert_eq!(clock.apply_title_interval(16_667, 104), tick);
        assert_eq!(clock.apply_title_interval(16_667, 200), tick);
        assert_eq!(clock.timer.as_ref().unwrap().clocks[0].start, start);
        // Returning to 60 or to the title's own value stops the override.
        clock.apply(Some(60), None, 201);
        assert_eq!(clock.effective_interval_us(16_667, 300), SIXTIETH);
        clock.apply(None, Some(60), 301);
        assert_eq!(clock.effective_interval_us(16_667, 400), SIXTIETH);
    }

    #[test]
    fn a_cutscene_request_inside_the_commit_window_still_takes_effect() {
        let tick = Duration::from_micros(8_333);
        let cutscene = Duration::from_micros(33_333);
        let mut clock = FrameClock::default();
        clock.apply_title_interval(16_667, 90);
        clock.apply(Some(120), None, 100);
        // The stale 60 Hz value and faster requests are absorbed.
        assert_eq!(clock.apply_title_interval(16_667, 101), tick);
        assert_eq!(clock.apply_title_interval(4_167, 101), tick);
        // A one-shot 30 FPS cutscene inside N+4 is the title's own.
        assert_eq!(clock.apply_title_interval(33_333, 102), cutscene);
        assert_eq!(clock.timer.as_ref().unwrap().interval, cutscene);
        assert_eq!(clock.apply_title_interval(33_333, 110), cutscene);
        // Its end returns to the configured 120.
        assert_eq!(clock.apply_title_interval(16_667, 120), tick);

        // Caps up to 60 keep the prior window: 60 -> 40 absorbs the request.
        let mut clock = FrameClock::default();
        clock.apply_title_interval(16_667, 90);
        clock.apply(Some(40), None, 100);
        assert_eq!(clock.apply_title_interval(33_333, 102), Duration::from_millis(25));
        assert_eq!(clock.apply_title_interval(50_000, 103), Duration::from_millis(25));
        assert_eq!(clock.apply_title_interval(33_333, 105), cutscene);

        // From 30, a 30 FPS request in the window is the stale value.
        let mut clock = FrameClock::default();
        clock.apply_title_interval(33_333, 90);
        clock.apply(Some(120), None, 100);
        assert_eq!(clock.apply_title_interval(33_333, 102), tick);
        assert_eq!(clock.apply_title_interval(33_333, 105), cutscene);
    }

    #[test]
    fn live_40_survives_display_commits_until_changed_or_cleared() {
        let mut clock = FrameClock::default();
        clock.apply(Some(40), None, 100);
        assert_eq!(clock.timer.as_ref().unwrap().interval, Duration::from_millis(25));
        assert_eq!(clock.effective_interval_us(33_333, 104), Duration::from_millis(25));
        assert_eq!(clock.effective_interval_us(33_333, 105), Duration::from_micros(33_333));
        assert_eq!(clock.effective_interval_us(16_667, 200), Duration::from_millis(25));
        clock.apply(Some(60), None, 201);
        assert_eq!(clock.effective_interval_us(25_000, 201), SIXTIETH);
        assert_eq!(clock.effective_interval_us(16_667, 300), SIXTIETH);
        clock.apply(Some(40), None, 301);
        clock.apply(None, None, 302);
        assert_eq!(clock.effective_interval_us(16_667, 302), SIXTIETH);
        clock.apply(Some(40), None, 303);
        clock.apply(None, Some(40), 304);
        assert_eq!(clock.effective_interval_us(16_667, 304), Duration::from_millis(25));
        assert_eq!(clock.effective_interval_us(16_667, 309), SIXTIETH);
    }
}
