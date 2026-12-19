//! Adapted from @marquezinii's #1296. Publish only a multiplier, in quarters
//! of the title's per-frame allowance. The streaming thread applies it to
//! the eligibility check. Neither thread needs an address in the image.

use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::time::{Duration, Instant};

const NATIVE: u32 = 4;
// Zero until the opt-in eligibility detour has actually been placed.
// This one number is the entire message. It publishes no other memory.
static QUARTERS: AtomicU32 = AtomicU32::new(0);

/// Called once, before the title starts.
pub fn enable() {
    QUARTERS.store(NATIVE, Relaxed);
}

pub(super) struct Sample {
    at: Instant,
    target: Duration,
    slow: bool,
}

fn under_pressure() -> bool {
    pressure(crate::cardmem::pressure_level(), crate::heaps::low_ram())
}

fn pressure(vram_level: u32, low_ram: bool) -> bool {
    vram_level > 0 || low_ram
}

pub(super) fn frame() {
    if QUARTERS.load(Relaxed) == 0 {
        return;
    }
    // Serialize origin samples and live cap changes with the pacing clock.
    let mut clock = super::clock();
    let target = clock.timer.as_ref().map_or(Duration::ZERO, |c| c.interval);
    let quarters = sample(
        &mut clock.mip_sample,
        Instant::now(),
        target,
        under_pressure(),
    );
    QUARTERS.store(quarters, Relaxed);
}

fn sample(previous: &mut Option<Sample>, at: Instant, target: Duration, pressure: bool) -> u32 {
    let old = previous.take();
    let current = previous.insert(Sample {
        at,
        target,
        slow: false,
    });
    let Some(old) = old else { return NATIVE };
    let elapsed = at.saturating_duration_since(old.at);
    if pressure || target.is_zero() || target != old.target || elapsed >= Duration::from_millis(250)
    {
        return NATIVE;
    }
    // Nearest quarter absorbs pacing jitter and rounded periods (e.g.
    // 50,000 us at 16,667 us per frame is three frames).
    let period = target.as_nanos();
    let quarters = ((elapsed.as_nanos() * 4 + period / 2) / period).min(16) as u32;
    if quarters <= NATIVE {
        return NATIVE;
    }
    current.slow = true;
    if old.slow { quarters } else { NATIVE }
}

/// A single eligibility decision uses the same scale for both counts.
#[derive(Clone, Copy)]
pub struct Scale(u32);

pub fn scale() -> Option<Scale> {
    let quarters = QUARTERS.load(Relaxed);
    (quarters > NATIVE && !under_pressure()).then_some(Scale(quarters))
}

impl Scale {
    /// For the title's unsigned comparison, count >= floor(limit * q / 4)
    /// iff floor((4 * count + 3) / q) >= limit. Thus even an identical
    /// rewrite is observed by the title's own load. Keep the range starting
    /// at 2^16 native so every unbounded limit (loading uses 2^20) compares
    /// exactly as before, even at or above the sentinel.
    pub fn count(self, count: u32) -> u32 {
        if count >= 1 << 16 {
            count
        } else {
            (4 * count + 3) / self.0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn series(target_us: u64, intervals_us: &[u64]) -> Vec<u32> {
        let target = Duration::from_micros(target_us);
        let mut at = Instant::now();
        let mut previous = None;
        assert_eq!(sample(&mut previous, at, target, false), NATIVE);
        intervals_us
            .iter()
            .map(|&us| {
                at += Duration::from_micros(us);
                sample(&mut previous, at, target, false)
            })
            .collect()
    }

    #[test]
    fn steady_caps_and_small_jitter_stay_native() {
        for us in [33_333, 25_000, 16_667] {
            assert_eq!(series(us, &[us, us, us + 500, us + 500, us - 500]), [4; 5]);
        }
        assert_eq!(series(0, &[50_000; 3]), [4; 3]);
    }

    #[test]
    fn two_slow_frames_then_track_the_rate_until_recovery_or_pause() {
        assert_eq!(
            series(
                16_667,
                &[50_000, 16_667, 50_000, 50_000, 62_500, 100_000, 16_667]
            ),
            [4, 4, 4, 12, 15, 16, 4]
        );
        assert_eq!(
            series(
                16_667,
                &[249_999, 249_999, 250_000, 50_000, 500_000, 50_000, 50_000]
            ),
            [4, 16, 4, 4, 4, 4, 12]
        );
        assert_eq!(series(25_000, &[50_000; 2]), [4, 8]);
        assert_eq!(series(33_333, &[50_000; 2]), [4, 6]);
    }

    #[test]
    fn either_memory_pressure_disables_scaling() {
        assert!(!pressure(0, false));
        assert!(pressure(0, true));
        assert!(pressure(1, false));
        assert!(pressure(2, true));
    }

    #[test]
    fn title_rewrite_equal_to_the_previous_effective_limit_is_a_new_base() {
        let scale = Scale(12);
        let admitted = |count, native| scale.count(count) < native;
        assert!(!admitted(384, 128));
        assert!(admitted(384, 384));
        assert!(admitted(1151, 384));
        assert!(!admitted(1152, 384));
        assert!(!admitted(384, 128));
    }

    #[test]
    fn pressure_and_cap_changes_break_the_slow_streak() {
        let mut previous = None;
        let mut at = Instant::now();
        let mut step = |target_ms, pressure| {
            at += Duration::from_millis(50);
            sample(
                &mut previous,
                at,
                Duration::from_millis(target_ms),
                pressure,
            )
        };
        assert_eq!(step(25, false), 4);
        assert_eq!(step(25, false), 4);
        assert_eq!(step(25, false), 8);
        assert_eq!(step(25, true), 4);
        assert_eq!(step(25, false), 4);
        assert_eq!(step(25, false), 8);
        assert_eq!(step(20, false), 4);
        assert_eq!(step(20, false), 4);
        assert_eq!(step(20, false), 10);
    }

    #[test]
    fn transformed_counts_match_scaled_limits_at_each_boundary() {
        for q in 4..=16 {
            for limit in [
                0u32,
                1,
                3,
                127,
                128,
                512,
                1536,
                16383,
                1 << 16,
                1 << 20,
                u32::MAX,
            ] {
                let expected = if limit >= 1 << 16 {
                    limit
                } else {
                    limit * q / 4
                };
                for n in [
                    0,
                    expected.saturating_sub(1),
                    expected,
                    expected.saturating_add(1),
                    u32::MAX,
                ] {
                    assert_eq!(Scale(q).count(n) >= limit, n >= expected, "{q} {limit} {n}");
                }
            }
        }
    }
}
