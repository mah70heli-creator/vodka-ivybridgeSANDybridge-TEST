param(
    [Parameter(Mandatory = $true)][string]$Workspace,
    [Parameter(Mandatory = $true)][string]$TranslatorSource
)
$ErrorActionPreference = 'Stop'
$nl = [Environment]::NewLine

function Replace-Once([string]$Path, [string]$Old, [string]$New) {
    $fullPath = Join-Path $Workspace $Path
    $content = [System.IO.File]::ReadAllText($fullPath)
    if ($content.Contains($New)) { return }
    if (-not $content.Contains($Old)) { throw ("Integration anchor not found in " + $Path + ": " + $Old) }
    $content = $content.Replace($Old, $New)
    [System.IO.File]::WriteAllText($fullPath, $content, [System.Text.UTF8Encoding]::new($false))
}
function Copy-TranslatorFile([string]$RelativePath) {
    $source = Join-Path $TranslatorSource $RelativePath
    $destination = Join-Path $Workspace $RelativePath
    if (-not (Test-Path -LiteralPath $source)) { throw "Translator source file is missing: $source" }
    New-Item -ItemType Directory -Force -Path (Split-Path -Parent $destination) | Out-Null
    Copy-Item -LiteralPath $source -Destination $destination -Force
}

Copy-TranslatorFile 'apps/larp/src/ivy_bridge.rs'
Copy-TranslatorFile 'apps/larp/src/ivy_bridge_rewriter.rs'
Copy-TranslatorFile 'crates/larp-loader/src/ud2_traps.rs'
Copy-TranslatorFile 'crates/larp-loader/src/f16_soft.rs'

Replace-Once 'Cargo.toml' 'iced-x86 = { version = "1.22.0", default-features = false, features = ["std", "decoder", "instr_info"] }' 'iced-x86 = { version = "1.22.0", default-features = false, features = ["std", "decoder", "encoder", "instr_info"] }'
Replace-Once 'apps/larp/Cargo.toml' 'tracing.workspace = true' ("tracing.workspace = true" + $nl + "iced-x86.workspace = true")
Replace-Once 'apps/larp/Cargo.toml' ("[lints]" + $nl + "workspace = true") ("[dev-dependencies]" + $nl + 'windows-sys = { workspace = true, features = ["Win32_System_Memory"] }' + $nl + $nl + "[lints]" + $nl + "workspace = true")
Replace-Once 'apps/larp/src/main.rs' ("mod inspect;" + $nl) ("mod inspect;" + $nl + "mod ivy_bridge;" + $nl + "mod ivy_bridge_rewriter;" + $nl)

$startupOld = "    crate::heap_events::heap_events(&hash, image.base());" + $nl + "    let late = LateDlls {"
$startupNew = "    crate::heap_events::heap_events(&hash, image.base());" + $nl +
    "    // Translate host-unsupported x86 instructions before any title thread starts." + $nl +
    "    // SAFETY: the executable and initial DLLs are mapped and bound, but not running." + $nl +
    "    unsafe {" + $nl +
    "        crate::ivy_bridge::install_image(&exe_name, &image)?;" + $nl +
    "        for (name, dll) in &dlls {" + $nl +
    "            crate::ivy_bridge::install_image(name, dll)?;" + $nl +
    "        }" + $nl +
    "    }" + $nl +
    "    let late = LateDlls {"
Replace-Once 'apps/larp/src/run.rs' $startupOld $startupNew

$lateOld = "                    set_image_path(dll.base(), &self.title_dir.join(name));"
$lateNew = $lateOld + $nl + "                    // SAFETY: newly mapped and bound; DllMain has not run." + $nl +
    "                    unsafe { crate::ivy_bridge::install_image(name, dll)? };"
Replace-Once 'apps/larp/src/run.rs' $lateOld $lateNew

$oldTlsPath = Join-Path $TranslatorSource 'crates/larp-loader/src/tls.rs'
$oldTls = [System.IO.File]::ReadAllText($oldTlsPath)
$marker = '/// A heap-leaked executable code slab'
$markerAt = $oldTls.IndexOf($marker, [System.StringComparison]::Ordinal)
if ($markerAt -lt 0) { throw 'Could not find the CodeSlab implementation in translator source tls.rs' }
$codeSlab = $oldTls.Substring($markerAt).Trim()
$newTlsPath = Join-Path $Workspace 'crates/larp-loader/src/tls.rs'
$newTls = [System.IO.File]::ReadAllText($newTlsPath)
if (-not $newTls.Contains('pub struct CodeSlab')) {
    [System.IO.File]::WriteAllText($newTlsPath, $newTls.TrimEnd() + $nl + $nl + $codeSlab + $nl, [System.Text.UTF8Encoding]::new($false))
}

Replace-Once 'crates/larp-loader/src/lib.rs' ("mod tls;" + $nl) ("mod tls;" + $nl + "mod ud2_traps;" + $nl)
Replace-Once 'crates/larp-loader/src/lib.rs' ("mod detour;" + $nl) ("mod detour;" + $nl + "#[cfg(any(windows, test))]" + $nl + "mod f16_soft;" + $nl)
Replace-Once 'crates/larp-loader/src/lib.rs' 'pub use tls::title_tls_index;' ('pub use tls::{CodeSlab, patch_code, title_tls_index};' + $nl + 'pub use ud2_traps::register_ud2_traps;')

$consoleOld = '    unsafe { std::ptr::copy_nonoverlapping(rip as *const u8, bytes.as_mut_ptr(), room) };'
$consoleNew = $consoleOld + $nl +
    '    if crate::ud2_traps::has_traps()' + $nl +
    '        && room >= 2' + $nl +
    '        && bytes[0] == 0x0F' + $nl +
    '        && bytes[1] == 0x0B' + $nl +
    '        && unsafe { crate::ud2_traps::emulate(ctx) }' + $nl +
    '    {' + $nl +
    '        return -1;' + $nl +
    '    }'
Replace-Once 'crates/larp-loader/src/console_insn.rs' $consoleOld $consoleNew

New-Item -ItemType Directory -Force -Path (Join-Path $Workspace '.github/workflows') | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $Workspace 'scripts') | Out-Null
Copy-Item (Join-Path $TranslatorSource 'scripts/integrate-main2-sandybridge.ps1') (Join-Path $Workspace 'scripts/integrate-main2-sandybridge.ps1') -Force
Copy-Item (Join-Path $TranslatorSource '.github/workflows/main2-sandybridge.yml') (Join-Path $Workspace '.github/workflows/main2-sandybridge.yml') -Force
$ignorePath = Join-Path $Workspace '.gitignore'
$ignoreText = [System.IO.File]::ReadAllText($ignorePath)
if ($ignoreText -notmatch '(?m)^/portable/
) {
    [System.IO.File]::WriteAllText($ignorePath, $ignoreText.TrimEnd() + $nl + '/portable/' + $nl, [System.Text.UTF8Encoding]::new($false))
}

Write-Host 'Integrated Ivy/Sandy Bridge rewriting, F16C lowering, trampolines, UD2 fallback, and eager/late DLL translation.'
