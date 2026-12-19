pub(crate) mod lease;
pub(crate) mod instance;
pub(crate) mod shortcut;
mod desktop;
#[cfg(not(test))]
pub(crate) use desktop::check_desktop;
pub(crate) use desktop::{open, startup_error};
pub(crate) mod checks;
mod bus;
mod hardware;
mod launch;
pub(crate) use launch::RunningChild;
mod legacy_config;
mod paths;
mod runner;
pub(crate) use hardware::detect;

pub(crate) fn primary_display() -> Option<(u32, u32)> {
    None
}
pub(crate) use legacy_config::{accept, candidate, prior, ready};
pub(crate) use paths::*;
pub(crate) use runner::*;
use std::{path::Path, process::Command};
pub(crate) fn command(path: impl AsRef<std::ffi::OsStr>) -> Command {
    Command::new(path)
}
pub(crate) fn run_nvprofile_elevated(_: &Path, _: &Path) -> bool {
    false
}
pub(crate) fn ensure_nvprofile(_: &Path, _: &Path, _: &mut crate::process::Output) {}
pub(crate) fn setup_preview(_: &str, _: bool, _: &crate::config::Config) -> anyhow::Result<serde_json::Value> {
    anyhow::bail!("Reviewed PC changes are available on Windows only")
}
pub(crate) fn setup_apply(
    _: &str,
    _: bool,
    _: &str,
    _: &crate::config::Config,
) -> anyhow::Result<crate::pcsetup::pagefile::Outcome> {
    anyhow::bail!("Reviewed PC changes are available on Windows only")
}

use crate::config::Config;
pub(crate) fn host_facts(
    base: &Path,
    c: &Config,
    mut f: super::Capabilities,
) -> super::Capabilities {
    f.update_mode = "manual";
    f.archive = "vodka-linux-x86_64.tar.gz";
    f.profile = false;
    f.agility = false;
    f.actions = vec![
        "play",
        "shaders",
        "checkSetup",
        "installCompiler",
        "releases",
    ];
    f.required_checks = vec!["gamefiles", "shaders", "setup"];
    f.runner_choices = vec!["proton", "wine"];
    f.default_pins = Options::default().pins;
    f.pickers = vec![
        ("gameDir", "fileOrDirectory"),
        ("proton", "directory"),
        ("wine", "file"),
        ("protonPrefix", "directory"),
        ("winePrefix", "directory"),
        ("fsr", "directory"),
    ];
    let env = Environment::capture();
    let mut effective = c.paths.clone();
    if let Err(error) = env.resolve_state(&mut effective) {
        f.messages.push(("repairPaths", error.to_string()));
    } else {
        f.data_dir = effective.data_dir;
        f.cache_dir = effective.cache_dir;
    }
    f.prefixes = c.linux.prefixes(&env).ok();
    f.import_path = candidate(base).ok().flatten();
    if let Err(error) = prior(base) {
        f.messages.push(("repairConfig", format!("{error:#}")));
    }
    match Install::resolve(&env, &c.paths.shader_replace) {
        Ok(i) => {
            if let Err(error) = i.validate(&c.paths.larp_exe) {
                f.messages.push(("coreConflict", error.to_string()));
            }
            f.runtime_dir = i.core.parent().map(Path::to_owned);
            f.core = i.core;
            f.shader_dir = Some(i.shaders);
        }
        Err(e) => {
            f.runtime_dir = None;
            f.shader_dir = None;
            f.messages.push(("repairInstall", format!("{e:#}")));
        }
    }
    f
}
pub(crate) fn dry_check(c: Config) -> anyhow::Result<String> {
    crate::process::dry_check(c)
}
