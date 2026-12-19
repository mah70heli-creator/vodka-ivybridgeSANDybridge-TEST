//! Filesystem operations run off the webview thread. Hold the same operation
//! and shutdown guards as installation until a save swap or rollback finishes.

use super::*;
use crate::{Launcher, Reply, begin_operation, reply};
use tauri::{State, async_runtime};

async fn read<T: Send + 'static>(work: impl FnOnce() -> Result<T> + Send + 'static) -> Reply<T> {
    async_runtime::spawn_blocking(move || reply(work()))
        .await
        .map_err(|error| error.to_string())?
}

async fn change<T: Send + 'static>(
    state: State<'_, Launcher>,
    busy: &'static str,
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Reply<T> {
    let state = state.inner().clone();
    read(move || {
        let (_operation, _settings) =
            begin_operation(&state, "Another launcher operation is in progress")
                .map_err(anyhow::Error::msg)?;
        ensure!(!state.runner.busy(), busy);
        let _transaction = crate::updater::begin_file_transaction()?;
        work()
    })
    .await
}

fn title(data_dir: &Path) -> Result<PathBuf> {
    Ok(crate::config::data_dir(data_dir)?.join(TITLE))
}

#[tauri::command]
pub(crate) async fn current_saves(data_dir: PathBuf) -> Reply<CurrentSaves> {
    read(move || super::current_saves(&data_dir)).await
}

#[tauri::command]
pub(crate) async fn list_save_backups(data_dir: PathBuf) -> Reply<Vec<backup::Backup>> {
    read(move || backup::list(&title(&data_dir)?)).await
}

#[tauri::command]
pub(crate) async fn backup_saves(
    state: State<'_, Launcher>,
    data_dir: PathBuf,
) -> Reply<backup::Backup> {
    change(state, SAVE_BUSY, move || {
        backup::snapshot(&title(&data_dir)?, Reason::Manual)
    })
    .await
}

#[tauri::command]
pub(crate) async fn restore_saves(
    state: State<'_, Launcher>,
    data_dir: PathBuf,
    backup_id: String,
) -> Reply<Option<String>> {
    change(state, SAVE_BUSY, move || {
        backup::restore(&title(&data_dir)?, &backup_id)
    })
    .await
}

#[tauri::command]
pub(crate) async fn preview_save_import(
    source: PathBuf,
    data_dir: PathBuf,
) -> Reply<ImportPreview> {
    read(move || preview(&source, &data_dir)).await
}

#[tauri::command]
pub(crate) async fn import_save_slots(
    state: State<'_, Launcher>,
    preview: ImportPreview,
    label: Option<String>,
) -> Reply<Imported> {
    change(state, IMPORT_BUSY, move || {
        import(
            &preview.source,
            &preview.data_dir,
            Some(&preview),
            label.as_deref(),
        )
    })
    .await
}

// Keep the string reply for the pre-redesign picker.
#[tauri::command]
pub(crate) async fn import_saves(
    state: State<'_, Launcher>,
    source: PathBuf,
    data_dir: PathBuf,
) -> Reply<String> {
    change(state, IMPORT_BUSY, move || {
        super::import_saves(&source, &data_dir)
    })
    .await
}

#[tauri::command]
pub(crate) async fn open_saves_folder(data_dir: PathBuf, backup_id: Option<String>) -> Reply<()> {
    read(move || {
        let title = title(&data_dir)?;
        let path = match backup_id {
            Some(id) => backup::lookup(&title, &id)?.path,
            None => title.join("saves"),
        };
        ensure!(regular_directory(&path)?, "No saves at {}", path.display());
        crate::open_directory(&path)
    })
    .await
}
