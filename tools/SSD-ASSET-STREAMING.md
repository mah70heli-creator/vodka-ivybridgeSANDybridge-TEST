# SSD-backed asset folders for HDD installs

This helper relocates recognized high-traffic `ttdb` asset folders to an SSD and replaces the original HDD folders with NTFS symbolic links. VODKA/game paths remain unchanged. It supports either a combined `vfxweapons` folder or separate `vfx` and `weapons` folders, because community instructions differ on that name.

## Safety

- Run it first without `-Apply`; this is a dry run and changes nothing.
- Close the game and launcher before applying.
- Ensure the SSD has enough free space for the selected folders (community reports estimate about 57 GiB for a typical `ttdb` set; verify your own folder sizes).
- The script copies each folder with Robocopy, checks file count and total bytes, then renames the HDD original to `.hdd-backup` and creates a symlink.
- It deliberately does not delete backups. Keep them until you've tested gameplay and streaming.
- Symlink creation may require an elevated PowerShell window or Windows Developer Mode.
- Use only if your game installation actually has these folders under a `ttdb` directory. Do not point it at VODKA's shader/pipeline cache or unrelated data.

## Example

```powershell
# Dry run
.\tools\ssd-asset-streaming-helper.ps1 -SourceTtdb "E:\Games\Grand Theft Auto VI\game\data\ttdb" -SsdTtdb "C:\GTA6_SSD\data\ttdb"

# Apply after checking the paths and free space
.\tools\ssd-asset-streaming-helper.ps1 -SourceTtdb "E:\Games\Grand Theft Auto VI\game\data\ttdb" -SsdTtdb "C:\GTA6_SSD\data\ttdb" -Apply
```

This improves asset I/O only when the game is actually reading those folders. It cannot guarantee shorter startup, higher FPS, or fix CPU translation/pipeline compilation bottlenecks by itself. Compare launcher logs and test the same route/scene before and after.
