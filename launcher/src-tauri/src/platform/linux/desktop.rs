use anyhow::{Context, Result, ensure};
use std::{ffi::OsStr, process::Stdio};

// Tao panics during GTK initialization before a window or dialog can open.
// Leave display selection to GTK, including Wayland's default socket.
#[cfg(not(test))]
pub(crate) fn check_desktop() -> Result<()> {
    use std::{env, path::PathBuf};

    let display = [
        "DISPLAY",
        "WAYLAND_DISPLAY",
        "WAYLAND_SOCKET",
        "BROADWAY_DISPLAY",
    ]
    .iter()
    .any(|key| env::var_os(key).is_some_and(|value| !value.is_empty()));
    let default_wayland = || {
        env::var_os("XDG_RUNTIME_DIR")
            .is_some_and(|dir| PathBuf::from(dir).join("wayland-0").exists())
    };
    ensure!(
        display || default_wayland(),
        "VODKA needs a graphical desktop session. Open vodka-launcher from your desktop or use bash linux/run.sh --help for command-line options."
    );
    Ok(())
}

pub(crate) fn open(target: &OsStr) -> Result<()> {
    let mut child = super::command("/usr/bin/xdg-open")
        .arg(target)
        .stdin(Stdio::null())
        .env_remove("BASH_ENV")
        .env_remove("ENV")
        .spawn()
        .context("Install xdg-utils to open links and folders")?;
    // Desktop handlers may keep the helper alive until the application exits.
    // Report immediate errors and always reap long-lived helpers off the UI thread.
    if let Some(status) = child.try_wait()? {
        ensure!(status.success(), "xdg-open failed: {status}");
    } else {
        std::thread::spawn(move || match child.wait() {
            Ok(s) if s.success() => {}
            result => eprintln!("xdg-open failed: {result:?}"),
        });
    }
    Ok(())
}

pub(crate) fn startup_error(app: &tauri::AppHandle, message: String) {
    use tauri_plugin_dialog::{DialogExt, MessageDialogKind};
    let handle = app.clone();
    app.dialog()
        .message(message)
        .kind(MessageDialogKind::Error)
        .show(move |_| handle.exit(1));
}
