# Launcher save backups

The active save tree is `<data>/7952987A/saves`. The launcher leaves the
adjacent storage, settings, and shader cache alone. Changing the data folder
changes which backups the launcher shows.

## Storage and recovery

A new backup lives in `<data>/7952987A/saves-backup-v1-<Unix nanoseconds>/`.
Its `saves/` directory contains the entire previous tree. Its `backup.json`
records the directory ID, reason and number of readable story slots. Older
`saves-backup-<Unix nanoseconds>/` directories contain the tree directly.
The launcher can restore both layouts.

After a successful backup, the launcher keeps the ten newest managed backups
and all backups less than 24 hours old. The count may therefore exceed ten.
Cleanup skips older-format backups and directories with missing or invalid
records. Browsing the list never triggers cleanup.

Manual backups and launcher updates copy into a temporary directory on the
save volume. Updates take a snapshot after package verification, before
installing files. A backup error stops installation. An absent active tree
requires no backup.

Import and restore stage and validate the replacement before moving the
active directory into its backup. The launcher then renames the complete
staged tree into place. If that rename fails, the launcher moves the backup
back. If the rollback also fails, the error identifies the retained copy.
Each rename is atomic. A power loss between renames can leave the active
path absent. In that case, open Saves and restore the latest intact backup
before playing.

## UI integration

Use the typed functions in `launcher/src/api/saves.ts`. Dates are Unix
seconds. Treat labels, paths and reasons as plain text. Pass the preview
unchanged to `importSaves` after confirmation. It compares the current and
staged inventories again before swapping. Slot identity includes the profile,
title and container name, across both legacy and versioned formats. The
import retains other live story slots and takes non-story data from the
source. Restore replaces the entire tree. Keep the returned backup ID for
undo. A null ID means there was no previous tree.

The pre-redesign `import_saves` command still replaces the entire tree and
returns a message for existing callers. Use `import_save_slots` for the
Saves page and first-run import.
