#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod bindings;
mod budget;
mod config;
mod cpu;
mod diagnostics;
mod first_run;
mod hardware;
mod instance;
mod mods;
mod pcsetup;
mod platform;
mod process;
mod profiles;
mod quick_play;
mod runtimes;
mod save_import;
mod settings;
mod shortcut;
mod updater;
mod window_state;

#[cfg(test)]
mod tests_contract;

use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex, MutexGuard},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use config::{Config, LaunchOptions, validate_path};
use serde::Serialize;
use settings::Values;
use tauri::{AppHandle, Manager, State, WindowEvent, async_runtime};

#[derive(Clone)]
struct Launcher {
    base: PathBuf,
    operations: Arc<Mutex<()>>,
    runtime_batch: Arc<Mutex<(u64, Option<runtimes::InstallBatch>)>>,
    auto_runtime: Arc<(Mutex<usize>, Condvar)>,
    pc_checks: Arc<Mutex<()>>,
    settings_io: Arc<Mutex<bool>>,
    session: Arc<Mutex<quick_play::Session>>,
    runner: process::Runner,
}

impl Launcher {
    fn new(base: PathBuf) -> Self {
        Self {
            base,
            operations: Arc::default(),
            runtime_batch: Arc::default(),
            auto_runtime: Arc::default(),
            pc_checks: Arc::default(),
            settings_io: Arc::default(),
            session: Arc::default(),
            runner: process::Runner::default(),
        }
    }
}

struct AutoRuntimeGuard {
    state: Arc<(Mutex<usize>, Condvar)>,
}

impl AutoRuntimeGuard {
    fn enter(state: &Arc<(Mutex<usize>, Condvar)>) -> Self {
        let mut active = state.0.lock().unwrap_or_else(|e| e.into_inner());
        *active += 1;
        Self { state: Arc::clone(state) }
    }
}

impl Drop for AutoRuntimeGuard {
    fn drop(&mut self) {
        let mut active = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
        *active = active.saturating_sub(1);
        if *active == 0 {
            self.state.1.notify_all();
        }
    }
}

fn cancel_and_wait_automatic_runtimes(state: &Launcher, timeout: Duration) -> Reply<()> {
    {
        let mut current = state.runtime_batch.lock().unwrap_or_else(|e| e.into_inner());
        if current.1.as_ref().is_some_and(|lease| lease.automatic)
            && let Some(active) = current.1.take()
        {
            active.cancel();
        }
    }
    let deadline = Instant::now() + timeout;
    let mut active = state.auto_runtime.0.lock().unwrap_or_else(|e| e.into_inner());
    while *active > 0 {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return Err("Runtimes are still finishing installation. Try Play again in a moment.".into());
        };
        let (guard, wait) = state.auto_runtime.1.wait_timeout(active, remaining).unwrap_or_else(|e| e.into_inner());
        active = guard;
        if wait.timed_out() && *active > 0 {
            return Err("Runtimes are still finishing installation. Try Play again in a moment.".into());
        }
    }
    Ok(())
}

type Reply<T> = std::result::Result<T, String>;

fn reply<T>(result: Result<T>) -> Reply<T> {
    result.map_err(|error| format!("{error:#}"))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Bootstrap {
    platform: platform::Capabilities,
    first_run: bool,
    app_version: String,
    system_language: Option<String>,
    config: Config,
    config_path: PathBuf,
    default_launch: LaunchOptions,
    single_key_actions: &'static [&'static str],
    definitions: Vec<settings::Definition>,
    notice: Option<String>,
    startup_status: Option<serde_json::Value>,
}

#[tauri::command]
async fn bootstrap(state: State<'_, Launcher>) -> Reply<Bootstrap> {
    let state = state.inner().clone();
    async_runtime::spawn_blocking(move || load_bootstrap(&state))
        .await
        .map_err(|error| error.to_string())?
}

fn load_bootstrap(state: &Launcher) -> Reply<Bootstrap> {
    load_when_available(state, || {})
}

fn load_when_available(state: &Launcher, waiting: impl FnOnce()) -> Reply<Bootstrap> {
    // A reload during an update must not persist migrations. If the update
    // fails, resume bootstrap after rollback instead of leaving an unwired UI.
    let _settings = match settings_write(&state.settings_io) {
        Ok(guard) => guard,
        Err(_) => {
            waiting();
            let _operation = state.operations.lock().unwrap();
            settings_write(&state.settings_io)?
        }
    };
    let config_path = state.base.join("launcher-config.json");
    let first_run = first_run::no_config(&config_path);
    let (config, notice) = match Config::load(&state.base) {
        Ok(config) => (config, None),
        Err(error) => (Config::initial(&state.base), Some(format!("{error:#}"))),
    };
    Ok(Bootstrap {
        platform: platform::capabilities(&state.base, &config),
        first_run: first_run && notice.is_none(),
        app_version: updater::CURRENT_VERSION.to_owned(),
        system_language: config::system_language(),
        config,
        config_path,
        default_launch: LaunchOptions::default(),
        single_key_actions: bindings::SINGLE_KEY_ACTIONS,
        definitions: settings::definitions(),
        notice,
        startup_status: state.session.lock().unwrap().take_status(),
    })
}

#[tauri::command]
async fn hardware_info() -> Reply<hardware::Hardware> {
    async_runtime::spawn_blocking(hardware::detect).await.map_err(|e|e.to_string())
}

#[tauri::command]
fn check_path(key: String, path: PathBuf) -> Reply<()> {
    reply(platform::check_path(&key, &path))
}

// The mutex serializes saves. A transition to frozen waits for the last
// writer, then releases the mutex so a late IPC cannot block the UI thread
// (including CloseRequested) during a download.
fn settings_write(io: &Mutex<bool>) -> Reply<MutexGuard<'_, bool>> {
    let frozen = io.lock().unwrap();
    if *frozen {
        return Err("An update is in progress".into());
    }
    Ok(frozen)
}

// Adapted from pLexiiCoGrapher's skuza-oss/vodka#1394. Always take operations
// first. While it is held, no update can freeze the launcher, so operations
// that don't touch settings can release the second guard immediately.
fn begin_operation<'a>(
    state: &'a Launcher,
    busy: &str,
) -> Reply<(MutexGuard<'a, ()>, MutexGuard<'a, bool>)> {
    let operation = state.operations.try_lock().map_err(|_| busy.to_owned())?;
    let settings = settings_write(&state.settings_io)?;
    Ok((operation, settings))
}

fn freeze_for_update<T>(state: &Launcher, update: impl FnOnce() -> Result<T>) -> Result<T> {
    let (_operation, mut frozen) =
        begin_operation(state, "Another installation or update is already in progress")
            .map_err(anyhow::Error::msg)?;
    ensure!(!state.runner.busy(), "Stop VODKA before installing an update");
    // A PC probe may be waiting on the NVIDIA driver. Never freeze editing
    // behind it. New probes must pass the settings gate after taking this lock.
    let checks = state.pc_checks.try_lock()
        .map_err(|_| anyhow::anyhow!("Checking your PC…"))?;
    *frozen = true;
    drop(checks);
    drop(frozen);
    let result = update();
    // On success the replacement process owns settings from now on.
    if result.is_err() {
        *state.settings_io.lock().unwrap() = false;
    }
    result
}

#[test]
fn updater_rejects_a_busy_pc_probe_without_freezing_settings() {
    let state = Launcher::new(PathBuf::new());
    guarded_pc_checks(&state, || {
        let update = freeze_for_update(&state, || -> Result<()> { panic!("overlapped probe") });
        assert_eq!(update.unwrap_err().to_string(), "Checking your PC…");
        assert!(settings_write(&state.settings_io).is_ok());
    }).unwrap();
    freeze_for_update(&state, || Ok(())).unwrap();
}

#[test]
fn updater_webview_reload_can_bootstrap_after_a_failed_install() {
    let temp = tempfile::tempdir().unwrap();
    let state = Launcher::new(temp.path().to_owned());
    let replacement = state.clone();
    let mut reloaded = None;
    let failure = freeze_for_update(&state, || -> Result<()> {
        let (notify, pending) = std::sync::mpsc::channel();
        reloaded = Some(std::thread::spawn(move || {
            load_when_available(&replacement, || notify.send(()).unwrap())
        }));
        pending.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
        anyhow::bail!("failed to restart")
    });
    assert_eq!(failure.unwrap_err().to_string(), "failed to restart");
    let boot = reloaded.unwrap().join().unwrap().unwrap();
    assert_eq!(boot.config_path, state.base.join("launcher-config.json"));
}

#[test]
fn updater_drains_saves_rejects_late_writes_and_reopens_only_on_failure() {
    let state = Launcher::new(PathBuf::new());
    let writer = settings_write(&state.settings_io).unwrap();
    std::thread::scope(|scope| {
        let child = scope.spawn(|| {
            freeze_for_update(&state, || -> Result<()> {
                assert!(state.operations.try_lock().is_err());
                assert!(*state.settings_io.try_lock().unwrap());
                assert!(settings_write(&state.settings_io).is_err());
                anyhow::bail!("simulated update failure")
            })
        });
        assert!(!child.is_finished());
        drop(writer);
        assert_eq!(
            child.join().unwrap().unwrap_err().to_string(),
            "simulated update failure"
        );
    });
    assert!(settings_write(&state.settings_io).is_ok());
    assert!(change_mod(&state, || Ok(())).is_ok());
    guarded_pc_checks(&state, || {
        assert!(state.operations.try_lock().is_ok());
        assert!(state.settings_io.try_lock().is_ok());
    })
    .unwrap();
    freeze_for_update(&state, || Ok(())).unwrap();
    assert!(settings_write(&state.settings_io).is_err());
}

#[test]
fn updater_success_rejects_late_operations_and_cannot_be_thawed_by_a_retry() {
    let temp = tempfile::tempdir().unwrap();
    let state = Launcher::new(temp.path().to_owned());
    let path = state.base.join("launcher-config.json");
    let original = br#"{"language":"obsolete"}"#;
    fs::write(&path, original).unwrap();

    freeze_for_update(&state, || Ok(())).unwrap();
    let frozen = "An update is in progress";
    let retry = freeze_for_update(&state, || -> Result<()> { panic!("ran a second update") });
    assert_eq!(retry.unwrap_err().to_string(), frozen);
    assert_eq!(load_bootstrap(&state).err().as_deref(), Some(frozen));
    assert_eq!(fs::read(path).unwrap().as_slice(), original);
    let change = change_mod(&state, || -> Result<()> { panic!("changed mods") });
    assert_eq!(change.unwrap_err(), frozen);
    assert_eq!(guarded_pc_checks(&state, || ()).unwrap_err(), frozen);
    let install = runtime_operation(&state, &state.base.join("vodka.exe"), false, |_| panic!("installed"));
    assert_eq!(install.err().unwrap().to_string(), frozen);
    assert!(*state.settings_io.try_lock().unwrap());
    assert!(state.operations.try_lock().is_ok());
}

#[test]
fn automatic_runtime_install_only_reserves_the_installation() {
    let temp = tempfile::tempdir().unwrap();
    let state = Launcher::new(temp.path().to_owned());
    let exe = state.base.join("vodka.exe");
    fs::write(&exe, b"fixture").unwrap();
    runtime_operation(&state, &exe, true, |root| {
        assert!(begin_operation(&state, "busy").is_ok());
        assert!(instance::lock_install(root).is_err());
        Ok(())
    }).unwrap();
    freeze_for_update(&state, || Ok(())).unwrap();
    assert!(runtime_operation(&state, &exe, true, |_| panic!("frozen")).is_err());
}

#[test]
fn updater_runtime_install_keeps_operations_exclusive_and_settings_available() {
    let temp = tempfile::tempdir().unwrap();
    let state = Launcher::new(temp.path().to_owned());
    let exe = state.base.join("vodka.exe");
    fs::write(&exe, b"fixture").unwrap();
    runtime_operation(&state, &exe, false, |_| {
        assert!(!*state.settings_io.try_lock().unwrap());
        assert!(state.operations.try_lock().is_err());
        let update = freeze_for_update(&state, || -> Result<()> { panic!("overlapped install") });
        assert_eq!(
            update.unwrap_err().to_string(),
            "Another installation or update is already in progress"
        );
        Ok(())
    })
    .unwrap();
    freeze_for_update(&state, || Ok(())).unwrap();
}

#[tauri::command]
fn save_config(
    app: AppHandle,
    state: State<'_, Launcher>,
    memory: State<'_, window_state::Memory>,
    config: Config,
) -> Reply<()> {
    let _lock = settings_write(&state.settings_io)?;
    reply(platform::ready(&state.base).and_then(|_| config.save(&state.base)))?;
    memory.set_enabled(config.remember_window_state);
    window_state::sync_windows_chrome(&app, &config.theme);
    Ok(())
}

#[tauri::command]
fn edit_profile(
    state: State<'_, Launcher>,
    config: Config,
    action: profiles::Action,
) -> Reply<(Config, Values)> {
    let (_operation, _settings) = begin_operation(&state, "profile-busy")?;
    if state.runner.busy() {
        return Err("profile-busy".into());
    }
    reply(platform::ready(&state.base))?;
    profiles::edit(&state.base, config, action).map_err(|error| error.to_string())
}

#[tauri::command]
fn export_profile(state: State<'_, Launcher>, config: Config, path: PathBuf) -> Reply<()> {
    let _settings = settings_write(&state.settings_io)?;
    reply(profiles::export(config, &path))
}

#[tauri::command]
fn load_settings(state: State<'_, Launcher>, data_dir: PathBuf) -> Reply<Values> {
    let _lock = state.settings_io.lock().unwrap();
    reply(config::data_dir(&data_dir).and_then(|dir| settings::load(&dir)))
}

#[tauri::command]
fn load_vram_observed(data_dir: PathBuf) -> Option<settings::VramObserved> {
    if !data_dir.is_absolute() { return None; }
    settings::load_vram_observed(&data_dir)
}

#[tauri::command]
fn save_settings(state: State<'_, Launcher>, data_dir: PathBuf, changes: Values) -> Reply<Values> {
    let _lock = settings_write(&state.settings_io)?;
    reply(config::data_dir(&data_dir).and_then(|dir| settings::save(&dir, &changes)))
}

#[tauri::command]
fn load_bindings(
    state: State<'_, Launcher>,
    bindings_path: PathBuf,
    game_dir: PathBuf,
    data_dir: PathBuf,
) -> Reply<bindings::BindingsPayload> {
    let _lock = state.settings_io.lock().unwrap();
    let target = bindings::resolve_path(&bindings_path, &game_dir, &data_dir, &state.base);
    reply(bindings::load(&target))
}

#[tauri::command]
fn save_bindings(
    state: State<'_, Launcher>,
    bindings_path: PathBuf,
    game_dir: PathBuf,
    data_dir: PathBuf,
    expected: bindings::Source,
    bindings: bindings::Bindings,
) -> Reply<bindings::BindingsPayload> {
    let _lock = settings_write(&state.settings_io)?;
    reply(bindings::write_resolved(
        &bindings_path, &game_dir, &data_dir, &state.base, Some(&expected),
        |path| bindings::edit(path, &expected, Some(bindings.clone())),
    ))
}

#[tauri::command]
fn reset_bindings(
    state: State<'_, Launcher>,
    bindings_path: PathBuf,
    game_dir: PathBuf,
    data_dir: PathBuf,
    expected: bindings::Source,
) -> Reply<bindings::BindingsPayload> {
    let _lock = settings_write(&state.settings_io)?;
    reply(bindings::write_resolved(
        &bindings_path, &game_dir, &data_dir, &state.base, Some(&expected),
        |path| bindings::edit(path, &expected, None),
    ))
}

#[tauri::command]
async fn start_process(
    app: AppHandle,
    state: State<'_, Launcher>,
    config: Config,
    kind: process::Kind,
    changes: Values,
) -> Reply<()> {
    let state = state.inner().clone();
    async_runtime::spawn_blocking(move || launch_process(app, &state, Some(config), kind, changes))
        .await.map_err(|e| e.to_string())?
}

fn launch_process(
    app: AppHandle,
    state: &Launcher,
    config: Option<Config>,
    kind: process::Kind,
    changes: Values,
) -> Reply<()> {
    let quick_play = config.is_none();
    guarded_start(state, config, |config| {
        reply(state.runner.start(app, &state.base, config, kind, changes, quick_play))
    })
}

fn guarded_start(
    state: &Launcher,
    config: Option<Config>,
    start: impl FnOnce(Config) -> Reply<()>,
) -> Reply<()> {
    // Quick-play (--play) bypasses the webview's runtime-auto join flow, so
    // cancel any background automatic runtime batch and wait briefly for its
    // install-folder lock to release before acquiring operations/runner locks.
    cancel_and_wait_automatic_runtimes(state, Duration::from_secs(5))?;
    let (_operation, _settings) =
        begin_operation(state, "Another installation or update is already in progress")?;
    if state.runner.busy() {
        return Err("An operation is already running".into());
    }
    // Only the owner may load (and potentially migrate) saved settings. Hold
    // the same guards for that read and the entire Play preflight.
    let config = match config {
        Some(config) => config,
        None => reply(Config::load(&state.base))?,
    };
    start(config)
}

#[tauri::command]
fn stop_process(state: State<'_, Launcher>) -> Reply<()> {
    reply(state.runner.stop())
}

#[derive(Serialize)]
struct RuntimeStatus {
    packages: Vec<runtimes::Status>,
    mismatch: Option<pcsetup::CoreMismatch>,
}

#[tauri::command]
async fn runtime_status(larp_exe: PathBuf) -> Reply<RuntimeStatus> {
    async_runtime::spawn_blocking(move || {
        let root = platform::validate_runtime(&larp_exe).and_then(|_| process::runtime_dir(&larp_exe)).ok();
        RuntimeStatus {
            packages: runtimes::list(root.as_deref()),
            mismatch: pcsetup::core_mismatch(&larp_exe),
        }
    })
    .await
    .map_err(|error| error.to_string())
}

fn runtime_operation(
    state: &Launcher,
    exe: &Path,
    automatic: bool,
    action: impl FnOnce(&Path) -> Result<()>,
) -> Result<Vec<runtimes::Status>> {
    // Background transfers only need the installation lock. Reserving all
    // launcher operations over network I/O would block profiles and saves.
    let _operation = if automatic {
        None
    } else {
        let (operation, _settings) = begin_operation(state, "An installation is already in progress")
            .map_err(anyhow::Error::msg)?;
        Some(operation)
    };
    if state.runner.busy() {
        return Err(instance::InstallBusy(
            "Stop the current VODKA operation before installing runtimes".into(),
        ).into());
    }
    let root = process::runtime_dir(exe)?;
    let _installation = instance::lock_install(&root)?;
    if automatic {
        drop(settings_write(&state.settings_io).map_err(instance::InstallBusy)?);
    }
    action(&root)?;
    Ok(runtimes::list(Some(&root)))
}

#[tauri::command]
fn begin_runtime_batch(state: State<'_, Launcher>, automatic: bool) -> u64 {
    let mut current = state.runtime_batch.lock().unwrap();
    if let Some(previous) = current.1.replace(runtimes::InstallBatch::new(automatic)) {
        previous.cancel();
    }
    current.0 += 1;
    current.0
}

#[tauri::command]
fn cancel_runtime_batch(state: State<'_, Launcher>, batch: u64) {
    let mut current = state.runtime_batch.lock().unwrap();
    if current.0 == batch && let Some(active) = current.1.take() {
        active.cancel();
    }
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum RuntimeFailure {
    Busy,
    Cancelled,
    // Preserve localized string errors for explicit repairs and download failures.
    #[serde(untagged)]
    Message(String),
}

fn runtime_failure(error: anyhow::Error, automatic: bool) -> RuntimeFailure {
    if automatic && error.is::<instance::InstallBusy>() {
        RuntimeFailure::Busy
    } else if automatic && error.is::<runtimes::InstallCancelled>() {
        RuntimeFailure::Cancelled
    } else {
        RuntimeFailure::Message(format!("{error:#}"))
    }
}

#[test]
fn runtime_contention_is_retryable_only_for_automatic_installs() {
    let dir = tempfile::tempdir().unwrap();
    let _held = instance::lock_install(dir.path()).unwrap();
    let error = || instance::lock_install(dir.path()).unwrap_err();
    let auto = runtime_failure(error(), true);
    assert_eq!(serde_json::to_value(auto).unwrap(), serde_json::json!({"kind":"busy"}));
    let manual = runtime_failure(error(), false);
    assert_eq!(serde_json::to_value(manual).unwrap(), error().to_string());
    let permanent = runtime_failure(anyhow::anyhow!("Access denied"), true);
    assert!(matches!(permanent, RuntimeFailure::Message(_)));
}

fn claim_runtime_batch(
    state: &Launcher,
    automatic: bool,
    batch: Option<u64>,
) -> Result<(runtimes::InstallBatch, Option<AutoRuntimeGuard>), RuntimeFailure> {
    if !automatic && batch.is_none() {
        return Ok((runtimes::InstallBatch::new(false), None));
    }
    let current = state.runtime_batch.lock().unwrap();
    let lease = current.1.as_ref()
        .filter(|lease| Some(current.0) == batch && lease.automatic == automatic)
        .ok_or_else(|| runtime_failure(runtimes::InstallCancelled.into(), automatic))?;
    // Register before releasing runtime_batch so quick-play cannot cancel
    // this lease and observe zero active installs between the two steps.
    let guard = automatic.then(|| AutoRuntimeGuard::enter(&state.auto_runtime));
    Ok((lease.clone(), guard))
}

#[test]
fn cancel_and_wait_automatic_runtimes_cancels_auto_batch_and_waits_for_release() {
    let state = Launcher::new(PathBuf::from("."));
    let auto_batch = runtimes::InstallBatch::new(true);
    let auto_clone = auto_batch.clone();
    state.runtime_batch.lock().unwrap().1 = Some(auto_batch);

    let (lease, guard) = claim_runtime_batch(&state, true, Some(0)).unwrap();
    assert_eq!(*state.auto_runtime.0.lock().unwrap(), 1);
    let waiter = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(25));
        drop(guard);
    });
    assert!(cancel_and_wait_automatic_runtimes(&state, Duration::from_secs(2)).is_ok());
    waiter.join().unwrap();
    assert!(auto_clone.remaining().is_err(), "automatic batch should be canceled");
    let cancelled = runtime_failure(lease.remaining().unwrap_err(), true);
    assert_eq!(serde_json::to_value(cancelled).unwrap(), serde_json::json!({"kind":"cancelled"}));
    assert!(matches!(claim_runtime_batch(&state, true, Some(0)), Err(RuntimeFailure::Cancelled)));
    assert!(matches!(claim_runtime_batch(&state, false, Some(0)), Err(RuntimeFailure::Message(_))));

    // Manual batches are not canceled by automatic quick-play cleanup.
    let manual_batch = runtimes::InstallBatch::new(false);
    let manual_clone = manual_batch.clone();
    state.runtime_batch.lock().unwrap().1 = Some(manual_batch);
    assert!(cancel_and_wait_automatic_runtimes(&state, Duration::from_millis(50)).is_ok());
    assert!(manual_clone.remaining().is_ok(), "manual batch must stay active");

    // Timeout returns a specific runtime message when an auto transfer is stuck.
    let _stuck = AutoRuntimeGuard::enter(&state.auto_runtime);
    let err = cancel_and_wait_automatic_runtimes(&state, Duration::from_millis(25)).unwrap_err();
    assert!(err.contains("Runtimes are still finishing installation"), "{err}");
}

#[tauri::command]
async fn install_runtimes(
    app: AppHandle,
    state: State<'_, Launcher>,
    larp_exe: PathBuf,
    id: Option<String>,
    automatic: Option<bool>,
    batch: Option<u64>,
) -> Result<Vec<runtimes::Status>, RuntimeFailure> {
    let state = state.inner().clone();
    async_runtime::spawn_blocking(move || {
        let automatic = automatic.unwrap_or(false);
        // Keep the guard until runtime_operation has released the installation lock.
        let (lease, _auto_guard) = claim_runtime_batch(&state, automatic, batch)?;
        runtime_operation(&state, &larp_exe, automatic, |root| {
            platform::validate_runtime(&larp_exe)?;
            runtimes::install(&app, root, id.as_deref(), &lease)
        }).map_err(|error| runtime_failure(error, automatic))
    })
    .await
    .map_err(|error| RuntimeFailure::Message(error.to_string()))?
}

#[tauri::command]
async fn import_runtime(
    app: AppHandle,
    state: State<'_, Launcher>,
    larp_exe: PathBuf,
    id: String,
    files: Vec<PathBuf>,
) -> Reply<Vec<runtimes::Status>> {
    let state = state.inner().clone();
    async_runtime::spawn_blocking(move || {
        reply(runtime_operation(&state, &larp_exe, false, |root| {
            platform::validate_runtime(&larp_exe)?;
            runtimes::import(&app, root, &id, &files)
        }))
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn check_update() -> Reply<updater::UpdateInfo> {
    platform::authorize_update()?;
    async_runtime::spawn_blocking(|| reply(updater::check()))
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn previous_releases() -> Reply<Vec<updater::UpdateInfo>> {
    platform::authorize_update()?;
    async_runtime::spawn_blocking(|| reply(updater::previous_releases()))
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn install_update(
    app: AppHandle,
    state: State<'_, Launcher>,
    larp_exe: PathBuf,
    version: Option<String>,
) -> Reply<updater::UpdateInfo> {
    platform::authorize_update()?;
    let state = state.inner().clone();
    async_runtime::spawn_blocking(move || {
        reply(freeze_for_update(&state, || {
            updater::install_and_restart(&app, &state.base, &larp_exe, version.as_deref())
        }))
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Community links the launcher may open. Only these fixed URLs are accepted.
const COMMUNITY_LINKS: &[(&str, &str)] = &[
    ("sdk-license", "https://learn.microsoft.com/legal/windows-sdk/license"),
    ("releases", "https://github.com/skuza-oss/vodka/releases"),
    ("report-issue", diagnostics::ISSUE_URL),
    ("fluxer", "https://fluxer.gg/KWtkSeP9"),
    ("kofi", "https://ko-fi.com/skuza"),
    ("larpcity-releases", "https://github.com/larpcity/larp/releases"),
    ("nvidia-driver", "https://www.nvidia.com/en-us/geforce/drivers/"),
];

/// The folder `vodka.exe` runs from (its runtimes, the MFG ini), or the
/// launcher's own folder when vodka.exe is not chosen yet.
fn runtime_root(state: &Launcher, config: &Config) -> PathBuf {
    process::runtime_dir(&config.paths.larp_exe).unwrap_or_else(|_| state.base.clone())
}

// The NVIDIA check runs the nvprofile command, which can save driver settings.
// This automatic startup task must not reserve Play's operation lock.
fn guarded_pc_checks<T>(state: &Launcher, check: impl FnOnce() -> T) -> Reply<T> {
    let _checks = state.pc_checks.lock().unwrap();
    drop(settings_write(&state.settings_io)?);
    Ok(check())
}

#[tauri::command]
async fn pc_checks(state: State<'_, Launcher>, config: Config, console: String, texture: String) -> Reply<Vec<pcsetup::Check>> {
    let state = state.inner().clone();
    async_runtime::spawn_blocking(move || {
        guarded_pc_checks(&state, || {
            let root = runtime_root(&state, &config);
            pcsetup::run_checks(&config, &root, &console, &texture)
        })
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn pc_fix(state: State<'_, Launcher>, config: Config, id: String) -> Reply<String> {
    let state = state.inner().clone();
    async_runtime::spawn_blocking(move || {
        let (_operation, settings) =
            begin_operation(&state, "Another launcher operation is in progress")?;
        drop(settings);
        let root = runtime_root(&state, &config);
        reply(pcsetup::apply(&id, &config, &root))
    })
    .await
    .map_err(|error| error.to_string())?
}

/// The exact change a reviewed PC Setup fix would make (`pagefile`, `dxr`),
/// or its restore. Read-only.
#[tauri::command]
async fn pc_setup_preview(state: State<'_, Launcher>, config: Config, id: String, restore: bool) -> Reply<serde_json::Value> {
    let state = state.inner().clone();
    async_runtime::spawn_blocking(move || {
        let (_operation, settings) =
            begin_operation(&state, "Another launcher operation is in progress")?;
        drop(settings);
        reply(platform::setup_preview(&id, restore, &config))
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Applies a previewed change by its token (one UAC prompt). Only tokens the
/// preview issued are accepted, once.
#[tauri::command]
async fn pc_setup_apply(
    state: State<'_, Launcher>,
    config: Config,
    id: String,
    restore: bool,
    token: String,
) -> Reply<pcsetup::pagefile::Outcome> {
    let state = state.inner().clone();
    async_runtime::spawn_blocking(move || {
        let (_operation, settings) =
            begin_operation(&state, "Another launcher operation is in progress")?;
        drop(settings);
        if state.runner.busy() {
            return Err("Stop the game or shader preparation before changing PC settings.".into());
        }
        let root = runtime_root(&state, &config);
        let _installation = reply(instance::lock_setup(&id, &root, &config))?;
        reply(platform::setup_apply(&id, restore, &token, &config))
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
fn find_saves(data_dir: PathBuf, extra: Option<PathBuf>) -> Vec<pcsetup::SaveSource> {
    pcsetup::find_saves(&data_dir, extra.as_deref())
}

#[tauri::command]
fn open_link(name: String) -> Reply<()> {
    reply((|| {
        let url = COMMUNITY_LINKS
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, url)| *url)
            .context("Unknown link")?;
        platform::open(url.as_ref())
    })())
}

#[tauri::command]
fn list_mods(config: Config) -> mods::ModList {
    mods::list(&config)
}

// Serialize changes with Play, shader preparation, save imports and updates.
fn change_mod<T>(state: &Launcher, change: impl FnOnce() -> Result<T>) -> Reply<T> {
    let (_operation, _settings) =
        begin_operation(state, "Another launcher operation is in progress")?;
    if state.runner.busy() {
        return Err("Stop the current operation before changing mods.".into());
    }
    reply(change())
}

#[tauri::command]
fn check_mods_dir(config: Config, path: PathBuf) -> Reply<PathBuf> {
    reply(mods::validate_extra_dir(&config, &path))
}

#[tauri::command]
fn toggle_mod(state: State<'_, Launcher>, config: Config, path: PathBuf, enabled: bool) -> Reply<PathBuf> {
    change_mod(&state, || mods::set_enabled(&config, &path, enabled))
}

#[tauri::command]
fn toggle_vise(state: State<'_, Launcher>, config: Config, enabled: bool) -> Reply<()> {
    change_mod(&state, || mods::set_vise_enabled(&config, enabled))
}

#[tauri::command]
fn toggle_vise_item(state: State<'_, Launcher>, config: Config, kind: String, name: String, enabled: bool) -> Reply<()> {
    change_mod(&state, || mods::set_vise_item_enabled(&config, &kind, &name, enabled))
}

#[tauri::command]
fn open_mods_folder(state: State<'_, Launcher>, config: Config, kind: String) -> Reply<()> {
    let dir = {
        let _settings = settings_write(&state.settings_io)?;
        reply(mods::open_target(&config, &kind))? // May create the folder.
    };
    reply(open_directory(&dir))
}

fn open_directory(path: &Path) -> Result<()> {
    platform::open(path.as_os_str())
}

#[tauri::command]
fn open_logs(state: State<'_, Launcher>) -> Reply<()> {
    let logs = state.base.join("logs");
    if !logs.is_dir() {
        let _settings = settings_write(&state.settings_io)?;
        reply(fs::create_dir_all(&logs).context("Creating the logs folder"))?;
    }
    reply(open_directory(&logs))
}

#[tauri::command]
fn open_cache(path: PathBuf) -> Reply<()> {
    reply((|| {
        validate_path("cacheDir", &path)?;
        ensure!(path.is_dir(), "The cache folder does not exist yet. Prepare shaders first.");
        open_directory(&path)
    })())
}

#[test]
fn open_cache_rejects_missing_or_relative_paths_without_creating_them() {
    let temp = tempfile::tempdir().unwrap();
    let missing = temp.path().join("missing");
    assert!(open_cache(missing.clone()).is_err());
    assert!(!missing.exists());
    assert!(open_cache(PathBuf::from(".")).is_err());
}

/// The build's identity (`build.rs`), kept in the executable as
/// `VODKA-BUILD-ID:<id>;` for scripts/build-release.ps1 to check.
#[used]
static BUILD_ID: &str = concat!("VODKA-BUILD-ID:", env!("VODKA_BUILD_ID"), ";");

fn startup_failure(app: &AppHandle, error: anyhow::Error) {
    let message = format!("{error:#}");
    eprintln!("{message}");
    platform::startup_error(app, message);
}

#[tauri::command]
fn finish_close(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, Launcher>,
) -> Result<bool, String> {
    if state.runner.busy() || !updater::begin_close() {
        return Ok(false);
    }
    window_state::flush_window(&window.as_ref().window());
    window.destroy().map_err(|error| error.to_string())?;
    Ok(true)
}

fn setup_launcher(app: &AppHandle) -> Result<()> {
    let base = platform::base_dir(&shortcut::launcher_path(app)?, || Ok(app.path().app_config_dir()?))?;
    app.manage(Launcher::new(base));
    instance::enter(app)?;
    if platform::UPDATES { updater::cleanup_old_launcher(); }
    let play = std::env::args_os().nth(1).is_some_and(|arg| arg == quick_play::ARG);
    quick_play::start(app, play)
}

fn main() {
    // Before any DLL load: never pick up game mod proxies beside the launcher.
    #[cfg(windows)]
    platform::dll_search::restrict();
    // The narrow elevated helper of PC Setup, before any window or
    // single-instance forwarding.
    #[cfg(windows)]
    if std::env::args_os().nth(1).as_deref() == Some(platform::review::HELPER_ARG.as_ref()) {
        let args: Vec<_> = std::env::args_os().skip(2).collect();
        std::process::exit(platform::review::helper_main(&args));
    }
    #[cfg(windows)]
    if std::env::args_os().nth(1).as_deref() == Some("--playtest-plan".as_ref()) {
        if let Err(error) = process::export_playtest_plan() {
            eprintln!("{error:#}");
            std::process::exit(2);
        }
        return;
    }
    #[cfg(all(target_os = "linux", not(test)))]
    if platform::lease::monitor_requested() {
        platform::lease::monitor().expect("Monitoring the runner lease");
        return;
    }
    #[cfg(all(target_os = "linux", not(test)))]
    if let Err(error) = platform::check_desktop() {
        eprintln!("{error}");
        std::process::exit(1);
    }
    // Keep the release identity in stripped ELF binaries under linker GC.
    #[cfg(target_os = "linux")]
    std::hint::black_box(concat!(
        "VODKA-SOURCE:", env!("VODKA_SOURCE_COMMIT"), ":", env!("CARGO_PKG_VERSION"), ";"
    ));
    std::hint::black_box(BUILD_ID);
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            if let Err(error) = setup_launcher(app.handle()) {
                startup_failure(app.handle(), error);
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event
                && (window.state::<Launcher>().runner.busy() || updater::busy())
            {
                api.prevent_close();
            }
            window_state::event(window, event);
        })
        .invoke_handler(tauri::generate_handler![
            bootstrap,
            finish_close,
            platform::check_setup,
            platform::install_compiler_ipc,
            platform::import_launcher_settings,
            hardware_info,
            check_path,
            first_run::inspect_game_dir,
            save_config,
            shortcut::create_desktop_shortcut,
            shortcut::remove_desktop_shortcut,
            edit_profile,
            export_profile,
            load_settings,
            load_vram_observed,
            save_settings,
            load_bindings,
            save_bindings,
            reset_bindings,
            start_process,
            stop_process,
            diagnostics::build_diagnostics,
            runtime_status,
            runtimes::open_runtime_folder,
            first_run::resolve_game_path,
            begin_runtime_batch,
            cancel_runtime_batch,
            install_runtimes,
            import_runtime,
            check_update,
            previous_releases,
            install_update,
            open_logs,
            open_cache,
            list_mods,
            check_mods_dir,
            toggle_mod,
            open_mods_folder,
            toggle_vise,
            toggle_vise_item,
            open_link,
            pc_checks,
            pc_fix,
            pc_setup_preview,
            pc_setup_apply,
            find_saves,
            save_import::commands::import_saves,
            save_import::commands::current_saves,
            save_import::commands::list_save_backups,
            save_import::commands::backup_saves,
            save_import::commands::restore_saves,
            save_import::commands::preview_save_import,
            save_import::commands::import_save_slots,
            save_import::commands::open_saves_folder,
        ])
        .run(tauri::generate_context!())
        .expect("VODKA Launcher failed to start");
}

// Preserve existing installations without selecting a developer-specific drive
// on a new player's PC just because a folder happens to exist there.
#[cfg(any(windows, test))]
fn use_legacy_directory(dir: &Path, debug: bool) -> bool {
    dir.join("launcher-config.json").is_file() || (debug && dir.parent().is_some_and(Path::is_dir))
}

#[test]
fn release_only_reuses_an_existing_legacy_configuration() {
    let tmp = tempfile::tempdir().unwrap();
    let old = tmp.path().join("larp-launcher");
    assert!(use_legacy_directory(&old, true));
    assert!(!use_legacy_directory(&old, false));
    fs::create_dir(&old).unwrap();
    assert!(!use_legacy_directory(&old, false));
    fs::write(old.join("launcher-config.json"), b"{}").unwrap();
    assert!(use_legacy_directory(&old, false));
}

fn portable_directory(dir: &Path) -> bool {
    dir.join("launcher-config.json").is_file() || dir.join("vodka-portable.txt").is_file()
}

#[test]
fn portable_mode_accepts_a_marker_or_an_existing_configuration() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    assert!(!portable_directory(dir));
    let marker = dir.join("vodka-portable.txt");
    fs::write(&marker, b"").unwrap();
    assert!(portable_directory(dir));
    assert!(!dir.join("launcher-config.json").exists());
    fs::remove_file(&marker).unwrap();
    fs::create_dir(&marker).unwrap();
    assert!(!portable_directory(dir));
    fs::write(dir.join("launcher-config.json"), b"{}").unwrap();
    assert!(portable_directory(dir));
}
