use crate::config::{Config, GAME_EXE};
use anyhow::{Context, Result, ensure};
use std::{
    collections::BTreeMap,
    env,
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

#[derive(Clone)]
pub(crate) struct Environment(pub(super) BTreeMap<OsString, OsString>);
impl Environment {
    pub(crate) fn capture() -> Self {
        let mut vars: BTreeMap<_, _> = env::vars_os()
            .filter(|(key, _)| {
                let name = key.to_string_lossy();
                !matches!(
                    &*name,
                    "BASH_ENV" | "ENV" | "SHELLOPTS" | "BASHOPTS" | "CDPATH" | "GLOBIGNORE"
                ) && !name.starts_with("BASH_FUNC_")
            })
            .collect();
        let path = env::split_paths(
            vars.get(OsStr::new("PATH"))
                .cloned()
                .unwrap_or_default()
                .as_os_str(),
        )
        .filter(|p| p.is_absolute())
        .chain([PathBuf::from("/usr/bin"), PathBuf::from("/bin")])
        .collect::<Vec<_>>();
        vars.insert("PATH".into(), env::join_paths(path).unwrap_or_default());
        Self(vars)
    }
    pub(super) fn value(&self, key: &str) -> Option<&OsStr> {
        self.0
            .get(OsStr::new(key))
            .filter(|v| !v.is_empty())
            .map(AsRef::as_ref)
    }
    pub(super) fn path(&self, key: &str) -> Option<PathBuf> {
        self.value(key).map(PathBuf::from)
    }
    pub(super) fn home(&self) -> Result<PathBuf> {
        self.path("HOME")
            .filter(|p| p.is_absolute())
            .context("Set HOME to an absolute Linux path")
    }
    pub(super) fn xdg(&self, key: &str, default: &str) -> Result<PathBuf> {
        let home = self.home()?;
        Ok(self
            .path(key)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| home.join(default)))
    }
    pub(super) fn data(&self) -> Result<PathBuf> {
        Ok(self.xdg("XDG_DATA_HOME", ".local/share")?.join("vodka"))
    }
    pub(super) fn expand(&self, p: &Path) -> Result<PathBuf> {
        let p = if let Ok(rel) = p.strip_prefix("~") {
            self.home()?.join(rel)
        } else {
            p.to_owned()
        };
        ensure!(
            p.is_absolute() && !p.to_string_lossy().contains(['\r', '\n', '\\', ':']),
            "Use an absolute Linux path without colons, backslashes or newlines: {}",
            p.display()
        );
        Ok(p)
    }
    pub(super) fn resolved(&self, p: &Path) -> Result<PathBuf> {
        // Match common.sh linux_path, including dangling aliases and missing leaves.
        let out = Command::new("/usr/bin/realpath")
            .args(["-mz", "--"])
            .arg(self.expand(p)?)
            .output()?;
        ensure!(out.status.success(), "Cannot resolve {}", p.display());
        self.expand(Path::new(
            std::str::from_utf8(&out.stdout)?
                .strip_suffix('\0')
                .context("Invalid path")?,
        ))
    }
    pub(crate) fn game(&self, input: &Path) -> Result<PathBuf> {
        let p = self.expand(input)?;
        let file = if p.is_dir() {
            if p.join(GAME_EXE).is_file() {
                p.join(GAME_EXE)
            } else {
                p.join("game").join(GAME_EXE)
            }
        } else {
            p
        };
        ensure!(
            file.is_file()
                && file
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("exe")),
            "Choose the game executable or its folder"
        );
        self.resolved(&file)
    }
    pub(crate) fn populate(&self, c: &mut Config) -> Result<()> {
        let p = &mut c.paths;
        let game_auto = p.game_dir.as_os_str().is_empty();
        let data_auto = p.data_dir.as_os_str().is_empty();
        let cache_auto = p.cache_dir.as_os_str().is_empty();
        if game_auto {
            p.game_dir = self
                .path("LARP_GAME_EXE")
                .or_else(|| self.path("LARP_GAME_DIR"))
                .unwrap_or_default();
        }
        if !p.game_dir.as_os_str().is_empty()
            && let Ok(file) = self.game(&p.game_dir)
        {
            p.game_dir = file.parent().unwrap().to_owned();
            if file.file_name() != Some(OsStr::new(GAME_EXE)) {
                c.linux.game_file = file;
            }
        }
        self.resolve_state(p)?;
        let automatic = &mut c.linux.automatic;
        automatic.clear();
        for (key, auto, value) in [
            ("gameDir", game_auto, &p.game_dir),
            ("dataDir", data_auto, &p.data_dir),
            ("cacheDir", cache_auto, &p.cache_dir),
        ] {
            if auto && !value.as_os_str().is_empty() {
                automatic.insert(key.into(), value.clone());
            }
        }
        Ok(())
    }
    pub(crate) fn resolve_state(&self, p: &mut crate::config::Paths) -> Result<()> {
        if p.data_dir.as_os_str().is_empty() {
            p.data_dir = self
                .path("LARP_LINUX_DATA")
                .or_else(|| self.path("LARP_DATA_DIR"))
                .unwrap_or(self.data()?.join("data"));
        }
        if p.cache_dir.as_os_str().is_empty() {
            p.cache_dir = self
                .path("LARP_LINUX_CACHE")
                .or_else(|| self.path("LARP_CACHE_DIR"))
                .unwrap_or(self.xdg("XDG_CACHE_HOME", ".cache")?.join("vodka"));
        }
        p.data_dir = self.resolved(&p.data_dir)?;
        p.cache_dir = self.resolved(&p.cache_dir)?;
        Ok(())
    }
}

pub(crate) fn base_dir(launcher: &Path, _: impl FnOnce() -> Result<PathBuf>) -> Result<PathBuf> {
    let default = Environment::capture()
        .xdg("XDG_CONFIG_HOME", ".config")?
        .join("vodka");
    Ok(launcher
        .parent()
        .filter(|dir| crate::portable_directory(dir))
        .map(Path::to_owned)
        .unwrap_or(default))
}
pub(crate) fn save_candidates() -> Vec<(PathBuf, String)> {
    let env = Environment::capture();
    [
        env.data().map(|d| d.join("data")),
        env.xdg("XDG_CONFIG_HOME", ".config")
            .map(|d| d.join("app.skuza.vodka/data")),
        env.xdg("XDG_DATA_HOME", ".local/share")
            .map(|d| d.join("larp/data")),
    ]
    .into_iter()
    .flatten()
    .map(|d| (d, "Previous Linux install".into()))
    .collect()
}
// Keep effective paths for shared save, backup and settings consumers, but
// persist only the paths the player actually chose. A UI edit breaks the
// equality with the bootstrap snapshot and becomes an explicit override.
pub(crate) fn for_storage(config: &Config) -> Config {
    let mut saved = config.clone();
    let automatic = std::mem::take(&mut saved.linux.automatic);
    let p = &mut saved.paths;
    if automatic.get("gameDir") == Some(&p.game_dir) {
        p.game_dir.clear();
        saved.linux.game_file.clear();
    }
    for (key, value) in [("dataDir", &mut p.data_dir), ("cacheDir", &mut p.cache_dir)] {
        if automatic.get(key) == Some(value) {
            value.clear();
        }
    }
    saved
}

pub(crate) fn initial(_: &Path) -> Config {
    let env = Environment::capture();
    let mut c = Config::default();
    if env.value("VODKA_RUNNER") == Some(OsStr::new("wine")) {
        c.linux.runner = super::Runner::Wine;
    }
    let _ = env.populate(&mut c);
    if let Ok(install) = Install::resolve(&env, &c.paths.shader_replace) {
        c.paths.larp_exe = install.core;
    }
    c
}

#[derive(Debug)]
pub(crate) struct Install {
    pub(super) scripts: PathBuf,
    pub(crate) core: PathBuf,
    pub(crate) shaders: PathBuf,
}
impl Install {
    pub(crate) fn resolve(env: &Environment, pack: &Path) -> Result<Self> {
        let exe = env::current_exe()?;
        let dev = cfg!(debug_assertions)
            .then(|| env.path("VODKA_DEV_ROOT"))
            .flatten();
        let root = dev
            .as_deref()
            .unwrap_or(exe.parent().context("Missing launcher directory")?);
        Self::at(env, root, pack, dev.is_some())
    }
    fn at(env: &Environment, root: &Path, pack: &Path, dev: bool) -> Result<Self> {
        let root = env.expand(root)?.canonicalize()?;
        let scripts = root.join("linux");
        for name in ["run.sh", "setup.sh", "common.sh"] {
            let file = scripts.join(name);
            ensure!(
                file.is_file() && file.canonicalize()? == file,
                "Missing or linked launcher script: {}",
                file.display()
            );
        }
        ensure!(
            dev || root.join("vodka.exe").is_file(),
            "Extract the complete Linux package beside the launcher"
        );
        let mut install = Self {
            scripts,
            core: PathBuf::new(),
            shaders: PathBuf::new(),
        };
        let mut cmd = install.script(env, "setup.sh");
        if !pack.as_os_str().is_empty() {
            cmd.env("LARP_SHADER_REPLACE", env.expand(pack)?);
        }
        let output = cmd.arg("--print-layout").output()?;
        ensure!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let mut paths = std::str::from_utf8(&output.stdout)?.split_terminator('\0');
        install.core = env.expand(Path::new(paths.next().context("Missing runtime path")?))?;
        install.shaders = env.expand(Path::new(paths.next().context("Missing shader path")?))?;
        ensure!(
            paths.next().is_none()
                && install.core.canonicalize()? == install.core
                && (dev || install.core == root.join("vodka.exe")),
            "The runtime is outside this installation"
        );
        if !dev && pack.as_os_str().is_empty() && env.value("LARP_SHADER_REPLACE").is_none() {
            ensure!(
                install.shaders == root.join("shader-replace"),
                "The bundled shader directory escapes this installation"
            );
        }
        Ok(install)
    }
    pub(super) fn script(&self, env: &Environment, name: &str) -> Command {
        let mut cmd = Command::new("/bin/bash");
        cmd.env_clear()
            .envs(&env.0)
            .current_dir(&self.scripts)
            .stdin(Stdio::null())
            .arg(self.scripts.join(name))
            .env_remove("VODKA_EXPECTED_CORE");
        if !self.core.as_os_str().is_empty() {
            cmd.env("VODKA_EXPECTED_CORE", &self.core);
        }
        cmd
    }
    pub(crate) fn validate(&self, exe: &Path) -> Result<()> {
        ensure!(
            exe.as_os_str().is_empty() || exe == self.core,
            "The selected core differs from this installation. Select {}.",
            self.core.display()
        );
        Ok(())
    }
}

pub(crate) fn system_language() -> Option<String> {
    locale(
        ["LC_ALL", "LC_MESSAGES", "LANG"]
            .into_iter()
            .filter_map(|k| env::var(k).ok()),
    )
}
fn locale(vars: impl Iterator<Item = String>) -> Option<String> {
    let value = vars.into_iter().find(|s| !s.is_empty())?;
    let name = value.split(['.', '@']).next()?.replace('_', "-");
    (!matches!(name.as_str(), "C" | "POSIX" | "")).then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn locale_stops_at_the_first_nonempty_category() {
        assert_eq!(
            locale(["", "C.UTF-8", "fr_FR"].map(String::from).into_iter()),
            None
        );
        assert_eq!(
            locale(["pt_BR.UTF-8@latin"].map(String::from).into_iter()).as_deref(),
            Some("pt-BR")
        );
    }
    #[test]
    fn no_ancestor_discovery_or_escaping_scripts() {
        let t = tempfile::tempdir().unwrap();
        let r = t.path();
        let scripts = r.join("linux");
        std::fs::create_dir(&scripts).unwrap();
        for n in ["run.sh", "setup.sh"] {
            std::fs::write(scripts.join(n), "touch executed").unwrap();
        }
        std::os::unix::fs::symlink("/bin/true", scripts.join("common.sh")).unwrap();
        let env = Environment::capture();
        assert!(Install::at(&env, &scripts, Path::new(""), true).is_err());
        assert!(Install::at(&env, r, Path::new(""), true).is_err());
        assert!(!scripts.join("executed").exists());
    }
}

pub(crate) fn shader_dir(root: &Path) -> Option<PathBuf> {
    let env = Environment::capture();
    if env.value("LARP_SHADER_REPLACE").is_none() && root.join("shader-replace").is_dir() {
        return Some(root.join("shader-replace"));
    }
    let install = Install::resolve(&env, Path::new("")).ok()?;
    (install.core.parent() == Some(root) && install.shaders.is_dir()).then_some(install.shaders)
}

pub(crate) fn check_path(key: &str, path: &Path) -> Result<()> {
    let env = Environment::capture();
    match key {
        "gameDir" => {
            env.game(path)?;
        }
        "larpExe" => {
            ensure!(!path.as_os_str().is_empty(), "Check the VODKA core in Settings → Launcher → Folders.");
            super::validate_runtime(path)?;
        }
        "proton" | "wine" | "protonPrefix" | "winePrefix" | "fsr" => {
            if !path.as_os_str().is_empty() {
                let p = env.expand(path)?;
                match key {
                    "wine" => ensure!(p.is_file(), "Select the Wine executable"),
                    "proton" => ensure!(p.join("proton").is_file(), "Choose a Proton installation"),
                    "fsr" => ensure!(p.is_dir(), "Choose the FSR runtime folder"),
                    _ => {
                        crate::config::writable_dir(&env.resolved(&p)?)?;
                    }
                }
            }
        }
        _ => crate::config::validate_path(key, path)?,
    }
    Ok(())
}

/// When a package is moved, refresh a missing core from the trusted layout.
/// A still-present external selection requires explicit user resolution.
pub(crate) fn migrate_core(paths: &mut crate::config::Paths, _: Option<&Path>) -> bool {
    if paths.larp_exe.is_file() {
        return false;
    }
    if let Ok(install) = Install::resolve(&Environment::capture(), &paths.shader_replace) {
        paths.larp_exe = install.core;
    }
    // Resolve for this session without rewriting settings at startup.
    false
}
