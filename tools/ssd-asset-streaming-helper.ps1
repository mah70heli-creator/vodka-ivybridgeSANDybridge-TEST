[CmdletBinding(SupportsShouldProcess = $true)]
param([Parameter(Mandatory)][string]$SourceTtdb,[Parameter(Mandatory)][string]$SsdTtdb,[switch]$Apply)
$ErrorActionPreference = 'Stop'
$SourceTtdb = (Resolve-Path -LiteralPath $SourceTtdb).Path.TrimEnd('\')
$SsdTtdb = [IO.Path]::GetFullPath($SsdTtdb).TrimEnd('\')
if (-not $Apply) { Write-Host 'DRY RUN. No files changed.'; Write-Host "HDD source: $SourceTtdb"; Write-Host "SSD target: $SsdTtdb"; Write-Host 'Re-run with -Apply after checking paths.'; exit 0 }
$known = @('graphics','interiors','lighting','maps','peds','props','terrain','ui','vehicles','vfxweapons','vfx','weapons')
$folders = @($known | Where-Object { Test-Path -LiteralPath (Join-Path $SourceTtdb $_) -PathType Container })
if ($folders.Count -eq 0) { throw "No recognized asset folders in $SourceTtdb; nothing changed." }
New-Item -ItemType Directory -Path $SsdTtdb -Force | Out-Null
function Get-TreeStats([string]$Path) { $files = @(Get-ChildItem -LiteralPath $Path -File -Recurse -Force); [pscustomobject]@{ Count=$files.Count; Bytes=[long](($files | Measure-Object Length -Sum).Sum) } }
foreach ($name in $folders) {
  $source=Join-Path $SourceTtdb $name; $target=Join-Path $SsdTtdb $name; $backup="$source.hdd-backup"
  if ((Get-Item -LiteralPath $source -Force).LinkType) { Write-Host "$name already linked; skipping."; continue }
  if (Test-Path -LiteralPath $backup) { throw "Backup exists: $backup. Inspect it first." }
  if (Test-Path -LiteralPath $target) { throw "SSD target exists: $target. Verify it manually first." }
  $before=Get-TreeStats $source; Write-Host "Copying $name ($($before.Count) files, $([math]::Round($before.Bytes/1GB,2)) GiB)..."
  New-Item -ItemType Directory -Path $target | Out-Null
  & robocopy $source $target /E /COPY:DAT /DCOPY:DAT /R:2 /W:1 /XJ /NP; $rc=$LASTEXITCODE
  if ($rc -ge 8) { throw "Robocopy failed for $name (exit $rc); original left untouched." }
  $after=Get-TreeStats $target
  if ($before.Count -ne $after.Count -or $before.Bytes -ne $after.Bytes) { throw "Copy verification failed for $name; original left untouched." }
  Rename-Item -LiteralPath $source -NewName "$name.hdd-backup"
  try { New-Item -ItemType SymbolicLink -Path $source -Target $target | Out-Null; if ((Get-Item -LiteralPath $source -Force).LinkType -ne 'SymbolicLink') { throw 'Link verification failed' }; Write-Host "Linked $name -> $target" }
  catch { if (Test-Path -LiteralPath $source) { Remove-Item -LiteralPath $source -Force }; Rename-Item -LiteralPath $backup -NewName $name; throw "Link failed; original restored. $($_.Exception.Message)" }
}
Write-Host 'Finished. Keep *.hdd-backup until the game is fully tested.'
Write-Host 'Rollback: remove the symlink folder and rename its matching *.hdd-backup to the original name.'
