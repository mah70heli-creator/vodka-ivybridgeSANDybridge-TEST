//! Read-only setup hints. Only the normal path checks determine launch readiness.
use std::{
    fs::{self, File},
    io::{BufReader, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

#[cfg(any(test, windows))]
use crate::config;
use crate::{Reply, reply};
use quick_xml::{Reader, events::Event};

// Called under the settings lock before Config::load can migrate a saved config.
// A broken link or an unreadable config is not a new installation.
pub fn no_config(path: &Path) -> bool {
    matches!(fs::symlink_metadata(path), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
}

#[tauri::command]
pub async fn inspect_game_dir(path: PathBuf) -> Reply<Option<String>> {
    tauri::async_runtime::spawn_blocking(move || inspect(&path))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub(crate) fn resolve_game_path(path: PathBuf) -> Reply<(PathBuf, PathBuf)> {
    #[cfg(target_os = "linux")]
    {
        let file = reply(crate::platform::Environment::capture().game(&path))?;
        let folder = file.parent().ok_or("Missing game folder")?.to_owned();
        Ok((folder, file))
    }
    #[cfg(windows)]
    {
        reply(config::validate_path("gameDir", &path))?;
        let file = path.join(config::GAME_EXE);
        Ok((path, file))
    }
}

fn inspect(path: &Path) -> Reply<Option<String>> {
    let (folder, file) = resolve_game_path(path.to_owned())?;
    Ok(image_version(&file).or_else(|| manifest_version(&folder)))
}

// Same PE TimeDateStamp and SizeOfImage pair as larp-ultrawide's BUILDS.
// This is a display hint, not a substitute for the loader's full build check.
fn image_version(path: &Path) -> Option<String> {
    let mut exe = File::open(path).ok()?;
    let mut dos = [0; 64];
    exe.read_exact(&mut dos).ok()?;
    if !dos.starts_with(b"MZ") {
        return None;
    }
    let offset = u32::from_le_bytes(dos[60..].try_into().ok()?);
    exe.seek(SeekFrom::Start(offset.into())).ok()?;
    let mut pe = [0; 0x54];
    exe.read_exact(&mut pe).ok()?;
    let timestamp = u32::from_le_bytes(pe[8..12].try_into().ok()?);
    let size = u32::from_le_bytes(pe[0x50..].try_into().ok()?);
    (pe.starts_with(b"PE\0\0") && (timestamp, size) == (0x6AF783D4, 0xB06D000))
        .then(|| "1.0.2.1".to_owned())
}

fn manifest_version(path: &Path) -> Option<String> {
    let file = path.join("MicrosoftGame.Config");
    if !file.is_file() {
        return None;
    }
    // Only read the package identity near the start of the manifest.
    let mut reader = Reader::from_reader(BufReader::new(File::open(file).ok()?.take(256 * 1024)));
    let mut buffer = Vec::new();
    loop {
        match reader.read_event_into(&mut buffer).ok()? {
            Event::Start(tag) | Event::Empty(tag) if tag.name().as_ref() == "Identity" => {
                let attr = tag.try_get_attribute("Version").ok()??;
                let version = attr.value.as_ref();
                let mut parts = version.split('.');
                for _ in 0..4 {
                    let part = parts.next()?;
                    if !part.bytes().all(|b| b.is_ascii_digit()) || part.parse::<u16>().is_err() {
                        return None;
                    }
                }
                return parts.next().is_none().then(|| version.to_owned());
            }
            Event::Eof => return None,
            _ => buffer.clear(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Config, Launcher, load_bootstrap};

    #[test]
    fn only_a_missing_configuration_is_first_run() {
        let temp = tempfile::tempdir().unwrap();
        let state = Launcher::new(temp.path().to_owned());
        let first = load_bootstrap(&state).unwrap();
        assert!(first.first_run);
        assert!(!first.config_path.exists());
        Config::default().save(temp.path()).unwrap();
        assert!(!load_bootstrap(&state).unwrap().first_run);
        fs::write(first.config_path, b"{").unwrap();
        let broken = load_bootstrap(&state).unwrap();
        assert!(!broken.first_run && broken.notice.is_some());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn inspection_and_selection_agree_on_nested_and_custom_game_files() {
        let root = tempfile::tempdir().unwrap();
        let game = root.path().join("game");
        fs::create_dir(&game).unwrap();
        let standard = game.join(config::GAME_EXE);
        let custom = game.join("alternate.EXE");
        fs::write(&standard, []).unwrap();
        fs::write(&custom, []).unwrap();
        for (path, file) in [
            (root.path(), standard.as_path()),
            (game.as_path(), standard.as_path()),
            (custom.as_path(), custom.as_path()),
        ] {
            assert_eq!(resolve_game_path(path.to_owned()).unwrap(), (game.clone(), file.to_owned()));
            assert_eq!(inspect(path).unwrap(), None);
        }
    }

    #[test]
    fn inspection_validates_the_folder_and_never_guesses_an_unknown_version() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        assert!(inspect(dir).is_err());
        let exe = dir.join(config::GAME_EXE);
        fs::write(&exe, b"MZ").unwrap();
        assert_eq!(inspect(dir).unwrap(), None);
        let manifest = dir.join("MicrosoftGame.Config");
        fs::write(
            &manifest,
            r#"<Game><Identity Version="unavailable"/></Game>"#,
        )
        .unwrap();
        assert_eq!(inspect(dir).unwrap(), None);
        fs::write(
            &manifest,
            r#"<Game><!-- <Identity Version="1.2.3.4"/> --><Identity Version="2.3.4.5"/></Game>"#,
        )
        .unwrap();
        assert_eq!(inspect(dir).unwrap().as_deref(), Some("2.3.4.5"));
        let mut image = [0u8; 256];
        image[..2].copy_from_slice(b"MZ");
        image[60] = 0x80;
        image[0x80..0x84].copy_from_slice(b"PE\0\0");
        image[0x88..0x8c].copy_from_slice(&0x6AF783D4u32.to_le_bytes());
        image[0xd0..0xd4].copy_from_slice(&0xB06D000u32.to_le_bytes());
        fs::write(&exe, image).unwrap();
        assert_eq!(inspect(dir).unwrap().as_deref(), Some("1.0.2.1"));
        image[0x88] = 0;
        fs::write(&exe, image).unwrap();
        assert_eq!(inspect(dir).unwrap().as_deref(), Some("2.3.4.5"));
    }
}
