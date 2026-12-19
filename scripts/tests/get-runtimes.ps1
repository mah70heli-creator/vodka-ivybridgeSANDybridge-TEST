# Offline regression checks for #1434, adapted from NotAkshaltz's #1439.
# Run under Windows PowerShell 5.1 or pwsh. All runtime invocations use -WhatIf.
$ErrorActionPreference = 'Stop'
$temp = [IO.Path]::GetTempPath()
$fixture = Join-Path $temp ('vodka-runtimes-[test]-' + [guid]::NewGuid().ToString('N'))
$installer = Join-Path $fixture 'scripts/get-runtimes.ps1'
$shell = if ($PSVersionTable.PSEdition -eq 'Desktop') { 'powershell.exe' } elseif ($IsWindows) { 'pwsh.exe' } else { 'pwsh' }
$shell = Join-Path $PSHOME $shell

function Invoke-RuntimeFile([string[]]$Arguments = @(), [string]$ExpectedError) {
    # Windows PowerShell otherwise treats redirected native stderr as terminating.
    $ErrorActionPreference = 'Continue'
    $output = & $shell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $installer -WhatIf @Arguments 2>&1 |
        Out-String -Width 4096
    if ($ExpectedError) {
        if ($LASTEXITCODE -eq 0 -or $output -notmatch $ExpectedError -or $output -match 'Download and verify') {
            throw "Expected '$ExpectedError' before any component was processed. Got:`n$output"
        }
    } elseif ($LASTEXITCODE -ne 0) {
        throw "Runtime preview failed with exit $LASTEXITCODE.`n$output"
    }
    $output
}

function Assert-Plan([string]$Output, [string[]]$Labels) {
    if ([regex]::Matches($Output, 'Download and verify ').Count -ne $Labels.Count) {
        throw "Unexpected number of components:`n$Output"
    }
    foreach ($label in $Labels) {
        if (-not $Output.Contains("Download and verify $label")) { throw "Missing $label in:`n$Output" }
    }
}

function Test-RuntimeArray {
    # Dot-source in this scope to check the parsed array and the real verifier.
    function Get-FileHash { throw 'Get-FileHash is unavailable' }
    . $installer -Components @('DLSSRR', ' dlssrr,DLSSINT8 ', 'dlssint8') -WhatIf
    if (($selected -join ',') -ne 'DLSSRR,DLSSINT8') { throw "Unexpected array selection: $selected" }

    $file = Join-Path $fixture 'abc.dll'
    [IO.File]::WriteAllText($file, 'abc')
    $hash = 'ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad'
    if (Get-VerificationError $file $hash) { throw 'A matching SHA-256 was rejected.' }
    if ((Get-VerificationError $file ('0' * 64)) -notmatch $hash) { throw 'SHA-256 mismatch was not reported.' }

    # Keep the trust and publisher checks offline, including a misleading CN prefix.
    function Get-AuthenticodeSignature { $result }
    $result = @{ Status = 'Valid'; SignerCertificate = @{ Subject = 'CN=Example Corp, O=Example Corp' } }
    if (Get-VerificationError $file $hash 'Example Corp') { throw 'Valid publisher was rejected.' }
    if (-not (Get-VerificationError $file $hash 'Example')) { throw 'Partial publisher name was accepted.' }
    $result.Status = 'NotTrusted'
    if (-not (Get-VerificationError $file $hash 'Example Corp')) { throw 'Untrusted signature was accepted.' }
}

try {
    [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($installer))
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot '../get-runtimes.ps1') -Destination $installer
    $pair = @('Microsoft Direct3D', 'SDL3')
    $plan = Invoke-RuntimeFile -Arguments @('-Components', 'D3D12,SDL3')
    Assert-Plan $plan $pair
    if (-not $plan.Contains((Join-Path $fixture 'D3D12'))) { throw "Wrong default destination:`n$plan" }

    $dest = Join-Path $fixture 'custom [dir]'
    $plan = Invoke-RuntimeFile -Arguments @('-Destination', $dest, '-Components', 'd3d12, SDL3,D3D12,sdl3')
    Assert-Plan $plan $pair
    if (-not $plan.Contains($dest) -or (Test-Path -LiteralPath $dest)) { throw "Wrong preview destination:`n$plan" }

    Assert-Plan (Invoke-RuntimeFile) @('Microsoft Direct3D', 'NVIDIA DLSS', 'NVIDIA Streamline',
        'Universal MFG', 'AMD FidelityFX', 'Intel XeSS', 'SDL3')
    foreach ($bad in ',D3D12', 'D3D12,', 'D3D12,,SDL3', 'D3D12, ,SDL3') {
        $null = Invoke-RuntimeFile -Arguments @('-Components', $bad) -ExpectedError 'Empty component'
    }
    $null = Invoke-RuntimeFile -Arguments @('-Components', 'SDL3,nope') -ExpectedError 'Unknown component'
    foreach ($blank in '', '   ') {
        try {
            & $installer -Destination $blank -Components SDL3 -WhatIf
            throw 'An explicit blank destination was accepted.'
        } catch {
            if ($_.Exception.Message -notmatch 'non-empty destination') { throw }
        }
    }
    try {
        & $installer -Components @('SDL3', '') -WhatIf
        throw 'An empty array entry was accepted.'
    } catch {
        if ($_.Exception.Message -notmatch 'Empty component') { throw }
    }
    Test-RuntimeArray
} finally {
    if (Test-Path -LiteralPath $fixture) {
        $resolved = (Resolve-Path -LiteralPath $fixture).ProviderPath
        if ($resolved -ne [IO.Path]::GetFullPath($fixture)) { throw "Unexpected fixture path: $resolved" }
        Remove-Item -LiteralPath $resolved -Recurse -Force
    }
}
Write-Host 'get-runtimes tests passed.'
