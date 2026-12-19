use std::path::PathBuf;
use tauri::Manager;

pub(crate) fn launcher_path(app: &tauri::AppHandle) -> std::io::Result<PathBuf> {
    // An AppImage mount disappears at exit. Use the persistent outer executable.
    match app.env().appimage {
        Some(file) => Ok(PathBuf::from(file)),
        None => std::env::current_exe(),
    }
}
