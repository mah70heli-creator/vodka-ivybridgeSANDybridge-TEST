#requires -Version 5.1
<#
.SYNOPSIS
Use Full -CollectPlan for a new release session or Full -Resume for review replay.
Full -BenchScript and -Virage are independent preflight diagnostics.
.DESCRIPTION
Use the release DXC and a warm shader cache. Fast checks the build tree or the
package selected by VODKA_SHADER_REPLACE_DIR. Full checks the executable's
adjacent shader-replace directory. Supply a frozen cache from Base for runtime
checks. Each run gets its own copy. -AllowShaderRebuild skips only the source
guard. -DryRun checks inputs and repository changes without building or launching.
Virage requires -VirageBaselineRun and the repository collector inputs in -VirageInputs.
-VirageCaptureVisuals collects frames and video separately for docs/visual-regression.md.
.EXAMPLE
.\scripts\verify-release-gate.ps1 -Base $shippedSha -TargetDir F:\DevCaches\vodka-gate
.EXAMPLE
.\scripts\verify-release-gate.ps1 -Base $shippedSha -Mode Full -ExePath F:\Build\vodka.exe -BenchScript F:\Tools\Run-Bench.ps1 -CacheSeed F:\Seeds\shipped
.EXAMPLE
.\scripts\verify-release-gate.ps1 -Base $shippedSha -Mode Full -ExePath F:\Build\vodka.exe -Virage -VirageInputs $inputs -CacheSeed F:\Seeds\shipped -VirageBaselineRun F:\Runs\reference
#>
[CmdletBinding()]
param(
    [ValidateSet('Fast', 'Full')][string]$Mode = 'Fast',
    [string]$TargetDir = $env:CARGO_TARGET_DIR,
    [string]$ExePath,
    [string]$BenchScript,
    [string]$CacheSeed,
    [ValidateNotNullOrEmpty()][string]$Base,
    [switch]$AllowShaderRebuild,
    [switch]$DryRun,
    [switch]$Virage,
    [string]$VirageWrapper = "$PSScriptRoot\virage\run-vodka-virage.ps1",
    [hashtable]$VirageInputs,
    [string]$Review,
    [string]$VirageBaselineRun,
    [string]$VirageTrack,
    [switch]$VirageCaptureVisuals,
    [string]$CollectPlan, [string]$Resume, [string]$Profile,
    [string]$Dist, [string]$Evidence, [string]$JsonOut
)

$ErrorActionPreference = 'Stop'
if ($CollectPlan -or $Resume) {
    if ($Mode -ne 'Full' -or $DryRun -or $Evidence -or $Virage -or $BenchScript -or
        -not $Dist -or -not $JsonOut -or -not $Profile -or ($CollectPlan -and $Resume)) {
        throw 'Use -Mode Full -Dist -Profile -JsonOut and exactly one of -CollectPlan or -Resume.'
    }
    & "$PSScriptRoot\collect-release-evidence.ps1" -Dist $Dist -Profile $Profile -JsonOut $JsonOut `
        -CollectPlan $CollectPlan -Resume $Resume
    exit $LASTEXITCODE
}
$handoff = $PSBoundParameters.ContainsKey('Dist') -or $PSBoundParameters.ContainsKey('Evidence') -or
    $PSBoundParameters.ContainsKey('JsonOut')
if ($handoff -and ([string]::IsNullOrWhiteSpace($Dist) -or [string]::IsNullOrWhiteSpace($Evidence) -or
        [string]::IsNullOrWhiteSpace($JsonOut))) {
    throw 'Supply -Dist, -Evidence and -JsonOut together for the release check.'
}
if ($handoff -and (-not $Profile -or $Virage -or $BenchScript)) {
    throw 'Use -Profile with existing evidence. Use -CollectPlan to bind new recordings.'
}
if ($handoff -and ($Mode -ne 'Full' -or $DryRun)) {
    throw 'Release handoff requires -Mode Full without -DryRun.'
}
$repo = (Get-Item -LiteralPath (Join-Path $PSScriptRoot '..')).FullName
if (-not $TargetDir) { $TargetDir = Join-Path $repo 'target' }

function Get-WorkPath([string]$Path) {
    $full = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Path)
    if ($full -notlike 'F:\*') { throw "Expected a path on F: $full" }
    return $full
}

function Invoke-Checked([string]$Program, [string[]]$Arguments) {
    Write-Host "> $Program $($Arguments -join ' ')"
    $global:LASTEXITCODE = $null
    $ErrorActionPreference = 'Continue'
    & $Program @Arguments
    if ($global:LASTEXITCODE -ne 0) { throw "$Program failed (exit $global:LASTEXITCODE)." }
}

function Invoke-Suite([string]$Package, [string[]]$Target, [string]$Filter) {
    $arguments = @('test', '--locked', '--offline', '-p', $Package) + $Target + @('--', '--quiet')
    if ($Filter) { $arguments += $Filter }
    Invoke-Checked 'cargo' $arguments | Tee-Object -Variable lines | Out-Host
    # A misspelled libtest filter succeeds with zero tests. Some unit suites
    # contain opt-in diagnostics, but all five cache checks must execute.
    $summary = if ($Filter) { '[1-9]\d* passed; 0 failed;' } else { '5 passed; 0 failed; 0 ignored;' }
    if (-not ($lines -match "^test result: ok\. $summary")) {
        throw "Missing or incomplete test suite: $Package $Target $Filter"
    }
}

function Assert-RuntimeLog([string]$Path, [Nullable[int]]$Rain, [string]$PortLog) {
    $Path = Get-WorkPath $Path
    $log = [IO.File]::ReadAllText($Path)
    # Run-Bench reports the stderr path and sends console output to its sibling.
    $stdout = $Path -replace '\.stderr\.log$', '.log'
    if ($stdout -ne $Path -and (Test-Path -LiteralPath $stdout -PathType Leaf)) {
        $log += [Environment]::NewLine + [IO.File]::ReadAllText($stdout)
    }
    if ($PortLog) { $log += [Environment]::NewLine + [IO.File]::ReadAllText((Get-WorkPath $PortLog)) }
    $log = $log -replace '\x1B\[[0-9;]*m', ''
    $failure = '\b(?:fatal|panic(?:ked)?|DeviceRemoved|DXGI_ERROR_\w+|D3D12_ERROR_\w+)\b|' +
        '\bERROR\b.*\b(?:DXGI|D3D12)\b|\b(?:DXGI|D3D12)\b.*\b(?:ERROR|failed)\b|' +
        '\border[ _-]violation\b|\brefused a cached blob\b|\bcache[ _-]refused\b'
    if ($log -match $failure) {
        throw "Runtime failure '$($Matches[0])' in $Path"
    }
    if ($null -ne $Rain -and $log -notmatch "rain fix: live toggle available.*enabled=$([bool]$Rain)\b") {
        throw "Missing rain=$Rain evidence in $Path"
    }
    $lines = $log -split "`r?`n"
    $cacheLines = @($lines | Where-Object { $_ -match 'pipelines: .*cache reuse' })
    if (-not $cacheLines.Count) { throw "Missing cache reuse evidence in $Path" }
    $cacheText = $cacheLines -join "`n"
    foreach ($key in 'shader_misses', 'no_entry', 'made_without', 'damaged', 'refused') {
        $values = [regex]::Matches($cacheText, "(?i)\b$key\s*[:=]\s*(\d+)\b")
        if (-not $values.Count) { throw "Missing $key evidence in $Path" }
        foreach ($value in $values) {
            if ($value.Groups[1].Value -notmatch '^0+$') { throw "Runtime failure '$($value.Value)' in $Path" }
        }
    }
    # Requires LARP_SEND_AS_PREPARED=1 (default); fails closed if summary is absent.
    $sendLines = @($lines | Where-Object { $_ -match 'send as prepared' })
    if (-not $sendLines.Count) { throw "Missing send as prepared / order_violations evidence in $Path" }
    $sendText = $sendLines -join "`n"
    $orderValues = [regex]::Matches($sendText, '(?i)\border_violations\s*[:=]\s*(\d+)\b')
    if (-not $orderValues.Count) { throw "Missing order_violations evidence in $Path" }
    foreach ($value in $orderValues) {
        if ($value.Groups[1].Value -notmatch '^0+$') { throw "Runtime failure '$($value.Value)' in $Path" }
    }
}

function Read-BenchResult([string[]]$Lines, [int]$Rain, [int[]]$GpuSamples) {
    $launch = @($Lines -match '^LAUNCHED .* SCENE=prologue .* LOG=.+$')
    $result = @($Lines -match '^RESULT\(prologue\):')
    if ($launch.Count -ne 1 -or $result.Count -ne 1 -or
        -not ($Lines -match '^COLLECTED 15s\+120s in-world') -or
        $result[0] -notmatch 'samples=[1-9]\d* median=([\d.,]+) fps') {
        throw "Missing or incomplete prologue result for rain=$Rain."
    }
    $fps = [double]::Parse(($Matches[1] -replace ',', '.'), [cultureinfo]::InvariantCulture)
    $log = $launch[0] -replace '^.* LOG=', ''
    Assert-RuntimeLog $log $Rain
    if ($fps -le 0 -or $GpuSamples.Count -eq 0 -or ($GpuSamples -gt 100)) {
        throw "Invalid FPS or missing GPU samples for rain=$Rain."
    }
    $gpu = ($GpuSamples | Measure-Object -Average).Average
    if ($gpu -le 0) { throw "No GPU activity measured for rain=$Rain." }
    [pscustomobject]@{ Fps = $fps; Gpu = $gpu; Log = $log }
}

function Invoke-WithCache([scriptblock]$Action) {
    if (Get-Process -Name 'vodka*', 'larp*' -ErrorAction Stop) {
        throw 'Exit the active session before benchmarking.'
    }
    $bytes = (Get-ChildItem -LiteralPath $CacheSeed -Recurse -File -Force | Measure-Object Length -Sum).Sum
    if (-not $bytes) { throw "Empty cache seed: $CacheSeed" }
    if ((Get-PSDrive F).Free -lt $bytes + 1GB) {
        throw "Insufficient space on F: for $bytes bytes of cache plus 1 GiB of working space."
    }
    $cache = Join-Path $TargetDir ('gate-cache-' + [guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $cache | Out-Null
    try {
        # Run-Bench otherwise uses the live launcher cache.
        & robocopy.exe $CacheSeed $cache /E /XJ /R:0 /W:0 /NFL /NDL /NJH /NJS | Out-Host
        if ($LASTEXITCODE -ge 8) { throw "Could not copy $CacheSeed." }
        & $Action $cache
    } finally {
        try {
            $dir = Get-Item -LiteralPath $cache
            if ($dir.FullName -ne $cache -or ($dir.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
                throw "Unexpected cache path: $cache"
            }
            Remove-Item -LiteralPath $dir.FullName -Recurse -Force -ErrorAction Stop
        } catch { Write-Warning "Cache cleanup failed: $_" }
    }
}

function Start-GpuSampler {
    # Leave the runner's native command intact. PowerShell 5.1 treats commas
    # as array separators when a function shadows a native executable.
    Start-Job -ArgumentList ([Diagnostics.Stopwatch]::GetTimestamp()) -ScriptBlock {
        param($Start)
        $ErrorActionPreference = 'Stop'
        while ($true) {
            $elapsed = ([Diagnostics.Stopwatch]::GetTimestamp() - $Start) / [Diagnostics.Stopwatch]::Frequency
            if ($elapsed -ge 135) { break }
            if ($elapsed -ge 15) {
                $row = & nvidia-smi.exe '--query-gpu=memory.used,utilization.gpu' '--format=csv,noheader,nounits'
                if ($LASTEXITCODE -ne 0 -or $row -isnot [string] -or $row -notmatch '^\s*\d+,\s*(\d+)\s*$') {
                    throw 'Expected a single GPU memory and utilization sample.'
                }
                [int]$Matches[1]
            }
            Start-Sleep -Seconds 2
        }
    }
}

function Invoke-RainBench([int]$Rain, [string]$Cache) {
    $extra = @{ LARP_RAIN_FIX = "$Rain"; LARP_CACHE_DIR = $Cache }
    $sampler = $null
    try {
        $global:LASTEXITCODE = 0
        & $BenchScript -Binary $ExePath -Label "gate-rain$Rain" -Scene prologue -WaitPipelines `
            -WarmupSeconds 15 -MeasureSeconds 120 -ExtraEnv $extra | ForEach-Object {
                if ($_ -match '^IN_WORLD ' -and -not $sampler) { $sampler = Start-GpuSampler }
                $_
            } | Tee-Object -Variable lines | Out-Host
        if ($LASTEXITCODE -ne 0) { throw "Benchmark failed for rain=$Rain." }
        if (-not $sampler -or -not (Wait-Job $sampler -Timeout 10)) { throw 'Incomplete GPU sampling window.' }
        $samples = @(Receive-Job $sampler -ErrorAction Stop)
        Read-BenchResult $lines $Rain $samples
    } finally {
        if ($sampler) {
            try { Remove-Job $sampler -Force -ErrorAction Stop }
            catch { Write-Warning "GPU sampler cleanup failed: $_" }
        }
    }
}

function Assert-Performance($Off, $On) {
    Write-Host ("Rain off/on median FPS {0}/{1}, average GPU {2:N2}%/{3:N2}%" -f $Off.Fps, $On.Fps, $Off.Gpu, $On.Gpu)
    if ($On.Log -eq $Off.Log) { throw 'The benchmark reused the same log.' }
    if ($On.Fps -lt $Off.Fps * 0.97) { throw 'Rain reduced FPS by more than 3%.' }
    if ($On.Gpu -lt $Off.Gpu * 0.95) { throw 'Rain reduced GPU utilization by more than 5%.' }
}

function Invoke-VirageRun([string]$Cache, [switch]$CaptureVisuals) {
    # A per-invocation parent prevents a stale or concurrent run being selected.
    $runs = Join-Path $TargetDir ('virage-' + [guid]::NewGuid().ToString('N'))
    $options = @{ Executable = $ExePath; CacheDir = $Cache; RunsDir = $runs }
    foreach ($key in 'Inventory','Profile','GameExe','SuiteRoot','VirageDir','TitleSettingsDir','DlssDir','RuntimeSha256') {
        $options[$key] = $VirageInputs[$key]
    }
    $options.Role = 'B'
    $options.Track = if ($VirageTrack) { $VirageTrack } else { 'vodka-gate' }
    if ($CaptureVisuals -and $options.Track -eq 'vodka-gate') { $options.Track = 'vodka-visual-all-zones' }
    if ($CaptureVisuals) { $options.CaptureVisuals = $true; $options.CaptureVideo = $true }
    $global:LASTEXITCODE = 0
    & $VirageWrapper @options | Out-Host
    if ($LASTEXITCODE -ne 0) { throw "Virage failed (exit $LASTEXITCODE). See $runs" }
    $reports = @(Get-ChildItem -LiteralPath $runs -File -Filter evidence.json -Recurse)
    if ($reports.Count -ne 1) { throw "Expected one sealed recording in $runs." }
    $candidate = $reports[0].DirectoryName
    if ($CaptureVisuals) {
        Write-Host "Unscored frames and video for review in $candidate"
        return
    }
    # The comparator stores references relative to the verdict's parent.
    $comparison = Join-Path $comparisonRoot ((Split-Path -Leaf $runs) + '-comparison.json')
    $argv = @('-I','-B',$compare,$VirageBaselineRun,$candidate,'--json-out',$comparison)
    if ($Review) { $argv += @('--review',$Review) }
    & python @argv | Out-Host
    $script:comparisonExit = $LASTEXITCODE
    if ($comparisonExit -notin 0,1,2,3 -or -not (Test-Path -LiteralPath $comparison -PathType Leaf)) {
        throw 'Comparator failed to produce a verdict.'
    }
    Write-Host "Virage comparison saved in $comparison"
}

function Assert-Repository {
    if (-not $Base) { throw 'Specify the shipped base using -Base.' }
    $Base = Invoke-Checked 'git' @('rev-parse', '--verify', '--end-of-options', "$Base^{commit}")
    Invoke-Checked 'git' @('diff', '--check', $Base, '--')
    $guarded = @('shaders/', 'crates/larp-shader/', 'crates/larp-gpu/src/shader_cache.rs',
                 'crates/larp-gpu/tests/v072_cache_compat.rs')
    if ($AllowShaderRebuild) {
        Write-Warning 'Skipping the shader source guard (-AllowShaderRebuild).'
    } else {
        $changedShaders = @(Invoke-Checked 'git' (@('diff', '--name-only', $Base, '--') + $guarded))
        if ($changedShaders.Count) {
            throw "Shader/cache inputs changed since $Base ($($changedShaders -join ', ')); pass -AllowShaderRebuild if intentional."
        }
        if (Invoke-Checked 'git' (@('ls-files', '--others', '--exclude-standard', '--') + $guarded)) {
            throw 'Untracked shader inputs require -AllowShaderRebuild.'
        }
    }

    # Git emits UTF-8. Windows PowerShell otherwise decodes Unicode hyphens
    # using the console code page before the regular expression sees them.
    $encoding = [Console]::OutputEncoding
    try {
        [Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
        $forbidden = '(?i)gta[\s\u002D\u2010-\u2015_]*(?:6|vi)|grand[\s\u002D\u2010-\u2015_]*theft|\u2014'
        $added = Invoke-Checked 'git' @('diff', '--no-color', '-U0', $Base, '--') |
            Where-Object { $_ -match '^\+' -and $_ -match $forbidden }
        if ($added) { throw "Forbidden title in added lines since $Base." }
        $scan = @(Invoke-Checked 'git' @(
            '-c', 'core.quotePath=false', 'ls-files', '--others', '--exclude-standard'
        ))
        if ($scan.Count) {
            $hit = Select-String -Encoding UTF8 -LiteralPath $scan -Pattern $forbidden | Select-Object -First 1
            if ($hit) { throw "Forbidden title in $($hit.Path) at line $($hit.LineNumber)." }
        }
    } finally { [Console]::OutputEncoding = $encoding }
}

$TargetDir = Get-WorkPath $TargetDir
$null = Get-WorkPath $repo
if (-not $Virage -and ($VirageBaselineRun -or $VirageTrack -or $VirageCaptureVisuals)) {
    throw 'Virage options require -Virage.'
}
if ($Mode -eq 'Full') {
    if (-not $ExePath) { throw 'Full requires -ExePath.' }
    $ExePath = Get-WorkPath $ExePath
    if (-not (Test-Path -LiteralPath $ExePath -PathType Leaf)) { throw "Missing executable $ExePath." }
    if ($BenchScript) {
        $BenchScript = Get-WorkPath $BenchScript
        if (-not (Test-Path -LiteralPath $BenchScript -PathType Leaf)) { throw "Missing $BenchScript." }
        $null = Get-Command nvidia-smi.exe -CommandType Application
    }
    if ($Virage) {
        $VirageWrapper = Get-WorkPath $VirageWrapper
        if (-not (Test-Path -LiteralPath $VirageWrapper -PathType Leaf)) { throw "Missing $VirageWrapper." }
        if (-not $VirageBaselineRun -or -not $VirageInputs) { throw 'Supply a baseline and -VirageInputs.' }
        foreach ($key in 'Inventory','Profile','GameExe','SuiteRoot','VirageDir','TitleSettingsDir','DlssDir','RuntimeSha256') {
            if (-not $VirageInputs[$key]) { throw "Missing collector input $key." }
        }
        $VirageBaselineRun = Get-WorkPath $VirageBaselineRun
        if ($Review) { $Review = Get-WorkPath $Review }
        $comparisonRoot = $TargetDir
        foreach ($inputPath in $VirageBaselineRun, $Review) {
            if (-not $inputPath) { continue }
            while (-not $inputPath.StartsWith($comparisonRoot.TrimEnd('\') + '\', [StringComparison]::OrdinalIgnoreCase)) {
                $comparisonRoot = Split-Path -Parent $comparisonRoot
            }
        }
        $compare = Join-Path $PSScriptRoot 'virage\compare-virage-runs.py'
        foreach ($file in $compare, (Join-Path $VirageBaselineRun 'evidence.json')) {
            if (-not (Test-Path -LiteralPath $file -PathType Leaf)) { throw "Missing $file." }
        }
    }
    if ($BenchScript -or $Virage) {
        if (-not $CacheSeed) { throw "Supply -CacheSeed with a frozen, version-pinned cache from $Base." }
        $CacheSeed = Get-WorkPath $CacheSeed
        if ($CacheSeed.TrimEnd('\') -eq 'F:\UserData\XSEmu\runners\larp\cache') {
            throw "The live cache cannot prove $Base compatibility. Use a version-pinned -CacheSeed."
        }
        if (-not (Test-Path -LiteralPath $CacheSeed -PathType Container) -or
            $TargetDir.StartsWith($CacheSeed.TrimEnd('\') + '\', [StringComparison]::OrdinalIgnoreCase) -or
            $TargetDir.TrimEnd('\') -eq $CacheSeed.TrimEnd('\')) { throw 'Expected a separate warm benchmark cache seed.' }
    }
} elseif ($BenchScript -or $Virage) { throw '-BenchScript and -Virage require -Mode Full.' }

# Run-Bench clears LARP_* and DARNER_* in the calling process. Restore them too.
$settings = @{
    CARGO_TARGET_DIR = $TargetDir
    TEMP = Join-Path $TargetDir 'tmp'
    TMP = Join-Path $TargetDir 'tmp'
    COREPACK_ENABLE_AUTO_PIN = '0'
    npm_config_cache = Join-Path $TargetDir 'npm'
    npm_config_cache_dir = Join-Path $TargetDir 'pnpm-cache'
    npm_config_store_dir = Join-Path $TargetDir 'pnpm-store'
}
foreach ($name in @('CARGO_HOME', 'RUSTUP_HOME', 'COREPACK_HOME', 'PNPM_HOME')) {
    $existing = [Environment]::GetEnvironmentVariable($name)
    if ($name -in 'CARGO_HOME', 'RUSTUP_HOME' -and [string]::IsNullOrWhiteSpace($existing)) {
        throw "Set $name to the existing toolchain directory on F: before running the release gate."
    }
    $settings[$name] = if ($existing) { Get-WorkPath $existing } else { Join-Path $TargetDir $name }
}
if ($Mode -eq 'Full') {
    $settings.VODKA_SHADER_REPLACE_DIR = Join-Path (Split-Path -Parent $ExePath) 'shader-replace'
}
$saved = @{}
foreach ($name in $settings.Keys) { $saved[$name] = [Environment]::GetEnvironmentVariable($name) }
Get-ChildItem Env: | Where-Object Name -Match '^(LARP|DARNER)_' | ForEach-Object { $saved[$_.Name] = $_.Value }
Push-Location -LiteralPath $repo
try {
    foreach ($name in $settings.Keys) { [Environment]::SetEnvironmentVariable($name, $settings[$name]) }
    Assert-Repository
    $pnpm = (Get-Command pnpm -ErrorAction Stop).Source
    if ($DryRun) {
        Write-Host "$Mode preflight passed. Dry run skipped builds, tests and game launches."
        return
    }
    New-Item -ItemType Directory -Force -Path $env:TEMP | Out-Null

    Invoke-Suite 'larp' @('--bin', 'vodka') 'rain::'
    Invoke-Suite 'larp-gpu' @('--test', 'v072_cache_compat') ''
    foreach ($filter in @('barriers::', 'descriptor::', 'framewarp::', 'overlay::', 'pipeline::', 'vendor::', 'list::', 'draw::')) {
        Invoke-Suite 'larp-gpu' @('--lib') $filter
    }
    foreach ($filter in @('runtime::', 'apu::', 'dstorage::', 'placement::', 'gameinput::', 'settings::')) {
        Invoke-Suite 'larp-hle' @('--lib') $filter
    }

    $npm = (Get-Command npm -ErrorAction Stop).Source
    $launcherManifest = 'launcher/src-tauri/Cargo.toml'
    $hasLauncher = Test-Path -LiteralPath $launcherManifest -PathType Leaf
    Push-Location -LiteralPath (Join-Path $repo 'launcher')
    try {
        if (-not (Test-Path -LiteralPath 'node_modules\typescript')) {
            Invoke-Checked $pnpm @('install', '--frozen-lockfile')
        }
        Invoke-Checked $npm @('test')
        # Tauri embeds the built UI when compiling the Rust tests.
        if ($hasLauncher) { Invoke-Checked $npm @('run', 'build') }
    } finally { Pop-Location }
    if ($hasLauncher) {
        foreach ($filter in @('pcsetup::', 'diagnose::', 'crash::')) {
            Invoke-Suite 'larp-launcher' @('--manifest-path', $launcherManifest) $filter
        }
    }

    if ($Mode -eq 'Full') {
        if ($Virage) {
            Invoke-WithCache { param($cache) Invoke-VirageRun $cache }
            if ($VirageCaptureVisuals) {
                Invoke-WithCache { param($cache) Invoke-VirageRun $cache -CaptureVisuals }
            }
        }
        if ($BenchScript) {
            $off = Invoke-WithCache { param($cache) Invoke-RainBench 0 $cache }
            $on = Invoke-WithCache { param($cache) Invoke-RainBench 1 $cache }
            Assert-Performance $off $on
        } elseif ($Virage) {
            Write-Warning 'No -BenchScript supplied. Rain off/on comparison skipped.'
        } else { Write-Warning 'No -BenchScript or -Virage supplied. Runtime cache and performance checks skipped.' }
    }
    Write-Host "$Mode preflight collection only. Use release-check.ps1 for approval."
    if ($Virage -and $comparisonExit -ne 0) { exit $comparisonExit }
} finally {
    Pop-Location
    Get-ChildItem Env: | Where-Object Name -Match '^(LARP|DARNER)_' | ForEach-Object {
        if (-not $saved.ContainsKey($_.Name)) { [Environment]::SetEnvironmentVariable($_.Name, $null) }
    }
    foreach ($name in $saved.Keys) {
        [Environment]::SetEnvironmentVariable($name, $saved[$name])
    }
}

if ($handoff) {
    & "$PSScriptRoot\release-check.ps1" -Dist $Dist -Evidence $Evidence -JsonOut $JsonOut -Profile $Profile
    exit $LASTEXITCODE
}
