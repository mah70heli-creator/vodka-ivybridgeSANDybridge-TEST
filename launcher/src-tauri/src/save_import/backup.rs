//! Backups live beside the active tree on the same filesystem:
//! <data>/7952987A/saves-backup-v1-<Unix nanoseconds>/{backup.json,saves/}.
//! Old saves-backup-<Unix nanoseconds> directories contain the tree directly.
//! Only successfully published v1 backups participate in automatic retention.

use super::*;
use std::time::Duration;

const PREFIX: &str = "saves-backup-v1-";
const LEGACY: &str = "saves-backup-";
const RECORD: &str = "backup.json";
const KEEP: usize = 10;
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Debug, Serialize, Deserialize)]
struct Record {
    id: String,
    reason: String,
    slots: usize,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Backup {
    pub(super) id: String,
    pub(super) path: PathBuf,
    pub(super) created: u64,
    pub(super) slots: usize,
    pub(super) reason: String,
}

fn timestamp(id: &str) -> Option<u64> {
    let stamp = id
        .strip_prefix(PREFIX)
        .or_else(|| id.strip_prefix(LEGACY))?;
    let nanos = stamp.parse::<u64>().ok()?;
    (nanos.to_string() == stamp).then_some(nanos)
}

pub(super) fn lookup(title: &Path, id: &str) -> Result<Backup> {
    // Validate before joining. In particular, never accept a path from the UI.
    let nanos = timestamp(id).context("Invalid save backup ID")?;
    let root = title.join(id);
    ensure!(
        regular_directory(&root)?,
        "Backup no longer exists at {}",
        root.display()
    );
    let (path, slots, reason) = if id.starts_with(PREFIX) {
        let path = root.join("saves");
        let file = root.join(RECORD);
        ensure!(
            regular_directory(&path)? && data_file(&file),
            "Incomplete backup at {}",
            root.display()
        );
        let record: Record = serde_json::from_slice(
            &fs::read(&file).with_context(|| format!("Reading {}", file.display()))?,
        )
        .with_context(|| format!("Invalid backup record at {}", file.display()))?;
        ensure!(record.id == id, "Backup ID mismatch at {}", root.display());
        (path, record.slots, record.reason)
    } else {
        let slots = story_slots(&root).0;
        (root, slots, "Before import".into())
    };
    Ok(Backup {
        id: id.into(),
        path,
        created: nanos / 1_000_000_000,
        slots,
        reason,
    })
}

pub(super) fn list(title: &Path) -> Result<Vec<Backup>> {
    if !title.try_exists()? {
        return Ok(Vec::new());
    }
    let mut backups = Vec::new();
    for entry in fs::read_dir(title).with_context(|| format!("Reading {}", title.display()))? {
        let entry = entry?;
        let id = entry.file_name();
        // Leave foreign, incomplete or damaged backups alone. One unreadable
        // record must not prevent recovery from another backup.
        if let Some(id) = id.to_str()
            && timestamp(id).is_some()
            && let Ok(backup) = lookup(title, id)
        {
            backups.push(backup);
        }
    }
    backups.sort_by_cached_key(|b| std::cmp::Reverse(timestamp(&b.id)));
    Ok(backups)
}

fn prune(title: &Path, now: Duration, protected: &str) -> Result<()> {
    // Best effort, only after success. Never age out an old-format backup,
    // the newest backup, or one younger than a day (including clock rollback).
    for backup in list(title)?
        .into_iter()
        .filter(|b| b.id.starts_with(PREFIX))
        .skip(KEEP)
    {
        let stamp = Duration::from_nanos(timestamp(&backup.id).unwrap());
        if backup.id == protected || now.saturating_sub(stamp) < DAY {
            continue;
        }
        let root = title.join(&backup.id);
        if fs::read_dir(&root)?.count() == 2 {
            fs::remove_dir_all(&root)?;
        }
    }
    Ok(())
}

fn prepare(title: &Path, reason: Reason, slots: usize, copy: Option<&Path>) -> Result<Backup> {
    let stamp = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH)?;
    let id = format!("{PREFIX}{}", stamp.as_nanos());
    let root = title.join(&id);
    ensure!(!root.try_exists()?, reason.collision());
    let reason = reason.description();
    let record = Record {
        id: id.clone(),
        reason: reason.clone(),
        slots,
    };
    let staging = tempfile::tempdir_in(title)?;
    if let Some(current) = copy {
        copy_tree(current, &staging.path().join("saves"))
            .with_context(|| format!("Backing up {}", current.display()))?;
    }
    fs::write(staging.path().join(RECORD), serde_json::to_vec(&record)?)
        .with_context(|| format!("Writing backup record for {}", root.display()))?;
    fs::rename(staging.path(), &root)
        .with_context(|| format!("Creating backup at {}", root.display()))?;
    Ok(Backup {
        id,
        path: root.join("saves"),
        created: stamp.as_secs(),
        slots,
        reason,
    })
}

fn finish(title: &Path, backup: &Backup) {
    if let Ok(now) = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH)
        && let Err(error) = prune(title, now, &backup.id)
    {
        // A completed import must not look like a failed one and prompt a retry.
        eprintln!("Could not remove old save backups: {error:#}");
    }
}

pub(super) fn snapshot(title: &Path, reason: Reason) -> Result<Backup> {
    let current = title.join("saves");
    ensure!(
        regular_directory(&current)?,
        "No saves to back up at {}",
        current.display()
    );
    let backup = prepare(title, reason, story_slots(&current).0, Some(&current))?;
    finish(title, &backup);
    Ok(backup)
}

pub(crate) fn before_update(base: &Path, version: &str) -> Result<()> {
    use crate::config::Config;
    let config = Config::read_saved(base)?.unwrap_or_else(|| Config::initial(base));
    let dir = config.paths.data_dir;
    if dir.as_os_str().is_empty() {
        return Ok(());
    }
    let title = crate::config::absolute(&dir)?.join(TITLE);
    if regular_directory(&title.join("saves"))? {
        crate::config::data_dir(&dir)?;
        snapshot(&title, Reason::Update(version.into()))?;
    }
    Ok(())
}

// Only remove the record if we know no displaced saves remain. Never entrust
// a live backup to a TempDir destructor: rollback itself can fail.
fn discard_empty(title: &Path, backup: &Backup) {
    let root = title.join(&backup.id);
    if matches!(fs::symlink_metadata(&backup.path), Err(e) if e.kind() == io::ErrorKind::NotFound) {
        let _ = fs::remove_file(root.join(RECORD));
        let _ = fs::remove_dir(root);
    }
}

pub(super) fn install(staged: &Path, title: &Path, reason: Reason) -> Result<Option<Backup>> {
    let action = if matches!(reason, Reason::Restore) {
        "Installing the restored saves"
    } else {
        "Installing the imported saves"
    };
    let active = title.join("saves");
    let backup = if regular_directory(&active)? {
        let backup = prepare(title, reason, story_slots(&active).0, None)?;
        if let Err(error) = fs::rename(&active, &backup.path) {
            discard_empty(title, &backup);
            return Err(error).with_context(|| format!("Backing up {}", active.display()));
        }
        Some(backup)
    } else {
        None
    };
    let result = install_or_restore(
        staged,
        &active,
        backup.as_ref().map(|b| b.path.as_path()),
        action,
    );
    if let Some(b) = &backup {
        if result.is_ok() {
            finish(title, b);
        } else {
            discard_empty(title, b);
        }
    }
    result?;
    Ok(backup)
}

pub(super) fn restore(title: &Path, id: &str) -> Result<Option<String>> {
    let backup = lookup(title, id)?;
    let staging = tempfile::tempdir_in(title)?;
    let staged = staging.path().join("saves");
    copy_tree(&backup.path, &staged)
        .with_context(|| format!("Copying backup from {}", backup.path.display()))?;
    validate_staged_saves(&staged)?;
    let slots = story_slots(&staged).0;
    ensure!(
        slots == backup.slots && (slots > 0 || id.starts_with(PREFIX)),
        "Backup at {} is incomplete. Expected {} slots, found {}.",
        backup.path.display(),
        backup.slots,
        slots
    );
    Ok(install(&staged, title, Reason::Restore)
        .with_context(|| format!("Restoring backup from {}", backup.path.display()))?
        .map(|b| b.id))
}

#[test]
fn retention_only_removes_managed_backups_outside_both_protections() {
    let temp = tempfile::tempdir().unwrap();
    let title = temp.path();
    let make = |stamp: Duration| {
        let id = format!("{PREFIX}{}", stamp.as_nanos());
        let root = title.join(&id);
        fs::create_dir_all(root.join("saves")).unwrap();
        let record = Record {
            id,
            slots: 0,
            reason: "Manual backup".into(),
        };
        fs::write(root.join(RECORD), serde_json::to_vec(&record).unwrap()).unwrap();
        root
    };
    let now = DAY * 30;
    let old = make(DAY);
    let legacy = title.join("saves-backup-1234");
    fs::create_dir(&legacy).unwrap();
    let foreign = make(DAY * 2);
    fs::write(foreign.join("notes"), b"personal").unwrap();
    let damaged = make(DAY * 3);
    fs::write(damaged.join(RECORD), b"torn").unwrap();
    let recent = make(now - DAY + Duration::from_secs(1));
    for i in 0..KEEP {
        make(now + Duration::from_secs(i as u64));
    }
    prune(title, now, "").unwrap();
    assert!(!old.exists());
    assert!(legacy.exists() && foreign.exists() && damaged.exists() && recent.exists());
    assert_eq!(list(title).unwrap().len(), KEEP + 3);
    prune(title, now + DAY * 2, "").unwrap();
    assert!(!recent.exists());
    assert_eq!(list(title).unwrap().len(), KEEP + 2);
}
