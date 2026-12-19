//! Quick play creates no webview unless the user asks for it or Play fails.
use serde_json::{Value, json};
use tauri::{AppHandle, Listener, Manager, async_runtime};
use tauri_plugin_dialog::{DialogExt, MessageDialogKind};

use crate::{Launcher, Reply, Values, launch_process, process::Kind};

pub const ARG: &str = "--play";

#[derive(Default, PartialEq, Debug)]
enum Phase {
    #[default]
    Starting,
    Hidden,
    Opening,
    Visible,
    Exiting,
}

#[derive(Default)]
pub struct Session {
    phase: Phase,
    pending: Option<Value>,
    in_flight: bool,
    bootstrapped: bool,
}

#[derive(Debug, PartialEq)]
enum Action {
    Open,
    Focus,
    Play,
    Busy,
    WrongInstallation,
    Exit,
    None,
}

impl Session {
    pub fn take_status(&mut self) -> Option<Value> {
        self.bootstrapped = true;
        // A WebView can finish loading after show() failed. Its listener is
        // ready, but it must not change the lifetime of the hidden owner.
        if self.phase == Phase::Opening {
            self.phase = Phase::Visible;
        }
        self.pending.take()
    }

    pub fn retry_shown(&mut self) {
        if self.bootstrapped && self.phase == Phase::Opening {
            self.phase = Phase::Visible;
            self.pending = None;
        }
    }

    fn request(&mut self, play: bool) -> Action {
        match (&self.phase, play) {
            (Phase::Hidden, false) => {
                self.phase = Phase::Opening;
                Action::Open
            }
            (Phase::Visible, false) => Action::Focus,
            (Phase::Visible, true) => Action::Play,
            _ => Action::Busy,
        }
    }

    fn observe(&mut self, status: Value) -> Action {
        let finished = status["active"] == false;
        self.in_flight = !finished;
        if !matches!(self.phase, Phase::Hidden | Phase::Opening) {
            return Action::None;
        }
        let failed = status["failed"] == true;
        // Keep the complete process-status, including startupError and any
        // future diagnostics, for exactly one bootstrap of the normal UI.
        self.pending = Some(status);
        if !finished || self.phase == Phase::Opening {
            return Action::None;
        }
        if failed {
            self.phase = Phase::Opening;
            Action::Open
        } else {
            self.phase = Phase::Exiting;
            Action::Exit
        }
    }

    // Serialize the decision with observe(): a terminal event during a failed
    // open must neither strand the owner nor release it before the child exits.
    fn keep_hidden_after_error(&mut self) -> bool {
        if self.in_flight {
            self.phase = Phase::Hidden;
            true
        } else {
            self.phase = Phase::Exiting;
            false
        }
    }
}

fn preflight_error(message: String) -> Value {
    json!({
        "kind": "play", "active": false, "message": message,
        "failed": true, "cancelled": false, "startupError": null, "crash": null, "done": null, "total": null
    })
}

// Direct launches have no webview to ask for a different core. Keep the
// saved selection and record the mismatch in the normal launcher log.
pub(crate) fn pairing_warning(selected: &std::path::Path) -> Option<String> {
    let mismatch = crate::pcsetup::core_mismatch(selected)?;
    let action = match mismatch.bundled {
        Some(path) => format!("Matching bundled core: {}", path.display()),
        None => "Choose a matching core in Settings → Launcher → Folders → VODKA core.".into(),
    };
    Some(format!(
        "Core build mismatch: launcher {}, selected {} ({}). Continuing with the selected core. {action}",
        mismatch.launcher_build, mismatch.selected_build, selected.display()
    ))
}

fn play_saved(app: &AppHandle) -> Reply<()> {
    launch_process(
        app.clone(),
        &app.state::<Launcher>(),
        None,
        Kind::Play,
        Values::new(),
    )
}

fn focus(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

fn act(app: &AppHandle, action: Action) {
    let refusal = match action {
        Action::Exit => {
            app.exit(0);
            None
        }
        Action::Open => {
            if let Err(error) = crate::window_state::open(app) {
                let keep_hidden = app
                    .state::<Launcher>()
                    .session
                    .lock()
                    .unwrap()
                    .keep_hidden_after_error();
                if keep_hidden {
                    Some(format!(
                        "VODKA could not open the launcher window. The game is still running.\n\n{error:#}"
                    ))
                } else {
                    crate::startup_failure(app, error);
                    None
                }
            } else {
                None
            }
        }
        Action::Focus => {
            focus(app);
            None
        }
        Action::Play => play_saved(app).err(),
        Action::Busy => {
            Some("VODKA is already running or starting. Wait for it to finish.".to_owned())
        }
        Action::WrongInstallation => Some(
            "Another VODKA installation is already open. Close it before using this shortcut."
                .into(),
        ),
        Action::None => None,
    };
    if let Some(message) = refusal {
        focus(app);
        // A second --play must not publish a synthetic terminal status over
        // another run, and its owner may not have a webview at all.
        app.dialog()
            .message(message)
            .kind(MessageDialogKind::Warning)
            .show(|_| {});
    }
}

pub fn forward(app: &AppHandle, play: bool, same_installation: bool) {
    if play && !same_installation {
        act(app, Action::WrongInstallation);
        return;
    }
    let state = app.state::<Launcher>();
    let action = state.session.lock().unwrap().request(play);
    act(app, action);
}

pub fn start(app: &AppHandle, play: bool) -> anyhow::Result<()> {
    let state = app.state::<Launcher>();
    if !play {
        state.session.lock().unwrap().phase = Phase::Opening;
        return crate::window_state::open(app);
    }

    let session = state.session.clone();
    {
        let mut session = session.lock().unwrap();
        session.phase = Phase::Hidden;
        session.in_flight = true;
    }
    let handle = app.clone();
    // Register before preflight. Child spawn and diagnostics run asynchronously.
    let listener = app.listen("process-status", move |event| {
        let Ok(status) = serde_json::from_str::<Value>(event.payload()) else {
            return;
        };
        if status["active"] == false {
            handle.unlisten(event.id());
        }
        let action = session.lock().unwrap().observe(status);
        if action != Action::None {
            let app = handle.clone();
            // WebView2 creation must stay outside synchronous event handlers.
            async_runtime::spawn_blocking(move || act(&app, action));
        }
    });
    if let Err(error) = play_saved(app) {
        app.unlisten(listener);
        let action = state
            .session
            .lock()
            .unwrap()
            .observe(preflight_error(error));
        if action == Action::Open {
            crate::window_state::open(app)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Config, freeze_for_update, guarded_start};

    #[test]
    fn saved_play_migrates_only_after_admission_and_propagates_errors() {
        let dir = tempfile::tempdir().unwrap();
        let state = Launcher::new(dir.path().to_owned());
        let mut config = Config::default();
        for skip in [false, true] {
            config.launch.skip_intro = skip;
            config.save(dir.path()).unwrap();
            let result = guarded_start(&state, None, |loaded| {
                assert_eq!(loaded.launch.skip_intro, skip);
                assert!(state.settings_io.try_lock().is_err());
                assert!(state.operations.try_lock().is_err());
                Err("preflight failed".into())
            });
            assert_eq!(result.unwrap_err(), "preflight failed");
        }
        std::fs::write(dir.path().join("launcher-config.json"), "{").unwrap();
        let error =
            guarded_start(&state, None, |_| panic!("launched with invalid config")).unwrap_err();
        assert!(error.contains("launcher-config.json"));
    }

    #[test]
    fn forwarded_play_cannot_migrate_or_start_during_update_or_handoff() {
        let dir = tempfile::tempdir().unwrap();
        let state = Launcher::new(dir.path().to_owned());
        let path = dir.path().join("launcher-config.json");
        let original = br#"{"language":"obsolete"}"#;
        std::fs::write(&path, original).unwrap();
        let forwarded = || guarded_start(&state, None, |_| panic!("launched during update"));
        freeze_for_update(&state, || {
            assert!(forwarded().unwrap_err().contains("update"));
            Ok(())
        })
        .unwrap();
        assert!(forwarded().unwrap_err().contains("update"));
        assert_eq!(std::fs::read(path).unwrap(), original);
    }

    #[test]
    fn double_play_is_refused_and_plain_open_keeps_owner_alive() {
        let mut session = Session {
            phase: Phase::Hidden,
            ..Session::default()
        };
        assert_eq!(session.request(true), Action::Busy);
        let running = json!({"active": true, "message": "Game running"});
        assert_eq!(session.observe(running.clone()), Action::None);
        assert_eq!(session.request(false), Action::Open);
        assert_eq!(session.request(false), Action::Busy);
        assert_eq!(session.take_status(), Some(running));
        assert_eq!(
            session.observe(json!({"active":false, "failed": false})),
            Action::None
        );
        assert_eq!(session.request(false), Action::Focus);
        assert_eq!(session.request(true), Action::Play);
        session.phase = Phase::Hidden;
        assert_eq!(
            session.observe(json!({"active":false, "failed": false})),
            Action::Exit
        );
        assert_eq!(session.request(true), Action::Busy);
    }

    #[test]
    fn failed_forwarded_open_keeps_the_owner_until_the_terminal_event() {
        let mut session = Session {
            phase: Phase::Hidden,
            ..Session::default()
        };
        let running = json!({"active":true, "message":"Game running"});
        session.observe(running.clone());
        assert_eq!(session.request(false), Action::Open);
        assert!(session.keep_hidden_after_error());
        assert_eq!(session.pending, Some(running));
        assert_eq!(session.request(true), Action::Busy);
        assert_eq!(
            session.observe(json!({"active":false,"failed":false})),
            Action::Exit
        );
        // The opposite ordering: terminal status arrived while opening.
        session.phase = Phase::Opening;
        session.observe(json!({"active":false,"failed":true}));
        assert!(!session.keep_hidden_after_error());
        assert_eq!(session.phase, Phase::Exiting);
    }

    #[test]
    fn late_bootstrap_after_failed_show_cannot_strand_the_hidden_owner() {
        for retry in [true, false] {
            let mut session = Session {
                phase: Phase::Opening,
                in_flight: true,
                ..Session::default()
            };
            assert!(session.keep_hidden_after_error());
            session.take_status();
            assert_eq!(session.request(true), Action::Busy);
            if retry {
                assert_eq!(session.request(false), Action::Open);
                session.retry_shown();
                assert_eq!(session.request(false), Action::Focus);
            }
            assert_eq!(
                session.observe(json!({"active":false, "failed":false})),
                if retry { Action::None } else { Action::Exit }
            );
        }
    }

    #[test]
    fn bootstrap_delivers_structured_recovery_once_without_a_config_notice() {
        let dir = tempfile::tempdir().unwrap();
        let state = Launcher::new(dir.path().to_owned());
        for detail in [
            json!("enhancedBarriers"),
            json!({"d3d12": 2289696772u32}),
            Value::Null,
        ] {
            let mut failure = preflight_error("startup failed".into());
            failure["startupError"] = detail;
            let mut session = state.session.lock().unwrap();
            session.phase = Phase::Hidden;
            assert_eq!(session.observe(failure.clone()), Action::Open);
            drop(session);
            let first = crate::load_bootstrap(&state).unwrap();
            assert_eq!(first.notice, None);
            assert_eq!(
                serde_json::to_value(first).unwrap()["startupStatus"],
                failure
            );
            assert!(
                crate::load_bootstrap(&state)
                    .unwrap()
                    .startup_status
                    .is_none()
            );
        }
    }
}
