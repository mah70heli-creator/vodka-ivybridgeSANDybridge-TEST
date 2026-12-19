<#
.SYNOPSIS
Collect one private VIrage v0.7.0 session from a verified staged package.
.DESCRIPTION
Use a frozen cache, title settings, runtime tree and package inventory. Pass both
capture switches for unscored evidence. No inherited game overrides or extra args.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Executable,
    [Parameter(Mandatory)][string]$Inventory,
    [Parameter(Mandatory)][string]$Profile,
    [Parameter(Mandatory)][string]$GameExe,
    [Parameter(Mandatory)][string]$SuiteRoot,
    [Parameter(Mandatory)][string]$VirageDir,
    [Parameter(Mandatory)][string]$CacheDir,
    [Parameter(Mandatory)][string]$TitleSettingsDir,
    [Parameter(Mandatory)][string]$DlssDir,
    [Parameter(Mandatory)][ValidatePattern('^[0-9a-f]{64}$')][string]$RuntimeSha256,
    [Parameter(Mandatory)][ValidateSet('A','A2','B')][string]$Role,
    [ValidateSet('vodka-gate','vodka-rain-gate','vodka-visual-gate',
                 'vodka-fast-drive-visual','vodka-visual-all-zones')][string]$Track = 'vodka-gate',
    [string]$RunsDir = 'F:\Temp\virage-runs',
    [switch]$CaptureVisuals,
    [switch]$CaptureVideo
)
$ErrorActionPreference = 'Stop'
if ($CaptureVisuals.IsPresent -ne $CaptureVideo.IsPresent) { throw 'Use both capture switches together.' }
if (Get-Process 'vodka*','larp*' -ErrorAction SilentlyContinue) { throw 'Active session. Collection cancelled.' }
$parent = Join-Path ([IO.Path]::GetFullPath($RunsDir)) ([guid]::NewGuid().ToString())
if ($parent -notmatch '^F:\\') { throw 'Use private scratch on F:.' }
$collector = Join-Path $PSScriptRoot 'visual-probe.py'
$argv = @('-I','-B',$collector,'collect','--track',$Track,'--role',$Role,'--parent',$parent,
          '--runtime-sha256',$RuntimeSha256)
$inputs = @{executable=$Executable; inventory=$Inventory; profile=$Profile; game=$GameExe; suite=$SuiteRoot;
            virage=$VirageDir; cache=$CacheDir; settings=$TitleSettingsDir; runtime=$DlssDir}
foreach ($entry in $inputs.GetEnumerator()) {
    $argv += @("--$($entry.Key)", (Resolve-Path -LiteralPath $entry.Value).ProviderPath)
}
if ($CaptureVisuals) { $argv += '--visual' }
& python @argv
exit $LASTEXITCODE
