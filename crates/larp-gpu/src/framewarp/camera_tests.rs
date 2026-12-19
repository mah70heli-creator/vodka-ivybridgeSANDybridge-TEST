use super::tests::test_view;
use super::*;

#[test]
fn warp_capture_defaults_off_and_requires_a_usable_backend() {
    assert_eq!(Mode::parse("default"), Some(Mode::Off));
    assert!(!active());
    assert!(!wants_inputs());
    assert_eq!(backend_blocker(false, false), Some(WarpState::MissingDll));
    assert_eq!(backend_blocker(true, true), Some(WarpState::NgxFailed));
    assert_eq!(backend_blocker(true, false), None, "allow the first lazy initialization");
}

#[test]
fn recorded_margin_never_initializes_main_even_when_evaluation_fails() {
    let failed = AtomicBool::new(false);
    let mut main = None;
    for result in [true, true, false] {
        assert_eq!(
            evaluate_with_fallback(
                Some(result),
                &mut main,
                &failed,
                || panic!("unnecessary main allocation"),
                |_| panic!("second evaluation on a recorded list"),
            ),
            result
        );
        assert!(main.is_none());
        assert!(!failed.load(Ordering::Relaxed));
    }

    // Margin disabled itself. The next frame takes the same path as pad=0.
    assert!(evaluate_with_fallback(None, &mut main, &failed, || Some(1), |n| *n == 1));
    assert!(evaluate_with_fallback(None, &mut main, &failed, || panic!("reinit"), |n| *n == 1));
}

#[test]
fn missing_dll_and_sticky_ngx_failures_block_both_paths() {
    let missing = AtomicBool::new(false);
    let unavailable: Option<()> = init_backend(None, &missing, |_| panic!("no DLL"));
    assert!(unavailable.is_none());
    assert!(!missing.load(Ordering::Relaxed));
    assert_eq!(backend_blocker(false, false), Some(WarpState::MissingDll));
    assert_eq!(backend_blocker(true, false), None);

    // A failed padded allocation returns no recorded pass but sets the latch.
    // On the main path, either allocation or evaluation can fail.
    let dll = Some(Path::new("nvngx_latewarp.dll"));
    for (margin_failed, allocated) in [(true, false), (false, false), (false, true)] {
        let failed = AtomicBool::new(false);
        if margin_failed {
            assert!(init_backend(dll, &failed, |_| None::<()>).is_none());
        }
        let mut main = None;
        assert!(!evaluate_with_fallback(
            None,
            &mut main,
            &failed,
            || {
                assert!(!margin_failed);
                init_backend(dll, &failed, |_| allocated.then_some(()))
            },
            |_| false,
        ));
        assert_eq!(main.is_some(), allocated);
        assert_eq!(backend_blocker(true, failed.load(Ordering::Relaxed)), Some(WarpState::NgxFailed));
        assert!(!evaluate_with_fallback(None, &mut main, &failed, || panic!("retry"), |_| panic!("retry")));
    }
}

#[test]
fn camera_controls_default_to_pure_rotation_and_reject_nonfinite_values() {
    let none = CameraTuning {
        orbit: 0.0,
        stick_pitch: 0.0,
    };
    assert_eq!(CameraTuning::parse(None, None), none);
    for invalid in ["", "bad", "NaN", "inf", "-inf", "1e999"] {
        assert_eq!(CameraTuning::parse(Some(invalid), Some(invalid)), none);
    }
    assert_eq!(
        CameraTuning::parse(Some(" -0.4 "), Some("2")),
        CameraTuning {
            orbit: 0.0,
            stick_pitch: 1.0
        }
    );
    assert_eq!(
        CameraTuning::parse(Some(" 0.25 "), Some("-1")),
        CameraTuning {
            orbit: 0.25,
            stick_pitch: 0.0
        }
    );
}

const NOW: u64 = 33_000_000;
/// The pose's frame: 10 ms to 30 ms.
const POSE_FRAME_S: f64 = 0.02;

/// The integrated stick units of holding `(rx, ry)` for `seconds`.
fn held(rx: f32, ry: f32, seconds: f64) -> [i64; 2] {
    let (sx, sy) = stick_curve(rx, ry);
    [(sx * seconds * STICK_SCALE).round() as i64, (sy * seconds * STICK_SCALE).round() as i64]
}

// Start with a level, stationary view, a calibrated mouse and a stick held at
// (0.5, 0.5) over the last frame while the title camera turned right and down.
// Both pending polls and the held stick mark the stick as driving the camera.
fn pose(orbit: Option<&str>, pitch: Option<&str>) -> (PoseTracker, View, ConsumedInput) {
    let mut tracker = PoseTracker::new(CameraTuning::parse(orbit, pitch));
    let view = test_view([5.0, 2.0, 1.0], 0.0, 0.0);
    let [stick_x, stick_y] = held(0.5, 0.5, POSE_FRAME_S);
    let c = ConsumedInput {
        frame_ns: 30_000_000,
        mouse_ts: 29_000_000,
        stick_ts: 29_000_000,
        stick_x,
        stick_y,
        ..Default::default()
    };
    let prev = ConsumedInput {
        frame_ns: 10_000_000,
        stick_ts: 9_000_000,
        stick_x: 0,
        stick_y: 0,
        ..c
    };
    tracker.predict(&view, prev, prev.frame_ns, 0, false);
    for _ in 0..24 {
        tracker.mouse_yaw.measure(10.0, 0.01);
        tracker.mouse_pitch.measure(10.0, -0.01);
    }
    tracker.consumed.stick_x = stick_x + 1_000;
    tracker.consumed.stick_y = stick_y + 500;
    tracker.consumed.stick_ts = NOW - 1_000_000;
    tracker.stick_rx = 0.5;
    tracker.stick_ry = 0.5;
    tracker.cam_rate = [0.5, -0.25];
    tracker.cam_rate_ns = prev.frame_ns;
    tracker.orbit = Orbit {
        radius: 3.0,
        confidence: 1.0,
    };
    (tracker, view, c)
}

#[test]
fn pitch_scales_the_predicted_stick_pitch_before_smoothing() {
    let predict = |pitch| {
        let (mut tracker, view, c) = pose(None, pitch);
        tracker.predict(&view, c, NOW, 0, false)
    };
    let full = predict(Some("1"));
    let half = predict(Some("0.5"));
    let flat = predict(Some("0"));
    assert!(full.trusted && !full.calibrating);
    assert!(full.raw[0] > 0.001 && full.raw[1] < -0.0005, "{:?}", full.raw);
    assert_eq!(half.raw[1], full.raw[1] * 0.5);
    assert_eq!(flat.raw, [full.raw[0], 0.0]);
    assert_eq!(predict(None).raw, flat.raw, "level stick prediction by default");
    assert!(flat.turn[0] > 0.0 && flat.turn[1] == 0.0);
    assert!(full.turn[1] < half.turn[1] && half.turn[1] < 0.0);
}

#[test]
fn disabled_vertical_stick_alone_cannot_move_the_warp_and_is_not_calibrating() {
    let (mut tracker, view, c) = pose(None, Some("0"));
    tracker.mouse_yaw.reset();
    tracker.mouse_pitch.reset();
    // The horizontal axis is released after the snapshot.
    tracker.consumed.stick_x = c.stick_x;
    tracker.stick_rx = 0.0;
    let pred = tracker.predict(&view, c, NOW, 0, false);
    // The stick needs no calibration, and no mouse has moved.
    assert!(pred.trusted && !pred.calibrating);
    assert_eq!(pred.raw, [0.0, 0.0]);
    assert_eq!(pred.turn, [0.0, 0.0]);
}

#[test]
fn pitch_off_keeps_newer_view_pitch_and_mouse_priority() {
    let (mut tracker, view, c) = pose(None, Some("0"));
    let next = ConsumedInput {
        frame_ns: NOW - 1_000_000,
        stick_y: c.stick_y + 100,
        ..c
    };
    tracker.latest = Some((build_target_view(&view, 0.0, 0.001), next));
    let pred = tracker.predict(&view, c, NOW, 0, false);
    assert!(pred.newer && (pred.raw[1] - 0.001).abs() < 1e-12 && pred.turn[1] > 0.0);

    // A mouse flick, alone or with the stick held, is the same exact turn.
    let mouse = |pitch, mixed: bool| {
        let (mut tracker, view, c) = pose(None, pitch);
        if !mixed {
            tracker.consumed = c;
            tracker.consumed.stick_ts = 0;
        }
        tracker.push_mouse(NOW, 10, -10);
        tracker.predict(&view, c, NOW, 0, false)
    };
    let pure = mouse(Some("1"), false);
    assert!(pure.turn[0] > 0.0 && pure.turn[1] > 0.0);
    assert!(pure.trusted && !pure.calibrating);
    assert_eq!(mouse(Some("0"), false).turn, pure.turn);
    assert_eq!(mouse(Some("0"), true).turn, pure.turn);
}

#[test]
fn orbit_scales_translation_without_altering_rotation_or_training() {
    let target = |orbit| {
        let (mut tracker, view, c) = pose(orbit, None);
        let pred = tracker.predict(&view, c, NOW, 0, false);
        assert_eq!(tracker.orbit.effective(), 3.0);
        let warped = orbit_view(&view, pred.turn[0], pred.turn[1], pred.radius);
        observed_camera_delta(&view, &warped)
    };
    let (yaw, pitch, shift) = target(Some("1"));
    assert!(yaw > 0.0 && shift > 0.0 && shift < 0.05);
    assert_eq!(target(Some("0")), (yaw, pitch, 0.0));
    assert_eq!(target(None), (yaw, pitch, 0.0), "pure rotation by default");
    let (half_yaw, half_pitch, half_shift) = target(Some("0.5"));
    assert_eq!((half_yaw, half_pitch), (yaw, pitch));
    assert!((half_shift - shift * 0.5).abs() < 1e-12);
}

// ---------------------------------------------------------------------------
// Stick velocity predictor: a simulated title whose stick camera eases.
// ---------------------------------------------------------------------------

const FRAME_NS: u64 = 33_000_000;
const POLLS: u64 = 8;
/// From a frame's input snapshot to its warp.
const WARP_NS: u64 = 8_000_000;

struct Pan {
    t: PoseTracker,
    view: View,
    now: u64,
    acc: [i64; 2],
    frame_ns: u64,
}

impl Pan {
    fn new() -> Self {
        Self::with_frame_ns(FRAME_NS)
    }

    fn with_frame_ns(frame_ns: u64) -> Self {
        let mut t = PoseTracker::new(CameraTuning::parse(None, None));
        let view = test_view([0.0, 0.0, 1.5], 0.0, 0.0);
        let now = 100_000_000;
        let c = ConsumedInput { first: true, frame_ns: now, stick_ts: now, ..Default::default() };
        t.predict(&view, c, now + WARP_NS, 0, false);
        Self { t, view, now, acc: [0; 2], frame_ns }
    }

    /// One frame: the stick held at `rx` through it (polled 8 times), the title
    /// camera turning right at `rate` (radians/s), then the stick moved to
    /// `live` after the snapshot and the frame warped.
    fn frame_then(&mut self, rx: f32, rate: f64, live: f32) -> Prediction {
        let step = self.frame_ns / POLLS;
        for _ in 1..=POLLS {
            let [dx, dy] = held(rx, 0.0, step as f64 * 1e-9);
            self.acc[0] += dx;
            self.acc[1] += dy;
        }
        self.now += self.frame_ns;
        self.view = build_target_view(&self.view, rate * self.frame_ns as f64 * 1e-9, 0.0);
        let c = ConsumedInput {
            first: true,
            frame_ns: self.now,
            stick_ts: self.now,
            stick_x: self.acc[0],
            stick_y: self.acc[1],
            ..Default::default()
        };
        self.t.consumed = c;
        self.t.stick_rx = live;
        self.t.stick_ry = 0.0;
        if live != rx {
            self.t.consumed.stick_ts = self.now + WARP_NS / 2;
        }
        self.t.predict(&self.view, c, self.now + WARP_NS, 0, false)
    }

    fn frame(&mut self, rx: f32, rate: f64) -> Prediction {
        self.frame_then(rx, rate, rx)
    }
}

fn deg(d: f64) -> f64 {
    d.to_radians()
}

const MS: u64 = 1_000_000;

// Drive the real pad integrator independently of the rendered camera.
fn pad_frame(t: &mut PoseTracker, frame_ms: u64, rate: f64) -> Prediction {
    let c = ConsumedInput {
        first: true,
        frame_ns: frame_ms * MS,
        generation: t.stick_generation,
        ..t.consumed
    };
    let view = match t.prev_view.zip(t.prev_consumed) {
        Some((view, p)) => build_target_view(&view, rate * (c.frame_ns - p.frame_ns) as f64 * 1e-9, 0.0),
        None => test_view([0.0; 3], 0.0, 0.0),
    };
    t.predict(&view, c, c.frame_ns + 2 * MS, 0, false)
}

#[test]
fn two_and_three_polls_give_the_same_mean_and_camera_rate() {
    let mut t = PoseTracker::new(CameraTuning::parse(None, None));
    let rx = 0.75;
    let expected = stick_curve(rx, 0.0).0;
    t.integrate_stick(100 * MS, 0, rx, 0.0);
    pad_frame(&mut t, 100, 1.0);
    let mut poll = 100;
    for n in 1..=10 {
        for _ in 0..if n % 2 == 1 { 2 } else { 3 } {
            poll += 8;
            t.integrate_stick(poll * MS, 0, rx, 0.0);
        }
        let pred = pad_frame(&mut t, 100 + 20 * n, 1.0);
        assert!((t.stick_mean[0] - expected).abs() < 0.0001);
        assert!((t.frame_s - 0.020).abs() < 1e-10);
        assert!((t.cam_rate[0] - 1.0).abs() < 1e-5);
        assert!((pred.raw[0] - t.span).abs() < 0.00001, "frame {n}: {:?}", pred.raw);
    }
    // Eight valid polls can span a slow frame longer than the per-poll limit.
    for _ in 0..8 {
        poll += 8;
        t.integrate_stick(poll * MS, 0, rx, 0.0);
    }
    pad_frame(&mut t, poll, 1.0);
    assert!((t.stick_mean[0] - expected).abs() < 0.0001);
}

#[test]
fn alternating_one_and_zero_polls_keep_reversals_suppressed() {
    let mut t = PoseTracker::new(CameraTuning::parse(None, None));
    t.integrate_stick(100 * MS, 0, 1.0, 0.0);
    pad_frame(&mut t, 100, 1.0);
    t.integrate_stick(108 * MS, 0, 1.0, 0.0);
    assert!(pad_frame(&mut t, 108, 1.0).raw[0] > 0.0);
    assert_eq!(pad_frame(&mut t, 112, 1.0).raw, [0.0; 2]);
    assert!((t.stick_mean[0] - 1.0).abs() < 1e-10);
    // This poll ends the positive interval and starts the negative one.
    t.integrate_stick(116 * MS, 0, -1.0, 0.0);
    assert_eq!(pad_frame(&mut t, 116, 1.0).raw, [0.0; 2]);
    assert_eq!(pad_frame(&mut t, 120, 1.0).raw, [0.0; 2]);
    for ms in [124, 128, 132, 136] {
        if ms % 8 == 4 {
            t.integrate_stick(ms * MS, 0, -1.0, 0.0);
        }
        assert_eq!(pad_frame(&mut t, ms, 1.0).raw, [0.0; 2]);
        assert_eq!(t.suppressed_cam_sign[0], 1.0);
        assert!((t.stick_mean[0] + 1.0).abs() < 1e-10);
    }
    t.integrate_stick(140 * MS, 0, -1.0, 0.0);
    assert!(pad_frame(&mut t, 140, -1.0).raw[0] < 0.0);
    assert_eq!(t.suppressed_cam_sign[0], 0.0);
}

#[test]
fn first_poll_seeds_at_uptime_and_backwards_reports_cannot_replace_it() {
    let mut t = PoseTracker::new(CameraTuning::parse(None, None));
    let start = 3_600_000;
    pad_frame(&mut t, start, 1.0);
    t.integrate_stick(0, 0, -1.0, 0.0);
    t.integrate_stick((start + 8) * MS, 0, 1.0, 0.0);
    assert_eq!(t.consumed.stick_x, 0);
    t.integrate_stick((start + 7) * MS, 0, -1.0, 0.0);
    assert_eq!(t.consumed.stick_ts, (start + 8) * MS);
    assert_eq!(t.stick_rx, 1.0);
    t.integrate_stick((start + 16) * MS, 0, 1.0, 0.0);
    assert_eq!(t.consumed.stick_x, 8_000);
    assert_eq!(pad_frame(&mut t, start + 16, 1.0).raw, [0.0; 2]);
    assert_eq!(t.stick_mean, [0.0; 2]);
    t.integrate_stick((start + 24) * MS, 0, 1.0, 0.0);
    assert!(pad_frame(&mut t, start + 24, 1.0).raw[0] > 0.0);
    // A regressed snapshot must not underflow or reuse the last turn.
    t.consumed.stick_ts -= MS;
    assert_eq!(pad_frame(&mut t, start + 32, 1.0).raw, [0.0; 2]);
    assert_eq!(t.stick_mean, [0.0; 2]);
}

#[test]
fn only_poll_gaps_over_fifty_ms_break_the_integral() {
    for gap in [49, 50, 51] {
        let mut t = PoseTracker::new(CameraTuning::parse(None, None));
        t.integrate_stick(100 * MS, 0, 1.0, 0.0);
        pad_frame(&mut t, 100, 1.0);
        t.integrate_stick((100 + gap) * MS, 0, 1.0, 0.0);
        let pred = pad_frame(&mut t, 100 + gap, 1.0);
        if gap <= 50 {
            assert_eq!(t.consumed.stick_x, gap as i64 * 1_000);
            assert!((t.stick_mean[0] - 1.0).abs() < 1e-10);
            assert!(pred.raw[0] > 0.0);
        } else {
            assert_eq!(t.consumed.stick_x, 0);
            assert_eq!(t.stick_mean, [0.0; 2]);
            assert_eq!(pred.raw, [0.0; 2]);
        }
    }
}

#[test]
fn pause_and_look_lock_reseed_before_opposite_direction_resume() {
    let mut t = PoseTracker::new(CameraTuning::parse(None, None));
    t.integrate_stick(100 * MS, 0, 1.0, 0.0);
    pad_frame(&mut t, 100, 1.0);
    t.integrate_stick(108 * MS, 0, 1.0, 0.0);
    assert!(pad_frame(&mut t, 108, 1.0).raw[0] > 0.0);
    for ms in [128, 148, 168] {
        assert_eq!(pad_frame(&mut t, ms, 0.0).raw, [0.0; 2]);
    }
    assert_eq!(t.stick_mean, [0.0; 2]);
    t.integrate_stick(176 * MS, 0, -1.0, 0.0);
    assert_eq!(t.consumed.stick_x, 8_000);
    t.integrate_stick(184 * MS, 0, -1.0, 0.0);
    assert_eq!(pad_frame(&mut t, 184, -1.0).raw, [0.0; 2]);
    t.integrate_stick(192 * MS, 0, -1.0, 0.0);
    assert!(pad_frame(&mut t, 192, -1.0).raw[0] < 0.0);
    // Lock and unlock can both occur inside one normal poll interval.
    let before = t.consumed;
    t.integrate_stick(200 * MS, 2, 1.0, 0.0);
    assert_ne!(t.consumed.stick_epoch, before.stick_epoch);
    assert_eq!(t.consumed.stick_x, before.stick_x);
    assert_eq!(pad_frame(&mut t, 200, 1.0).raw, [0.0; 2]);
    t.integrate_stick(208 * MS, 2, 1.0, 0.0);
    assert!(pad_frame(&mut t, 208, 1.0).raw[0] > 0.0);
    assert_eq!(pad_frame(&mut t, 329, 1.0).raw, [0.0; 2]);
    assert_eq!((t.cam_rate_ns, t.stick_mean), (0, [0.0; 2]));
}

#[test]
fn steady_stick_pans_stay_trusted_and_lead_by_the_camera_rate() {
    for (rx, rate) in [(0.3, deg(10.0)), (0.6, deg(30.0)), (1.0, deg(90.0))] {
        let mut pan = Pan::new();
        for n in 0..40 {
            let pred = pan.frame(rx, rate);
            assert!(pred.trusted && !pred.calibrating, "frame {n} at {rate}");
            if n >= 2 {
                assert!(pred.turn[0] > 0.0, "warp dropped out on frame {n} at {rate}");
            }
            if n >= 20 {
                let want = rate * WARP_NS as f64 * 1e-9;
                assert!((pred.raw[0] - want).abs() < 0.1 * want, "frame {n}: {} vs {want}", pred.raw[0]);
                assert_eq!(pred.raw[1], 0.0);
            }
        }
    }
}

#[test]
fn an_eased_stick_ramp_leads_smoothly_without_dropouts() {
    let mut pan = Pan::new();
    let top = deg(60.0);
    let mut last = 0.0;
    for n in 0..24 {
        // The title eases its camera in while the stick is already full.
        let t = (f64::from(n) / 12.0).min(1.0);
        let rate = top * t * t * (3.0 - 2.0 * t);
        let pred = pan.frame(0.8, rate);
        assert!(pred.trusted && !pred.calibrating, "frame {n}");
        assert!(pred.raw[0] >= last - 1e-12, "frame {n}: {} after {last}", pred.raw[0]);
        if rate > deg(5.0) {
            assert!(pred.turn[0] > 0.0, "frame {n}");
        }
        last = pred.raw[0];
    }
    assert!(last > 0.8 * top * WARP_NS as f64 * 1e-9);
}

#[test]
fn releasing_or_reversing_the_stick_stops_the_lead_at_once() {
    for live in [0.0, -0.8] {
        let mut pan = Pan::new();
        for _ in 0..20 {
            pan.frame(0.8, deg(60.0));
        }
        let before = pan.frame(0.8, deg(60.0));
        assert!(before.turn[0] > 0.0);
        // The title camera still turns on this frame; the stick no longer does.
        let after = pan.frame_then(0.8, deg(60.0), live);
        assert_eq!(after.raw, [0.0; 2], "live {live}");
        assert!(after.turn[0].abs() <= 0.12 * before.turn[0] + 1e-12, "live {live}: {:?}", after.turn);
        assert!(after.trusted && !after.calibrating);
    }
    // Released for a whole frame: the mean is zero.
    let mut pan = Pan::new();
    for _ in 0..20 {
        pan.frame(0.8, deg(60.0));
    }
    assert_eq!(pan.frame(0.0, deg(20.0)).raw, [0.0; 2]);
}

#[test]
fn full_frame_stick_reversal_never_warps_in_the_old_direction() {
    // True 60 FPS (16.67 ms): at this interval the unguarded EMA would stay at
    // +16.48 deg/s when reversing from +60 deg/s to -60 deg/s.
    let frame_60fps = 16_666_667;
    let mut pan = Pan::with_frame_ns(frame_60fps);
    for _ in 0..30 {
        pan.frame(0.8, deg(60.0));
    }
    let reversed = pan.frame(-0.8, deg(-60.0));
    assert!(reversed.raw[0] < 0.0, "expected leftward lead at 60 FPS, got {:?}", reversed.raw);
    assert!(pan.t.cam_rate[0] < 0.0, "cam_rate stayed positive at 60 FPS: {}", pan.t.cam_rate[0]);

    // Consecutive inertial reversal frames at 60 FPS: stick reverses to -0.8 while
    // camera inertia still carries +20 deg/s then +10 deg/s before reversing to -30 deg/s.
    let mut pan = Pan::with_frame_ns(frame_60fps);
    for _ in 0..30 {
        pan.frame(0.8, deg(60.0));
    }
    let inertial_1 = pan.frame(-0.8, deg(20.0));
    assert_eq!(inertial_1.raw, [0.0; 2], "inertial frame 1 leaked old direction: {:?}", inertial_1.raw);
    let inertial_2 = pan.frame(-0.8, deg(10.0));
    assert_eq!(inertial_2.raw, [0.0; 2], "inertial frame 2 leaked old direction: {:?}", inertial_2.raw);
    let turned = pan.frame(-0.8, deg(-30.0));
    assert!(turned.raw[0] < 0.0, "expected leftward lead once camera reversed, got {:?}", turned.raw);
}

#[test]
fn mouse_delay_cutoff_and_reset_clear_mouse_rate_history() {
    // A flick entirely inside the 20 ms delay window must produce zero warp from
    // both exact counts and the mouse-rate smoother.
    let mut t = PoseTracker::new(CameraTuning::parse(None, None));
    for _ in 0..40 {
        t.mouse_yaw.measure(10.0, 0.01);
    }
    let v0 = test_view([0.0; 3], 0.0, 0.0);
    let prev = ConsumedInput { first: true, frame_ns: 70_000_000, mouse_ts: 70_000_000, mouse_x: 0, ..Default::default() };
    t.predict(&v0, prev, prev.frame_ns, 0, false);
    let c = ConsumedInput { frame_ns: 100_000_000, mouse_ts: 100_000_000, mouse_x: 0, ..prev };
    t.consumed = c;
    // All reports arrive between 92 ms and 104 ms, strictly inside a 20 ms delay at now=106 ms (cutoff=86 ms).
    for step in 1..=4u64 {
        t.push_mouse(92_000_000 + step * 3_000_000, (step * 10) as i64, 0);
    }
    let delayed = t.predict(&v0, c, 106_000_000, 20_000_000, false);
    assert_eq!(delayed.raw, [0.0; 2], "undelayed mouse_rate bypassed delay: {:?}", delayed.raw);

    // Resetting prediction clears mouse_history so pre-cut reports never leak into mouse_rate.
    let (mut t, _, _) = mouse_pan();
    assert!(t.mouse_rate(104_000_000).is_some());
    t.missed_present();
    assert!(t.mouse_rate(104_000_000).is_none());
}

#[test]
fn stale_stick_reports_and_stale_camera_rates_predict_nothing() {
    let mut pan = Pan::new();
    for _ in 0..20 {
        pan.frame(0.8, deg(60.0));
    }
    let t = &mut pan.t;
    let polled = t.consumed.stick_ts;
    assert!(t.stick_rate(polled + 49_000_000)[0] > 0.0);
    assert_eq!(t.stick_rate(polled + 50_000_000), [0.0; 2]);
    // A fresh stick report cannot revive a camera rate 150 ms old.
    let rated = t.cam_rate_ns;
    t.consumed.stick_ts = rated + 140_000_000;
    assert!(t.stick_rate(rated + 149_000_000)[0] > 0.0);
    assert_eq!(t.stick_rate(rated + 150_000_000), [0.0; 2]);
    t.consumed.stick_ts = 0;
    assert_eq!(t.stick_rate(rated + 1), [0.0; 2]);
}

#[test]
fn a_missed_present_restarts_the_camera_rate_from_the_next_frames() {
    let mut pan = Pan::new();
    for _ in 0..20 {
        pan.frame(0.8, deg(60.0));
    }
    assert!(pan.t.cam_rate[0] > deg(50.0));
    pan.t.missed_present();
    assert_eq!((pan.t.cam_rate, pan.t.cam_rate_ns, pan.t.stick_mean), ([0.0; 2], 0, [0.0; 2]));
    assert_eq!((pan.t.frame_s, pan.t.span), (0.0, 0.0));
    // The first frame after the miss has no previous camera to measure from.
    let first = pan.frame(0.8, deg(10.0));
    assert_eq!(first.turn, [0.0; 2]);
    assert_eq!(pan.t.cam_rate, [0.0; 2]);
    // The next adopts the measured rate outright instead of easing from 60.
    pan.frame(0.8, deg(10.0));
    assert!((pan.t.cam_rate[0] - deg(10.0)).abs() < 1e-9, "{}", pan.t.cam_rate[0]);
}

// ---------------------------------------------------------------------------
// Mouse slow-pan smoother.
// ---------------------------------------------------------------------------

/// A calibrated mouse panning right one count every 4 ms, consumed at 100 ms.
fn mouse_pan() -> (PoseTracker, View, ConsumedInput) {
    let mut t = PoseTracker::new(CameraTuning::parse(None, None));
    for _ in 0..40 {
        t.mouse_yaw.measure(10.0, 0.01);
    }
    let v0 = test_view([0.0; 3], 0.0, 0.0);
    for ts in 1..=25u64 {
        t.push_mouse(ts * 4_000_000, ts as i64, 0);
    }
    let prev = ConsumedInput { first: true, frame_ns: 70_000_000, mouse_ts: 70_000_000, mouse_x: 17, ..Default::default() };
    t.predict(&v0, prev, prev.frame_ns, 0, false);
    let c = ConsumedInput { frame_ns: 100_000_000, mouse_ts: 100_000_000, mouse_x: 25, ..prev };
    // The camera turned by the counts consumed over the frame.
    let view = build_target_view(&v0, 0.001 * 8.0, 0.0);
    t.consumed = c;
    (t, view, c)
}

#[test]
fn a_slow_mouse_pan_leads_by_its_rate_and_a_flick_by_its_counts() {
    // Slow: one count arrived since the snapshot. Its rate is the lead.
    let (mut t, view, c) = mouse_pan();
    t.push_mouse(104_000_000, 26, 0);
    let slow = t.predict(&view, c, 106_000_000, 0, false);
    let rate = t.mouse_yaw.weighted_scale() * 16.0 / 0.064;
    assert!(slow.trusted && !slow.calibrating);
    assert!((slow.raw[0] - rate * 0.006).abs() < 1e-9, "{} vs {}", slow.raw[0], rate * 0.006);

    // A flick: forty counts since the snapshot are the turn itself.
    let (mut t, view, c) = mouse_pan();
    t.push_mouse(104_000_000, 65, 0);
    let flick = t.predict(&view, c, 106_000_000, 0, false);
    let exact = t.mouse_yaw.weighted_scale() * 40.0;
    assert!((flick.raw[0] - exact).abs() < 1e-9, "{} vs {exact}", flick.raw[0]);

    // Stopped: no report for 20 ms, one count left. Nothing is predicted.
    let (mut t, view, c) = mouse_pan();
    t.push_mouse(101_000_000, 26, 0);
    let stopped = t.predict(&view, c, 121_000_000, 0, false);
    assert_eq!(stopped.raw, [0.0; 2]);
}

#[test]
fn an_uncalibrated_mouse_reports_calibrating_only_once_it_moved() {
    let mut t = PoseTracker::new(CameraTuning::parse(None, None));
    let v = test_view([0.0; 3], 0.0, 0.0);
    let c0 = ConsumedInput { first: true, frame_ns: 10_000_000, ..Default::default() };
    t.predict(&v, c0, c0.frame_ns, 0, false);
    let c1 = ConsumedInput { frame_ns: 30_000_000, ..c0 };
    let idle = t.predict(&v, c1, 31_000_000, 0, false);
    assert!(!idle.trusted && !idle.calibrating);
    t.push_mouse(32_000_000, 3, 0);
    let c2 = ConsumedInput { frame_ns: 50_000_000, ..c0 };
    let moved = t.predict(&v, c2, 51_000_000, 0, false);
    assert!(!moved.trusted && moved.calibrating);
}
