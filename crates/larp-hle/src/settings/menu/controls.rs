//! Mouse, keyboard and key binding rows stored in bindings.ini.

use std::path::PathBuf;

use larp_overlay::settings::Control;

use crate::modules::gameinput::mnk;
use crate::vehicle::AutoCenterMode;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Id {
    AimSensitivity,
    StickSensitivity,
    InvertY,
    SprintMode,
    KeyboardDriving,
    VehicleAutoCenter,
    NativeActions,
    WheelWeaponSwitch,
    AutoPadLayout,
    PromptStyle,
    Bind(usize),
    ResetDefaults,
}

const AIM_SENS_STEPS: &[f32] = &[
    0.0004, 0.0006, 0.0008, 0.0010, 0.0012, 0.0015, 0.0018, 0.0022, 0.0026, 0.0030, 0.0040, 0.0050, 0.0060,
];
const STICK_SENS_STEPS: &[f32] = &[0.045, 0.075, 0.100, 0.135, 0.175, 0.220, 0.280, 0.350];

type Save = Result<PathBuf, String>;

enum Field {
    Slider {
        steps: &'static [f32],
        decimals: usize,
        default: f32,
        get: fn() -> f32,
        set: fn(f32) -> Save,
    },
    Switch {
        default: bool,
        get: fn() -> bool,
        set: fn(bool) -> Save,
    },
    Stepper {
        names: &'static [&'static str],
        default: usize,
        get: fn() -> usize,
        set: fn(usize) -> Save,
    },
    Key(Option<&'static mnk::ControlMeta>),
    Reset,
}

fn entry(id: Id) -> (&'static str, &'static str, Field) {
    use Field::*;
    match id {
        Id::AimSensitivity => (
            "Aim sensitivity",
            "The [ and ] keys also change this while you play.",
            Slider {
                steps: AIM_SENS_STEPS, decimals: 4, default: 0.0015,
                get: mnk::aim_sensitivity, set: mnk::set_aim_sensitivity,
            },
        ),
        Id::StickSensitivity => (
            "Weapon wheel sensitivity",
            "Mouse speed in the weapon wheel and while the mouse moves the right stick.",
            Slider {
                steps: STICK_SENS_STEPS, decimals: 3, default: 0.135,
                get: mnk::stick_sensitivity, set: mnk::set_stick_sensitivity,
            },
        ),
        Id::InvertY => (
            "Invert Y axis",
            "Moving the mouse up looks down.",
            Switch { default: false, get: mnk::invert_y, set: mnk::set_invert_y },
        ),
        Id::WheelWeaponSwitch => (
            "Scroll wheel switches weapons",
            "Also changes items inside the weapon wheel. Requires Extra PC keys.",
            Switch { default: true, get: mnk::wheel_weapon_switch_enabled, set: mnk::set_wheel_weapon_switch_enabled },
        ),
        Id::SprintMode => (
            "Sprint input",
            "How the optional Auto-sprint key works while you move. Match your controller layout in the game.",
            Stepper {
                names: &["Tap", "Hold A", "Click", "Hold"],
                default: mnk::SprintMode::default() as usize,
                get: || mnk::sprint_mode() as usize,
                set: |i| mnk::set_sprint_mode(mnk::SprintMode::ALL[i]),
            },
        ),
        Id::NativeActions => (
            "Extra PC keys",
            "Separate keys for actions that share one controller button, such as headlights, diving and quick throw.",
            Switch { default: true, get: mnk::native_actions_enabled, set: mnk::set_native_actions_enabled },
        ),
        Id::AutoPadLayout => (
            "Match controller layout",
            "Keeps on-foot controls in step with the controller layout chosen in the game.",
            Switch { default: true, get: mnk::auto_pad_layout_enabled, set: mnk::set_auto_pad_layout },
        ),
        Id::PromptStyle => (
            "Button icons",
            "Which button icons the game shows.",
            Stepper {
                names: &["Auto", "Keys", "Xbox", "PlayStation"],
                default: mnk::PromptMode::default() as usize,
                get: || mnk::prompt_mode() as usize,
                set: |i| mnk::set_prompt_mode(mnk::PromptMode::ALL[i]),
            },
        ),
        Id::KeyboardDriving => (
            "Keyboard vehicle controls",
            "PC-style controls for driving and flying. Press F5 to temporarily use on-foot controls.",
            Switch { default: true, get: mnk::keyboard_driving_setting, set: mnk::set_keyboard_driving },
        ),
        Id::VehicleAutoCenter => (
            "Camera auto-center",
            "When the vehicle camera moves back behind you. Auto waits 1.5 seconds after you move the mouse. \
             Once active, press F8 to switch modes.",
            Stepper {
                names: &["Off", "Auto", "Original"],
                default: AutoCenterMode::default() as usize,
                get: || mnk::vehicle_auto_center_mode() as usize,
                set: |i| mnk::set_vehicle_auto_center_mode(AutoCenterMode::from_u8(i as u8)),
            },
        ),
        Id::Bind(i) => {
            let meta = mnk::CONTROLS.get(i);
            let (label, about) = meta.map_or(("Key binding", "This action is unavailable."), binding_words);
            (label, about, Key(meta))
        }
        Id::ResetDefaults => (
            "Reset mouse and keyboard",
            "Restores every mouse and keyboard setting and every key binding.",
            Reset,
        ),
    }
}

fn binding_words(meta: &mnk::ControlMeta) -> (&'static str, &'static str) {
    macro_rules! help {
        ($($about:literal)?) => { concat!($($about, " ",)? "Click the key, then press the new one. Esc cancels.") };
    }
    match meta.key {
        "MoveUp" => ("Move forward", help!("Also accelerates with keyboard vehicle controls.")),
        "MoveDown" => ("Move backward", help!("Also brakes with keyboard vehicle controls.")),
        "MoveLeft" => ("Move left", help!("Also steers.")),
        "MoveRight" => ("Move right", help!("Also steers.")),
        "Sprint" => ("Auto-sprint", help!("Hold while moving to use the selected sprint input.")),
        "A" => ("Sprint / Confirm", help!()),
        "X" => ("Jump / Climb", help!()),
        "LS" => ("Crouch", help!()),
        "RS" => ("Look behind", help!()),
        "Dive" => ("Dive underwater", help!("Requires Extra PC keys.")),
        "RT" => ("Fire", help!()),
        "LT" => ("Aim", help!()),
        "B" => ("Reload / Cancel", help!()),
        "LB" => ("Weapon wheel", help!("Hold it, then pick with the mouse.")),
        "RB" => ("Take cover", help!("Also fires from a car.")),
        "QuickThrow" => ("Quick throw / Detonate", help!("Requires Extra PC keys.")),
        "SwitchShoulder" => ("Switch shoulder", help!("While aiming on foot. Requires Extra PC keys.")),
        "Focus" => ("Special ability", help!("Press both sticks at once with one key.")),
        "Y" => ("Enter / Exit vehicle", help!()),
        "Handbrake" => ("Handbrake", help!("For land vehicles with keyboard vehicle controls.")),
        "Horn" => ("Horn", help!()),
        "Headlights" => ("Headlights", help!("Requires Extra PC keys.")),
        "VehicleAim" => ("Aim from vehicle", help!("Requires Extra PC keys.")),
        "AircraftYawLeft" => ("Turn left", help!()),
        "AircraftYawRight" => ("Turn right", help!()),
        "AircraftPitchForward" => ("Pitch forward", help!("Lower the nose. Bind both pitch directions to use them.")),
        "AircraftPitchBack" => ("Pitch back", help!("Raise the nose. Bind both pitch directions to use them.")),
        "AircraftGear" => ("Landing gear", help!("Takes priority over quick throw while flying.")),
        "DpadRight" => ("Interact", help!()),
        "DpadUp" => ("Phone", help!()),
        "DpadLeft" => ("D-pad left", help!("Also moves left in menus.")),
        "View" => ("Map", help!()),
        "Menu" => ("Pause menu", help!()),
        "DpadDown" => ("Quick navigation", help!("Hold it and press the Jump / Climb key to change the camera.")),
        "RightStickMouse" => ("Mouse as right stick", help!("Hold to move the right stick with the mouse.")),
        "LookUp" => ("Right stick up", help!()),
        "LookDown" => ("Right stick down", help!()),
        "LookLeft" => ("Right stick left", help!()),
        "LookRight" => ("Right stick right", help!()),
        _ => (meta.label, meta.about),
    }
}

pub(super) fn words(id: Id) -> (&'static str, &'static str) {
    let (label, about, _) = entry(id);
    (label, about)
}

pub(super) fn fixed(id: Id) -> Option<(&'static str, &'static str)> {
    if id != Id::PromptStyle {
        return None;
    }
    let mode = mnk::PromptMode::from_env()?;
    let Field::Stepper { names, .. } = entry(id).2 else { return None };
    Some(("LARP_PROMPTS", names[mode as usize]))
}

fn nearest(steps: &[f32], value: f32) -> usize {
    steps.iter().enumerate()
        .min_by(|(_, a), (_, b)| (*a - value).abs().total_cmp(&(*b - value).abs()))
        .map_or(0, |(i, _)| i)
}

pub(super) fn index(id: Id) -> usize {
    match entry(id).2 {
        Field::Slider { steps, get, .. } => nearest(steps, get()),
        Field::Switch { get, .. } => usize::from(get()),
        Field::Stepper { get, .. } => get(),
        Field::Key(_) | Field::Reset => 0,
    }
}

pub(super) fn count(id: Id) -> usize {
    match entry(id).2 {
        Field::Slider { steps, .. } => steps.len(),
        Field::Switch { .. } => 2,
        Field::Stepper { names, .. } => names.len(),
        Field::Key(_) | Field::Reset => 0,
    }
}

pub(super) fn control(id: Id, shown: Option<usize>, listening: bool) -> Control {
    match entry(id).2 {
        Field::Slider { steps, decimals, get, .. } => {
            // Hotkeys and file edits can land between steps. Snap just the handle until the player edits it.
            let value = shown.and_then(|i| steps.get(i).copied()).unwrap_or_else(get);
            let i = nearest(steps, value);
            let fraction = i as f32 / (steps.len() - 1) as f32;
            let value = if value == steps[i] {
                format!("{value:.decimals$}")
            } else {
                format!("{value:.6}").trim_end_matches('0').trim_end_matches('.').to_owned()
            };
            Control::Slider { value, fraction }
        }
        Field::Switch { get, .. } => Control::Switch(shown.map_or_else(get, |i| i != 0)),
        Field::Stepper { names, get, .. } => {
            let index = shown.unwrap_or_else(get).min(names.len() - 1);
            Control::Stepper { value: names[index].to_owned(), index, count: names.len() }
        }
        Field::Key(meta) => {
            let text = if listening {
                "Press a key".to_owned()
            } else {
                meta.map_or_else(String::new, |m| mnk::format_binding(m.key))
            };
            Control::Key { text, listening }
        }
        Field::Reset => Control::Button("Reset".to_owned()),
    }
}

fn default_key(meta: &mnk::ControlMeta) -> &'static str {
    if meta.default_text == "none" { "(unbound)" } else { meta.default_text }
}

pub(super) fn default_text(id: Id) -> String {
    match entry(id).2 {
        Field::Slider { default, decimals, .. } => format!("{default:.decimals$}"),
        Field::Switch { default, .. } => if default { "On" } else { "Off" }.to_owned(),
        Field::Stepper { default, names, .. } => names[default].to_owned(),
        Field::Key(Some(meta)) => default_key(meta).to_owned(),
        Field::Key(None) | Field::Reset => String::new(),
    }
}

pub(super) fn is_default(id: Id) -> bool {
    // An inactive store has no saved choices to mark as changed.
    if !mnk::enabled() {
        return true;
    }
    match entry(id).2 {
        Field::Slider { default, get, .. } => get() == default,
        Field::Switch { default, get, .. } => get() == default,
        Field::Stepper { default, get, .. } => get() == default,
        Field::Key(Some(meta)) => mnk::format_binding(meta.key) == default_key(meta),
        Field::Key(None) | Field::Reset => true,
    }
}

pub(super) fn next_start(id: Id) -> bool {
    id == Id::PromptStyle || (id == Id::VehicleAutoCenter && !crate::vehicle::auto_center_hook_active())
}

/// The step shown differs from the one this run started with.
pub(super) fn waits_for_start(id: Id, shown: Option<usize>) -> bool {
    let Some((prompts, auto_center)) = mnk::started_with() else { return false };
    let started = if id == Id::PromptStyle { prompts as usize } else { auto_center as usize };
    next_start(id) && shown.unwrap_or_else(|| index(id)) != started
}

pub(super) fn active() -> Result<(), &'static str> {
    mnk::enabled().then_some(()).ok_or("Keyboard and mouse controls are off.")
}

fn save(id: Id, edit: impl FnOnce() -> Save) -> Result<(), String> {
    if fixed(id).is_some() {
        return Err("The environment fixes this value.".into());
    }
    if let Err(reason) = active() {
        tracing::warn!(?id, reason, "mouse and keyboard controls unavailable");
        return Err(reason.to_owned());
    }
    edit().map(|_| ()).map_err(|error| {
        tracing::warn!(?id, %error, file = ?mnk::bindings_path(), "could not save mouse and keyboard controls");
        "Could not save the change to bindings.ini.".to_owned()
    })
}

pub(super) fn apply(id: Id, index: usize) -> Result<(), String> {
    save(id, || match entry(id).2 {
        Field::Slider { steps, set, .. } if index < steps.len() => set(steps[index]),
        Field::Switch { set, .. } if index < 2 => set(index != 0),
        Field::Stepper { names, set, .. } if index < names.len() => set(index),
        _ => Err(format!("invalid step {index}")),
    })
}

pub(super) fn reset(id: Id) -> Result<(), String> {
    save(id, || match entry(id).2 {
        Field::Slider { default, set, .. } => set(default),
        Field::Switch { default, set, .. } => set(default),
        Field::Stepper { default, set, .. } => set(default),
        Field::Key(Some(meta)) => mnk::reset_binding(meta),
        Field::Key(None) => Err("unknown key binding".to_owned()),
        Field::Reset => mnk::reset_defaults(),
    })
}

pub(super) fn bind(id: usize, vk: Option<u8>) -> Result<(), String> {
    save(Id::Bind(id), || {
        let meta = mnk::CONTROLS.get(id).ok_or("unknown key binding")?;
        mnk::set_binding(meta.key, vk)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{env, fs, path::Path, process, thread};

    // The live store is initialized once per process. Give each test a fresh one and a private file.
    fn isolated(initial: Option<&str>, check: impl FnOnce(&Path)) {
        const CHILD: &str = "LARP_TEST_MENU_CONTROLS";
        if let Some(root) = env::var_os(CHILD) {
            let root = PathBuf::from(root);
            let path = root.join("bindings.ini");
            assert_eq!(root.parent(), Some(env::temp_dir().as_path()));
            assert_eq!(env::var_os("LARP_MNK_BINDINGS").as_deref(), Some(path.as_os_str()));
            check(&path);
            return;
        }
        let current = thread::current();
        let test = current.name().unwrap();
        let name = test.rsplit("::").next().unwrap();
        let root = env::temp_dir().join(format!("larp-controls-{}-{name}", process::id()));
        fs::create_dir(&root).unwrap();
        let path = root.join("bindings.ini");
        if let Some(text) = initial {
            fs::write(&path, text).unwrap();
        }
        let output = process::Command::new(env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture"])
            .env(CHILD, &root)
            .env_remove("LARP_PROMPTS")
            .env("LARP_MNK", "1")
            .env("LARP_MNK_BINDINGS", &path)
            .env("LARP_DATA_DIR", &root)
            .output();
        fs::remove_dir_all(root).unwrap();
        let output = output.unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed;"),
            "{stdout}{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn edits_and_resets_use_the_live_defaults() {
        isolated(None, |path| {
            active().unwrap();
            assert_eq!(mnk::bindings_path().as_deref(), Some(path));
            for id in [
                Id::AimSensitivity, Id::StickSensitivity, Id::InvertY, Id::SprintMode, Id::KeyboardDriving,
                Id::VehicleAutoCenter, Id::NativeActions, Id::WheelWeaponSwitch, Id::AutoPadLayout, Id::PromptStyle,
            ] {
                let original = control(id, None, false);
                assert!(is_default(id), "{id:?}");
                assert!(!waits_for_start(id, None), "{id:?}");
                let next = (index(id) + 1) % count(id);
                assert_eq!(waits_for_start(id, Some(next)), next_start(id));
                let preview = control(id, Some(next), false);
                assert_ne!(preview, original);
                assert!(is_default(id));
                apply(id, next).unwrap();
                assert!(!is_default(id));
                assert_eq!(index(id), next);
                assert_eq!(control(id, None, false), preview);
                reset(id).unwrap();
                assert_eq!(control(id, None, false), original);
            }
            for (i, meta) in mnk::CONTROLS.iter().enumerate() {
                assert!(is_default(Id::Bind(i)), "{}", meta.key);
                assert_eq!(default_text(Id::Bind(i)), mnk::format_binding(meta.key));
            }
            let i = mnk::CONTROLS.iter().position(|m| m.key == "A").unwrap();
            bind(i, Some(6)).unwrap();
            assert_eq!(control(Id::Bind(i), None, false), Control::Key { text: "Mouse5".into(), listening: false });
            assert_eq!(control(Id::Bind(i), None, true), Control::Key { text: "Press a key".into(), listening: true });
            assert!(!is_default(Id::Bind(i)));
            let confirm = || mnk::bound_keys().into_iter()
                .find(|(button, _)| *button == larp_core::pad::PadControl::A)
                .map(|(_, keys)| keys).unwrap_or_default();
            assert_eq!(confirm(), [6]);
            bind(i, None).unwrap();
            assert_eq!(mnk::format_binding("A"), "(unbound)");
            assert!(confirm().is_empty());
            apply(Id::InvertY, 1).unwrap();
            reset(Id::Bind(i)).unwrap();
            assert_eq!(mnk::format_binding("A"), "Shift, Enter");
            assert_eq!(confirm(), [16, 13]);
            assert!(mnk::invert_y());
            reset(Id::ResetDefaults).unwrap();
            assert!(!mnk::invert_y());
        });
    }

    #[test]
    fn a_style_loaded_at_startup_is_not_waiting_for_the_next_start() {
        isolated(Some("MoveUp = W\nPrompts = keys\n"), |_| {
            assert!(!is_default(Id::PromptStyle));
            assert!(!waits_for_start(Id::PromptStyle, None));
            reset(Id::PromptStyle).unwrap();
            assert!(is_default(Id::PromptStyle) && waits_for_start(Id::PromptStyle, None));
        });
    }

    #[test]
    fn resetting_everything_keeps_the_icon_style_the_environment_covers() {
        isolated(Some("MoveUp = W\nPrompts = keys\nInvertY = 1\n"), |path| {
            // SAFETY: this child process runs just this test.
            unsafe { env::set_var("LARP_PROMPTS", "playstation") };
            reset(Id::ResetDefaults).unwrap();
            assert!(!mnk::invert_y());
            assert_eq!(mnk::prompt_mode(), mnk::PromptMode::Keys);
            assert!(fs::read_to_string(path).unwrap().contains("Prompts = keys"));
        });
    }

    #[test]
    fn off_step_sensitivity_survives_previews_and_failed_saves() {
        let ini = "MoveUp = W\nAimSensitivity = 0.00153\nSensitivity = 0.211\n";
        isolated(Some(ini), |path| {
            assert_eq!(AIM_SENS_STEPS[index(Id::AimSensitivity)], 0.0015);
            assert_eq!(STICK_SENS_STEPS[index(Id::StickSensitivity)], 0.220);
            assert!(!is_default(Id::AimSensitivity));
            let Control::Slider { value, .. } = control(Id::AimSensitivity, None, false) else { panic!() };
            assert_eq!(value, "0.00153");
            assert_eq!(fs::read_to_string(path).unwrap(), ini);

            let blocker = path.with_extension("ini.new");
            fs::create_dir(&blocker).unwrap();
            assert!(reset(Id::AimSensitivity).is_err());
            fs::remove_dir(blocker).unwrap();
            assert_eq!(mnk::aim_sensitivity(), 0.00153);
            fs::write(path, "MoveUp = bad key").unwrap();
            assert!(apply(Id::InvertY, 1).is_err());
            assert_eq!(fs::read_to_string(path).unwrap(), "MoveUp = bad key");
            assert!(!mnk::invert_y());
        });
    }

    #[test]
    fn inactive_store_refuses_edits() {
        isolated(Some("Enabled = 0\n"), |path| {
            let reason = active().unwrap_err();
            assert!(is_default(Id::Bind(0)));
            assert_eq!(apply(Id::InvertY, 1).unwrap_err(), reason);
            assert_eq!(bind(0, None).unwrap_err(), reason);
            assert_eq!(reset(Id::ResetDefaults).unwrap_err(), reason);
            assert_eq!(fs::read_to_string(path).unwrap(), "Enabled = 0\n");
        });
    }
}
