//! Named and shareable settings profiles, adapted from @kenmadev's PR #521.
//! The active settings remain usable by the existing launcher and game.

use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::LazyLock,
};

use anyhow::{Context, Result, bail, ensure};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, value::RawValue};

use crate::{
    config::{self, Config, LaunchOptions, SettingsProfile},
    settings::{self, Values},
};

#[derive(Deserialize)]
#[serde(tag = "kind", content = "name", rename_all = "snake_case")]
pub(crate) enum Action {
    Create(String),
    Import(PathBuf),
    Rename(String),
    Select(String),
    Delete,
}

const MAX_PROFILE_BYTES: u64 = 256 * 1024;
const TRIGGER_STRENGTHS: &[&str] = &["strong", "medium", "weak", "off"];
const LIGHTBAR_MODES: &[&str] = &["dynamic", "off", "blue", "red", "amber", "magenta", "white"];

#[derive(Serialize)]
struct ProfileFile {
    name: String,
    launch: LaunchOptions,
    settings: Values,
}

// Keep untrusted JSON out of the translation keys and bound notice length.
fn field_error(kind: &str, field: &str, value: &str, expected: &str) -> anyhow::Error {
    fn preview(text: &str) -> String {
        let mut chars = text.chars();
        let mut preview: String = chars.by_ref().take(96).collect();
        if chars.next().is_some() {
            preview.push('…');
        }
        preview
    }
    let detail = serde_json::json!([kind, preview(field), preview(value), expected]);
    anyhow::anyhow!("profile-field:{detail}")
}

// Preserve duplicate keys until we can identify the offending field. Borrow
// the raw values so type errors include exactly what the author supplied.
fn fields<'a>(json: &'a str, section: &str) -> Result<BTreeMap<String, &'a str>> {
    struct Fields;
    impl<'de> serde::de::Visitor<'de> for Fields {
        type Value = Vec<(String, &'de RawValue)>;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a profile object")
        }

        fn visit_map<A: serde::de::MapAccess<'de>>(
            self,
            mut map: A,
        ) -> Result<Self::Value, A::Error> {
            let mut entries = Vec::new();
            while let Some(entry) = map.next_entry()? {
                entries.push(entry);
            }
            Ok(entries)
        }
    }
    use serde::Deserializer;
    let mut input = serde_json::Deserializer::from_str(json);
    let entries = input.deserialize_map(Fields).map_err(|error| {
        if error.is_data() {
            field_error("object", section, json, "")
        } else {
            anyhow::anyhow!("invalid-profile")
        }
    })?;
    input.end().context("invalid-profile")?;
    let mut fields = BTreeMap::new();
    for (key, value) in entries {
        if fields.insert(key.clone(), value.get()).is_some() {
            let path = format!("{section}.{key}");
            bail!(field_error("duplicate", &path, value.get(), ""));
        }
    }
    Ok(fields)
}

fn choices(values: &[&str]) -> String {
    values
        .iter()
        .map(|s| format!("\"{s}\""))
        .collect::<Vec<_>>()
        .join(", ")
}

// Only used to explain a rejected launch field. The actual selection rules
// remain shared with local profiles and launcher config validation.
fn launch_hint(key: &str, default: &Value) -> String {
    match key {
        "console" => choices(config::CONSOLES),
        "resolution" => setting_choices("resolution").unwrap_or_default(),
        "dlssPreset" => choices(config::DLSS_PRESETS),
        "dlssInt8" => choices(config::DLSS_INT8_MODES),
        "rt" => choices(&["hardware"]),
        "prepareMode" => choices(config::PREPARE_MODES),
        "dsInput" => choices(&["auto", "native", "sdl"]),
        "dsTriggerStrength" => choices(TRIGGER_STRENGTHS),
        "dsLightbar" => choices(LIGHTBAR_MODES),
        "subrenderWorkers" => "0, 5, 6, 7, 8".into(),
        "streamBudget" | "cardBudget" | "keptMipsMb" => {
            format!("1–{}, null", config::MAX_BUDGET_MB)
        }
        "dstorageCacheGb" => format!("0–{}, null", config::MAX_CACHE_GB),
        "mipBias" => format!("{:e} … {:e}, null", f32::MIN, f32::MAX),
        _ if default.is_boolean() => "true, false".into(),
        _ => default.to_string(),
    }
}

fn setting_choices(key: &str) -> Option<String> {
    let setting = settings::SETTINGS
        .iter()
        .find(|s| !s.ini_only() && s.key == key)?;
    let mut available = vec![settings::DEFAULT];
    available.extend(setting.choices.iter().map(|choice| choice.text));
    Some(choices(&available))
}

fn portable_launch(json: &str) -> Result<LaunchOptions> {
    let mut fields = fields(json, "launch")?;
    for local_key in [
        "mfgUnlocker",
        "ultimateEdition",
        "viceCityPack",
        "gameLanguage",
        "disableNativeMods",
        "autoMinimize",
        "autoRuntimes",
        "gpuCrashDiagnostics",
    ] {
        fields.remove(local_key);
    }
    let schema = serde_json::to_value(LaunchOptions::default())?;
    let mut launch = serde_json::Map::new();
    for (key, &raw) in &fields {
        let path = format!("launch.{key}");
        let Some(default) = schema.get(key) else {
            bail!(field_error("unknown", &path, raw, ""));
        };
        let invalid = || field_error("invalid", &path, raw, &launch_hint(key, default));
        let value: Value = serde_json::from_str(raw).map_err(|_| invalid())?;
        if key == "dsInput" && !value.is_string() {
            bail!(invalid());
        }
        launch.insert(key.clone(), value);
    }
    let decode = |values: Value| -> Result<LaunchOptions> {
        let config = Config {
            launch: serde_json::from_value(values)?,
            ..Config::default()
        };
        validate_selection(&config)?;
        Ok(config.launch)
    };
    decode(Value::Object(launch)).or_else(|_| {
        // Only retry individual fields on failure, to isolate the bad value.
        for (key, raw) in fields {
            let value: Value = serde_json::from_str(raw)?;
            if decode(serde_json::json!({key.as_str(): value})).is_err() {
                bail!(field_error(
                    "invalid",
                    &format!("launch.{key}"),
                    raw,
                    &launch_hint(&key, &schema[&key])
                ));
            }
        }
        bail!("invalid-profile")
    })
}

fn read_profile(path: &Path) -> Result<ProfileFile> {
    let file = fs::File::open(path).context("invalid-profile")?;
    ensure!(
        file.metadata().context("invalid-profile")?.is_file(),
        "invalid-profile"
    );
    let mut bytes = Vec::new();
    file.take(MAX_PROFILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .context("invalid-profile")?;
    ensure!(bytes.len() as u64 <= MAX_PROFILE_BYTES, "invalid-profile");
    let json = std::str::from_utf8(&bytes)
        .context("invalid-profile")?
        .trim_start_matches('\u{feff}');
    // Check syntax first, even for non-object roots and trailing input.
    let raw = serde_json::from_str::<&RawValue>(json).context("invalid-profile")?;
    ensure!(raw.get().starts_with('{'), "profile-root");
    let mut root = fields(json, "$")?;
    let name = match root.remove("name") {
        Some(raw) => serde_json::from_str::<String>(raw)
            .map_err(|_| field_error("string", "name", raw, ""))?,
        None => String::new(),
    };
    let launch = root
        .remove("launch")
        .ok_or_else(|| field_error("missing", "launch", "", ""))?;
    let settings = root
        .remove("settings")
        .ok_or_else(|| field_error("missing", "settings", "", ""))?;
    if let Some((key, value)) = root.first_key_value() {
        bail!(field_error("unknown", key, value, ""));
    }
    let launch = portable_launch(launch)?;
    let mut values = Values::new();
    for (key, raw) in fields(settings, "settings")? {
        let path = format!("settings.{key}");
        let Some(def) = settings::SETTINGS
            .iter()
            .find(|s| !s.ini_only() && !s.at_launch() && s.key == key)
        else {
            bail!(field_error("unknown", &path, raw, ""));
        };
        let value = serde_json::from_str::<String>(raw)
            .ok()
            .filter(|v| settings::valid_choice(def, v))
            .ok_or_else(|| {
                field_error(
                    "invalid",
                    &path,
                    raw,
                    &setting_choices(&key).unwrap_or_default(),
                )
            })?;
        values.insert(key, value);
    }
    Ok(ProfileFile {
        name,
        launch,
        settings: values,
    })
}

fn validate_selection(config: &Config) -> Result<()> {
    config.validate()?;
    // The local config also accepts historical values. New profiles use the
    // same choices and numeric limits as the current settings controls.
    let launch = &config.launch;
    ensure!(
        launch.rt == "hardware"
            && TRIGGER_STRENGTHS.contains(&launch.ds_trigger_strength.as_str())
            && LIGHTBAR_MODES.contains(&launch.ds_lightbar.as_str())
            && launch
                .kept_mips_mb
                .is_none_or(|amount| (1..=config::MAX_BUDGET_MB).contains(&amount)),
        "invalid-profile"
    );
    Ok(())
}

// Test for visible content without removing shaping characters from real names.
fn has_visible_name(name: &str) -> bool {
    static VISIBLE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"[^\s\p{Cc}\p{Cf}\p{Default_Ignorable_Code_Point}\u2800]").unwrap()
    });
    VISIBLE.is_match(name)
}

fn valid_name(name: &str) -> Result<()> {
    ensure!(
        has_visible_name(name) && name.chars().count() <= 40 && !name.contains(char::is_control),
        "profile-name"
    );
    Ok(())
}

fn available_name<'a>(config: &Config, name: &'a str) -> Result<&'a str> {
    let name = name.trim();
    valid_name(name)?;
    let folded = name.to_lowercase();
    ensure!(
        !name.eq_ignore_ascii_case("Default")
            && !std::iter::once(&config.active_profile)
                .chain(config.profiles.keys())
                .any(|existing| existing.to_lowercase() == folded),
        "profile-duplicate"
    );
    Ok(name)
}

pub(crate) fn edit(base: &Path, mut config: Config, action: Action) -> Result<(Config, Values)> {
    let path = if config.paths.data_dir.as_os_str().is_empty() {
        None
    } else {
        Some(settings::path(&crate::config::data_dir(
            &config.paths.data_dir,
        )?))
    };
    let original = match &path {
        Some(path) => match fs::read_to_string(path) {
            Ok(text) => Some(text),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(error).with_context(|| format!("Reading {}", path.display())),
        },
        None => None,
    };
    let mut values = settings::parse(original.as_deref().unwrap_or_default());
    let switch = |config: &mut Config, name| {
        let outgoing = std::mem::replace(&mut config.active_profile, name);
        if outgoing != "Default" {
            config.profiles.insert(
                outgoing,
                SettingsProfile {
                    launch: config.launch.portable(),
                    settings: values.clone(),
                },
            );
        }
    };
    config.profiles.remove("Default");
    let selected = match action {
        Action::Import(path) => {
            let imported = read_profile(&path)?;
            let cleaned: String = imported.name.chars().filter(|c| !c.is_control()).collect();
            let shorten = |s: &str| s.trim().chars().take(40).collect::<String>();
            let mut name = shorten(&cleaned);
            if !has_visible_name(&name) {
                let stem = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or_default();
                name = shorten(stem);
            }
            let name = name.trim_end().to_owned();
            valid_name(&name)?;
            let name = if available_name(&config, &name).is_ok() {
                name
            } else {
                (2..)
                    .map(|index| {
                        let suffix = format!(" ({index})");
                        let prefix: String = name.chars().take(40 - suffix.len()).collect();
                        format!("{prefix}{suffix}")
                    })
                    .find(|candidate| available_name(&config, candidate).is_ok())
                    .expect("a free profile name")
            };
            switch(&mut config, name);
            Some(SettingsProfile {
                launch: imported.launch,
                settings: imported.settings,
            })
        }
        Action::Create(name) => {
            let name = available_name(&config, &name)?.to_owned();
            switch(&mut config, name);
            None
        }
        Action::Rename(name) => {
            ensure!(
                config.active_profile != "Default",
                "The Default profile cannot be renamed."
            );
            let name = name.trim();
            valid_name(name)?;
            if config.active_profile.to_lowercase() != name.to_lowercase() {
                available_name(&config, name)?;
            }
            config.active_profile = name.to_owned();
            None
        }
        Action::Select(name) => {
            let selected = if name == "Default" {
                SettingsProfile::default()
            } else {
                config
                    .profiles
                    .remove(&name)
                    .context("Profile not found.")?
            };
            switch(&mut config, name);
            Some(selected)
        }
        Action::Delete => {
            ensure!(
                config.active_profile != "Default",
                "The Default profile cannot be deleted."
            );
            config.active_profile = "Default".into();
            Some(SettingsProfile::default())
        }
    };
    if let Some(selected) = selected {
        // Even a stale local snapshot cannot change or clear machine-local
        // paths, DLC ownership, language, mod, window or crash-diag choices.
        config.launch = selected.launch.with_local_from(&config.launch);
        validate_selection(&config).context("invalid-profile")?;
        let before = original.as_deref().unwrap_or_default();
        let after =
            settings::apply_profile(before, &selected.settings).context("invalid-profile")?;
        if before != after {
            let Some(path) = &path else {
                bail!("profile-data")
            };
            settings::atomic_write(path, after.as_bytes())?;
            if let Err(error) = config.save(base) {
                let restore = match &original {
                    Some(text) => settings::atomic_write(path, text.as_bytes()),
                    None => fs::remove_file(path).map_err(Into::into),
                };
                restore.context("profile-rollback")?;
                return Err(error);
            }
            return Ok((config, settings::parse(&after)));
        }
        values = settings::parse(&after);
    }
    config.save(base)?;
    Ok((config, values))
}

pub(crate) fn export(config: Config, path: &Path) -> Result<()> {
    ensure!(
        path.is_absolute()
            && path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("json")),
        "Choose a JSON file for the profile."
    );
    ensure!(
        !path
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("launcher-config.json")),
        "Choose a different name from launcher-config.json."
    );
    let profile = if config.active_profile == "Default" {
        SettingsProfile::default()
    } else {
        let settings = if config.paths.data_dir.as_os_str().is_empty() {
            Values::new()
        } else {
            settings::load(&crate::config::data_dir(&config.paths.data_dir)?)?
        };
        SettingsProfile {
            launch: config.launch.portable(),
            settings,
        }
    };
    let mut json = serde_json::to_vec_pretty(&ProfileFile {
        name: config.active_profile,
        launch: profile.launch,
        settings: profile.settings,
    })?;
    json.push(b'\n');
    settings::atomic_write(path, &json)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switches_and_saves_profiles_without_touching_unmanaged_settings() {
        let root = tempfile::tempdir().unwrap();
        let base = root.path();
        let mut config = Config::default();
        config.paths.data_dir = base.join("data");
        config.save(base).unwrap();
        let (mut config, _) = edit(base, config, Action::Create("Quality".into())).unwrap();
        config.launch.vsync = true;
        let path = settings::path(&config.paths.data_dir);
        settings::atomic_write(
            &path,
            b"[picture]\nupscaler = dlss\nframe_warp = on\ncustom = preserved\n",
        )
        .unwrap();

        let (config, values) = edit(base, config, Action::Select("Default".into())).unwrap();
        assert!(!config.launch.vsync);
        assert!(values.is_empty());
        let contents = fs::read_to_string(&path).unwrap();
        assert!(contents.contains("custom = preserved"));
        assert!(!contents.contains("frame_warp = on"));
        let (config, values) = edit(
            base,
            Config::load(base).unwrap(),
            Action::Select("Quality".into()),
        )
        .unwrap();
        assert!(config.launch.vsync);
        assert_eq!(values["frame_warp"], "on");
        assert_eq!(values["upscaler"], "dlss");
        let (config, _) = edit(base, config, Action::Rename("High quality".into())).unwrap();
        assert_eq!(config.active_profile, "High quality");
        let (config, values) = edit(base, config, Action::Delete).unwrap();
        assert_eq!(config.active_profile, "Default");
        assert!(values.is_empty());
        assert!(edit(base, config, Action::Delete).is_err());
    }

    #[test]
    fn a_failed_import_or_switch_keeps_the_profile_and_its_settings() {
        let root = tempfile::tempdir().unwrap();
        let base = root.path();
        let mut config = Config::default();
        config.paths.data_dir = base.join("data");
        config.save(base).unwrap();
        let dir = crate::config::data_dir(&config.paths.data_dir).unwrap();
        settings::atomic_write(&settings::path(&dir), b"[picture]\nframe_rate = 40\n").unwrap();
        let (config, _) = edit(base, config, Action::Create("Mine".into())).unwrap();
        let applied = fs::read(settings::path(&dir)).unwrap();

        let invalid = base.join("Invalid.json");
        fs::write(&invalid, r#"{"name":"Invalid","launch":{},"settings":{"frame_rate":"invalid"}}"#).unwrap();
        let missing = base.join("missing.json");
        for action in [Action::Import(invalid), Action::Import(missing), Action::Select("Nobody".into())] {
            assert!(edit(base, config.clone(), action).is_err());
            assert_eq!(Config::load(base).unwrap().active_profile, "Mine");
            assert_eq!(fs::read(settings::path(&dir)).unwrap(), applied);
        }
    }

    #[test]
    fn copying_a_profile_preserves_edits_and_selecting_default_uses_vodka_defaults() {
        let root = tempfile::tempdir().unwrap();
        let base = root.path();
        let mut config = Config::default();
        config.paths.data_dir = base.join("data");
        config.launch.vsync = true;
        settings::atomic_write(
            &settings::path(&config.paths.data_dir),
            b"[picture]\nframe_rate = 60\n",
        )
        .unwrap();
        let (config, values) = edit(base, config, Action::Create("Copy".into())).unwrap();
        assert!(config.launch.vsync);
        assert_eq!(values["frame_rate"], "60");
        let (config, values) = edit(base, config, Action::Select("Default".into())).unwrap();
        assert_eq!(config.launch, crate::config::LaunchOptions::default());
        assert!(values.is_empty());
        assert!(config.profiles["Copy"].launch.vsync);
        assert!(!config.profiles.contains_key("Default"));
    }

    #[test]
    fn exports_default_without_a_configured_data_directory() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("Default.json");
        export(Config::default(), &path).unwrap();
        let file: serde_json::Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        assert_eq!(file["name"], "Default");
        assert_eq!(
            file["launch"],
            serde_json::to_value(crate::config::LaunchOptions::default()).unwrap()
        );
        assert_eq!(file["settings"], serde_json::json!({}));
        let path = root.path().join("Default.json");
        let (config, values) = edit(root.path(), Config::default(), Action::Import(path)).unwrap();
        assert_eq!(config.active_profile, "Default (2)");
        assert_eq!(config.launch, Default::default());
        assert!(values.is_empty());
    }

    #[test]
    fn round_trips_custom_profiles_without_overwriting_existing_profiles() {
        let root = tempfile::tempdir().unwrap();
        let base = root.path();
        let mut config = Config::default();
        config.paths.data_dir = base.join("data");
        let (mut config, _) = edit(base, config, Action::Create("Quality".into())).unwrap();
        config.launch.vsync = true;
        settings::atomic_write(
            &settings::path(&config.paths.data_dir),
            b"[picture]\nframe_rate = 60\n",
        )
        .unwrap();
        let destination = base.join("Quality.json");
        export(config.clone(), &destination).unwrap();
        let exported: serde_json::Value =
            serde_json::from_slice(&fs::read(&destination).unwrap()).unwrap();
        assert_eq!(exported["name"], "Quality");
        assert_eq!(exported["launch"]["vsync"], true);
        assert_eq!(exported["settings"]["frame_rate"], "60");
        assert!(exported.get("paths").is_none());

        let (loaded, values) = edit(base, config, Action::Import(destination)).unwrap();
        assert_eq!(loaded.active_profile, "Quality (2)");
        assert!(loaded.launch.vsync);
        assert_eq!(values["frame_rate"], "60");
        assert!(loaded.profiles.contains_key("Quality"));
        assert_eq!(Config::load(base).unwrap(), loaded);

        let renamed = base.join("Performance.json");
        export(loaded.clone(), &renamed).unwrap();
        let (loaded, _) = edit(base, loaded, Action::Import(renamed)).unwrap();
        assert_eq!(loaded.active_profile, "Quality (2) (2)");

        let invalid = base.join("Invalid.json");
        fs::write(
            &invalid,
            r#"{"name":"Invalid","launch":{},"settings":{"frame_rate":"invalid"}}"#,
        )
        .unwrap();
        assert!(edit(base, loaded.clone(), Action::Import(invalid)).is_err());
        assert_eq!(Config::load(base).unwrap(), loaded);
        assert_eq!(
            settings::load(&loaded.paths.data_dir).unwrap()["frame_rate"],
            "60"
        );
    }

    #[test]
    fn restores_the_ini_when_saving_the_selection_fails() {
        let root = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.paths.data_dir = root.path().join("data");
        let path = settings::path(&config.paths.data_dir);
        let original = b"[picture]\nupscaler = dlss\n";
        settings::atomic_write(&path, original).unwrap();
        let (config, _) = edit(root.path(), config, Action::Create("New".into())).unwrap();
        let bad_base = root.path().join("launcher-config.json");
        assert!(edit(&bad_base, config, Action::Select("Default".into())).is_err());
        assert_eq!(fs::read(&path).unwrap(), original);
    }

    #[test]
    fn dll_is_local_across_sharing_switching_and_deleting() {
        let root = tempfile::tempdir().unwrap();
        let base = root.path();
        let mut config = Config::default();
        let local = base.join("private.dll");
        config.launch.mfg_unlocker = local.clone();
        config.launch.ultimate_edition = true;
        config.launch.vice_city_pack = true;
        config.launch.game_language = "fr-FR".into();
        config.launch.disable_native_mods = true;
        config.launch.auto_minimize = false;
        config.launch.auto_runtimes = false;
        config.launch.gpu_crash_diagnostics = true;
        let (mut config, _) = edit(base, config, Action::Create("Mine".into())).unwrap();
        config.launch.mip_bias = Some(-0.5);
        let path = base.join("Shared.json");
        export(config.clone(), &path).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(!text.contains("private.dll"));
        let mut shared: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(shared["launch"]["mfgUnlocker"], "");
        assert_eq!(shared["launch"]["ultimateEdition"], false);
        assert_eq!(shared["launch"]["viceCityPack"], false);
        assert_eq!(shared["launch"]["gameLanguage"], "auto");
        assert_eq!(shared["launch"]["disableNativeMods"], false);
        assert_eq!(shared["launch"]["autoMinimize"], true);
        assert_eq!(shared["launch"]["autoRuntimes"], true);
        assert_eq!(shared["launch"]["gpuCrashDiagnostics"], false);
        shared["launch"]["mfgUnlocker"] = serde_json::json!("Z:\\untrusted.dll");
        shared["launch"]["ultimateEdition"] = false.into();
        shared["launch"]["viceCityPack"] = false.into();
        shared["launch"]["gameLanguage"] = serde_json::json!("de-DE");
        shared["launch"]["disableNativeMods"] = false.into();
        shared["launch"]["autoMinimize"] = true.into();
        shared["launch"]["gpuCrashDiagnostics"] = false.into();
        shared["launch"]["vsync"] = true.into();
        fs::write(&path, shared.to_string()).unwrap();
        let (mut config, _) = edit(base, config, Action::Import(path)).unwrap();
        assert!(config.launch.vsync);
        assert_eq!(config.launch.mfg_unlocker, local);
        assert!(config.launch.ultimate_edition && config.launch.vice_city_pack);
        assert_eq!(config.launch.game_language, "fr-FR");
        assert!(!config.launch.auto_runtimes);
        assert!(config.launch.disable_native_mods && !config.launch.auto_minimize && config.launch.gpu_crash_diagnostics);
        assert!(
            config.profiles["Mine"]
                .launch
                .mfg_unlocker
                .as_os_str()
                .is_empty()
        );
        config.profiles.get_mut("Mine").unwrap().launch.mfg_unlocker = "stale.dll".into();
        let (config, _) = edit(base, config, Action::Select("Mine".into())).unwrap();
        assert!(!config.launch.vsync);
        assert_eq!(config.launch.mip_bias, Some(-0.5));
        assert_eq!(config.launch.mfg_unlocker, local);
        assert!(config.launch.ultimate_edition && config.launch.vice_city_pack);
        assert_eq!(config.launch.game_language, "fr-FR");
        let (config, _) = edit(base, config, Action::Delete).unwrap();
        assert_eq!(config.launch.mfg_unlocker, local);
        assert!(config.launch.ultimate_edition && config.launch.vice_city_pack);
        assert_eq!(config.launch.game_language, "fr-FR");
        assert!(!config.launch.auto_runtimes);
        assert!(config.launch.disable_native_mods && !config.launch.auto_minimize && config.launch.gpu_crash_diagnostics);
        assert_eq!(Config::load(base).unwrap().active_profile, "Default");
        let (config, _) = edit(base, config, Action::Select("Mine (2)".into())).unwrap();
        let (config, _) = edit(base, config, Action::Select("Default".into())).unwrap();
        assert_eq!(config.launch.mfg_unlocker, local);
        assert!(config.launch.ultimate_edition && config.launch.vice_city_pack);
        assert_eq!(config.launch.game_language, "fr-FR");
    }

    #[test]
    fn names_are_trimmed_unique_and_default_is_protected() {
        let root = tempfile::tempdir().unwrap();
        let base = root.path();
        let config = Config::default();
        assert!(edit(base, config.clone(), Action::Rename("Other".into())).is_err());
        let (config, _) = edit(base, config, Action::Create("  Éco ".into())).unwrap();
        assert_eq!(config.active_profile, "Éco");
        for name in ["  ", "default", "éCO", "a\nb", &"a".repeat(41)] {
            assert!(edit(base, config.clone(), Action::Create(name.into())).is_err());
        }
        let (config, _) = edit(base, config, Action::Create("Fast".into())).unwrap();
        assert!(edit(base, config.clone(), Action::Rename("éCO".into())).is_err());
        assert!(edit(base, config.clone(), Action::Select("Missing".into())).is_err());
        assert_eq!(Config::load(base).unwrap(), config);
        assert!(export(config, &base.join("launcher-config.json")).is_err());
    }

    #[test]
    fn imports_clean_embedded_names_and_falls_back_to_the_stem() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("Filename.json");
        let mut config = Config::default();
        let long = "界".repeat(48);
        let truncated = "界".repeat(40);
        let suffixed = format!("{} (2)", "界".repeat(36));
        for (name, expected) in [
            (Some("  My\nProfile  "), "MyProfile"),
            (Some("myprofile"), "myprofile (2)"),
            (None, "Filename"),
            (Some(" \t "), "Filename (2)"),
            (Some("\u{200b}"), "Filename (3)"),
            (Some("👩\u{200d}💻"), "👩\u{200d}💻"),
            (Some("Default"), "Default (2)"),
            (Some(long.as_str()), truncated.as_str()),
            (Some(long.as_str()), suffixed.as_str()),
        ] {
            let mut json = serde_json::json!({"launch": {}, "settings": {}});
            if let Some(name) = name {
                json["name"] = name.into();
            }
            fs::write(&path, json.to_string()).unwrap();
            (config, _) = edit(root.path(), config, Action::Import(path.clone())).unwrap();
            assert_eq!(config.active_profile, expected);
        }
    }

    #[test]
    fn non_object_roots_get_a_profile_error_only_for_valid_json() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("test.json");
        for json in ["[]", r#""hi""#, "42", "null", " true "] {
            fs::write(&path, json).unwrap();
            let error =
                edit(root.path(), Config::default(), Action::Import(path.clone())).unwrap_err();
            assert_eq!(error.to_string(), "profile-root", "{json}");
        }
        fs::write(&path, "[] trailing").unwrap();
        let error = edit(root.path(), Config::default(), Action::Import(path)).unwrap_err();
        assert_eq!(error.to_string(), "invalid-profile");
        assert!(!root.path().join("launcher-config.json").exists());
    }

    #[test]
    fn invisible_names_fall_back_on_import_and_fail_on_create_and_rename() {
        let root = tempfile::tempdir().unwrap();
        let base = root.path();
        let path = base.join("Filename.json");
        let shaped = "می\u{200c}خواهم";
        let (config, _) = edit(base, Config::default(), Action::Create(shaped.into())).unwrap();
        assert_eq!(config.active_profile, shaped);
        for name in [
            "\u{200b}",
            "\u{feff}",
            " \u{202e}\u{2066}\u{2069} ",
            "\u{200c}\u{200d}\u{fe0f}",
            "\u{00ad}\u{034f}\u{3164}\u{2800}",
        ] {
            for action in [Action::Create(name.into()), Action::Rename(name.into())] {
                let error = edit(base, config.clone(), action).unwrap_err();
                assert_eq!(error.to_string(), "profile-name");
            }
            let json = serde_json::json!({"name":name, "launch":{}, "settings":{}});
            fs::write(&path, json.to_string()).unwrap();
            let (imported, _) = edit(base, config.clone(), Action::Import(path.clone())).unwrap();
            assert_eq!(imported.active_profile, "Filename");
        }
    }

    #[test]
    fn import_errors_identify_fields_and_values_without_saving() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("test.json");
        let error = |json: &str| {
            fs::write(&path, json).unwrap();
            edit(root.path(), Config::default(), Action::Import(path.clone()))
                .unwrap_err()
                .to_string()
        };
        for (json, kind, field, value, hint) in [
            (
                r#"{"launch":{},"settings":{"crowd_density":"55%"}}"#,
                "invalid",
                "settings.crowd_density",
                r#""55%""#,
                r#""65%""#,
            ),
            (
                r#"{"launch":{},"settings":{"frame_rate":60}}"#,
                "invalid",
                "settings.frame_rate",
                "60",
                r#""60""#,
            ),
            (
                r#"{"launch":{"vsync":"yes"},"settings":{}}"#,
                "invalid",
                "launch.vsync",
                r#""yes""#,
                "true, false",
            ),
            (
                r#"{"launch":{"cardBudget":-1},"settings":{}}"#,
                "invalid",
                "launch.cardBudget",
                "-1",
                "1–",
            ),
            (
                r#"{"launch":{"dsInput":"pad"},"settings":{}}"#,
                "invalid",
                "launch.dsInput",
                r#""pad""#,
                "native",
            ),
            (
                r#"{"launch":{"subrenderWorkers":4},"settings":{}}"#,
                "invalid",
                "launch.subrenderWorkers",
                "4",
                "5, 6, 7, 8",
            ),
            (
                r#"{"launch":{"typo":false},"settings":{}}"#,
                "unknown",
                "launch.typo",
                "false",
                "",
            ),
            (
                r#"{"launch":{},"settings":{"a":1,"a":2}}"#,
                "duplicate",
                "settings.a",
                "2",
                "",
            ),
            (
                r#"{"launch":{},"settings":[]}"#,
                "object",
                "settings",
                "[]",
                "",
            ),
            (
                r#"{"name":null,"launch":{},"settings":{}}"#,
                "string",
                "name",
                "null",
                "",
            ),
            (r#"{"launch":{}}"#, "missing", "settings", "", ""),
        ] {
            let message = error(json);
            let detail: [String; 4] =
                serde_json::from_str(message.strip_prefix("profile-field:").unwrap()).unwrap();
            assert_eq!(&detail[..3], [kind, field, value]);
            assert!(detail[3].contains(hint), "{detail:?}");
        }
        assert_eq!(error("{"), "invalid-profile");
        assert_eq!(
            error(&" ".repeat(MAX_PROFILE_BYTES as usize + 1)),
            "invalid-profile"
        );
        assert!(!root.path().join("launcher-config.json").exists());
    }

    #[test]
    fn reads_profile_with_utf8_bom() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("test.json");
        let json = r#"{"name":"Test","launch":{},"settings":{}}"#;
        fs::write(&path, format!("\u{feff}\u{feff}{json}")).unwrap();
        assert_eq!(read_profile(&path).unwrap().name, "Test");
    }

    #[test]
    fn rejects_oversized_and_malformed_files_before_writing() {
        let root = tempfile::tempdir().unwrap();
        let base = root.path();
        let path = base.join("test.json");
        let mut json = br#"{"name":"Test","launch":{},"settings":{}}"#.to_vec();
        json.resize(MAX_PROFILE_BYTES as usize, b' ');
        fs::write(&path, &json).unwrap();
        assert!(read_profile(&path).is_ok());
        json.push(b' ');
        for bytes in [
            json,
            b"{".to_vec(),
            b"null".to_vec(),
            b"{}".to_vec(),
            br#"{"name":"x","launch":{"vsync":1,"vsync":true},"settings":{}}"#.to_vec(),
            br#"{"name":"x","launch":{},"settings":{"frame_rate":"bad","frame_rate":"60"}}"#
                .to_vec(),
            br#"{"name":"x","launch":{},"settings":{},"paths":{}}"#.to_vec(),
        ] {
            fs::write(&path, bytes).unwrap();
            assert!(edit(base, Config::default(), Action::Import(path.clone())).is_err());
            assert!(!base.join("launcher-config.json").exists());
        }
    }

    #[test]
    fn rejects_invalid_launch_and_ini_values_without_changing_either_file() {
        use serde_json::json;
        let root = tempfile::tempdir().unwrap();
        let base = root.path();
        let path = base.join("Invalid.json");
        let mut config = Config::default();
        config.paths.data_dir = base.join("data");
        let ini = settings::path(&config.paths.data_dir);
        let original = b"[picture]\nframe_rate = 60\n";
        settings::atomic_write(&ini, original).unwrap();
        let (config, _) = edit(base, config, Action::Create("Current".into())).unwrap();
        let saved = fs::read(base.join("launcher-config.json")).unwrap();
        for launch in [
            json!({"unknown":true}),
            json!({"console":"unknown"}),
            json!({"vsync":"yes"}),
            json!({"dsInput":null}),
            json!({"dsInput":{"auto":null}}),
            json!({"dsInput":"invalid"}),
            json!({"dsLightbar":"custom"}),
            json!({"dsTriggerStrength":"extreme"}),
            json!({"dsPreferNative":true}),
            json!({"keptMipsMb":0}),
            json!({"streamBudget":0}),
            json!({"cardBudget":-1}),
            json!({"dstorageCacheGb":u64::MAX}),
            json!({"mipBias":1e80}),
            json!({"subrenderWorkers":4}),
            json!({"prepareMode":"unknown"}),
            json!({"resolution":"1x2"}),
            json!({"rt":"off"}),
            json!({"dlssPreset":"no"}),
            json!({"dlssInt8":"unknown"}),
        ] {
            fs::write(
                &path,
                json!({"name":"Invalid", "launch":launch,"settings":{}}).to_string(),
            )
            .unwrap();
            assert!(
                edit(base, config.clone(), Action::Import(path.clone())).is_err(),
                "{launch}"
            );
        }
        for values in [
            json!({"unknown":"default"}),
            json!({"frame_rate":"60\nbad=1"}),
            json!({"resolution":"default"}),
            json!({"decoration_resolution_shift":"4"}),
        ] {
            fs::write(
                &path,
                json!({"name":"Invalid","launch":{},"settings":values}).to_string(),
            )
            .unwrap();
            assert!(
                edit(base, config.clone(), Action::Import(path.clone())).is_err(),
                "{values}"
            );
        }
        assert_eq!(fs::read(&ini).unwrap(), original);
        assert_eq!(fs::read(base.join("launcher-config.json")).unwrap(), saved);
    }

    #[test]
    fn failed_import_removes_new_ini_when_config_cannot_be_saved() {
        let root = tempfile::tempdir().unwrap();
        let base = root.path();
        let mut config = Config::default();
        config.paths.data_dir = base.join("data");
        let ini = settings::path(&config.paths.data_dir);
        let file = base.join("New.json");
        fs::write(
            &file,
            r#"{"name":"New","launch":{},"settings":{"frame_rate":"60"}}"#,
        )
        .unwrap();
        let error = edit(&file, config, Action::Import(file.clone())).unwrap_err();
        assert!(error.to_string().contains("Creating"), "{error:#}");
        assert!(!ini.exists());
    }
}
