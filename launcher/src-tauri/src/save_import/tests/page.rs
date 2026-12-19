use super::*;
use std::time::Duration;

fn set_date(path: &Path, seconds: u64) {
    fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(seconds))
        .unwrap();
}

#[test]
fn overview_and_preview_are_read_only_and_use_real_display_names() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("data");
    let title = data.join(TITLE);
    let empty = current_saves(&data).unwrap();
    assert_eq!((empty.slots, empty.newest, empty.label), (0, None, None));
    assert!(backup::list(&title).unwrap().is_empty());
    assert!(backup::snapshot(&title, Reason::Manual).is_err());
    assert!(!data.exists());

    write(&title.join(LEGACY), b"legacy");
    write(
        &title.join("saves/profile/game/SARC0001/.display"),
        b"First",
    );
    set_date(&title.join(LEGACY), 100);
    assert_eq!(
        current_saves(&data).unwrap().label.as_deref(),
        Some("First")
    );
    let dir = write_version(
        &title.join("saves/profile/game"),
        "SARC0002",
        "v1",
        &["blob"],
    );
    let manifest = dir.join("manifest");
    write(
        &manifest,
        &save_layout::manifest("SARC0002", "Latest", &["save"]),
    );
    set_date(&manifest, 200);
    let current = current_saves(&data).unwrap();
    assert_eq!(current.path, title.join("saves"));
    assert_eq!((current.slots, current.newest), (2, Some(200)));
    assert_eq!(current.label.as_deref(), Some("Latest"));
    set_date(&manifest, 100);
    assert_eq!(current_saves(&data).unwrap().label, None);

    let before = snapshot(temp.path());
    assert!(preview(&data, &data).is_err());
    assert!(preview(&data, &temp.path().join("new")).is_ok());
    assert_eq!(snapshot(temp.path()), before);
}

#[test]
fn confirmed_import_replaces_matching_slots_and_restore_can_be_undone() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("data");
    let title = data.join(TITLE);
    let active = title.join("saves");
    let source = temp.path().join("source");
    let incoming = source.join(TITLE).join("saves");
    write(&title.join(LEGACY), b"active");
    write(&active.join("profile/game/SARC0002/save"), b"keep");
    write(
        &active.join("elsewhere/game/SARC0001/save"),
        b"other profile",
    );
    let original = snapshot(&active);
    let version = write_version(&incoming.join("profile/game"), "SARC0001", "v1", &["old"]);
    set_date(&version.join("manifest"), 100);
    write(&incoming.join("profile/game/SARC0003/save"), b"another");
    set_date(&incoming.join("profile/game/SARC0003/save"), 200);
    let before = snapshot(temp.path());
    let plan = preview(&source, &data).unwrap();
    assert_eq!(snapshot(temp.path()), before);
    assert_eq!((plan.slots, plan.newest, plan.older), (2, Some(200), true));
    assert_eq!(
        plan.replaced_slots,
        [Slot {
            profile: "profile".into(),
            title: "game".into(),
            name: "SARC0001".into()
        }]
    );
    let confirmed: ImportPreview =
        serde_json::from_value(serde_json::to_value(plan).unwrap()).unwrap();
    let imported = import(&source, &data, Some(&confirmed), Some("LarpCity")).unwrap();
    assert_eq!(imported.slots, 2);
    let id = imported.backup_id.unwrap();
    let previous = backup::lookup(&title, &id).unwrap();
    assert_eq!(previous.reason, "Before import from LarpCity");
    assert_eq!(previous.slots, 3);
    assert_eq!(snapshot(&previous.path), original);
    assert_eq!(current_saves(&data).unwrap().slots, 4);
    assert_eq!(
        fs::read(active.join("profile/game/SARC0002/save")).unwrap(),
        b"keep"
    );
    assert_eq!(
        fs::read(active.join("elsewhere/game/SARC0001/save")).unwrap(),
        b"other profile"
    );
    assert_eq!(
        modified_seconds(
            &active
                .join(version.strip_prefix(&incoming).unwrap())
                .join("manifest")
        ),
        Some(100)
    );
    let merged = snapshot(&active);
    let undo = backup::restore(&title, &id).unwrap().unwrap();
    assert_eq!(snapshot(&active), original);
    assert_eq!(snapshot(&previous.path), original);
    let list = backup::list(&title).unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].id, undo);
    assert_eq!(list[0].reason, "Before restore");
    assert_eq!(list[0].slots, 4);
    backup::restore(&title, &undo).unwrap();
    assert_eq!(snapshot(&active), merged);
}

#[test]
fn stale_confirmation_rejects_new_collisions_before_installing() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source");
    let data = temp.path().join("dest");
    write(&source.join(TITLE).join(LEGACY), b"import");
    let plan = preview(&source, &data).unwrap();
    assert!(!plan.older);
    assert!(plan.replaced_slots.is_empty());
    write(&data.join(TITLE).join(LEGACY), b"new");
    let before = snapshot(temp.path());
    let error = import(&source, &data, Some(&plan), None).unwrap_err();
    assert!(error.to_string().contains("Review the import"));
    assert_eq!(snapshot(temp.path()), before);
}

#[test]
fn first_import_and_legacy_restore_without_active_tree_return_no_undo_id() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source");
    let data = temp.path().join("dest");
    let title = data.join(TITLE);
    write(&source.join(TITLE).join(LEGACY), b"import");
    let plan = preview(&source, &data).unwrap();
    assert!(
        import(&source, &data, Some(&plan), None)
            .unwrap()
            .backup_id
            .is_none()
    );
    let old = "saves-backup-1234567890000000000";
    fs::rename(title.join("saves"), title.join(old)).unwrap();
    let list = backup::list(&title).unwrap();
    assert_eq!((list[0].created, list[0].slots), (1234567890, 1));
    assert!(backup::restore(&title, old).unwrap().is_none());
    assert_eq!(fs::read(title.join(LEGACY)).unwrap(), b"import");
}

#[test]
fn manual_and_update_backups_preserve_dates_and_do_not_migrate_config() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path();
    let data = base.join("custom-data");
    let title = data.join(TITLE);
    let config = base.join("launcher-config.json");
    let bytes = serde_json::to_vec(&serde_json::json!({
        "paths": { "dataDir": data }, "language": "unknown", "future": 1
    }))
    .unwrap();
    write(&config, &bytes);
    before_update(base, "1.0").unwrap();
    assert!(!data.exists());
    write(&title.join(LEGACY), b"before");
    set_date(&title.join(LEGACY), 100);
    let manual = backup::snapshot(&title, Reason::Manual).unwrap();
    write(&title.join(LEGACY), b"after");
    before_update(base, "1.0").unwrap();
    assert_eq!(fs::read(&config).unwrap(), bytes);
    let list = backup::list(&title).unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].reason, "Before update to v1.0");
    assert_eq!(list[1].reason, "Manual backup");
    assert_eq!(list[1].id, manual.id);
    backup::restore(&title, &manual.id).unwrap();
    assert_eq!(fs::read(title.join(LEGACY)).unwrap(), b"before");
    assert_eq!(current_saves(&data).unwrap().newest, Some(100));
    write(&config, b"invalid");
    assert!(before_update(base, "2.0").is_err());
    assert_eq!(backup::list(&title).unwrap().len(), 3);
}

#[test]
fn restore_rejects_paths_missing_records_and_partial_trees_without_displacing_progress() {
    let temp = tempfile::tempdir().unwrap();
    let title = temp.path();
    write(&title.join(LEGACY), b"original");
    let backup = backup::snapshot(title, Reason::Manual).unwrap();
    fs::remove_file(backup.path.join("profile/game/SARC0001/save")).unwrap();
    let before = snapshot(title);
    for id in [
        "../saves",
        "saves-backup-v1-23/..",
        "saves-backup-123",
        "",
        &backup.id,
    ] {
        assert!(backup::restore(title, id).is_err(), "{id}");
        assert_eq!(snapshot(title), before);
    }
    write(&title.join(&backup.id).join("backup.json"), b"torn");
    assert!(backup::restore(title, &backup.id).is_err());
    assert!(backup::list(title).unwrap().is_empty());
    assert_eq!(fs::read(title.join(LEGACY)).unwrap(), b"original");
}

#[cfg(windows)]
#[test]
fn locked_save_aborts_manual_and_update_backups_without_publishing_partial_files() {
    use std::os::windows::fs::OpenOptionsExt;
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("data");
    let title = data.join(TITLE);
    write(&title.join(LEGACY), b"original");
    write(
        &temp.path().join("launcher-config.json"),
        &serde_json::to_vec(&serde_json::json!({"paths":{"dataDir": data}})).unwrap(),
    );
    let lock = fs::File::options()
        .read(true)
        .share_mode(0)
        .open(title.join(LEGACY))
        .unwrap();
    assert!(backup::snapshot(&title, Reason::Manual).is_err());
    assert!(before_update(temp.path(), "1.0").is_err());
    drop(lock);
    assert_unchanged(&title);
}

#[cfg(windows)]
#[test]
fn locked_active_directory_aborts_restore_and_leaves_both_trees_in_place() {
    use std::os::windows::fs::OpenOptionsExt;
    use windows::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };

    let temp = tempfile::tempdir().unwrap();
    let title = temp.path();
    write(&title.join(LEGACY), b"old");
    let old = backup::snapshot(title, Reason::Manual).unwrap();
    write(&title.join(LEGACY), b"new");
    let before = snapshot(title);
    let lock = fs::File::options()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0)
        .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE).0)
        .open(title.join("saves"))
        .unwrap();
    let error = backup::restore(title, &old.id).unwrap_err();
    assert!(format!("{error:#}").contains("Backing up"), "{error:#}");
    drop(lock);
    assert_eq!(snapshot(title), before);
}
