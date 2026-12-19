//! Compile-time host boundary. Keep IPC and title policy in shared code.
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::*;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub(crate) use linux::*;
#[cfg(not(any(windows, target_os = "linux")))]
compile_error!("The launcher supports Windows and Linux only.");

// Exercise freedesktop quoting on both hosts.
#[cfg(all(windows, test))]
#[path = "linux/shortcut.rs"]
mod linux_shortcut_tests;

use crate::{Launcher, Reply, begin_operation, config::Config, reply};
use serde::Serialize;
use std::path::{Path, PathBuf};
use tauri::{State, async_runtime};

/// The Linux shell owns the guest lifecycle, paths and preparation output.
pub(crate) const WRAPPED: bool = cfg!(target_os = "linux");
pub(crate) const UPDATES: bool = cfg!(windows);
pub(crate) fn authorize_update() -> Reply<()> {
    if UPDATES {
        Ok(())
    } else {
        Err("Use the manual Linux release archive".into())
    }
}
pub(crate) fn runtime_allowed(id: &str) -> bool {
    cfg!(windows) || id != "agility"
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Capabilities {
    update_mode: &'static str,
    archive: &'static str,
    profile: bool,
    agility: bool,
    shortcut: bool,
    required_checks: Vec<&'static str>,
    actions: Vec<&'static str>,
    runtime_dir: Option<PathBuf>,
    core: PathBuf,
    shader_dir: Option<PathBuf>,
    data_dir: PathBuf,
    cache_dir: PathBuf,
    logs: PathBuf,
    runner_choices: Vec<&'static str>,
    default_pins: crate::settings::Values,
    pickers: Vec<(&'static str, &'static str)>,
    prefixes: Option<[PathBuf; 2]>,
    import_path: Option<PathBuf>,
    key_hints: Vec<(&'static str, &'static str)>,
    messages: Vec<(&'static str, String)>,
}
pub(crate) fn capabilities(base: &Path, c: &Config) -> Capabilities {
    let root = c.paths.larp_exe.parent().map(Path::to_owned);
    let facts = Capabilities {
        update_mode: "automatic",
        archive: "vodka-win64.zip",
        profile: true,
        agility: true,
        shortcut: true,
        required_checks: vec!["cpu", "gamefiles", "shaders"],
        actions: vec!["play", "shaders", "profile", "update"],
        runtime_dir: root.clone(),
        core: c.paths.larp_exe.clone(),
        shader_dir: root.and_then(|r| crate::pcsetup::resolve_shader_replace_dir(c, &r)),
        data_dir: c.paths.data_dir.clone(),
        cache_dir: c.paths.cache_dir.clone(),
        logs: base.join("logs"),
        runner_choices: vec![],
        default_pins: Default::default(),
        pickers: vec![("gameDir", "directory"), ("larpExe", "exe")],
        prefixes: None,
        import_path: None,
        key_hints: vec![("search", "Ctrl+K")],
        messages: vec![],
    };
    host_facts(base, c, facts)
}

#[tauri::command]
pub(crate) async fn check_setup(state: State<'_, Launcher>, config: Config) -> Reply<String> {
    let state = state.inner().clone();
    async_runtime::spawn_blocking(move || {
        let (_op, _settings) = begin_operation(&state, "An operation is in progress")?;
        if state.runner.busy() {
            return Err("Stop the active operation first".into());
        }
        reply(dry_check(config))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CompilerResult {
    installed: String,
    recheck: Option<Result<String, String>>,
}

#[tauri::command]
pub(crate) async fn install_compiler_ipc(
    state: State<'_, Launcher>,
    consent: bool,
    config: Option<Config>,
) -> Reply<CompilerResult> {
    let state = state.inner().clone();
    async_runtime::spawn_blocking(move || {
        let (_op, settings) = begin_operation(&state, "An operation is in progress")?;
        drop(settings);
        if state.runner.busy() {
            return Err("Stop the active operation first".into());
        }
        let installed = reply(install_compiler(consent))?;
        let recheck = config.map(|c| reply(dry_check(c)));
        Ok(CompilerResult { installed, recheck })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub(crate) fn import_launcher_settings(state: State<'_, Launcher>, import: bool) -> Reply<Config> {
    let (_op, _settings) = begin_operation(&state, "An operation is in progress")?;
    if state.runner.busy() {
        return Err("Stop the active operation first".into());
    }
    reply(accept(&state.base, import))
}
