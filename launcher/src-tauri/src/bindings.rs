use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::settings;

pub const ACTION_KEYS: &[&str] = &[
    "MoveUp",
    "MoveDown",
    "MoveLeft",
    "MoveRight",
    "Sprint",
    "RT",
    "LT",
    "A",
    "B",
    "X",
    "Y",
    "LB",
    "RB",
    "LS",
    "RS",
    "Menu",
    "View",
    "DpadUp",
    "DpadDown",
    "DpadLeft",
    "DpadRight",
    "Headlights",
    "QuickThrow",
    "SwitchShoulder",
    "Dive",
    "VehicleAim",
    "Horn",
    "Handbrake",
    "AircraftYawLeft",
    "AircraftYawRight",
    "AircraftPitchForward",
    "AircraftPitchBack",
    "AircraftGear",
    "Focus",
    "RightStickMouse",
    "LookUp",
    "LookDown",
    "LookLeft",
    "LookRight",
];

/// These actions have one runtime slot. Older lists use their first key in game.
pub const SINGLE_KEY_ACTIONS: &[&str] = &[
    "Headlights",
    "QuickThrow",
    "SwitchShoulder",
    "Dive",
    "VehicleAim",
    "Horn",
    "Handbrake",
    "AircraftYawLeft",
    "AircraftYawRight",
    "AircraftGear",
    "RightStickMouse",
];

/// Newer native/vehicle/minigame action keys whose defaults are filled in when
/// loading an older `bindings.ini` that didn't mention them at all.
const BACKFILL_ACTIONS: &[&str] = &[
    "Headlights",
    "QuickThrow",
    "SwitchShoulder",
    "Dive",
    "VehicleAim",
    "Horn",
    "Handbrake",
    "AircraftYawLeft",
    "AircraftYawRight",
    "AircraftPitchForward",
    "AircraftPitchBack",
    "AircraftGear",
    "Focus",
    "RightStickMouse",
];

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Source {
    pub path: PathBuf,
    // None distinguishes a missing file from an existing empty one.
    pub digest: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct BindingsPayload {
    pub source: Source,
    pub bindings: Option<Bindings>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Bindings {
    /// The Keybinds tab has no master switch. Preserve the user's INI setting.
    pub enabled: bool,
    pub sensitivity: f32,
    pub native_aim: bool,
    pub aim_sensitivity: f32,
    pub invert_y: bool,
    pub menu_mouse: bool,
    pub prompts: String,
    pub keyboard_driving: bool,
    pub vehicle_auto_center: String,
    pub native_actions: bool,
    pub auto_pad_layout: bool,
    pub wheel_weapon_switch: bool,
    pub sprint_mode: String,
    pub keys: BTreeMap<String, Vec<String>>,
}

impl Default for Bindings {
    fn default() -> Self {
        let mut keys = BTreeMap::new();
        for &(action, list) in &[
            ("MoveUp", &["W"][..]),
            ("MoveDown", &["S"][..]),
            ("MoveLeft", &["A"][..]),
            ("MoveRight", &["D"][..]),
            // Default is empty because A = Shift, Enter maps Shift directly to
            // Run/Sprint on the Classic scheme without crouching.
            ("Sprint", &[][..]),
            ("RT", &["Mouse1"][..]),
            ("LT", &["Mouse2"][..]),
            ("A", &["Shift", "Enter"][..]),
            ("B", &["R", "Backspace"][..]),
            ("X", &["Space", "X"][..]),
            ("Y", &["F"][..]),
            ("LB", &["Tab"][..]),
            ("RB", &["Q", "Mouse5"][..]),
            ("LS", &["Ctrl"][..]),
            ("RS", &["C", "Mouse3"][..]),
            ("Menu", &["Esc"][..]),
            ("View", &["V"][..]),
            ("DpadUp", &["Up"][..]),
            ("DpadDown", &["Down"][..]),
            ("DpadLeft", &["Left"][..]),
            ("DpadRight", &["E", "Right"][..]),
            ("Headlights", &["H"][..]),
            ("QuickThrow", &["G"][..]),
            ("SwitchShoulder", &["X"][..]),
            ("Dive", &["Ctrl"][..]),
            ("VehicleAim", &["Mouse2"][..]),
            ("Horn", &["N"][..]),
            ("Handbrake", &["Space"][..]),
            ("AircraftYawLeft", &["Q"][..]),
            ("AircraftYawRight", &["E"][..]),
            ("AircraftPitchForward", &["Shift"][..]),
            ("AircraftPitchBack", &["Ctrl"][..]),
            ("AircraftGear", &["G"][..]),
            ("Focus", &["CapsLock", "Mouse4"][..]),
            ("RightStickMouse", &["Alt"][..]),
            ("LookUp", &["I"][..]),
            ("LookDown", &["K"][..]),
            ("LookLeft", &["J"][..]),
            ("LookRight", &["L"][..]),
        ] {
            keys.insert(
                action.to_owned(),
                list.iter().map(|s| (*s).to_owned()).collect(),
            );
        }
        Self {
            enabled: true,
            sensitivity: 0.135,
            native_aim: true,
            aim_sensitivity: 0.0015,
            invert_y: false,
            menu_mouse: true,
            prompts: "auto".to_owned(),
            keyboard_driving: true,
            vehicle_auto_center: "auto".to_owned(),
            native_actions: true,
            auto_pad_layout: true,
            wheel_weapon_switch: true,
            sprint_mode: "tap".to_owned(),
            keys,
        }
    }
}

const FILE: &str = "bindings.ini";
const CHANGED: &str = "bindings-changed";

/// Keep using a fallback created while the game folder was read-only, even
/// after it becomes writable. A file in the game folder still takes priority.
fn default_path(game_dir: &Path, data_dir: &Path) -> PathBuf {
    let in_game = game_dir.join(FILE);
    if data_dir.as_os_str().is_empty() {
        return in_game;
    }
    let in_data = data_dir.join(FILE);
    match fs::metadata(&in_game) {
        // A directory blocks both loading and creating the default file.
        Ok(meta) if meta.is_dir() => in_data,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound && in_data.is_file() => in_data,
        _ => in_game,
    }
}

// A moved installation may leave a stale pinned file (#311). Only a confirmed
// missing file can fall back. Let the caller report any access errors.
pub fn use_configured(bindings: &Path) -> bool {
    !bindings.as_os_str().is_empty() && !matches!(bindings.try_exists(), Ok(false))
}

pub fn resolve_path(bindings: &Path, game_dir: &Path, data_dir: &Path, base: &Path) -> PathBuf {
    if use_configured(bindings) {
        return bindings.to_owned();
    }
    if !game_dir.as_os_str().is_empty() {
        return default_path(game_dir, data_dir);
    }
    base.join(FILE)
}

/// Play, Save and Reset can fall back only when creating a missing default.
/// Never redirect an explicit path or hide a validation or existing-file error.
pub fn write_resolved<T>(
    bindings: &Path,
    game_dir: &Path,
    data_dir: &Path,
    base: &Path,
    expected: Option<&Source>,
    write: impl Fn(&Path) -> Result<T>,
) -> Result<T> {
    let target = resolve_path(bindings, game_dir, data_dir, base);
    if let Some(source) = expected {
        ensure!(target == source.path, CHANGED);
    }
    let error = match write(&target) {
        Ok(payload) => return Ok(payload),
        Err(error) => error,
    };
    let default_in_game = !use_configured(bindings)
        && !game_dir.as_os_str().is_empty()
        && !data_dir.as_os_str().is_empty()
        && target == game_dir.join(FILE)
        && expected.is_none_or(|source| source.digest.is_none());
    let fallback = data_dir.join(FILE);
    if !default_in_game
        || fallback == target
        || !error.chain().any(|cause| cause.is::<std::io::Error>())
        || !matches!(target.try_exists(), Ok(false))
    {
        return Err(error);
    }
    // A newly created fallback must never be overwritten with the old draft.
    write(&fallback).map_err(|second| if second.to_string() == CHANGED { second } else { error })
}

fn parse_flag(input: &str) -> Option<bool> {
    match input.trim().to_ascii_lowercase().as_str() {
        "1" | "on" | "true" | "yes" => Some(true),
        "0" | "off" | "false" | "no" => Some(false),
        _ => None,
    }
}

fn is_unbound(input: &str) -> bool {
    matches!(
        input.trim().to_ascii_lowercase().as_str(),
        "" | "none" | "unbound" | "off"
    )
}

fn normalize_sprint_mode(input: &str) -> Option<&'static str> {
    match input.trim().to_ascii_lowercase().as_str() {
        "click" => Some("click"),
        "hold" | "holdls" => Some("hold"),
        "tap" | "tapa" => Some("tap"),
        "holda" => Some("holda"),
        _ => None,
    }
}

fn normalize_prompts(input: &str) -> Option<&'static str> {
    match input.trim().to_ascii_lowercase().as_str() {
        "auto" => Some("auto"),
        "keys" | "keycaps" | "keyboard" | "kb" => Some("keys"),
        "xbox" => Some("xbox"),
        "playstation" | "ps" | "dualsense" => Some("playstation"),
        _ => None,
    }
}

fn normalize_auto_center(input: &str) -> Option<&'static str> {
    match input.trim().to_ascii_lowercase().as_str() {
        "auto" | "delay" | "pc" => Some("auto"),
        "0" | "off" | "false" | "no" | "never" => Some("off"),
        "1" | "on" | "true" | "yes" | "stock" => Some("on"),
        _ => None,
    }
}

pub fn normalize_key(token: &str) -> Result<String> {
    let trimmed = token.trim();
    ensure!(!trimmed.is_empty(), "Key binding cannot be empty");
    let upper = trimmed.to_ascii_uppercase();
    if upper.len() == 1 && upper.as_bytes()[0].is_ascii_alphanumeric() {
        return Ok(upper);
    }
    if let Some(hex) = upper.strip_prefix("0X") {
        let code = u8::from_str_radix(hex, 16)
            .with_context(|| format!("Invalid hex virtual key code: {trimmed}"))?;
        ensure!(
            code > 0 && code < 255,
            "Virtual key code must be between 0x01 and 0xFE: {trimmed}"
        );
        return Ok(format!("0x{code:02X}"));
    }
    if let Some(rest) = upper.strip_prefix('F')
        && let Ok(n) = rest.parse::<u8>()
        && (1..=12).contains(&n)
    {
        return Ok(format!("F{n}"));
    }
    if let Some(rest) = upper.strip_prefix("NUMPAD").or_else(|| upper.strip_prefix("NUM"))
        && rest.len() == 1
        && rest.as_bytes()[0].is_ascii_digit()
    {
        return Ok(format!("Num{rest}"));
    }
    // The game's punctuation names (it writes them when a key is rebound in
    // game, F10): kept as virtual key codes, as the Controls tab records them.
    if let Some(code) = punctuation_vk(&upper) {
        return Ok(format!("0x{code:02X}"));
    }
    // Every name the game reads (crates/larp-hle gameinput/mnk.rs `key`).
    let named = match upper.as_str() {
        "MOUSE1" | "LMB" | "LEFTMOUSE" => "Mouse1",
        "MOUSE2" | "RMB" | "RIGHTMOUSE" => "Mouse2",
        "MOUSE3" | "MMB" => "Mouse3",
        "MOUSE4" | "MB4" | "XBUTTON1" => "Mouse4",
        "MOUSE5" | "MB5" | "XBUTTON2" => "Mouse5",
        "WHEELUP" => "WheelUp",
        "WHEELDOWN" => "WheelDown",
        "BACKSPACE" | "BKSP" | "BACK" => "Backspace",
        "TAB" => "Tab",
        "ENTER" | "RETURN" => "Enter",
        "SHIFT" => "Shift",
        "LSHIFT" | "LEFT_SHIFT" | "LEFTSHIFT" => "LShift",
        "RSHIFT" | "RIGHT_SHIFT" | "RIGHTSHIFT" => "RShift",
        "CTRL" | "CONTROL" => "Ctrl",
        "LCTRL" | "LCONTROL" | "LEFT_CTRL" | "LEFTCTRL" => "LCtrl",
        "RCTRL" | "RCONTROL" | "RIGHT_CTRL" | "RIGHTCTRL" => "RCtrl",
        "ALT" | "MENU" => "Alt",
        "LALT" | "LMENU" | "LEFT_ALT" | "LEFTALT" => "LAlt",
        "RALT" | "RMENU" | "RIGHT_ALT" | "RIGHTALT" => "RAlt",
        "CAPSLOCK" | "CAPS" => "CapsLock",
        "ESC" | "ESCAPE" => "Esc",
        "SPACE" | "SPACEBAR" => "Space",
        "PAGEUP" | "PGUP" => "PageUp",
        "PAGEDOWN" | "PGDN" => "PageDown",
        "END" => "End",
        "HOME" => "Home",
        "INSERT" | "INS" => "Insert",
        "DELETE" | "DEL" => "Delete",
        "LEFT" | "ARROW_LEFT" => "Left",
        "UP" | "ARROW_UP" => "Up",
        "RIGHT" | "ARROW_RIGHT" => "Right",
        "DOWN" | "ARROW_DOWN" => "Down",
        _ => bail!("Unsupported key binding: {trimmed}"),
    };
    Ok(named.to_owned())
}

/// The virtual key code of a punctuation key by the game's name for it.
fn punctuation_vk(upper: &str) -> Option<u8> {
    Some(match upper {
        "SEMICOLON" => 0xBA,
        "EQUALS" | "PLUS" => 0xBB,
        "COMMA" => 0xBC,
        "MINUS" => 0xBD,
        "PERIOD" | "DOT" => 0xBE,
        "SLASH" => 0xBF,
        "GRAVE" | "TILDE" => 0xC0,
        "LBRACKET" => 0xDB,
        "BACKSLASH" => 0xDC,
        "RBRACKET" => 0xDD,
        "QUOTE" | "APOSTROPHE" => 0xDE,
        _ => return None,
    })
}

/// Older action names the game still reads.
const ACTION_ALIASES: &[(&str, &str)] = &[
    ("quick_throw", "QuickThrow"),
    ("switch_shoulder", "SwitchShoulder"),
    ("vehicle_aim", "VehicleAim"),
    ("aircraft_yaw_left", "AircraftYawLeft"),
    ("YawLeft", "AircraftYawLeft"),
    ("aircraft_yaw_right", "AircraftYawRight"),
    ("YawRight", "AircraftYawRight"),
    ("aircraft_gear", "AircraftGear"),
    ("LandingGear", "AircraftGear"),
    ("right_stick_mouse", "RightStickMouse"),
];

fn canonical_action(name: &str) -> Option<&'static str> {
    ACTION_KEYS
        .iter()
        .copied()
        .find(|candidate| candidate.eq_ignore_ascii_case(name))
        .or_else(|| {
            ACTION_ALIASES
                .iter()
                .find(|(alias, _)| alias.eq_ignore_ascii_case(name))
                .map(|&(_, action)| action)
        })
}

pub fn parse(text: &str) -> Result<Bindings> {
    parse_with_extras(text, |_| {})
}

// The editor preserves hex spellings. For legacy layout detection they
// represent the same physical keys as the stock names in the runtime.
fn stock_key_name(key: &str) -> String {
    match key {
        "0x01" => "Mouse1",
        "0x02" => "Mouse2",
        "0x04" => "Mouse3",
        "0x05" => "Mouse4",
        "0x06" => "Mouse5",
        "0x08" => "Backspace",
        "0x09" => "Tab",
        "0x0D" => "Enter",
        "0x10" => "Shift",
        "0x11" => "Ctrl",
        "0x12" => "Alt",
        "0x14" => "CapsLock",
        "0x1B" => "Esc",
        "0x20" => "Space",
        "0x25" => "Left",
        "0x26" => "Up",
        "0x27" => "Right",
        "0x28" => "Down",
        _ => {
            if let Some(hex) = key.strip_prefix("0x")
                && let Ok(vk @ b'A'..=b'Z') = u8::from_str_radix(hex, 16)
            {
                return char::from(vk).to_string();
            }
            key
        }
    }.to_owned()
}

fn parse_with_extras(text: &str, mut keep: impl FnMut(&str)) -> Result<Bindings> {
    let defaults = Bindings::default();
    let mut b = Bindings {
        enabled: defaults.enabled,
        // What the game uses for a file without the line (not the default file's values).
        sensitivity: 0.045,
        native_aim: true,
        aim_sensitivity: 0.0015,
        invert_y: false,
        menu_mouse: true,
        prompts: defaults.prompts.clone(),
        keyboard_driving: defaults.keyboard_driving,
        vehicle_auto_center: defaults.vehicle_auto_center.clone(),
        native_actions: defaults.native_actions,
        auto_pad_layout: defaults.auto_pad_layout,
        wheel_weapon_switch: defaults.wheel_weapon_switch,
        sprint_mode: "tap".to_owned(),
        keys: ACTION_KEYS
            .iter()
            .map(|&k| (k.to_owned(), Vec::new()))
            .collect(),
    };
    let mut explicit_layout = false;
    let mut sprint_mode_set = false;
    let mut sensitivity_set = false;
    let mut seen_actions = std::collections::HashSet::<&'static str>::new();
    for (idx, raw_line) in text.trim_start_matches('\u{FEFF}').lines().enumerate() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            keep(raw_line);
            continue;
        }
        let line_no = idx + 1;
        let Some((lhs, rhs)) = line.split_once('=') else {
            bail!("bindings.ini line {line_no}: expected Key = Value");
        };
        let key = lhs.trim();
        let val = rhs.trim();
        if key.eq_ignore_ascii_case("Enabled") {
            b.enabled = parse_flag(val)
                .with_context(|| format!("bindings.ini line {line_no}: invalid Enabled"))?;
            continue;
        }
        if key.eq_ignore_ascii_case("Sensitivity") {
            let parsed: f32 = val
                .parse()
                .ok()
                .filter(|v: &f32| v.is_finite() && *v > 0.0)
                .with_context(|| format!("bindings.ini line {line_no}: invalid Sensitivity"))?;
            b.sensitivity = parsed;
            sensitivity_set = true;
            continue;
        }
        if key.eq_ignore_ascii_case("AimSensitivity") || key.eq_ignore_ascii_case("MouseSensitivity") {
            let parsed: f32 = val
                .parse()
                .ok()
                .filter(|v: &f32| v.is_finite() && *v > 0.0)
                .with_context(|| format!("bindings.ini line {line_no}: invalid AimSensitivity"))?;
            b.aim_sensitivity = parsed;
            continue;
        }
        if key.eq_ignore_ascii_case("NativeAim") {
            b.native_aim = parse_flag(val)
                .with_context(|| format!("bindings.ini line {line_no}: invalid NativeAim"))?;
            continue;
        }
        if key.eq_ignore_ascii_case("InvertY") {
            b.invert_y = parse_flag(val)
                .with_context(|| format!("bindings.ini line {line_no}: invalid InvertY"))?;
            continue;
        }
        if key.eq_ignore_ascii_case("MenuMouse") {
            b.menu_mouse = parse_flag(val)
                .with_context(|| format!("bindings.ini line {line_no}: invalid MenuMouse"))?;
            continue;
        }
        if key.eq_ignore_ascii_case("Prompts") {
            b.prompts = normalize_prompts(val)
                .with_context(|| format!("bindings.ini line {line_no}: invalid Prompts"))?
                .to_owned();
            continue;
        }
        if key.eq_ignore_ascii_case("KeyboardDriving") || key.eq_ignore_ascii_case("keyboard_driving") {
            b.keyboard_driving = parse_flag(val)
                .with_context(|| format!("bindings.ini line {line_no}: invalid KeyboardDriving"))?;
            continue;
        }
        if key.eq_ignore_ascii_case("VehicleAutoCenter") || key.eq_ignore_ascii_case("vehicle_auto_center") {
            b.vehicle_auto_center = normalize_auto_center(val)
                .with_context(|| format!("bindings.ini line {line_no}: invalid VehicleAutoCenter"))?
                .to_owned();
            continue;
        }
        if key.eq_ignore_ascii_case("AutoPadLayout") || key.eq_ignore_ascii_case("auto_pad_layout") {
            explicit_layout = true;
            b.auto_pad_layout = parse_flag(val)
                .with_context(|| format!("bindings.ini line {line_no}: invalid AutoPadLayout"))?;
            continue;
        }
        if key.eq_ignore_ascii_case("NativeActions") || key.eq_ignore_ascii_case("native_actions") {
            b.native_actions = parse_flag(val)
                .with_context(|| format!("bindings.ini line {line_no}: invalid NativeActions"))?;
            continue;
        }
        if key.eq_ignore_ascii_case("WheelWeaponSwitch") || key.eq_ignore_ascii_case("wheel_weapon_switch") {
            b.wheel_weapon_switch = parse_flag(val)
                .with_context(|| format!("bindings.ini line {line_no}: invalid WheelWeaponSwitch"))?;
            continue;
        }
        if key.eq_ignore_ascii_case("SprintMode") {
            sprint_mode_set = true;
            b.sprint_mode = normalize_sprint_mode(val)
                .with_context(|| format!("bindings.ini line {line_no}: invalid SprintMode"))?
                .to_owned();
            continue;
        }
        // The game skips unknown settings. Keep them for newer versions and mods.
        let Some(action) = canonical_action(key) else {
            keep(raw_line);
            continue;
        };
        seen_actions.insert(action);
        let entry = b.keys.entry(action.to_owned()).or_default();
        // The game uses the last assignment for single-key actions. Combining
        // an alias with its replacement would produce an unreadable key list.
        if SINGLE_KEY_ACTIONS.contains(&action) {
            entry.clear();
        }
        // An unbound row adds no key. Only single-key actions clear earlier rows.
        if is_unbound(val) {
            continue;
        }
        for part in val.split(',') {
            if is_unbound(part) {
                continue;
            }
            let norm = normalize_key(part)
                .with_context(|| format!("bindings.ini line {line_no}: invalid key"))?;
            if !entry.iter().any(|k| k.eq_ignore_ascii_case(&norm)) {
                entry.push(norm);
            }
        }
    }
    // Match startup recovery without filling intentional gaps in custom maps.
    if seen_actions.is_empty() && b.enabled {
        if !sensitivity_set {
            b.sensitivity = defaults.sensitivity;
        }
        if !sprint_mode_set {
            b.sprint_mode = defaults.sprint_mode;
        }
        b.keys = defaults.keys;
        return Ok(b);
    }
    // Backfill newly added native/vehicle/minigame action defaults when reading
    // an older bindings.ini that never specified them.
    // Existing files can already use N for a different action. Keep that
    // key and serialize Horn = none instead of masking it on the next save.
    let horn_key_taken = b.keys.values().flatten().any(|key| key == "N" || key == "0x4E");
    // The game reads a missing Focus line as CapsLock alone. Never add the
    // default file's Mouse4 to Focus when the file gives it to another action.
    let focus_mouse_taken = b.keys.values().flatten().any(|key| key == "Mouse4" || key == "0x05");
    let pitch_explicit = seen_actions.contains("AircraftPitchForward") || seen_actions.contains("AircraftPitchBack");
    for &action in BACKFILL_ACTIONS {
        if pitch_explicit && matches!(action, "AircraftPitchForward" | "AircraftPitchBack") {
            continue;
        }
        if action == "Horn" && horn_key_taken {
            continue;
        }
        if !seen_actions.contains(action)
            && let Some(def_keys) = defaults.keys.get(action)
        {
            let mut keys = def_keys.clone();
            if action == "Focus" && focus_mouse_taken {
                keys.retain(|key| key != "Mouse4");
            }
            b.keys.insert(action.to_owned(), keys);
        }
    }
    // Match runtime migration before an unrelated launcher edit can persist
    // an implicit choice. A missing Focus line is CapsLock alone in game.
    if !explicit_layout && !seen_actions.is_empty() {
        b.auto_pad_layout = seen_actions.contains("Focus") && defaults.keys.iter().all(|(action, stock)| {
            let mut effective = Vec::new();
            for key in &b.keys[action] {
                let key = stock_key_name(key);
                if !effective.contains(&key) {
                    effective.push(key);
                }
                if SINGLE_KEY_ACTIONS.contains(&action.as_str()) {
                    break;
                }
            }
            effective == *stock
        });
    }
    Ok(b)
}

pub fn validate_and_normalize(mut b: Bindings) -> Result<Bindings> {
    ensure!(
        b.sensitivity.is_finite() && b.sensitivity > 0.0 && b.sensitivity <= 5.0,
        "Stick sensitivity must be between 0.005 and 5.0"
    );
    ensure!(
        b.aim_sensitivity.is_finite() && (0.00005..=0.05).contains(&b.aim_sensitivity),
        "1:1 Aim sensitivity must be between 0.00005 and 0.05"
    );
    b.sprint_mode = normalize_sprint_mode(&b.sprint_mode)
        .context("Sprint mode must be click, hold, tap, or holda")?
        .to_owned();
    b.prompts = normalize_prompts(&b.prompts)
        .context("Prompts must be auto, keys, xbox, or playstation")?
        .to_owned();
    b.vehicle_auto_center = normalize_auto_center(&b.vehicle_auto_center)
        .context("Vehicle auto-center must be auto, off, or on")?
        .to_owned();

    let mut normalized_keys: BTreeMap<String, Vec<String>> = ACTION_KEYS
        .iter()
        .map(|&k| (k.to_owned(), Vec::new()))
        .collect();
    for (action, list) in b.keys {
        let Some(canon) = canonical_action(&action) else {
            bail!("Unknown keybind action '{action}'");
        };
        let mut out = Vec::new();
        for token in list {
            if is_unbound(&token) {
                continue;
            }
            let norm = normalize_key(&token)?;
            if !out
                .iter()
                .any(|existing: &String| existing.eq_ignore_ascii_case(&norm))
            {
                out.push(norm);
            }
        }
        // Keep old files editable on load, but never write a list the runtime rejects.
        ensure!(
            out.len() <= 1 || !SINGLE_KEY_ACTIONS.contains(&canon),
            "{canon} accepts only one key. Remove extra bindings before saving."
        );
        normalized_keys.insert(canon.to_owned(), out);
    }
    b.keys = normalized_keys;
    Ok(b)
}

pub fn format_ini(b: &Bindings) -> String {
    let mut out = String::new();
    out.push_str("# Edit while the game is closed, or live via F10 -> Key bindings.\n");
    out.push_str("# Multiple keys for one button are separated by commas. Mouse1 = left, Mouse2 = right.\n");
    out.push_str(&format!(
        "# These actions accept only one key each: {}\n",
        SINGLE_KEY_ACTIONS.join(", ")
    ));
    out.push_str("# A-Z, 0-9, named keys (CapsLock, Shift, Ctrl, Alt, Mouse1..5, WheelUp/WheelDown, F1..F12,\n");
    out.push_str("# Num0..Num9, Arrows), or Windows virtual key codes such as 0xA2.\n");
    out.push_str("# Live hotkeys: F5 = on-foot mode, F6 = cursor lock, F7 = first-person, F8 = auto-center, [/] = AimSensitivity\n");
    out.push_str("# Enabled = 0 disables VODKA's mouse and keyboard input.\n");
    out.push_str(&format!("Enabled = {}\n", u8::from(b.enabled)));
    out.push_str(&format!("Sensitivity = {}\n", b.sensitivity));
    out.push_str(&format!("NativeAim = {}\n", u8::from(b.native_aim)));
    out.push_str(&format!("AimSensitivity = {}\n", b.aim_sensitivity));
    out.push_str(&format!("InvertY = {}\n", u8::from(b.invert_y)));
    out.push_str(&format!("MenuMouse = {}\n", u8::from(b.menu_mouse)));
    out.push_str(&format!("Prompts = {}\n", b.prompts));
    out.push_str(&format!("KeyboardDriving = {}\n", u8::from(b.keyboard_driving)));
    out.push_str(&format!("VehicleAutoCenter = {}\n", b.vehicle_auto_center));
    out.push_str(&format!("NativeActions = {}\n", u8::from(b.native_actions)));
    out.push_str(&format!("AutoPadLayout = {}\n", u8::from(b.auto_pad_layout)));
    out.push_str(&format!("WheelWeaponSwitch = {}\n", u8::from(b.wheel_weapon_switch)));

    let write_action = |out: &mut String, action: &str, write_none: bool| {
        if let Some(list) = b.keys.get(action)
            && !list.is_empty()
        {
            out.push_str(&format!("{action} = {}\n", list.join(", ")));
        } else if write_none {
            out.push_str(&format!("{action} = none\n"));
        }
    };

    for action in [
        "Headlights",
        "QuickThrow",
        "SwitchShoulder",
        "Dive",
        "VehicleAim",
        "Horn",
        "Handbrake",
        "AircraftYawLeft",
        "AircraftYawRight",
        "AircraftPitchForward",
        "AircraftPitchBack",
        "AircraftGear",
        "Focus",
        "RightStickMouse",
    ] {
        write_action(&mut out, action, true);
    }

    for action in ["MoveUp", "MoveDown", "MoveLeft", "MoveRight"] {
        write_action(&mut out, action, false);
    }
    write_action(&mut out, "Sprint", true);
    out.push_str(&format!("SprintMode = {}\n", b.sprint_mode));
    for action in [
        "RT",
        "LT",
        "A",
        "B",
        "X",
        "Y",
        "LB",
        "RB",
        "LS",
        "RS",
        "Menu",
        "View",
        "DpadUp",
        "DpadDown",
        "DpadLeft",
        "DpadRight",
        "LookUp",
        "LookDown",
        "LookLeft",
        "LookRight",
    ] {
        write_action(&mut out, action, false);
    }
    out
}

fn read(path: &Path) -> Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("Reading {}", path.display())),
    }
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub fn load(path: &Path) -> Result<BindingsPayload> {
    let original = read(path)?;
    let source = Source {
        path: path.to_owned(),
        digest: original.as_deref().map(digest),
    };
    // A malformed file must still have a revision so Reset can repair it
    // without overwriting any subsequent edits.
    let parsed = original.as_deref().map(|bytes| parse(std::str::from_utf8(bytes)?)).transpose();
    Ok(match parsed {
        Ok(bindings) => BindingsPayload { source, bindings: Some(bindings.unwrap_or_default()), error: None },
        Err(error) => BindingsPayload { source, bindings: None, error: Some(format!("{error:#}")) },
    })
}

/// Only accept the exact bytes loaded in the editor. A missing source can
/// still be created in the fallback folder, but never over an existing file.
pub fn edit(path: &Path, expected: &Source, bindings: Option<Bindings>) -> Result<BindingsPayload> {
    let original = read(path)?;
    ensure!(original.as_deref().map(digest) == expected.digest, CHANGED);
    let original = original.as_deref().unwrap_or_default();
    // Preserve sections and unknown assignments from disk without exposing
    // arbitrary INI lines as writable fields in the frontend payload.
    let mut extras = String::new();
    let clean = if let Some(bindings) = bindings {
        let mut clean = validate_and_normalize(bindings)?;
        if !original.is_empty() {
            clean.enabled = parse_with_extras(std::str::from_utf8(original)?, |line| {
                extras.push_str(line);
                extras.push('\n');
            })?.enabled;
        }
        clean
    } else {
        // Reset keeps the on-disk switch even if other settings do not parse.
        let mut defaults = Bindings::default();
        if let Some(enabled) = scan_enabled(&String::from_utf8_lossy(original)) {
            defaults.enabled = enabled;
        }
        defaults
    };
    write_bindings(path, clean, &extras, expected.digest.as_deref())
}

pub fn create_defaults(path: &Path) -> Result<()> {
    write_bindings(path, Bindings::default(), "", None).map(|_| ())
}

fn write_bindings(path: &Path, clean: Bindings, extras: &str, expected: Option<&str>) -> Result<BindingsPayload> {
    let mut ini = format_ini(&clean);
    ini.push_str(extras);
    let staged = settings::stage_write(path, ini.as_bytes())?;
    if let Some(expected) = expected {
        // F10 writes from another process, outside the launcher's settings lock.
        settings::persist_staged(staged, path, || {
            ensure!(read(path)?.as_deref().map(digest).as_deref() == Some(expected), CHANGED);
            Ok(())
        })?;
    } else if let Err(error) = staged.persist_noclobber(path) {
        ensure!(error.error.kind() != std::io::ErrorKind::AlreadyExists && !path.is_file(), CHANGED);
        return Err(error).with_context(|| format!("Creating {}", path.display()));
    }
    Ok(BindingsPayload {
        source: Source { path: path.to_owned(), digest: Some(digest(ini.as_bytes())) },
        bindings: Some(clean),
        error: None,
    })
}

/// Lenient read of the `Enabled` switch (last valid line wins, like `parse`),
/// so a reset keeps it even when the rest of the file no longer parses.
fn scan_enabled(text: &str) -> Option<bool> {
    text.trim_start_matches('\u{FEFF}').lines().rev().find_map(|raw| {
        let (key, val) = raw.split('#').next().unwrap_or("").split_once('=')?;
        if key.trim().eq_ignore_ascii_case("Enabled") {
            parse_flag(val)
        } else {
            None
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn save(path: &Path, bindings: Bindings) -> Result<BindingsPayload> {
        edit(path, &load(path)?.source, Some(bindings))
    }

    fn reset(path: &Path) -> Result<BindingsPayload> {
        edit(path, &load(path)?.source, None)
    }

    #[test]
    fn invalid_utf8_can_be_reset_only_if_the_same_bytes_are_still_present() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("bindings.ini");
        fs::write(&path, b"Enabled = 0\n# \xff").unwrap();
        let broken = load(&path).unwrap();
        assert!(broken.bindings.is_none() && broken.error.is_some());
        fs::write(&path, b"Enabled = 0\n# \xfe").unwrap();
        assert_eq!(edit(&path, &broken.source, None).unwrap_err().to_string(), CHANGED);
        assert!(!reset(&path).unwrap().bindings.unwrap().enabled);
        assert!(load(&path).unwrap().error.is_none());
    }

    #[test]
    fn default_bindings_roundtrip_and_preserve_rockstar_pc_defaults() {
        let def = Bindings::default();
        let text = format_ini(&def);
        assert!(text.contains("Prompts = auto"));
        assert!(text.contains("KeyboardDriving = 1"));
        assert!(text.contains("VehicleAutoCenter = auto"));
        assert!(text.contains("NativeActions = 1"));
        assert!(text.contains("AutoPadLayout = 1"));
        assert!(text.contains("WheelWeaponSwitch = 1"));
        assert!(text.contains("Sprint = none"));
        assert!(text.contains("A = Shift, Enter"));
        assert!(text.contains("Enabled = 1"));
        let parsed = parse(&text).expect("default ini should parse cleanly");
        assert_eq!(parsed, def);
    }

    #[test]
    fn auto_pad_layout_round_trips_between_ini_and_launcher_without_changing_keys() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let keys = "LS = Shift\nA = Space, Enter\nB = Ctrl, Backspace\nX = R, X\n";
        fs::write(&path, keys).unwrap();
        let initial = load(&path).unwrap();
        let original = initial.bindings.unwrap();
        let mut ui = serde_json::to_value(&original).unwrap();
        assert_eq!(ui["autoPadLayout"], false);
        ui["invertY"] = true.into();
        let edited = serde_json::from_value(ui).unwrap();
        let saved = edit(&path, &initial.source, Some(edited)).unwrap().bindings.unwrap();
        assert!(!saved.auto_pad_layout);
        assert_eq!(saved.keys, original.keys);
        assert_eq!(load(&path).unwrap().bindings, Some(saved));
        assert!(fs::read_to_string(&path).unwrap().contains("\nAutoPadLayout = 0\n"));

        fs::write(&path, format!("AutoPadLayout = 1\nauto_pad_layout = Off\n{keys}")).unwrap();
        let mut current = load(&path).unwrap().bindings.unwrap();
        assert!(!current.auto_pad_layout);
        current.auto_pad_layout = true;
        save(&path, current).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert_eq!(text.matches("AutoPadLayout = ").count(), 1);
        assert!(!text.contains("auto_pad_layout"));
        assert_eq!(parse(&text).unwrap(), Bindings { auto_pad_layout: true, ..original });
        assert!(parse("AutoPadLayout = invalid").is_err());
        assert!(reset(&path).unwrap().bindings.unwrap().auto_pad_layout);
    }

    #[test]
    fn legacy_auto_layout_compares_keys_after_backfill_and_respects_explicit_choices() {
        let legacy = format_ini(&Bindings::default()).lines()
            .filter(|line| !["AutoPadLayout", "Horn", "AircraftPitch", "AircraftGear"]
                .iter().any(|name| line.starts_with(name)))
            .collect::<Vec<_>>().join("\n");
        let stock = legacy.replace("Shift, Enter", "0x10, Return").replace("Ctrl", "Control")
            .replace("MoveUp = W", "MoveUp = 0x57").replace("0.135", "0.2");
        assert!(parse(&stock).unwrap().auto_pad_layout);
        assert!(!parse(&format!("{stock}\nAutoPadLayout = 0")).unwrap().auto_pad_layout);
        for custom in [
            legacy.replace("B = R, Backspace", "B = C, Backspace"),
            legacy.replace("LS = Ctrl", "LS = none"),
            legacy.replace("MoveUp = W", "MoveUp = Z"),
            legacy.replace("SwitchShoulder = X", "SwitchShoulder = Z"),
            "A = Space\nB = Ctrl\nLS = Shift\nX = R".to_owned(),
        ] {
            assert!(!parse(&custom).unwrap().auto_pad_layout, "{custom}");
            assert!(!parse(&format!("{custom}\nAutoPadLayout = 0")).unwrap().auto_pad_layout);
            assert!(parse(&format!("{custom}\nauto_pad_layout = 1")).unwrap().auto_pad_layout);
        }
    }

    #[test]
    fn enabled_off_survives_load_save_and_reset() {
        // TrueKeys / input-mod users turn VODKA's mouse and keyboard off by
        // hand; saving from the Keybinds tab must not turn it back on.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bindings.ini");
        fs::write(&path, "\u{FEFF}Enabled = 0\nSensitivity = 0.2\nA = Enter\n").unwrap();

        let loaded = load(&path).unwrap();
        assert!(!loaded.bindings.as_ref().unwrap().enabled);

        // Simulate a Keybinds tab edit (the frontend sends the loaded object back).
        let payload = serde_json::to_value(&loaded.bindings).unwrap();
        assert_eq!(payload["enabled"], serde_json::Value::Bool(false));
        let mut edited: Bindings = serde_json::from_value(payload).unwrap();
        edited.keys.insert("B".to_owned(), vec!["R".to_owned()]);
        let saved = save(&path, edited).unwrap();
        assert!(!saved.bindings.unwrap().enabled);
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("\nEnabled = 0\n"), "{text}");
        let reloaded = load(&path).unwrap().bindings.unwrap();
        assert!(!reloaded.enabled);
        assert_eq!(reloaded.keys["A"], vec!["Enter"]);
        assert_eq!(reloaded.keys["B"], vec!["R"]);

        // Reset restores default keys but keeps the switch, even when the rest
        // of the file is broken.
        fs::write(&path, "\u{FEFF}Enabled = off\nA = NotAKey\n").unwrap();
        assert!(load(&path).unwrap().error.is_some());
        let reset_payload = reset(&path).unwrap();
        assert!(!reset_payload.bindings.as_ref().unwrap().enabled);
        assert_eq!(reset_payload.bindings.as_ref().unwrap().keys, Bindings::default().keys);
        assert!(!load(&path).unwrap().bindings.unwrap().enabled);

        // No file / no Enabled line keeps the default (on).
        let fresh = dir.path().join("fresh.ini");
        assert!(reset(&fresh).unwrap().bindings.unwrap().enabled);
        assert!(parse("A = Enter\n").unwrap().enabled);
        assert!(parse("Enabled = maybe\n").is_err());
        // The lenient scan follows parse's last-line-wins and skips comments.
        assert_eq!(scan_enabled("Enabled = 0\n# Enabled = 1\n"), Some(false));
        assert_eq!(scan_enabled("Enabled = 0\nenabled = on # x\n"), Some(true));
        assert_eq!(scan_enabled("Enabled = maybe\n"), None);
    }

    #[test]
    fn settings_only_files_restore_keys_without_overwriting_explicit_unbinds() {
        let recovered = parse("NativeAim = 0\n# no controls\n").unwrap();
        assert!(!recovered.native_aim);
        assert_eq!(recovered.sensitivity, 0.135);
        assert_eq!(parse(&format_ini(&recovered)).unwrap().sensitivity, 0.135);
        assert_eq!(parse("NativeAim = 0\nSensitivity = 0.09").unwrap().sensitivity, 0.09);
        assert_eq!(parse("NativeAim = 0\nA = none").unwrap().sensitivity, 0.045);
        assert_eq!(parse("Enabled = 0").unwrap().sensitivity, 0.045);
        assert_eq!(recovered.keys, Bindings::default().keys);
        assert_eq!(recovered.sprint_mode, Bindings::default().sprint_mode);
        assert_eq!(parse("SprintMode = click").unwrap().sprint_mode, "click");
        assert!(parse("Enabled = 0").unwrap().keys["A"].is_empty());
        assert!(parse("A = none").unwrap().keys["A"].is_empty());
        assert!(parse("MoveUp = Z").unwrap().keys["A"].is_empty());
    }

    #[test]
    fn aircraft_defaults_match_legacy_files_and_custom_bindings_roundtrip() {
        let defaults = Bindings::default();
        for b in [defaults, parse("MoveUp = Z\nMoveDown = S").unwrap()] {
            assert_eq!(b.keys["AircraftPitchForward"], ["Shift"]);
            assert_eq!(b.keys["AircraftPitchBack"], ["Ctrl"]);
            assert_eq!(b.keys["AircraftGear"], ["G"]);
            assert_eq!(parse(&format_ini(&b)).unwrap().keys, b.keys);
        }
        let custom = parse(
            "MoveUp = I, Z\nMoveDown = K\nAircraftPitchForward = Num8, LShift\nAircraftPitchForward = P\n\
             AircraftPitchBack = Num2\nLandingGear = P\naircraft_gear = Mouse5\nHorn = N",
        ).unwrap();
        assert_eq!(custom.keys["AircraftPitchForward"], ["Num8", "LShift", "P"]);
        assert_eq!(custom.keys["AircraftPitchBack"], ["Num2"]);
        assert_eq!(custom.keys["AircraftGear"], ["Mouse5"]);
        let saved = format_ini(&validate_and_normalize(custom.clone()).unwrap());
        assert_eq!(parse(&saved).unwrap(), custom);
        let partial = parse("AircraftPitchForward = Num8\nAircraftGear = none").unwrap();
        assert!(partial.keys["AircraftPitchBack"].is_empty());
        assert!(partial.keys["AircraftGear"].is_empty());
        assert_eq!(parse(&format_ini(&partial)).unwrap(), partial);
    }

    #[test]
    fn legacy_horn_does_not_take_an_existing_key() {
        for action in ["Y = n", "Y = 0x4e", "A = Shift, N", "Headlights = N"] {
            let parsed = parse(action).unwrap();
            assert!(parsed.keys["Horn"].is_empty());
            let saved = format_ini(&parsed);
            assert!(saved.contains("Horn = none"));
            assert_eq!(parse(&saved).unwrap().keys, parsed.keys);
        }
        assert_eq!(parse("Y = N\nHorn = P").unwrap().keys["Horn"], ["P"]);
        assert_eq!(parse("Y = N\nHorn = N").unwrap().keys["Horn"], ["N"]);
    }

    #[test]
    fn legacy_focus_does_not_take_an_existing_key() {
        // The game reads a file that has actions but no Focus line as
        // Focus = CapsLock only (crates/larp-hle gameinput/mnk.rs
        // `decode_bindings`: `focus: vec![0x14]`), so a Mouse4 that such a
        // file gives to another action does one thing in game. Saving writes
        // the Focus line, so loading must not add Mouse4 to it.
        for action in ["RB = Q, Mouse4", "LB = mouse4", "Y = 0x05", "Headlights = XButton1", "B = MB4"] {
            let parsed = parse(action).unwrap();
            assert_eq!(parsed.keys["Focus"], ["CapsLock"], "{action}");
            let saved = format_ini(&validate_and_normalize(parsed.clone()).unwrap());
            assert!(saved.contains("\nFocus = CapsLock\n"), "{action}: {saved}");
            assert_eq!(parse(&saved).unwrap().keys, parsed.keys, "{action}");
        }
        // An explicit choice is honoured, shared key included.
        assert_eq!(parse("RB = Mouse4\nFocus = Mouse4").unwrap().keys["Focus"], ["Mouse4"]);
        assert!(parse("RB = Mouse4\nFocus = none").unwrap().keys["Focus"].is_empty());
    }

    #[test]
    fn legacy_bindings_backfill_native_actions_without_clobbering_custom_keys() {
        let legacy = "Sensitivity = 0.12\nMoveUp = W\nA = Enter\nSprint = Shift\nSprintMode = click\n";
        let parsed = parse(legacy).expect("legacy ini should parse");
        assert_eq!(parsed.keys["A"], vec!["Enter"]);
        assert_eq!(parsed.keys["Sprint"], vec!["Shift"]);
        assert_eq!(parsed.sprint_mode, "click");
        assert!(parsed.native_actions);
        assert!(parsed.keyboard_driving);
        assert_eq!(parsed.keys["Headlights"], vec!["H"]);
        assert_eq!(parsed.keys["Horn"], vec!["N"]);
        assert_eq!(parsed.keys["Focus"], vec!["CapsLock", "Mouse4"]);
    }

    #[test]
    fn single_key_actions_remain_editable_but_cannot_save_multiple_keys() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bindings.ini");
        assert!(SINGLE_KEY_ACTIONS.contains(&"RightStickMouse"));
        for &action in SINGLE_KEY_ACTIONS {
            let original = format!("{action} = Alt, Z\nFocus = CapsLock, Mouse4\n");
            fs::write(&path, &original).unwrap();
            let mut b = load(&path).unwrap().bindings.unwrap();
            assert_eq!(b.keys[action], ["Alt", "Z"]);
            let error = save(&path, b.clone()).unwrap_err();
            assert!(error.to_string().contains(action));
            assert_eq!(fs::read_to_string(&path).unwrap(), original);

            b.keys
                .insert(action.to_owned(), vec!["z".into(), "Z".into()]);
            let mut fixed = save(&path, b).unwrap().bindings.unwrap();
            assert_eq!(fixed.keys[action], ["Z"]);
            assert_eq!(fixed.keys["Focus"], ["CapsLock", "Mouse4"]);
            fixed.keys.get_mut(action).unwrap().clear();
            save(&path, fixed).unwrap();
            assert!(load(&path).unwrap().bindings.unwrap().keys[action].is_empty());
        }
    }

    #[test]
    fn normalizes_named_alpha_and_hex_keys() {
        assert_eq!(normalize_key("w").unwrap(), "W");
        assert_eq!(normalize_key("mouse1").unwrap(), "Mouse1");
        assert_eq!(normalize_key("wheelup").unwrap(), "WheelUp");
        assert_eq!(normalize_key("capslock").unwrap(), "CapsLock");
        assert_eq!(normalize_key("f8").unwrap(), "F8");
        assert_eq!(normalize_key("numpad4").unwrap(), "Num4");
        assert_eq!(normalize_key("0xa2").unwrap(), "0xA2");
        assert!(normalize_key("0x00").is_err());
        assert!(normalize_key("0xFF").is_err());
        assert!(normalize_key("NotAKey").is_err());
    }

    #[test]
    fn editing_bindings_preserves_unknown_assignments_with_their_sections() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bindings.ini");
        fs::write(&path, "[Controls]\nA = Comma\n").unwrap();
        let mut edited = load(&path).unwrap().bindings.unwrap();
        edited.keys.insert("A".to_owned(), vec!["Enter".to_owned()]);
        let updated = "[Controls]\nEnabled = 0\nA = Comma\n[Plugin]\nCustom = 42 # keep\n";
        fs::write(&path, updated).unwrap();
        for _ in 0..2 {
            edited = save(&path, edited).unwrap().bindings.unwrap();
            assert!(!edited.enabled);
        }
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.ends_with("[Controls]\n[Plugin]\nCustom = 42 # keep\n"));
        assert_eq!(text.matches("Custom =").count(), 1);
        assert_eq!(load(&path).unwrap().bindings.unwrap().keys["A"], vec!["Enter"]);
    }

    #[test]
    fn legacy_aliases_preserve_overrides_and_unbound_actions() {
        let legacy = "keyboard_driving = off\nvehicle_auto_center = never\n\
                      native_actions = no\nwheel_weapon_switch = 0\n\
                      YawLeft = Q\nAircraftYawLeft = Z\nright_stick_mouse = none\n\
                      Focus = CapsLock\nFocus = Mouse4\n";
        let parsed = parse(legacy).unwrap();
        assert!(!parsed.keyboard_driving);
        assert_eq!(parsed.vehicle_auto_center, "off");
        assert!(!parsed.native_actions);
        assert!(!parsed.wheel_weapon_switch);
        assert_eq!(parsed.keys["AircraftYawLeft"], vec!["Z"]);
        assert!(parsed.keys["RightStickMouse"].is_empty());
        assert_eq!(parsed.keys["Focus"], vec!["CapsLock", "Mouse4"]);
        assert_eq!(parse(&format_ini(&parsed)).unwrap(), parsed);
    }

    #[test]
    fn reads_what_the_game_writes() {
        // Named keys and punctuation emitted by the in-game F10 menu.
        for name in [
            "Mouse1", "Mouse5", "WheelUp", "Backspace", "LShift", "RCtrl", "LAlt", "CapsLock", "Esc",
            "PageUp", "Insert", "Num0", "F12", "Semicolon", "Equals", "Comma", "Minus", "Period",
            "Slash", "Grave", "LBracket", "Backslash", "RBracket", "Quote", "0x7C",
        ] {
            assert!(normalize_key(name).is_ok(), "{name}");
        }
        assert_eq!(normalize_key("Comma").unwrap(), "0xBC");
        assert_eq!(normalize_key("tilde").unwrap(), "0xC0");
        assert_eq!(normalize_key("LBracket").unwrap(), "0xDB");
        assert_eq!(normalize_key("Quote").unwrap(), "0xDE");
        assert_eq!(normalize_key("LeftMouse").unwrap(), "Mouse1");
        assert_eq!(normalize_key("Spacebar").unwrap(), "Space");
        assert_eq!(normalize_key("LControl").unwrap(), "LCtrl");
        assert_eq!(normalize_key("arrow_up").unwrap(), "Up");

        // An older file: a section header, an unknown key and old names, as the game reads it.
        let legacy = "[Controls]\nMouseSensitivity = 0.002\nUnknownLegacyKey = 123\n\
                      YawLeft = Z\nquick_throw = Grave\nA = Shift, Comma\nLookUp = I\n";
        let parsed = parse(legacy).expect("legacy ini should parse");
        assert_eq!(parsed.aim_sensitivity, 0.002);
        assert_eq!(parsed.keys["AircraftYawLeft"], vec!["Z"]);
        assert_eq!(parsed.keys["QuickThrow"], vec!["0xC0"]);
        assert_eq!(parsed.keys["A"], vec!["Shift", "0xBC"]);
        assert_eq!(parsed.keys["LookUp"], vec!["I"]);
        assert_eq!(parse(&format_ini(&parsed)).unwrap(), parsed);
        assert!(parse("A = NotAKey\n").is_err());
        assert!(parse("just text\n").is_err());
    }

    #[test]
    fn settings_a_file_leaves_out_keep_the_games_defaults() {
        // The game (crates/larp-hle gameinput/mnk.rs `parse_bindings`) reads a
        // missing Sensitivity as 0.045 and a missing SprintMode as tap. Saving
        // writes both lines, so loading must not turn them into other values.
        let parsed = parse("MoveUp = W\nSprint = Shift\n").unwrap();
        assert_eq!(parsed.sensitivity, 0.045);
        assert_eq!(parsed.sprint_mode, "tap");
        let text = format_ini(&parsed);
        assert!(text.contains("\nSensitivity = 0.045\n"), "{text}");
        assert!(text.contains("\nSprintMode = tap\n"), "{text}");
    }

    #[test]
    fn an_unbound_row_does_not_remove_keys_from_another_row() {
        // The game adds the keys of every row of a button, axis, Sprint or
        // Focus; a `none` row adds nothing and removes nothing.
        let parsed = parse("A = Shift\nA = none\nSprint = none\nSprint = Z\nFocus = Mouse4\nFocus = off\n").unwrap();
        assert_eq!(parsed.keys["A"], vec!["Shift"]);
        assert_eq!(parsed.keys["Sprint"], vec!["Z"]);
        assert_eq!(parsed.keys["Focus"], vec!["Mouse4"]);
        // Single-key actions: the last row wins, `none` included.
        assert!(parse("Headlights = H\nHeadlights = none\n").unwrap().keys["Headlights"].is_empty());
    }

    #[test]
    fn the_default_file_is_the_game_folders_unless_only_the_data_folder_has_one() {
        let dir = tempfile::tempdir().unwrap();
        let (game, data, base) = (
            dir.path().join("game"),
            dir.path().join("data"),
            dir.path().join("base"),
        );
        fs::create_dir_all(&game).unwrap();
        fs::create_dir_all(&data).unwrap();
        let none = Path::new("");
        let (in_game, in_data) = (game.join("bindings.ini"), data.join("bindings.ini"));

        // Neither is there yet: the game folder's, made on the first edit.
        assert_eq!(resolve_path(none, &game, &data, &base), in_game);
        // Play made the defaults in the data folder: that is the file to edit.
        fs::write(&in_data, "A = Enter\n").unwrap();
        assert_eq!(resolve_path(none, &game, &data, &base), in_data);
        // The game folder's own file comes first, as it does for Play.
        fs::write(&in_game, "A = Enter\n").unwrap();
        assert_eq!(resolve_path(none, &game, &data, &base), in_game);

        // A stale path follows Play's fallback until the chosen file returns.
        let chosen = dir.path().join("custom.ini");
        assert_eq!(resolve_path(&chosen, &game, &data, &base), in_game);
        fs::write(&chosen, "X = Space\n").unwrap();
        assert_eq!(resolve_path(&chosen, &game, &data, &base), chosen);
        // Without a data folder, and without a game folder, as before.
        fs::remove_file(&in_game).unwrap();
        assert_eq!(resolve_path(none, &game, none, &base), in_game);
        assert_eq!(
            resolve_path(none, none, &data, &base),
            base.join("bindings.ini")
        );
    }

    #[test]
    fn a_default_file_the_game_folder_refuses_is_written_to_the_data_folder() {
        let dir = tempfile::tempdir().unwrap();
        let (game, data, base) = (
            dir.path().join("game"),
            dir.path().join("data"),
            dir.path().join("base"),
        );
        fs::create_dir_all(&game).unwrap();
        let none = Path::new("");
        let (in_game, in_data) = (game.join("bindings.ini"), data.join("bindings.ini"));
        let loaded = load(&resolve_path(none, &game, &data, &base)).unwrap();
        let mut edited = loaded.bindings.unwrap();
        edited.sensitivity = 0.2;
        // Inject a creation failure without relying on platform-specific ACLs.
        let saved = write_resolved(none, &game, &data, &base, Some(&loaded.source), |path| {
            if path == in_game {
                return Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied).into());
            }
            edit(path, &loaded.source, Some(edited.clone()))
        })
        .unwrap();
        assert_eq!(saved.source.path, in_data);
        assert!(saved.source.digest.is_some());
        assert_eq!(load(&in_data).unwrap().bindings.unwrap().sensitivity, 0.2);
        assert!(!in_game.exists());
        // From then on it is the file loaded and reset too.
        assert_eq!(resolve_path(none, &game, &data, &base), in_data);
        let defaults = write_resolved(none, &game, &data, &base, None, reset).unwrap();
        assert_eq!(defaults.source.path, in_data);
        assert_eq!(
            defaults.bindings.unwrap().sensitivity,
            Bindings::default().sensitivity
        );

        // Bindings that do not validate are refused once, with their own error.
        fs::remove_file(&in_data).unwrap();
        let invalid = Bindings {
            sensitivity: -1.0,
            ..Bindings::default()
        };
        let error = write_resolved(none, &game, &data, &base, None, |path| {
            save(path, invalid.clone())
        })
        .unwrap_err();
        assert!(format!("{error:#}").contains("sensitivity"), "{error:#}");
        assert!(!in_data.exists());

        // A directory occupying the name also prevents the initial load in the editor.
        fs::create_dir(&in_game).unwrap();
        let fresh = load(&resolve_path(none, &game, &data, &base)).unwrap();
        assert!(fresh.source.digest.is_none());
        assert_eq!(fresh.source.path, in_data);
        assert_eq!(write_resolved(none, &game, &data, &base, None, reset).unwrap().source.path, in_data);
    }

    #[test]
    fn only_a_missing_default_file_falls_back_to_the_data_folder() {
        let dir = tempfile::tempdir().unwrap();
        let (game, data, base) = (
            dir.path().join("game"),
            dir.path().join("data"),
            dir.path().join("base"),
        );
        fs::create_dir_all(&game).unwrap();
        let none = Path::new("");
        let (in_game, in_data) = (game.join("bindings.ini"), data.join("bindings.ini"));
        let tried = std::cell::RefCell::new(Vec::new());
        let refuse = |path: &Path| -> Result<BindingsPayload> {
            tried.borrow_mut().push(path.to_owned());
            Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied))
                .with_context(|| format!("refused {}", path.display()))
        };
        let attempts = |bindings: &Path, game: &Path, data: &Path| {
            tried.borrow_mut().clear();
            let error = write_resolved(bindings, game, data, &base, None, refuse).unwrap_err();
            // The error reported is the first file's.
            assert!(format!("{error:#}").contains(&tried.borrow()[0].display().to_string()));
            tried.borrow().clone()
        };

        // The default file is not there: the game folder, then the data folder.
        assert_eq!(
            attempts(none, &game, &data),
            [in_game.clone(), in_data.clone()]
        );
        // It is there but cannot be written: its error is reported, as Play keeps reading it.
        fs::write(&in_game, "A = Enter\n").unwrap();
        assert_eq!(attempts(none, &game, &data), [in_game.clone()]);
        // A file chosen in Settings, and a launcher without a data or game folder: no other file.
        let chosen = dir.path().join("custom.ini");
        fs::write(&chosen, "B = X").unwrap();
        assert_eq!(attempts(&chosen, &game, &data), [chosen.clone()]);
        fs::remove_file(&in_game).unwrap();
        assert_eq!(attempts(none, &game, none), [in_game.clone()]);
        assert_eq!(attempts(none, none, &data), [base.join("bindings.ini")]);
    }

    #[test]
    fn save_and_reset_reject_switched_targets_and_in_game_edits() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        let game = base.join("game");
        let data = base.join("data");
        fs::create_dir_all(&game).unwrap();
        fs::create_dir_all(&data).unwrap();
        let game_file = game.join(FILE);
        let data_file = data.join(FILE);
        let none = Path::new("");
        let open = |chosen: &Path| load(&resolve_path(chosen, &game, &data, base)).unwrap();
        let reject = |chosen: &Path, stale: &BindingsPayload| {
            let before = (fs::read(&game_file).ok(), fs::read(&data_file).ok(), fs::read(chosen).ok());
            for draft in [stale.bindings.clone(), None] {
                let err = write_resolved(chosen, &game, &data, base, Some(&stale.source), |path| {
                    edit(path, &stale.source, draft.clone())
                }).unwrap_err();
                assert_eq!(err.to_string(), CHANGED);
                assert_eq!((fs::read(&game_file).ok(), fs::read(&data_file).ok(), fs::read(chosen).ok()), before);
            }
        };

        // Boot saw no file. Play created the fallback and F10 changed it.
        let fresh = open(none);
        fs::write(&data_file, "A = S\n").unwrap();
        reject(none, &fresh);
        // Identical content in the other folder is still a different target.
        let from_data = open(none);
        fs::copy(&data_file, &game_file).unwrap();
        reject(none, &from_data);
        let from_game = open(none);
        fs::remove_file(&game_file).unwrap();
        reject(none, &from_game);
        // Same size and same path, independent of filesystem timestamp precision.
        fs::write(&data_file, "A = D\n").unwrap();
        reject(none, &from_data);
        let custom = base.join("custom.ini");
        fs::write(&custom, "A = X\n").unwrap();
        let pinned = open(&custom);
        fs::remove_file(&custom).unwrap();
        reject(&custom, &pinned);
        let fallback = open(&custom);
        assert_eq!(fallback.source.path, data_file);
        fs::write(&custom, "A = X\n").unwrap();
        reject(&custom, &fallback);
    }

    #[test]
    fn a_first_write_never_replaces_a_concurrently_created_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let missing = load(&path).unwrap();
        fs::write(&path, "A = K\n").unwrap();
        assert_eq!(create_defaults(&path).unwrap_err().to_string(), CHANGED);
        assert_eq!(edit(&path, &missing.source, None).unwrap_err().to_string(), CHANGED);
        assert_eq!(fs::read_to_string(&path).unwrap(), "A = K\n");
    }
}
