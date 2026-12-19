use super::{Environment, Install};
use crate::{
    config::Config,
    process::Kind,
    settings::{SETTINGS, Values},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Runner {
    #[default]
    Proton,
    Wine,
}
impl Runner {
    fn name(self) -> &'static str {
        match self {
            Self::Proton => "proton",
            Self::Wine => "wine",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Options {
    pub runner: Runner,
    pub proton: PathBuf,
    pub wine: PathBuf,
    pub proton_prefix: PathBuf,
    pub wine_prefix: PathBuf,
    pub fsr: PathBuf,
    pub game_file: PathBuf,
    /// Effective automatic paths shown to shared UI consumers. Cleared on disk.
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub automatic: std::collections::BTreeMap<String, PathBuf>,
    /// Only setting identifiers listed below. Missing means inherit.
    pub pins: Values,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            runner: Runner::Proton,
            proton: Default::default(),
            wine: Default::default(),
            proton_prefix: Default::default(),
            wine_prefix: Default::default(),
            fsr: Default::default(),
            game_file: Default::default(),
            automatic: Default::default(),
            pins: Values::from([("frame_generation".into(), "off".into())]),
        }
    }
}

pub(super) const PIN_KEYS: [&str; 5] = [
    "frame_rate",
    "display_mode",
    "upscaler",
    "upscaler_mode",
    "frame_generation",
];
impl Options {
    pub(crate) fn overrides(&self) -> Result<Vec<(&'static str, String)>> {
        self.pins
            .iter()
            .map(|(k, v)| {
                ensure!(
                    PIN_KEYS.contains(&k.as_str()),
                    "Unknown graphics override {k}"
                );
                let def = SETTINGS
                    .iter()
                    .find(|d| d.key == k)
                    .context("Unknown setting")?;
                let choice = def
                    .choices
                    .iter()
                    .find(|c| c.text == v)
                    .with_context(|| format!("Invalid {k}"))?;
                let value = if k == "upscaler_mode" {
                    format!("{:?}", choice.value)
                } else {
                    v.clone()
                };
                Ok((def.env.context("Unsupported override")?, value))
            })
            .collect()
    }
    fn prefix(&self, env: &Environment, runner: Runner) -> Result<PathBuf> {
        let explicit = match runner {
            Runner::Wine => &self.wine_prefix,
            Runner::Proton => &self.proton_prefix,
        };
        let inherited = env.value("VODKA_RUNNER").unwrap_or(OsStr::new("proton"));
        let default = env.data()?.join(runner.name());
        let path = if !explicit.as_os_str().is_empty() {
            explicit.clone()
        } else if inherited == runner.name() {
            env.path("WINEPREFIX").unwrap_or(default)
        } else {
            default
        };
        env.resolved(&path)
    }
    pub(crate) fn prefixes(&self, env: &Environment) -> Result<[PathBuf; 2]> {
        Ok([
            self.prefix(env, Runner::Proton)?,
            self.prefix(env, Runner::Wine)?,
        ])
    }
}

impl Environment {
    pub(super) fn selected_game(&self, c: &Config) -> Result<PathBuf> {
        let env = self;
        let opts = &c.linux;
        let input = if opts.game_file.parent() == Some(c.paths.game_dir.as_path()) {
            &opts.game_file
        } else {
            &c.paths.game_dir
        };
        if input.as_os_str().is_empty() {
            let fallback = env
                .path("LARP_GAME_EXE")
                .or_else(|| env.path("LARP_GAME_DIR"))
                .context("Choose the game executable or its folder")?;
            env.game(&fallback)
        } else {
            env.game(input)
        }
    }
}

pub(crate) struct LaunchContext {
    pub(super) env: Environment,
    pub(super) install: Install,
    pub(crate) game: PathBuf,
}
impl LaunchContext {
    pub(crate) fn new(c: &mut Config, kind: Kind) -> Result<Self> {
        ensure!(kind != Kind::Profile, "Driver profiles require Windows");
        let env = Environment::capture();
        let install = Install::resolve(&env, &c.paths.shader_replace)?;
        Self::resolve(c, env, install)
    }
    pub(super) fn resolve(c: &mut Config, mut env: Environment, install: Install) -> Result<Self> {
        install.validate(&c.paths.larp_exe)?;
        c.paths.larp_exe = install.core.clone();
        c.paths.shader_replace = install.shaders.clone();
        // Preflight and launch both start from this snapshot. Let the shared
        // launch plan select compatible NGX hooks from the current settings.
        for key in [
            "LARP_OWNED",
            "LARP_MFG_UNLOCKER",
            "LARP_DLSS_INT8_FG",
            "LARP_DLSS_INT8",
        ] {
            env.0.remove(OsStr::new(key));
        }
        let game = env.selected_game(c)?;
        c.paths.game_dir = game.parent().unwrap().to_owned();
        if game.file_name() != Some(OsStr::new(crate::config::GAME_EXE)) {
            c.linux.game_file = game.clone();
        }
        let opts = &c.linux;
        let [proton, wine] = opts.prefixes(&env)?;
        ensure!(proton != wine, "Choose separate Wine and Proton prefixes");
        let (prefix, key, tool) = match opts.runner {
            Runner::Proton => (proton, "PROTONPATH", &opts.proton),
            Runner::Wine => (wine, "WINE", &opts.wine),
        };
        for (name, path) in [(key, tool), ("LARP_FSR_PATH", &opts.fsr)] {
            if !path.as_os_str().is_empty() {
                let path = env.expand(path)?;
                env.0.insert(name.into(), path.into());
            }
        }
        env.0
            .insert("VODKA_RUNNER".into(), opts.runner.name().into());
        env.0.insert("WINEPREFIX".into(), prefix.into());
        for (key, value) in opts.overrides()? {
            env.0.insert(key.into(), value.into());
        }
        env.resolve_state(&mut c.paths)?;
        env.0
            .insert("LARP_LINUX_DATA".into(), c.paths.data_dir.clone().into());
        env.0
            .insert("LARP_LINUX_CACHE".into(), c.paths.cache_dir.clone().into());
        env.0
            .insert("LARP_SHADER_REPLACE".into(), install.shaders.clone().into());
        Ok(Self { env, install, game })
    }
    pub(crate) fn command(&self, kind: Kind) -> Command {
        let mut cmd = self.install.script(&self.env, "run.sh");
        if kind == Kind::Shaders {
            for k in [
                "LARP_MODS_DIR",
                "LARP_MNK_BINDINGS",
                "LARP_NO_MODS",
                "LARP_RAIN_FIX",
            ] {
                cmd.env_remove(k);
            }
        }
        cmd
    }
    pub(crate) fn preflight(&self, child: &Command, check: bool) -> Result<String> {
        let command = |name| {
            let mut cmd = self.install.script(&self.env, name);
            for (k, v) in child.get_envs() {
                if let Some(v) = v {
                    cmd.env(k, v);
                } else {
                    cmd.env_remove(k);
                }
            }
            cmd
        };
        let mut report = String::new();
        if check {
            report = checked(command("setup.sh").arg("--check"))?;
        }
        let mut dry = command("run.sh");
        dry.arg("--print-env").args(child.get_args().skip(1));
        report.push_str(&checked(&mut dry)?);
        Ok(report)
    }
    pub(crate) fn inherited(&self, key: &str) -> Option<&OsStr> {
        self.env.value(key)
    }
}

fn checked(cmd: &mut Command) -> Result<String> {
    let out = cmd.output().context("Running Linux setup")?;
    let stderr = String::from_utf8_lossy(&out.stderr);
    ensure!(
        out.status.success(),
        "Linux setup failed ({}): {}",
        out.status,
        stderr.trim()
    );
    Ok(format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        stderr
    ))
}

pub(crate) fn install_compiler(consent: bool) -> Result<String> {
    ensure!(
        consent,
        "Review the Microsoft Windows SDK license and confirm the compiler download"
    );
    let env = Environment::capture();
    let install = Install::resolve(&env, Path::new(""))?;
    let _installation = crate::instance::lock_install(install.core.parent().context("Missing installation")?)?;
    checked(install.script(&env, "setup.sh").arg("--install-compiler"))
}

impl LaunchContext {
    pub(crate) fn child(&self, _: &Config, _: &Path, kind: Kind) -> Command {
        self.command(kind)
    }
    pub(crate) fn play(&self, cmd: &mut Command, _: &Config) {
        cmd.arg(&self.game).arg("--");
    }
}
pub(crate) fn prepare(cmd: &mut Command, c: &Config, translate: bool) {
    cmd.arg(if translate {
        "--translate"
    } else {
        "--prepare-shaders"
    });
    let game = &c.linux.game_file;
    if game.parent() == Some(&c.paths.game_dir) {
        cmd.arg(game);
    } else {
        cmd.arg(&c.paths.game_dir);
    }
    cmd.arg("--");
}
pub(crate) fn validate_runtime(exe: &Path) -> Result<()> {
    Install::resolve(&Environment::capture(), Path::new(""))?.validate(exe)
}

impl LaunchContext {
    pub(crate) fn settings_changes(&self, c: &Config, mut changes: Values) -> Values {
        changes.retain(|k, _| !c.linux.pins.contains_key(k));
        changes
    }
    pub(crate) fn warp(&self) -> Option<std::ffi::OsString> {
        self.inherited("LARP_WARP").map(Into::into)
    }
    pub(crate) fn mouse_override(&self) -> Option<std::ffi::OsString> {
        self.env.0.get(OsStr::new("LARP_MOUSE_RAW_THREAD")).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_discards_stale_hooks_but_keeps_streamline_and_frame_settings() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let mut config = Config::default();
        config.paths.game_dir = root.join("game");
        std::fs::create_dir(&config.paths.game_dir).unwrap();
        std::fs::write(config.paths.game_dir.join(crate::config::GAME_EXE), b"").unwrap();
        let install = Install {
            scripts: root.join("linux"),
            core: root.join("vodka.exe"),
            shaders: root.join("shader-replace"),
        };
        let env = Environment(
            [
                ("HOME".into(), root.as_os_str().to_owned()),
                ("LARP_MFG_UNLOCKER".into(), "/old/unlocker.dll".into()),
                ("LARP_DLSS_INT8_FG".into(), "1".into()),
                ("LARP_DLSS_INT8".into(), "m-int8".into()),
                ("LARP_STREAMLINE_DIR".into(), "/custom/streamline".into()),
                ("LARP_FRAME_GENERATOR".into(), "dlss".into()),
                ("LARP_FRAME_GENERATION".into(), "3x".into()),
                ("LARP_XESS_FG".into(), "2".into()),
            ]
            .into(),
        );
        let ctx = LaunchContext::resolve(&mut config, env, install).unwrap();
        assert_eq!(
            ctx.inherited("LARP_STREAMLINE_DIR"),
            Some(OsStr::new("/custom/streamline"))
        );
        assert_eq!(
            ctx.inherited("LARP_FRAME_GENERATOR"),
            Some(OsStr::new("dlss"))
        );
        // The default Linux pin takes precedence over an inherited multiplier.
        assert_eq!(
            ctx.inherited("LARP_FRAME_GENERATION"),
            Some(OsStr::new("off"))
        );
        // The launch plan reads this one to keep the DLSS hooks out.
        assert_eq!(ctx.inherited("LARP_XESS_FG"), Some(OsStr::new("2")));
        for kind in [Kind::Play, Kind::Shaders] {
            let child = ctx.command(kind);
            for key in ["LARP_MFG_UNLOCKER", "LARP_DLSS_INT8_FG", "LARP_DLSS_INT8"] {
                assert!(ctx.inherited(key).is_none(), "{key}");
                assert!(
                    !child.get_envs().any(|(k, v)| k == key && v.is_some()),
                    "{key}"
                );
            }
        }
    }
}
