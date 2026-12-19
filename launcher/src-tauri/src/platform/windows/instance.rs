use std::path::PathBuf;
pub(crate) fn launcher_path(_: &tauri::AppHandle) -> std::io::Result<PathBuf> {
    std::env::current_exe()
}
