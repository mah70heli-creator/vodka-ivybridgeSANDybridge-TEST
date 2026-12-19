<#
.SYNOPSIS
Copies a GitHub release of VODKA to the git.gtahub.st mirror (Forgejo), which the launcher's updater uses when GitHub is down.

.DESCRIPTION
Pushes main and all tags to https://git.gtahub.st/skuza/vodka, creates the release for -Tag with the
GitHub release's title and notes (unless it exists), and uploads vodka-win64.zip and SHA256SUMS.txt
from -Dist. VODKA-Setup.exe and vodka-linux-x86_64.tar.gz are included when listed in SHA256SUMS.txt.
Each artifact is checked against its own checksum before anything is uploaded.

The token is read from the file named by -TokenFile or from $env:GTAHUB_TOKEN. It needs the scopes
"repository: Read and write" (and "user: Read and write" only to create the repository the first time).
It is sent as an HTTP header and never stored in the git remote.

.PARAMETER CheckAssets
Verify local files and return the list of asset names without credentials or network access.

.EXAMPLE
pwsh scripts\publish-mirror.ps1 -Tag v0.4.10 -Dist dist -TokenFile F:\secrets\gtahub.txt
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Tag,
    [string]$Dist = (Join-Path (Split-Path -Parent $PSScriptRoot) 'dist'),
    [string]$TokenFile = '',
    [string]$Owner = 'skuza',
    [string]$Repo = 'vodka',
    [switch]$CheckAssets
)
$ErrorActionPreference = 'Stop'

$sums = Join-Path $Dist 'SHA256SUMS.txt'
$lines = @(Get-Content -LiteralPath $sums)
$assets = @()
foreach ($name in 'vodka-win64.zip', 'VODKA-Setup.exe', 'vodka-linux-x86_64.tar.gz') {
    $escaped = [regex]::Escape($name)
    $entries = @($lines -cmatch "(^|[ \t])\*?$escaped[ \t]*$")
    if ($entries.Count -eq 0 -and $name -ne 'vodka-win64.zip') { continue }
    if ($entries.Count -ne 1 -or $entries[0] -cnotmatch "^([0-9a-fA-F]{64})[ \t]+\*?$escaped[ \t]*$") {
        throw "Expected one SHA256SUMS.txt entry for $name."
    }
    $expected = $Matches[1]
    $path = Join-Path $Dist $name
    if (-not (Test-Path -LiteralPath $path -PathType Leaf)) { throw "Missing $path" }
    if ((Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash -ne $expected) {
        throw "SHA256SUMS.txt does not match $name."
    }
    $assets += $path
}
$assets += $sums
if ($CheckAssets) {
    $assets | ForEach-Object { Split-Path -Leaf $_ }
    return
}

$token = if ($TokenFile) { (Get-Content -LiteralPath $TokenFile -Raw).Trim() } else { $env:GTAHUB_TOKEN }
if (-not $token) { throw 'No token: pass -TokenFile or set GTAHUB_TOKEN.' }
$headers = @{ Authorization = "token $token" }
$api = "https://git.gtahub.st/api/v1/repos/$Owner/$Repo"
$root = Split-Path -Parent $PSScriptRoot

# Validate the source release before making any change on the mirror.
$ghJson = gh release view $Tag -R skuza-oss/vodka --json tagName,name,body
if ($LASTEXITCODE -ne 0 -or -not $ghJson) {
    throw "Could not read the GitHub release $Tag (gh exit $LASTEXITCODE)."
}
$gh = ($ghJson -join [Environment]::NewLine) | ConvertFrom-Json
if ($gh.tagName -cne $Tag) { throw "Expected GitHub release $Tag." }

# Code and tags. The token goes in a header for this one command only.
# git reports progress on stderr, which Windows PowerShell 5.1 would turn into an error.
$ErrorActionPreference = 'Continue'
& git -C $root -c "http.extraHeader=Authorization: token $token" push "https://git.gtahub.st/$Owner/$Repo.git" 'HEAD:refs/heads/main' --tags 2>&1 | ForEach-Object { "$_" }
$pushed = $LASTEXITCODE
$ErrorActionPreference = 'Stop'
if ($pushed -ne 0) { throw "git push failed ($pushed)" }

$release = $null
try { $release = Invoke-RestMethod -Headers $headers "$api/releases/tags/$Tag" } catch { }
if (-not $release) {
    $payload = @{
        tag_name = $Tag
        name = if ($gh.name) { $gh.name } else { $Tag }
        body = [string]$gh.body
        draft = $false
        prerelease = $false
    } | ConvertTo-Json
    $release = Invoke-RestMethod -Method Post -Headers $headers -ContentType 'application/json; charset=utf-8' `
        -Body ([Text.Encoding]::UTF8.GetBytes($payload)) "$api/releases"
}
foreach ($f in $assets) {
    $name = Split-Path -Leaf $f
    $old = $release.assets | Where-Object name -EQ $name
    if ($old) { Invoke-RestMethod -Method Delete -Headers $headers "$api/releases/$($release.id)/assets/$($old.id)" | Out-Null }
    & curl.exe -sS -f -X POST -H "Authorization: token $token" -F "attachment=@$f" "$api/releases/$($release.id)/assets?name=$name" | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "Uploading $name failed" }
}
$latest = Invoke-RestMethod "$api/releases/latest"
"mirror: $($latest.tag_name) assets: $(($latest.assets | ForEach-Object name) -join ', ')"
