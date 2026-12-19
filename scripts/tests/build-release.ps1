# Run with Windows PowerShell and Python 3.10+. No Cargo, DXC, NSIS or network required.
$ErrorActionPreference = 'Stop'
$temp = [IO.Path]::GetTempPath()
$fixture = Join-Path $temp ('vodka-package-[local]-' + [guid]::NewGuid().ToString('N'))
$packager = Join-Path $fixture 'scripts\build-release.ps1'
$mirror = Join-Path $PSScriptRoot '..\publish-mirror.ps1'
$mirrorArgs = @{ Tag = 'v1.2.3'; Dist = Join-Path $fixture 'dist'; CheckAssets = $true }
$target = Join-Path $fixture 'target'

function Set-FixtureFile([string]$Name, [string]$Content) {
    $path = Join-Path $fixture $Name
    [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($path))
    [IO.File]::WriteAllText($path, $Content)
}

# No commits needed. Leave status to Git so the test exercises its real porcelain output.
function git {
    if ($args[2] -eq 'rev-parse') {
        $global:LASTEXITCODE = 0
        return 'a' * 40
    }
    & git.exe @args
}

function Assert-MirrorFailure([string]$Pattern) {
    try {
        & $mirror @mirrorArgs
    } catch {
        if ($_.Exception.Message -notmatch $Pattern) { throw }
        return
    }
    throw "Expected mirror asset validation to fail with '$Pattern'."
}

function Assert-PackageFailure([string]$Pattern, [hashtable]$Options = @{ SkipManifestCheck = $true }, [switch]$Fresh) {
    try {
        & $packager -TargetDir $target -SkipBuild:(-not $Fresh) -SkipInstaller @Options
    } catch {
        if ($_.Exception.Message -notmatch $Pattern) { throw }
        return
    }
    throw "Expected packaging to fail with '$Pattern'."
}

try {
    [void][IO.Directory]::CreateDirectory((Split-Path -Parent $packager))
    # Keep the native probe distinct from the game in process listings.
    $source = [IO.File]::ReadAllText((Join-Path $PSScriptRoot '..\build-release.ps1'))
    [IO.File]::WriteAllText($packager, $source.Replace('\release\vodka.exe', '\release\ManifestFixture.exe'))
    foreach ($file in @('LICENSE', 'README.md', 'scripts/get-runtimes.ps1', 'crates/larp-ultrawide/CREDITS.txt',
        'crates/larp-gpu/d3d12ma/LICENSE.txt', 'crates/larp-gpu/d3d12ma/NOTICES.txt')) {
        Set-FixtureFile $file 'fixture'
    }
    $archivoLicense = [IO.File]::ReadAllText((Join-Path $PSScriptRoot '../../crates/larp-overlay/assets/OFL.txt'))
    Set-FixtureFile 'crates/larp-overlay/assets/OFL.txt' $archivoLicense
    $nisLicense = [IO.File]::ReadAllText((Join-Path $PSScriptRoot '../../crates/larp-gpu/src/nis/LICENSE.txt'))
    Set-FixtureFile 'crates/larp-gpu/src/nis/LICENSE.txt' $nisLicense
    $package = 'name = "larp-launcher"' + "`n" + 'version = "1.2.3"'
    $lock = 'launcher/src-tauri/Cargo.lock'
    Set-FixtureFile 'launcher/src-tauri/Cargo.toml' "[package]`n$package"
    Set-FixtureFile $lock "version = 4`n[[package]]`n$package"
    Set-FixtureFile 'launcher/package.json' '{"version":"1.2.3"}'
    Set-FixtureFile 'launcher/src-tauri/tauri.conf.json' '{"version":"1.2.3"}'
    Set-FixtureFile 'CHANGELOG.md' "## Unreleased`n## 1.2.3 - Example"
    $linux = @('linux/setup.sh', 'linux/run.sh', 'linux/common.sh', 'linux/README.md')
    foreach ($file in $linux) { Set-FixtureFile $file 'fixture' }
    Set-FixtureFile 'linux/build.sh' 'source only'
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot '..\..\linux\package.py') -Destination (Join-Path $fixture 'linux\package.py')
    $rust = 'crates/larp-gpu/src/retired_shaders.rs'
    $list = 'const RETIRED: &[&str] = &['
    Set-FixtureFile $rust ($list + " // ignored`n" + '"aaaaaaaaaaaaaaaa.pixel",];')
    $shadow = '191ecaed66eea3b1.compute'
    $odName = "shader-replace/nvidia-od/$shadow.dxil"
    foreach ($shader in 'aaaaaaaaaaaaaaaa.pixel', 'bbbbbbbbbbbbbbbb.compute', $shadow) {
        Set-FixtureFile "shaders/replace/$shader.hlsl" 'fixture'
        Set-FixtureFile "target/shader-replace/$shader.dxil" ('0' * 32)
    }
    $sidecars = foreach ($suffix in 'cbvs', 'srvs', 'tsrvs', 'tuavs') {
        $name = "bbbbbbbbbbbbbbbb.compute.$suffix"
        Set-FixtureFile "shaders/replace/$name" $suffix
        Set-FixtureFile "target/shader-replace/$name" $suffix
        "shader-replace/$name"
    }
    Set-FixtureFile "target/$odName" ('2' * 32)
    Set-FixtureFile 'target/shader-replace/nvidia-od/bbbbbbbbbbbbbbbb.compute.dxil' 'unrelated'
    function Set-FixtureShaderPackHash([string]$Override) {
        $hash = if ($Override) {
            $Override
        } else {
            $entries = @(
                'bbbbbbbbbbbbbbbb.compute.dxil',
                "$shadow.dxil",
                "nvidia-od/$shadow.dxil"
            ) + @('cbvs', 'srvs', 'tsrvs', 'tuavs' | ForEach-Object { "bbbbbbbbbbbbbbbb.compute.$_" })
            $sorted = [string[]]@($entries)
            [Array]::Sort($sorted, [StringComparer]::Ordinal)
            $packHasher = [Security.Cryptography.IncrementalHash]::CreateHash([Security.Cryptography.HashAlgorithmName]::SHA256)
            $fileHasher = [Security.Cryptography.SHA256]::Create()
            try {
                $nul = [byte[]]@(0)
                foreach ($n in $sorted) {
                    $s = [IO.File]::OpenRead((Join-Path $fixture "target/shader-replace/$n"))
                    try { $d = $fileHasher.ComputeHash($s) } finally { $s.Dispose() }
                    $packHasher.AppendData([Text.Encoding]::UTF8.GetBytes($n))
                    $packHasher.AppendData($nul)
                    $packHasher.AppendData($d)
                }
                ([BitConverter]::ToString($packHasher.GetHashAndReset()) -replace '-', '').ToLowerInvariant()
            } finally {
                $packHasher.Dispose()
                $fileHasher.Dispose()
            }
        }
        Set-FixtureFile 'launcher/src-tauri/src/pcsetup.rs' "const SHADER_PACK_SHA256: &str = `"$hash`";`n"
    }
    Set-FixtureShaderPackHash ''
    $id = 'VODKA-BUILD-ID:aaaaaaaaaaaa-20260101000000;'
    $runtime = 'target/x86_64-pc-windows-msvc/release/ManifestFixture.exe'
    Set-FixtureFile $runtime $id
    Set-FixtureFile 'target/launcher/release/larp-launcher.exe' $id
    $native = Join-Path $target 'linux launcher'
    $header = [byte[]]::new(64)
    $header[0] = 127
    [Text.Encoding]::ASCII.GetBytes('ELF').CopyTo($header, 1)
    $header[4] = 2
    $header[5] = 1
    $header[6] = 1
    $header[16] = 3
    $header[18] = 62
    $stamp = $id + 'VODKA-SOURCE:' + ('a' * 40) + ':1.2.3;'
    $elf = [byte[]]($header + [Text.Encoding]::ASCII.GetBytes($stamp))
    [IO.File]::WriteAllBytes($native, $elf)
    $linuxBuild = @{ LinuxLauncher = $native; LinuxLauncherSha256 = (Get-FileHash -LiteralPath $native).Hash }
    & git.exe init --quiet $fixture
    if ($LASTEXITCODE) { throw 'Fixture git init failed.' }
    # Ignore only the baseline files and outputs. New inputs must remain visible.
    $baseline = Get-ChildItem -LiteralPath $fixture -Recurse -File |
        ForEach-Object { $_.FullName.Substring($fixture.Length).Replace('\', '/') }
    Set-FixtureFile '.git/info/exclude' (($baseline + '/dist/') -join "`n")
    foreach ($i in 1..7) { Set-FixtureFile "launcher/src-tauri/icons/icon-$i.png" 'draft' }
    Set-FixtureFile 'dist/VODKA-Setup.exe' 'old installer'
    Set-FixtureFile 'dist/vodka-win64.zip' 'old zip'
    Set-FixtureFile 'dist/vodka-win64/README.md' 'old folder'
    $setup = Join-Path $fixture 'dist\VODKA-Setup.exe'
    $zip = Join-Path $fixture 'dist\vodka-win64.zip'
    # A missing installer tool must be diagnosed before checking an absent
    # binary, even in a checkout whose name contains wildcard characters.
    $oldNsis = $env:MAKENSIS
    try {
        $env:MAKENSIS = 'missing-' + [guid]::NewGuid().ToString('N') + '.exe'
        try {
            & $packager -TargetDir (Join-Path $fixture 'missing') -SkipBuild -SkipManifestCheck
            throw 'Expected the installer preflight to fail.'
        } catch {
            if ($_.Exception.Message -notmatch 'MAKENSIS points to') { throw }
        }
    } finally {
        if ($null -eq $oldNsis) { Remove-Item -LiteralPath Env:MAKENSIS -ErrorAction SilentlyContinue }
        else { $env:MAKENSIS = $oldNsis }
    }

    Assert-PackageFailure 'Missing -PgoProfdata' @{ PgoProfdata = (Join-Path $fixture 'missing.profdata') } -Fresh
    Assert-PackageFailure 'Invalid -Toolchain' @{ Toolchain = 'stable --config bad' } -Fresh
    Set-FixtureFile 'dist/valid.profdata' 'profile'
    Assert-PackageFailure 'cannot be used with -SkipBuild' @{ PgoProfdata = (Join-Path $fixture 'dist/valid.profdata') }
    Assert-PackageFailure 'cannot be used with -SkipBuild' @{ Toolchain = 'stable' }
    Remove-Item -LiteralPath (Join-Path $fixture 'dist/valid.profdata')

    # Exercise an actual native exit code, not a failure to launch a text file.
    $runtimePath = Join-Path $fixture $runtime
    $sentinel = 'LARP_TEST_' + [guid]::NewGuid().ToString('N')
    try {
        [Environment]::SetEnvironmentVariable($sentinel, 'restore-me')
        [IO.File]::Delete($runtimePath)
        Push-Location -LiteralPath (Split-Path -Parent $runtimePath)
        try {
            Add-Type -OutputAssembly 'ManifestFixture.exe' -OutputType ConsoleApplication -TypeDefinition @'
public class ManifestFixture {
    public static int Main(string[] args) {
        if (args.Length == 2 && args[0] == "show") {
            if (!System.IO.File.Exists(args[1])) return 24;
            if (System.AppDomain.CurrentDomain.BaseDirectory.Contains("stable-x86_64") &&
                System.IO.File.ReadAllText(args[1]) == "profile") {
                System.Console.WriteLine("Total functions: 123");
                return 0;
            }
            System.Console.Error.WriteLine("error: " + args[1] + ": unsupported instrumentation profile format version");
            return 25;
        }
        if (args.Length != 1 || args[0] != "shader-key") return 21;
        foreach (string name in System.Environment.GetEnvironmentVariables().Keys)
            if (name.StartsWith("LARP_", System.StringComparison.OrdinalIgnoreCase)) return 22;
        System.Console.Error.WriteLine("Fixture runtime log");
        return System.IO.File.Exists("dist/valid-key") ? 0 : 23;
    }
}
'@
        } finally { Pop-Location }
        [IO.File]::AppendAllText($runtimePath, $id)
        Assert-PackageFailure 'shader-key failed \(exit 23\).*manifest is stale.*Regenerate' @{} 2>&1 | Out-Null
        if ([Environment]::GetEnvironmentVariable($sentinel) -ne 'restore-me') { throw 'Lost LARP environment.' }
        if ([IO.File]::ReadAllText($zip) -ne 'old zip') { throw 'Published zip with stale manifest.' }

        # Exercise the fresh build up to the same gate, entirely offline.
        & {
            $bin = Join-Path $fixture 'dist\tools'
            Set-FixtureFile 'dist/tools/dxc.cmd' '@exit /b 0'
            function Set-Runner([string]$Name, [int]$ExitCode) {
                $probe = '@>> "%~dp0ui.log" echo %* %CI% %COREPACK_ENABLE_DOWNLOAD_PROMPT%'
                Set-FixtureFile "dist/tools/$Name.cmd" "$probe`r`n@exit /b $ExitCode"
            }
            $uiLog = Join-Path $bin 'ui.log'
            $calls = [Collections.Generic.List[string]]::new()
            function cargo {
                $calls.Add("$args|$env:RUSTFLAGS|$env:CARGO_ENCODED_RUSTFLAGS")
                $global:LASTEXITCODE = 0
            }
            $pinned = Join-Path $bin 'rust tools\1.98.1-x86_64-pc-windows-msvc'
            $stable = Join-Path $bin 'rust tools\stable-x86_64-pc-windows-msvc'
            function rustc {
                if ((Get-Location).Path -ne $fixture) { throw 'rustc ran outside the checkout.' }
                $global:LASTEXITCODE = 0
                switch ("$args") {
                    '--print sysroot' { return $pinned }
                    '+stable --print sysroot' { return $stable }
                    '--version' { return 'rustc 1.98.1 (fixture)' }
                    default { throw "Unexpected rustc arguments: $args" }
                }
            }
            function rustup {
                if ("$args" -ne 'toolchain list --verbose') { throw "Unexpected rustup arguments: $args" }
                $global:LASTEXITCODE = 0
                "1.98.1-x86_64-pc-windows-msvc (active) $pinned"
                "stable-x86_64-pc-windows-msvc (default) $stable"
            }
            $oldPath = $env:PATH
            $oldDxc = $env:DXC
            Push-Location -LiteralPath $bin
            try {
                $env:PATH = $bin
                $env:DXC = 'dxc.cmd'
                Set-Runner pnpm 1
                Set-Runner corepack 1
                Set-FixtureFile 'dist/tools/merged data.profdata' 'profile'
                $pgo = @{ PgoProfdata = 'merged data.profdata'; AllowDirty = $true }
                Assert-PackageFailure 'rustup component add llvm-tools --toolchain 1\.98\.1' $pgo -Fresh
                foreach ($root in $pinned, $stable) {
                    $toolDir = Join-Path $root 'lib\rustlib\x86_64-pc-windows-msvc\bin'
                    [void][IO.Directory]::CreateDirectory($toolDir)
                    [IO.File]::Copy($runtimePath, (Join-Path $toolDir 'llvm-profdata.exe'))
                }
                $diagnostic = '(?s)1\.98\.1.*rustc 1\.98\.1 \(fixture\).*error: .*merged data\.profdata: ' +
                    'unsupported instrumentation profile format version.*Re-run with -Toolchain stable$'
                Assert-PackageFailure $diagnostic $pgo -Fresh
                Set-FixtureFile 'dist/tools/invalid.profdata' 'invalid'
                Assert-PackageFailure 'unsupported instrumentation profile format version$' @{
                    PgoProfdata = 'invalid.profdata'; AllowDirty = $true
                } -Fresh
                if ($calls.Count -or [IO.File]::Exists($uiLog)) { throw 'PGO failure reached pnpm or Cargo.' }
                Assert-PackageFailure 'Cannot run pnpm non-interactively' @{ AllowDirty = $true } -Fresh
                if ($calls.Count -or ((Get-Content -LiteralPath $uiLog) -join ',') -cne '--version true 0,pnpm --version true 0') {
                    throw 'Failed probes did not stop before install and Cargo.'
                }
                Set-Runner corepack 0
                foreach ($profileName in 'merged.profdata', 'merged data.profdata') {
                    Remove-Item -LiteralPath $uiLog
                    $direct = $profileName -eq 'merged data.profdata'
                    if ($direct) { Set-Runner pnpm 0 }
                    Set-FixtureFile "dist/tools/$profileName" 'profile'
                    $calls.Clear()
                    $record = [Collections.Generic.List[string]]::new()
                    try {
                        & $packager -TargetDir $target -SkipInstaller -AllowDirty -BuildId 'aaaaaaaaaaaa-20260101000000' `
                            -Toolchain stable -PgoProfdata $profileName 6>&1 2>&1 |
                            Where-Object { "$_" -cmatch '^(Runtime build inputs: |Verified PGO profile )' } |
                            ForEach-Object { $record.Add("$_") }
                        throw 'Fresh build skipped the manifest check.'
                    } catch {
                        if ($_.Exception.Message -notmatch 'shader-key failed \(exit 23\)') { throw }
                    }
                    $path = (Join-Path $bin $profileName).Replace('\', '/')
                    $flags = @('-C', 'target-cpu=x86-64-v3', '-C', "profile-use=$path")
                    $expected = if ($path -match '\s') { '|' + ($flags -join [char]31) } else { ($flags -join ' ') + '|' }
                    if ($calls.Count -ne 2 -or $calls[0] -cne "+stable build --release --locked -p larp --target x86_64-pc-windows-msvc|$expected" -or
                        $calls[1] -cne 'build --release --locked||') { throw "Unexpected Cargo calls: $calls" }
                    if ($record.Count -ne 2 -or $record[0] -cne 'Verified PGO profile with stable (123 functions).') {
                        throw "Unexpected PGO verification or runtime input record: $record"
                    }
                    $inputs = $record[1].Substring('Runtime build inputs: '.Length) | ConvertFrom-Json
                    if ($inputs.buildId -cne 'aaaaaaaaaaaa-20260101000000' -or $inputs.toolchain -cne 'stable' -or
                        $inputs.pgoProfdata -cne $profileName -or $inputs.pgoProfdataSha256 -ne (Get-FileHash -LiteralPath $path).Hash) {
                        throw 'Runtime inputs disagree with build.'
                    }
                    $ui = Get-Content -LiteralPath $uiLog
                    $expectedUi = if ($direct) {
                        '--version true 0,install --frozen-lockfile true 0,run build true 0'
                    } else {
                        '--version true 0,pnpm --version true 0,pnpm install --frozen-lockfile true 0,pnpm run build true 0'
                    }
                    if (($ui -join ',') -cne $expectedUi) {
                        throw "Unexpected UI calls: $ui"
                    }
                }
            } finally {
                Pop-Location
                $env:PATH = $oldPath
                $env:DXC = $oldDxc
            }
        }
        # A successful check with redirected stderr must reach the next gate.
        Set-FixtureFile 'dist/valid-key' 'ok'
        $handle = [IO.File]::Open($setup, 'Open', 'Read', 'None')
        try { Assert-PackageFailure 'VODKA-Setup\.exe' @{} 2>&1 | Out-Null } finally { $handle.Dispose() }
    } finally {
        Remove-Item -LiteralPath "Env:$sentinel" -ErrorAction SilentlyContinue
        Set-FixtureFile $runtime $id
        [IO.File]::Delete((Join-Path $fixture 'dist/valid-key'))
        $tools = Join-Path $fixture 'dist\tools'
        if ((Test-Path -LiteralPath $tools) -and (Resolve-Path -LiteralPath $tools).ProviderPath -eq $tools) {
            Remove-Item -LiteralPath $tools -Recurse -Force
        }
    }

    if ([IO.File]::ReadAllText($zip) -ne 'old zip') { throw 'Published zip with locked installer.' }
    if ([IO.File]::ReadAllText((Join-Path $fixture 'dist\vodka-win64\README.md')) -ne 'old folder') {
        throw 'Did not restore the previous folder with locked installer.'
    }
    & {
        # Dot-source only the fixture copy, in an isolated scope, to exercise
        # the real environment helper without invoking cargo, pnpm or NSIS.
        . $packager -TargetDir $target -SkipBuild -SkipInstaller -SkipManifestCheck
        $key = 'VODKA_FIXTURE_' + [guid]::NewGuid().ToString('N')
        try {
            Invoke-Build $fixture @{ $key = '1' } {
                if ([Environment]::GetEnvironmentVariable($key) -ne '1') { throw 'Variable not set.' }
                $global:LASTEXITCODE = 0
            }
            if ($null -ne [Environment]::GetEnvironmentVariable($key)) { throw 'Absent variable became empty.' }
            [Environment]::SetEnvironmentVariable($key, 'prior')
            try {
                Invoke-Build $fixture @{ $key = $null } {
                    if ($null -ne [Environment]::GetEnvironmentVariable($key)) { throw 'Variable not removed.' }
                    throw 'Simulated command failure.'
                }
                throw 'Ignored command failure.'
            } catch {
                if ($_.Exception.Message -ne 'Simulated command failure.') { throw }
            }
            if ([Environment]::GetEnvironmentVariable($key) -ne 'prior') { throw 'Variable not restored.' }
        } finally {
            Remove-Item -LiteralPath "Env:$key" -ErrorAction SilentlyContinue
        }
    }
    if (Test-Path -LiteralPath $setup) { throw 'Stale installer survived.' }
    $sums = [IO.File]::ReadAllText((Join-Path $fixture 'dist\SHA256SUMS.txt')).Trim()
    if ($sums -ne "$((Get-FileHash -LiteralPath $zip).Hash)  vodka-win64.zip") { throw 'Incorrect sums.' }
    $archive = [IO.Compression.ZipFile]::OpenRead($zip)
    try {
        $reader = [IO.StreamReader]::new($archive.GetEntry('licenses/Archivo-OFL.txt').Open())
        try {
            if ($reader.ReadToEnd() -cne $archivoLicense) { throw 'Changed standalone Archivo license.' }
        } finally { $reader.Dispose() }
        $reader = [IO.StreamReader]::new($archive.GetEntry('licenses/NIS-LICENSE.txt').Open())
        try {
            if ($reader.ReadToEnd() -cne $nisLicense) { throw 'Changed standalone NIS license.' }
        } finally { $reader.Dispose() }
        $reader = [IO.StreamReader]::new($archive.GetEntry('licenses/D3D12MA-NOTICES.txt').Open())
        try {
            $notices = $reader.ReadToEnd()
            if (!$notices.StartsWith('fixture') -or !$notices.Contains($archivoLicense) -or
                !$notices.Contains('NVIDIA Image Scaling (NIS)') -or
                !$notices.EndsWith(($nisLicense -replace '(?m)^// ?', ''))) { throw 'Missing legacy updater notices.' }
        } finally { $reader.Dispose() }
        $scripts = @($archive.Entries.FullName -like 'linux/*')
        if (Compare-Object $linux $scripts) { throw "Unexpected Linux files: $scripts" }
        $shaders = @($archive.Entries.FullName -like 'shader-replace/*')
        $expected = @('shader-replace/bbbbbbbbbbbbbbbb.compute.dxil', "shader-replace/$shadow.dxil", $odName) + $sidecars
        if (Compare-Object $expected $shaders) {
            throw "Unexpected packaged shaders: $shaders"
        }
        $reader = [IO.StreamReader]::new($archive.GetEntry($odName).Open())
        try {
            if ($reader.ReadToEnd() -ne ('2' * 32)) { throw 'Wrong Blackwell shader in ZIP.' }
        } finally { $reader.Dispose() }
    } finally { $archive.Dispose() }

    # An old archive on disk must not join a Windows-only mirror upload.
    $linuxName = 'vodka-linux-x86_64.tar.gz'
    $linuxArchive = Join-Path $fixture "dist\$linuxName"
    Set-FixtureFile "dist/$linuxName" 'old archive'
    $assets = @(& $mirror @mirrorArgs)
    if (Compare-Object @('vodka-win64.zip', 'SHA256SUMS.txt') $assets) { throw "Unexpected Windows assets: $assets" }

    foreach ($bad in @(
        @{},
        @{ LinuxLauncher = "$native.missing"; LinuxLauncherSha256 = $linuxBuild.LinuxLauncherSha256 },
        @{ LinuxLauncher = $native; LinuxLauncherSha256 = '0' * 64 },
        @{ LinuxLauncher = $native; LinuxLauncherSha256 = $linuxBuild.LinuxLauncherSha256; BuildId = 'aaaaaaaaaaaa-20260101000001' }
    )) {
        try {
            & $packager -TargetDir $target -SkipBuild -SkipInstaller -SkipManifestCheck -WithLinux @bad
            throw 'A broken launcher was packaged'
        } catch {
            if ($_.Exception.Message -notmatch 'Pass -LinuxLauncher|Missing Linux Tauri launcher|SHA-256 mismatch|BuildId differs') { throw }
        }
        if ([IO.File]::ReadAllText($linuxArchive) -ne 'old archive') { throw 'Failed build replaced the archive' }
    }
    & $packager -TargetDir $target -SkipBuild -SkipInstaller -SkipManifestCheck -WithLinux @linuxBuild
    $sums = @(Get-Content -LiteralPath (Join-Path $fixture 'dist\SHA256SUMS.txt'))
    $expectedSums = @(
        "$((Get-FileHash -LiteralPath $zip).Hash)  vodka-win64.zip"
        "$((Get-FileHash -LiteralPath $linuxArchive).Hash)  $linuxName"
    )
    if (Compare-Object $expectedSums $sums) { throw "Incorrect combined sums: $sums" }
    $assets = @(& $mirror @mirrorArgs)
    if (Compare-Object @('vodka-win64.zip', $linuxName, 'SHA256SUMS.txt') $assets) { throw "Unexpected combined assets: $assets" }
    $entries = @(python -B -c "import sys, tarfile; print(*tarfile.open(sys.argv[1]).getnames(), sep='\n')" $linuxArchive)
    if ($LASTEXITCODE -or 'vodka/vodka-launcher' -notin $entries -or
        'vodka/licenses/Archivo-OFL.txt' -notin $entries -or
        'vodka/licenses/NIS-LICENSE.txt' -notin $entries -or
        @($entries -like '*launcher*').Count -ne 1 -or @($entries -like '*.py').Count -ne 0 -or
        (Compare-Object @($expected | ForEach-Object { "vodka/$_" }) @($entries -like 'vodka/shader-replace/*.*'))) {
        throw "Incorrect Linux archive: $entries"
    }
    [IO.File]::Delete($linuxArchive)
    Assert-MirrorFailure 'Missing .*vodka-linux-x86_64\.tar\.gz'
    # A valid ZIP digest elsewhere in SHA256SUMS.txt must not validate this archive.
    Copy-Item -LiteralPath $zip -Destination $linuxArchive
    Assert-MirrorFailure 'does not match vodka-linux-x86_64\.tar\.gz'

    $odPath = Join-Path $fixture "target/$odName"
    Remove-Item -LiteralPath $odPath
    Assert-PackageFailure 'Missing shader output .*nvidia-od'
    Set-FixtureFile "target/$odName" 'short'
    Assert-PackageFailure 'nvidia-od.*incomplete or stale'
    Set-FixtureFile "target/$odName" ('0' * 32)
    Assert-PackageFailure 'identical to the optimized shader'
    Set-FixtureFile "target/$odName" ('2' * 32)
    [IO.File]::SetLastWriteTimeUtc($odPath, [DateTime]::UtcNow.AddDays(-1))
    Assert-PackageFailure 'nvidia-od.*incomplete or stale'
    Set-FixtureFile "target/$odName" ('2' * 32)
    $extra = 'dist/vodka-win64/shader-replace/nvidia-od/bbbbbbbbbbbbbbbb.compute.dxil'
    Set-FixtureFile $extra 'user file'
    Assert-PackageFailure 'Move .*nvidia-od.*bbbbbbbbbbbbbbbb'
    Remove-Item -LiteralPath (Join-Path $fixture $extra)
    & $packager -TargetDir $target -SkipBuild -SkipInstaller -SkipManifestCheck
    if (Test-Path -LiteralPath $linuxArchive) { throw 'Stale Linux package survived.' }

    Set-FixtureFile $lock ("[[package]]`n$package" -replace '1\.2\.3', '1.2.4')
    Assert-PackageFailure 'Versions disagree: .*Cargo\.lock=1\.2\.4'
    Set-FixtureFile $lock ("[[package]]`n$package" -replace 'larp-launcher', 'other')
    Assert-PackageFailure 'Expected one larp-launcher package'
    Set-FixtureFile $lock "[[package]]`n$package"
    Set-FixtureFile 'launcher/package.json' '{}'
    Assert-PackageFailure 'Versions disagree'
    Set-FixtureFile 'launcher/package.json' '{"version":"1.2.3"}'
    foreach ($bad in 'missing', "$list];", ($list + '"aaaaaaaaaaaaaaaa.pixel", UNKNOWN];')) {
        Set-FixtureFile $rust $bad
        Assert-PackageFailure 'RETIRED'
    }
    Set-FixtureFile $rust ($list + '"aaaaaaaaaaaaaaaa.pixel"];')
    Set-FixtureShaderPackHash ('0' * 64)
    Assert-PackageFailure 'SHADER_PACK_SHA256.*disagrees'
    Set-FixtureShaderPackHash ''
    Set-FixtureFile 'launcher/src-tauri/icons/icon-8.png' 'unexpected'
    Assert-PackageFailure '\?\? launcher/src-tauri/icons/icon-8\.png'
    Remove-Item -LiteralPath (Join-Path $fixture 'launcher/src-tauri/icons/icon-8.png')
    Set-FixtureFile 'shaders/replace/local.hlsli' 'untracked'
    Assert-PackageFailure '\?\? shaders/replace/local\.hlsli'
    Set-FixtureFile 'target/shader-replace/bbbbbbbbbbbbbbbb.compute.dxil' ('1' * 32)
    Set-FixtureFile "target/shader-replace/$shadow.dxil" ('0' * 32)
    Set-FixtureFile "target/$odName" ('2' * 32)
    Set-FixtureShaderPackHash ''
    & $packager -TargetDir $target -SkipBuild -SkipInstaller -SkipManifestCheck -AllowDirty
    Write-Host 'Release packaging checks passed.'
} finally {
    if ((Test-Path -LiteralPath $fixture) -and (Resolve-Path -LiteralPath $fixture).ProviderPath -eq $fixture -and
        $fixture.StartsWith($temp, [StringComparison]::OrdinalIgnoreCase)) {
        Remove-Item -LiteralPath $fixture -Recurse -Force
    }
}
