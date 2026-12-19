import assert from 'node:assert/strict'
import test from 'node:test'
import { readdirSync, readFileSync } from 'node:fs'
import { Script } from 'node:vm'
import ts from 'typescript'
import { launcherScript, statements } from './launcher-source.mjs'

const names = ['sameCoreMismatch', 'pairKey', 'updateCoreMismatch', 'keepSelectedCore', 'drawCoreMismatch',
  'resolveCoreMismatch', 'pickPath', 'changePath', 'savePath', 'saveConfig', 'refreshReady',
  'refreshPcChecks', 'refreshRuntimes', 'eligible', 'candidates', 'automaticRuntimeIds']
const functions = statements.filter(node => ts.isFunctionDeclaration(node) && names.includes(node.name?.text))
assert.equal(functions.length, names.length)
const script = new Script(launcherScript(functions.map(node => node.getText().replace(/^export /, '')).join('\n')))
const old = 'F:/old & custom/vodka.exe'
const bundled = 'F:/current/vodka.exe'
const mismatch = { selected: old, selectedBuild: 'old', launcherBuild: 'current', bundled }
const tick = () => new Promise(resolve => setImmediate(resolve))

function fixture(storage = new Map()) {
  const host = { replaceChildren() { this.innerHTML = '' } }
  const paths = { larpExe: old, gameDir: 'game', dataDir: 'saves', cacheDir: 'warm', shaderReplace: 'custom', bindings: 'keys' }
  const s = {
    host, calls: [], tab: 'Play', runtimeRequest: 0, setupRevision: 0, updateRevision: 0,
    config: { paths, launch: { autoRuntimes: true } }, boot: { platform: { runnerChoices: [], pickers: [['larpExe']] } },
    hardware: {}, pathStates: {}, pathFields: Object.keys(paths).map(key => ({ key, label: key })),
    configQueue: Promise.resolve(), savingCount: 0, structuredClone, ready: true, pathsReady: () => true,
    el: id => id === 'core-mismatch' ? host : null, esc: str => str.replaceAll('&', '&amp;'), tx: String, t: String,
    localStorage: { getItem: k => storage.get(k), setItem: (k, v) => storage.set(k, v) },
    reportSaveFailure(error) { s.error = error },
    setNotice(error) { s.error = error }, updateSetupBadge() {}, settingValue() {}, updateSyncPill() {}, flashSaved() {},
    updateFactsBar() {}, updateQuickGraphics() {}, updateChrome() {}, renderPane() {},
    runtimeAuto: { changed() {}, settled() {} }, offer: mismatch,
    async open() { s.calls.push('picker'); return s.choice },
    async invoke(command, args) {
      s.calls.push(command)
      switch (command) {
        case 'runtime_status':
          return { packages: [{ id: 'dlss', status: 'Missing' }], mismatch: args.larpExe === old ? s.offer : null }
        case 'check_path': return
        case 'save_config':
          assert.equal(s.config.paths.larpExe, old)
          if (s.failSave) throw new Error('write refused')
          s.saved = args.config
          return
        case 'pc_checks': return s.scanning ?? [{ id: 'shaders', detail: args.config.paths.larpExe }]
        default: throw new Error(command)
      }
    },
  }
  script.runInNewContext(s)
  return s
}

test('startup publishes both paths before automatic installs, switch commits only the core and refreshes all inventories', async () => {
  const s = fixture()
  const before = structuredClone(s.config.paths)
  await s.refreshRuntimes(false)
  assert.equal(s.host.hidden, false)
  assert.match(s.host.innerHTML, /old &amp; custom/)
  assert.ok(s.host.innerHTML.includes(bundled))
  assert.match(s.host.innerHTML, /Use bundled vodka.exe/)
  assert.match(s.host.innerHTML, /Keep selected core/)
  for (const trigger of ['startup', 'change', 'play']) assert.equal(s.automaticRuntimeIds(trigger, s, s.packages).length, 0)
  const first = Promise.withResolvers()
  s.scanning = first.promise
  const initialScan = s.refreshPcChecks()
  await s.resolveCoreMismatch('switch')
  s.scanning = undefined
  first.resolve([{ id: 'stale' }])
  await initialScan
  await tick()
  assert.deepEqual(s.saved.paths, { ...before, larpExe: bundled })
  assert.deepEqual(s.config.paths, s.saved.paths)
  assert.equal(s.host.hidden, true)
  assert.equal(s.setupChecks[0].detail, bundled)
  assert.equal(s.pathStates.larpExe.state, 'ok')
  assert.equal(s.runtimesChecked, true)
  assert.equal(s.automaticRuntimeIds('startup', s, s.packages).length, 1)
  assert.equal(s.calls.filter(x => x === 'save_config').length, 1)
})

test('Keep persists only for the two build IDs and never changes the selected path', async () => {
  const storage = new Map()
  const s = fixture(storage)
  await s.refreshRuntimes()
  await s.resolveCoreMismatch('keep')
  assert.equal(s.host.hidden, true)
  assert.equal(s.config.paths.larpExe, old)
  assert.equal(s.automaticRuntimeIds('startup', s, s.packages).length, 1)
  assert.ok(!s.saved)
  for (const [override, hidden] of [[{}, true], [{ launcherBuild: 'newer' }, false], [{ selectedBuild: 'other' }, false]]) {
    const next = fixture(storage)
    next.offer = { ...mismatch, ...override }
    await next.refreshRuntimes()
    assert.equal(next.host.hidden, hidden)
  }
})

test('a changed bundle offers the picker, and a failed save leaves the warning and old path intact', async () => {
  const s = fixture()
  await s.refreshRuntimes()
  s.offer = { ...mismatch, bundled: null }
  await s.resolveCoreMismatch('switch')
  assert.ok(!s.saved)
  assert.match(s.host.innerHTML, /Locate core/)
  assert.doesNotMatch(s.host.innerHTML, /Use bundled/)
  s.choice = 'F:/manual/vodka.exe'
  s.failSave = true
  await s.resolveCoreMismatch('pick')
  assert.ok(s.calls.includes('picker'))
  assert.equal(s.config.paths.larpExe, old)
  assert.equal(s.host.hidden, false)
  assert.match(String(s.error), /write refused/)
})

test('all launcher catalogs cover the native navigation and pairing messages', async () => {
  const dir = new URL('../src/locales/', import.meta.url)
  const files = readdirSync(dir).filter(f => f.endsWith('.ts'))
  assert.equal(files.length, 13)
  const native = readFileSync(new URL('../src-tauri/src/process/runner.rs', import.meta.url), 'utf8')
  const hint = native.match(/"(The selected vodka\.exe is from an older release[^"]+)"/)[1]
  for (const file of files) {
    const { default: catalog } = await import(new URL(file, dir))
    assert.ok(catalog[hint]?.includes('--console'), file)
    for (const message of [
      'Check the VODKA core in Settings → Launcher → Folders.',
      'That is the launcher itself. Check the VODKA core in Settings → Launcher → Folders.',
      'Choose the VODKA core in Settings → Launcher → Folders first.',
      'Choose the data directory in Settings → Launcher → Folders first.',
      'Choose the game folder in Settings → Launcher → Folders first.',
    ]) assert.ok(catalog[message], file + ' ' + message)
    for (const dest of ['System → Health → Remove foreign shaders', 'System → Runtimes', 'System → Logs → Open Logs Folder',
      'Settings → Graphics → Frame generation → Unlock frame generation', 'Settings → Launcher → Folders → VODKA core']) {
      assert.ok(Object.keys(catalog).some(key => key.includes(dest)), file + ' ' + dest)
    }
  }
})
