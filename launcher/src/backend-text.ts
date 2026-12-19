import { getLanguage, t } from './i18n'

// The native launcher sends these formatted status strings over IPC. Localize
// known messages for display only; the diagnostic log still receives the original.
const formattedMessages: readonly [RegExp, string][] = [
  [/^VODKA could not resolve the import (\S+) \(0xC0000409\)\. See launcher\.log for details\.$/, 'VODKA could not resolve the import {0} (0xC0000409). See launcher.log for details.'],
  [/^containers\s+scanning for shaders \(files scanned: (\d+), unique shaders: (\d+), processed: (\d+)\)$/i, '{0} files scanned · {1} shaders found · {2} processed'],
  [/^This build needs an x86-64-v3 CPU\. Unavailable features: ([A-Z0-9., ]+)\.$/, 'This build needs an x86-64-v3 CPU. Unavailable features: {0}.'],
  [/^Custom, up to (\d+) GB\.$/, 'Custom, up to {0} GB.'],
  [/^Custom and small \(up to (\d+) GB\)\. Shader preparation and the game can crash with 0xC0000005 \/ 0xC0000409 when it runs out\.$/, 'Custom and small (up to {0} GB). Shader preparation and the game can crash with 0xC0000005 / 0xC0000409 when it runs out.'],
  [/^Version ([\d.]+)\. Older than ([\d.]+): update for DLSS 4 \/ Frame Generation and fewer driver resets\.$/, 'Version {0}. Older than {1}: update for DLSS 4 / Frame Generation and fewer driver resets.'],
  [/^Version ([\d.]+)\.$/, 'Version {0}.'],
  [/^Matches the recommendation for (\d+) GB: (.+)\.$/, 'Matches the recommendation for {0} GB: {1}.'],
  [/^Recommended for (\d+) GB: (.+)\.$/, 'Recommended for {0} GB: {1}.'],
  [/^Missing: (.+)\. Re-copy your game dump\.$/, 'Missing: {0}. Re-copy your game dump.'],
  [/^(.+) running: it can swap triggers and bumpers or send each button twice\. Close it while playing \(VODKA reads Xbox, PlayStation and most pads directly\)\.$/, '{0} running: it can swap triggers and bumpers or send each button twice. Close it while playing (VODKA reads Xbox, PlayStation and most pads directly).'],
  [/^(.+) running: its overlay can crash Frame Generation or cost frames\. Close it if you have problems\.$/, '{0} running: its overlay can crash Frame Generation or cost frames. Close it if you have problems.'],
  [/\b(\d+) GB RAM: 16 GB or more is needed; keep the pagefile System Managed and close other apps\./, '{0} GB RAM: 16 GB or more is needed; keep the pagefile System Managed and close other apps.'],
  [/\b(\d+) GB RAM\./, '{0} GB RAM.'],
  [/Only (\d+) GB free on the shader cache drive: keep at least 20 GB free\.$/, 'Only {0} GB free on the shader cache drive: keep at least 20 GB free.'],
  [/\b(\d+) GB free on the shader cache drive\.$/, '{0} GB free on the shader cache drive.'],
  [/^Fetching checksums for v([^\s]+)…$/, 'Fetching checksums for v{0}…'],
  [/^Downloading VODKA v([^\s]+)…$/, 'Downloading VODKA v{0}…'],
  [/^Installing VODKA v([^\s]+)…$/, 'Installing VODKA v{0}…'],
  // As `updater.rs` sends it: an ASCII hyphen and three dots.
  [/^Installed v([^\s]+) - restarting VODKA\.\.\.$/, 'Updated to v{0} — restarting VODKA…'],
  [/^Verifying (.+)$/, 'Verifying {0}'],
  [/^System managed, but only ([\d.]+) GB free on (.+?) — Windows needs ~20 GB free to grow the pagefile or the game can crash with os error 1455\.$/, "System managed, but only {0} GB free on {1} — Windows needs ~20 GB free to grow the pagefile or the game can crash with os error 1455."],
  [/^Custom and small \(up to (\d+) GB; commit limit ~(\d+) GB\)\. The game and shader compiler can crash with os error 1455 \/ 0xC0000409 when commit runs out\.$/, "Custom and small (up to {0} GB; commit limit ~{1} GB). The game and shader compiler can crash with os error 1455 / 0xC0000409 when commit runs out."],
  [/^Found (\d+) foreign file\(s\) in shader-replace \(Victory \/ ReVictory shader pack detected via \.shader-pack-version\)\. Foreign shader packs use a different layout and cause missing pipelines \/ a black 3D world\.$/, "Found {0} foreign file(s) in shader-replace (Victory / ReVictory shader pack detected via .shader-pack-version). Foreign shader packs use a different layout and cause missing pipelines / a black 3D world."],
  [/^Found (\d+) unrecognized file\(s\) in shader-replace \((\d+) foreign \.dxil\)\. Mixing shader packs from other forks \(Victory, LarpCity, etc\.\) causes missing pipelines and a black 3D world\.$/, "Found {0} unrecognized file(s) in shader-replace ({1} foreign .dxil). Mixing shader packs from other forks (Victory, LarpCity, etc.) causes missing pipelines and a black 3D world."],
  [/^Found (\d+) unrecognized extra file\(s\) in shader-replace\. Clean them so only VODKA's shipped shaders remain\.$/, "Found {0} unrecognized extra file(s) in shader-replace. Clean them so only VODKA's shipped shaders remain."],
  [/^Clean \((\d+) VODKA shader files, no foreign shader packs\)\.$/, "Clean ({0} VODKA shader files, no foreign shader packs)."],
  [/^Removed (\d+) foreign file\(s\) from shader-replace\. Run Prepare Shaders once if needed\.$/, "Removed {0} foreign file(s) from shader-replace. Run Prepare Shaders once if needed."],
  // A file name only. `Downloading x: cause` is an updater error chain, not a progress line.
  [/^Downloading ([^:]+)$/, "Downloading {0}"],
  [/^SHA-256 mismatch: (.+) does not match a file for (.+)$/, "SHA-256 mismatch: {0} does not match a file for {1}"],
  [/^SHA-256 mismatch for (.+)\. Expected (.+), received (.+)$/, "SHA-256 mismatch for {0}. Expected {1}, received {2}"],
  // PC Setup: reviewed pagefile and DXR rows.
  [/^System managed, but only ([\d.]+) GB free on ([A-Z]:)\. Windows needs about 20 GB free to grow the pagefile, or the game can crash with os error 1455\.$/, 'System managed, but only {0} GB free on {1}. Windows needs about 20 GB free to grow the pagefile, or the game can crash with os error 1455.'],
  [/^Configured with a system-managed pagefile on ([A-Z]:)\. Restart Windows to apply it\.$/, 'Configured with a system-managed pagefile on {0}. Restart Windows to apply it.'],
  [/^Windows did not start the pagefile on ([A-Z]:) after the restart\. Check that the drive is connected, or use Restore previous\.$/, 'Windows did not start the pagefile on {0} after the restart. Check that the drive is connected, or use Restore previous.'],
  [/^DXR tier ([\d.]+) on (.+)\.$/, 'DXR tier {0} on {1}.'],
  [/^Could not be checked \((adapter|device|feature query): 0x([0-9A-F]{8})\)\.$/, 'Could not be checked ({0}: 0x{1}).'],
  [/^(.+) reports DXR tier ([\d.]+) to VODKA\. Its lighting needs tier 1\.1\.$/, '{0} reports DXR tier {1} to VODKA. Its lighting needs tier 1.1.'],
  [/^(.+) reports no DXR support to VODKA\. Its lighting needs tier 1\.1\.$/, '{0} reports no DXR support to VODKA. Its lighting needs tier 1.1.'],
  [/^The NVIDIA driver profile "(.+)" turns DXR off for (.+), so the game cannot use ray tracing\.$/, 'The NVIDIA driver profile "{0}" turns DXR off for {1}, so the game cannot use ray tracing.'],
  [/^An NVIDIA predefined profile turns DXR off for (.+), so the game cannot use ray tracing\.$/, 'An NVIDIA predefined profile turns DXR off for {0}, so the game cannot use ray tracing.'],
  [/^(.+) inherits DXR Off from the NVIDIA global profile, so the game cannot use ray tracing\.$/, '{0} inherits DXR Off from the NVIDIA global profile, so the game cannot use ray tracing.'],
  [/^Select an existing \.(ini|dll) file$/, 'Select an existing .{0} file'],
  [/^Choose a data folder with a regular saves directory: (.+)$/, 'Choose a data folder with a regular saves directory: {0}'],
  [/^Unusable save containers: (.+)\. Choose another backup\.$/, 'Unusable save containers: {0}. Choose another backup.'],
  [/^No story saves in (.+)$/, 'No story saves in {0}'],
  [/^Cannot replace (.+)\. The active saves must be a regular directory\.$/, 'Cannot replace {0}. The active saves must be a regular directory.'],
  [/^Imported (\d+) save files\./, 'Imported {0} save files.'],
  [/ Your previous VODKA saves were kept in (.+)\.$/, ' Your previous VODKA saves were kept in {0}.'],
]

export function backendText(source: string): string {
  // Keep the launcher's initial label in every language until the scan reports counters.
  if (/^containers\s+scanning for shaders$/i.test(source)) {
    return t('Scanning game shader archives (~1–2 min on first pass)…')
  }
  if (getLanguage() === 'en') return source
  const conflict = /^The selected core differs from this installation\. Select (.+)\.$/.exec(source)
  if (conflict) return t('The selected core differs from this installation. Select {0}.', conflict[1])
  const script = /^Missing or linked launcher script: (.+)$/.exec(source)
  if (script) return t('Missing or linked launcher script: {0}', script[1])
  const incomplete = /^Incomplete bundled shader pack \((\d+) missing\) in (.+)\. This is the shader-replace folder next to the selected vodka\.exe: .*Missing files: (.+)$/.exec(source)
  if (incomplete) return t('Incomplete bundled shader pack ({0} missing) in {1}. Restore the matching pack or select the new vodka.exe in Settings → Launcher → Folders → VODKA core. Missing files: {2}', incomplete[1], incomplete[2], incomplete[3])
  const foreign = /^Warning: found (\d+) foreign file\(s\) in shader-replace(.*?)\. Foreign shader packs .*Open System → Health → Remove foreign shaders to clean it\.$/.exec(source)
  if (foreign) return t('Warning: found {0} foreign file(s) in shader-replace{1}. Foreign shader packs can cause missing pipelines or a black 3D world. Open System → Health → Remove foreign shaders to clean it.', foreign[1], foreign[2])
  const memory = /^RAM (.+?), swap (.+?), free cache space (.+)$/.exec(source)
  if (memory) return t('RAM {0}, swap {1}, free cache space {2}', memory[1], memory[2], memory[3])
  const gpu = /^(\d+) adapter\(s\): (.+)\. Guest selection unverified\.$/.exec(source)
  if (gpu) return t('{0} adapter(s): {1}. Guest selection unverified.', gpu[1], gpu[2])
  // The expected directory can contain parentheses and is only shown here.
  const missingShaders = /^Missing 'shader-replace' folder next to vodka\.exe \((.+)\)\. Extract the full vodka-win64\.zip archive \(including the shader-replace folder\) into one folder, not just the \.exe files\.$/.exec(source)
  if (missingShaders) {
    return t('Missing shader-replace folder next to vodka.exe. Extract the full vodka-win64.zip archive (including shader-replace) into one folder.') + ' (' + missingShaders[1] + ')'
  }
  const singleKey = /^([A-Za-z0-9_]+) accepts only one key\. Remove extra bindings before saving\.$/.exec(source)
  if (singleKey) return t('{0}: {1}', singleKey[1], t('Keep only one key for this action.'))
  if (/^Could not read a valid header from .*\. Check the game folder and verify the executable\.$/.test(source)) {
    return t('Check the game folder and verify the executable.')
  }
  if (source.endsWith(' · AMD Radeon (Experimental)')) {
    return source.replace(/AMD Radeon \(Experimental\)$/, () => t('AMD Radeon (Experimental)'))
  }
  const download = /^Could not download (.+)\. (HTTP error (\d{3})\.|Certificate verification failed\.|Connection timed out\.|DNS lookup failed\.|Connection failed\.|Network request failed\.)$/.exec(source)
  if (download) {
    const reason = download[3] ? t('HTTP error {0}.', download[3]) : t(download[2])
    return t('Could not download {0}. {1}', download[1], reason)
  }
  let text = t(source)
  for (const [pattern, template] of formattedMessages) {
    text = text.replace(pattern, (_full, ...args: unknown[]) => {
      const values = args.slice(0, -2).map(String)
      if (template.startsWith('Recommended for ') || template.startsWith('Matches the recommendation ')) {
        values[1] = t(values[1])
      }
      // The stage of a failed DXR query is a fixed word.
      if (template.startsWith('Could not be checked (')) values[0] = t(values[0])
      return t(template, ...values)
    })
  }
  return text
}
