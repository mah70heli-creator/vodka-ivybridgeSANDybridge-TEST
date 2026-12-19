//! Radial response for each physical stick during gameplay. Scaling the
//! magnitude preserves direction, including diagonals beyond the unit circle.
//! Menus and wheels need full travel for selection. Keyboard and mouse
//! emulation is merged after shaping.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};

use larp_game::settings::Stick;

use super::PadState;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Response {
    sensitivity: f32,
    quadratic: bool,
}

impl Response {
    /// The stick as it comes.
    const PLAIN: Self = Self { sensitivity: 1.0, quadratic: false };

    /// A stick at (`x`, `y`) through this response. Most pads reach past a
    /// distance of 1 on the diagonals: that distance is then the full push, so
    /// the plain curve and the quadratic one agree there too.
    fn shape(self, x: f32, y: f32) -> (f32, f32) {
        if self == Self::PLAIN {
            return (x, y);
        }
        let reach = x.hypot(y);
        if reach == 0.0 || !reach.is_finite() {
            return (x, y);
        }
        let pushed = reach.min(1.0);
        let eased = if self.quadratic { pushed * pushed } else { pushed };
        let scale = (eased * self.sensitivity).min(1.0) / pushed;
        (x * scale, y * scale)
    }
}

/// One stick's settings as the menu leaves them.
struct Setting {
    percent: AtomicU32,
    quadratic: AtomicBool,
}

impl Setting {
    const fn new() -> Self {
        Self { percent: AtomicU32::new(100), quadratic: AtomicBool::new(false) }
    }

    fn set_sensitivity(&self, factor: f64) {
        self.percent.store((factor * 100.0).round() as u32, Relaxed);
    }

    fn response(&self) -> Response {
        Response { sensitivity: self.percent.load(Relaxed) as f32 / 100.0, quadratic: self.quadratic.load(Relaxed) }
    }
}

static LEFT: Setting = Setting::new();
static RIGHT: Setting = Setting::new();

fn setting(stick: Stick) -> &'static Setting {
    match stick {
        Stick::Left => &LEFT,
        Stick::Right => &RIGHT,
    }
}

/// How strong `stick` is; 1 leaves it as it comes.
pub(crate) fn set_sensitivity(stick: Stick, factor: f64) {
    setting(stick).set_sensitivity(factor);
}

/// Whether `stick` moves less near its rest.
pub(crate) fn set_quadratic(stick: Stick, on: bool) {
    setting(stick).quadratic.store(on, Relaxed);
}

/// Shape the selected physical sticks. A script can override either stick
/// on slot zero independently, leaving the other one under player control.
pub(super) fn shaped(
    pad: PadState,
    physical: Option<PadState>,
    slot_zero: Option<PadState>,
    gameplay: impl FnOnce() -> bool,
) -> PadState {
    let (mut left, mut right) = (LEFT.response(), RIGHT.response());
    if (left, right) == (Response::PLAIN, Response::PLAIN) {
        return pad;
    }
    if let Some(slot) = slot_zero.filter(|_| slot_zero != physical) {
        let raw = physical.unwrap_or_default();
        if (slot.left_x, slot.left_y) != (raw.left_x, raw.left_y)
            && (pad.left_x, pad.left_y) == (slot.left_x, slot.left_y)
        {
            left = Response::PLAIN;
        }
        if (slot.right_x, slot.right_y) != (raw.right_x, raw.right_y)
            && (pad.right_x, pad.right_y) == (slot.right_x, slot.right_y)
        {
            right = Response::PLAIN;
        }
    }
    with(pad, left, right, gameplay)
}

fn with(mut pad: PadState, left: Response, right: Response, gameplay: impl FnOnce() -> bool) -> PadState {
    if (left, right) == (Response::PLAIN, Response::PLAIN) || !gameplay() {
        return pad;
    }
    (pad.left_x, pad.left_y) = left.shape(pad.left_x, pad.left_y);
    (pad.right_x, pad.right_y) = right.shape(pad.right_x, pad.right_y);
    pad
}

#[cfg(test)]
mod tests {
    use super::*;

    const QUADRATIC: Response = Response { quadratic: true, ..Response::PLAIN };

    fn strong(sensitivity: f32) -> Response {
        Response { sensitivity, ..Response::PLAIN }
    }

    fn near(a: (f32, f32), b: (f32, f32)) {
        assert!((a.0 - b.0).abs() < 1e-5 && (a.1 - b.1).abs() < 1e-5, "{a:?} {b:?}");
    }

    #[test]
    fn the_defaults_pass_every_reading_through_unchanged() {
        assert_eq!(Setting::new().response(), Response::PLAIN);
        for (x, y) in [(0.0, 0.0), (0.013, -0.2), (1.0, 1.0), (-0.7071, 0.7072), (f32::NAN, 0.1)] {
            let (a, b) = Response::PLAIN.shape(x, y);
            assert_eq!((a.to_bits(), b.to_bits()), (x.to_bits(), y.to_bits()));
        }
    }

    #[test]
    fn the_quadratic_curve_eases_small_moves_and_keeps_the_full_push() {
        near(QUADRATIC.shape(0.5, 0.0), (0.25, 0.0));
        near(QUADRATIC.shape(0.0, -0.1), (0.0, -0.01));
        near(QUADRATIC.shape(-1.0, 0.0), (-1.0, 0.0));
        // A pad whose diagonals reach past 1 still gets there.
        near(QUADRATIC.shape(0.9, 0.9), (0.9, 0.9));
        assert_eq!(QUADRATIC.shape(0.0, 0.0), (0.0, 0.0));
    }

    #[test]
    fn sensitivity_scales_the_push_and_stops_at_the_sticks_own_reach() {
        near(strong(0.5).shape(1.0, 0.0), (0.5, 0.0));
        near(strong(1.5).shape(0.4, 0.2), (0.6, 0.3));
        near(strong(2.0).shape(0.8, 0.0), (1.0, 0.0));
        near(strong(2.0).shape(0.9, -0.9), (0.9, -0.9));
        near(Response { sensitivity: 2.0, quadratic: true }.shape(0.5, 0.0), (0.5, 0.0));
    }

    #[test]
    fn every_response_keeps_direction_order_and_range() {
        for quadratic in [false, true] {
            let offered = larp_game::settings::SETTINGS.iter().find(|d| d.key == "left_stick_sensitivity").unwrap();
            for sensitivity in offered.choices.iter().map(|c| c.value as f32) {
                let r = Response { sensitivity, quadratic };
                for degrees in (0..360).step_by(15) {
                    let (sin, cos) = (degrees as f32).to_radians().sin_cos();
                    // As far as the square gate lets the stick go.
                    let most = 1.0 / sin.abs().max(cos.abs());
                    let mut last = 0.0;
                    for step in 0..=100 {
                        let reach = most * step as f32 / 100.0;
                        let (x, y) = r.shape(cos * reach, sin * reach);
                        assert!(x.abs() <= 1.0001 && y.abs() <= 1.0001, "{r:?} {degrees} {reach}: {x} {y}");
                        assert!((x * sin - y * cos).abs() < 1e-4, "{r:?} turned at {degrees}");
                        let out = x * cos + y * sin;
                        assert!(out + 1e-5 >= last, "{r:?} fell back at {degrees} {reach}");
                        last = out;
                    }
                }
            }
        }
    }

    #[test]
    fn every_offered_sensitivity_is_kept_to_the_percent() {
        // The other tests read the live settings: this one keeps its own.
        let s = Setting::new();
        let offered = larp_game::settings::SETTINGS.iter().find(|d| d.key == "right_stick_sensitivity").unwrap();
        for choice in offered.choices {
            s.set_sensitivity(choice.value);
            assert_eq!(format!("{}%", s.percent.load(Relaxed)), choice.text);
        }
        s.set_sensitivity(1.0);
        assert_eq!(s.response(), Response::PLAIN);
        assert!(!std::ptr::eq(setting(Stick::Left), setting(Stick::Right)));
    }

    #[test]
    fn each_stick_has_its_own_response_and_the_rest_of_the_pad_is_left_alone() {
        let pad = PadState {
            buttons: 0x1234,
            left_trigger: 0.3,
            right_trigger: 0.6,
            left_x: 0.5,
            left_y: 0.0,
            right_x: 0.0,
            right_y: 0.5,
        };
        assert_eq!(with(pad, Response::PLAIN, QUADRATIC, || true), PadState { right_y: 0.25, ..pad });
        assert_eq!(with(pad, strong(0.5), Response::PLAIN, || true), PadState { left_x: 0.25, ..pad });
    }

    #[test]
    fn the_titles_menus_get_the_stick_as_it_comes() {
        let pad = PadState { left_y: 1.0, right_x: 0.5, ..Default::default() };
        assert_eq!(with(pad, strong(0.25), QUADRATIC, || false), pad);
        assert_eq!(with(pad, strong(0.25), QUADRATIC, || true), PadState { left_y: 0.25, right_x: 0.25, ..pad });
        // Nothing is looked up for players who leave the defaults.
        with(pad, Response::PLAIN, Response::PLAIN, || unreachable!());
    }

    #[test]
    fn the_saved_response_reaches_the_readings_the_title_gets() {
        use super::super::{AutoHid, Hub, KeyState, PAD, Rumbler, Source, Value};

        struct Pushed;
        const PUSHED: PadState = PadState {
            buttons: 0,
            left_trigger: 0.0,
            right_trigger: 0.0,
            left_x: 1.0,
            left_y: 0.0,
            right_x: 0.0,
            right_y: -0.5,
        };
        impl Source for Pushed {
            fn pad(&mut self, slot: usize) -> Option<(PadState, u32)> {
                (slot == 0).then_some((PUSHED, 0))
            }
            fn keys(&mut self) -> Vec<KeyState> {
                vec![KeyState { virtual_key: b'W', ..Default::default() }]
            }
            fn rumbler(&self) -> Rumbler {
                Box::new(|_, _| {})
            }
        }

        // A poll reads live settings and the host's devices: give it a process of
        // its own, with no PlayStation HID reads and no bindings file.
        const CHILD: &str = "LARP_TEST_STICK_RESPONSE";
        if std::env::var_os(CHILD).is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", std::thread::current().name().unwrap(), "--nocapture"])
                .env(CHILD, "1")
                .env("LARP_DUALSENSE", "0")
                .env("LARP_MNK", "0")
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("1 passed;"),
                "{stdout}{}",
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }

        let hub = Hub::new(Box::new(Pushed));
        let (mut auto, mut reports) = (AutoHid::default(), Vec::new());
        let mut read = |gameplay: fn() -> bool| {
            hub.poll_with_gameplay(&mut auto, &mut reports, gameplay);
            match &hub.state().slots[PAD].history.back().unwrap().value {
                Value::Pad(pad) => *pad,
                Value::Keys(_) => unreachable!(),
            }
        };
        assert_eq!(read(|| unreachable!()), PUSHED, "the defaults change nothing");
        let path = std::env::temp_dir().join(format!("larp-sticks-{}.ini", std::process::id()));
        std::fs::write(&path, "[picture]\nleft_stick_sensitivity = 25%\nright_stick_curve = quadratic\n").unwrap();
        crate::settings::load(path.clone());
        std::fs::remove_file(path).unwrap();
        // With MNK disabled the known image publishes screen support only.
        // Replace it before any lookup, without installing a mouse hook.
        crate::mouselook::install_for(crate::mouselook::BUILD, 0x1_4000_0000);
        assert!(crate::mouselook::pad_screens_supported());
        assert!(!crate::mouselook::installed());
        crate::mouselook::install_for("unknown", usize::MAX);
        assert!(!crate::mouselook::pad_screens_supported());
        assert_eq!(read(crate::mouselook::pad_gameplay), PUSHED);
        assert_eq!(read(|| true), PadState { left_x: 0.25, right_y: -0.25, ..PUSHED });
        assert_eq!(super::super::last_input(), Some(super::super::LastInput::Pad));
        assert_eq!(read(|| false), PUSHED);
        // F10 captures the full push before response or Frame Warp.
        assert!(crate::settings::input(crate::settings::TOGGLE, true));
        assert_eq!(read(|| unreachable!()), PadState::default());
        assert!(crate::settings::input(crate::settings::TOGGLE, true));
        assert!(!crate::settings::input(0, false));
        assert_eq!(read(|| true), PadState { left_x: 0.25, right_y: -0.25, ..PUSHED });
        let script = PadState { left_x: -0.75, ..PUSHED };
        assert_eq!(shaped(script, Some(PUSHED), Some(script), || true), PadState { right_y: -0.25, ..script });
        assert_eq!(shaped(PUSHED, None, Some(PUSHED), || unreachable!()), PUSHED);
    }
}
