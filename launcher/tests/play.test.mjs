import assert from 'node:assert/strict'
import test from 'node:test'
import { runInNewContext } from 'node:vm'
import ts from 'typescript'
import { hdrSliderFields } from '../src/controls.ts'
import { ShaderStats } from '../src/shaderStats.ts'
import { launcherScript, statements } from './launcher-source.mjs'

// Exercise the actual page logic, mocking only the host, storage and queues.
const names = ['runtimeInstallStatus', 'runtimePercent', 'selectedFrameGenProvider', 'frameGenProvider', 'launchHook', 'selectedLaunchHook', 'getFieldDimState', 'runAction',
  'showFirstRun', 'requiredSetupFailure', 'firstRunReady', 'firstRunPlayHint', 'firstRunSubtitle',
  'settingValue', 'formatChoiceLabel', 'beginPreparation', 'finishPreparation',
  'setPlayWhenDone', 'playWhenDone', 'preparationInputs', 'preparationPaths', 'shadersReady', 'isPlaying',
  'playHeading', 'statusText', 'activityText', 'updateTopbarLiveChip', 'updateActionbar', 'updateShaderDrawer', 'runtimeNote', 'dlssFgStackState',
  'requestPlayAfterFocus', 'renderFactsBarInner']
const variables = ['TITLE_CASE', 'activeInputs', 'preparedInputs', 'launchAfter', 'focusAfterStart']
const parts = statements.filter(node =>
  (ts.isFunctionDeclaration(node) && names.includes(node.name?.text)) ||
  (ts.isVariableStatement(node) && variables.includes(node.declarationList.declarations[0].name.getText())))
assert.equal(parts.length, names.length + variables.length)
const script = launcherScript(parts.map(node => node.getText().replace(/^export /, '')).join('\n'))

function fixture(nvidia = true) {
  const elements = {}
  const writes = []
  const state = {
    graphicsSummary: () => 'Series S, DLSS Quality, 1920×1080', listSeparator: () => ', ',
    graphicsPresets: () => [{ label: 'Balanced' }], matchesPreset: () => state.preset ?? true,
    hdrSliderFields, elements, writes, hardware: { arch: 'ada' },
    ready: true, hardwarePending: false, values: { frame_rate: '40' }, pendingSettingWrites: {},
    config: { launch: { console: 'series-s', resolution: '1920x1080' }, paths: { cacheDir: 'cache' } },
    shaderStats: new ShaderStats(), telemetry: { startedAt: 1000 }, Date: { now: () => 11000 },
    setupChecks: [], selectedRuntimes: () => ({ pending: [], recommended: [] }),
    isNvidiaGpu: () => nvidia, compactGpuName: () => 'GPU', refreshSettingsViewPreservingFocus() {},
    el: id => elements[id], icons: { play: 'play', stop: 'stop', check: 'check', warn: 'warn', clock: 'clock' }, esc: String, tx: (...args) => state.t(...args),
    t: (key, ...values) => key.replace(/\{(\d+)\}/g, (_, index) => values[index]),
    pathsReady: () => true, getLanguage: () => 'en', formatDuration: ms => String(ms),
    saveConfig: async () => { writes.push('config') },
    flushSettingWrites() { writes.push({ ...state.pendingSettingWrites }); state.pendingSettingWrites = {} },
  }
  runInNewContext(script, state)
  return state
}

test('Play when done is consumed once and only a successful current run establishes readiness', () => {
  const s = fixture()
  assert.equal(s.shadersReady(), false)
  assert.equal(s.playHeading()[0], 'Ready to play')
  assert.match(s.renderFactsBarInner(), /id="fact-shaders"[^]*Not checked[^]*data-process="shaders"[^]*id="fact-game"/)
  s.beginPreparation()
  s.setPlayWhenDone(true)
  s.process = { kind: 'shaders', active: false }
  s.shaderStats.ingest('prepared 5/5 shaders (3 cached, 2 newly translated, 3 pipelines, 0 skipped)')
  assert.equal(s.finishPreparation(), true)
  assert.equal(s.shadersReady(), true)
  assert.equal(s.playHeading()[0], 'Ready to play')
  assert.match(s.renderFactsBarInner(), /Shaders ready/)
  assert.equal(s.playWhenDone(), false)
  assert.equal(s.finishPreparation(), false)
  s.values.depth_of_field = 'off'
  assert.equal(s.shadersReady(), false)
})

test('cancelling, failure, compatibility, incomplete output and changed paths never auto-launch', () => {
  for (const change of [
    s => { s.process.cancelled = true }, s => { s.process.failed = true }, s => { s.stopping = true },
    s => { s.shaderStats.compatibility = true }, s => { s.shaderStats.ingest('PROGRESS 3/10') },
    s => { s.config.paths.cacheDir = 'changed' }, s => { s.config.paths.gameDir = 'changed' },
  ]) {
    const s = fixture()
    s.beginPreparation()
    s.setPlayWhenDone(true)
    s.process = { kind: 'shaders', active: false }
    change(s)
    assert.equal(s.finishPreparation(), false)
    assert.equal(s.playWhenDone(), false)
    assert.equal(s.shadersReady(), false)
  }
})

test('shader drawer distinguishes preparation, compatibility translation and finishing', () => {
  const s = fixture()
  s.firstRunPending = false
  const drawer = {}, message = {}, cached = {}, result = {}, summary = {}
  Object.assign(s.elements, {
    'shader-drawer': drawer, 'shader-msg': message, 'shader-c-cached': cached,
    'shader-result': result, 'shader-result-text': summary,
  })
  s.process = { kind: 'shaders', active: true }
  const log = text => {
    assert.ok(s.shaderStats.ingest(text))
    s.updateShaderDrawer()
  }
  log('PROGRESS 2/5')
  assert.equal(drawer.hidden, false)
  assert.equal(message.textContent, 'Preparing shaders')
  assert.doesNotMatch(cached.textContent, /[0-9%]/)
  log('PROGRESS 5/5')
  assert.equal(message.textContent, 'Finishing…')
  log('prepared 5/5 shaders (3 cached, 2 newly translated, 3 pipelines, 0 skipped)')
  assert.equal(cached.textContent, '3')
  s.process.active = false
  s.shaderResult = { interrupted: false }
  s.updateShaderDrawer()
  assert.equal(drawer.hidden, true)
  assert.equal(result.hidden, false)
  assert.match(summary.textContent, /Cached 3 · Newly translated 2/)

  s.process = { kind: 'shaders', active: true }
  s.shaderResult = undefined
  s.shaderStats = new ShaderStats()
  log('programs 2 translated of 5')
  assert.equal(message.textContent, 'Translating shaders in compatibility mode')
  s.process = { kind: 'play', active: true }
  s.updateShaderDrawer()
  assert.equal(drawer.hidden, true)
})

test('footer shows the current setup, can cancel with missing data, and estimates remaining time off Play', () => {
  const s = fixture()
  const ready = ['Ready to play', 'Balanced, Series S, DLSS Quality, 1920×1080']
  assert.deepEqual([...s.statusText()], ready)
  s.preset = false
  assert.equal(s.statusText()[1], 'Custom, Series S, DLSS Quality, 1920×1080')
  s.preset = true
  assert.equal(s.playHeading()[0], 'Ready to play')
  s.firstRunPending = true
  assert.deepEqual([...s.playHeading()], ['Set up VODKA', 'VODKA finds most things on its own.'])
  assert.deepEqual([...s.statusText()], ready)
  s.firstRunPending = false
  s.ready = false
  assert.deepEqual([...s.statusText()], ['Finish setup to play', ''])
  s.process = { kind: 'shaders', active: true }
  for (const id of ['topbar-launch', 'launch-more', 'prepare-play', 'shader-progress', 'play-after-label', 'play-after', 'shader-pct', 'shader-eta']) {
    s.elements[id] = { classList: { toggle() {} } }
  }
  s.updateActionbar()
  assert.match(s.elements['topbar-launch'].innerHTML, /Cancel/)
  assert.equal(s.elements['topbar-launch'].disabled, false)
  assert.equal(s.elements['play-after'].disabled, true)
  assert.equal(s.elements['shader-eta'].textContent, 'Estimating…')
  s.shaderStats.ingest('PROGRESS 2/5')
  s.updateActionbar()
  assert.equal(s.elements['shader-pct'].textContent, '40%')
  assert.equal(s.elements['shader-eta'].textContent, 'About 15000 left')
  s.ready = true
  s.process = { kind: 'play', active: true }
  assert.equal(s.playHeading()[1], 'Changes here apply the next time you start the game. Press F10 in game to change settings now.')
  assert.deepEqual([...s.statusText()], ['Running · 10000', ''])
  s.process = { kind: 'play', active: false, failed: true, crash: {} }
  assert.deepEqual([...s.playHeading()], ['The game closed unexpectedly', ''])
  s.process.crash = null
  assert.equal(s.playHeading()[0], 'Ready to play')
})

test('first run keeps a secondary menu and keyboard preparation focuses the checkbox only once', () => {
  for (const moved of [false, true]) {
    const s = fixture()
    const doc = s.document = { body: {} }
    for (const id of ['topbar-launch', 'launch-more', 'prepare-play', 'shader-progress', 'play-after-label', 'play-after']) {
      s.elements[id] = { classList: { toggle(key, on) { this[key] = on } }, focus() { doc.activeElement = this } }
    }
    s.ready = false
    s.updateActionbar()
    assert.equal(s.elements['topbar-launch'].disabled, true)
    assert.equal(s.elements['launch-more'].disabled, false)
    assert.equal(s.elements['launch-more'].classList.primary, false)
    s.ready = true
    s.requestPlayAfterFocus()
    s.starting = true
    s.updateActionbar()
    s.setPlayWhenDone(true)
    s.starting = false
    s.updateActionbar()
    const before = doc.activeElement = moved ? {} : doc.body
    s.process = { active: true, kind: 'shaders' }
    s.updateActionbar()
    assert.equal(doc.activeElement, moved ? before : s.elements['play-after'])
    doc.activeElement = doc.body
    s.updateActionbar()
    assert.equal(doc.activeElement, doc.body)
  }
})

test('busy footer identifies the package and percentage regardless of prior failures', () => {
  const s = fixture()
  s.process = { active: false, failed: true }
  s.runtimeBusy = true
  s.starting = true
  s.packages = [{ id: 'fsr', title: 'AMD FidelityFX FSR' }]
  s.runtimeProgress = { id: 'fsr', message: 'Downloading', bytes: 6, total: 10 }
  assert.equal(s.statusText()[0], 'Installing AMD FidelityFX FSR… · 60%')
})

test('inline downloads require a known missing runtime and never offer DLSS on another GPU', () => {
  const s = fixture()
  assert.equal(s.runtimeNote('dlss'), '')
  s.runtimesChecked = true
  s.packages = [{ id: 'xess', status: 'Missing' }]
  s.values.frame_generator = 'dlss'
  assert.equal(s.runtimeNote('dlss'), '')
  s.values.frame_generation = '3x'
  assert.match(s.runtimeNote('dlss'), /data-action="install-dlss-fg"/)
  assert.match(s.runtimeNote('xess'), /data-runtime="xess"/)
  s.packages = ['streamline', 'mfg', 'dlss', 'xess'].map(id => ({ id, status: 'Verified' }))
  assert.equal(s.runtimeNote('dlss'), '')
  assert.equal(s.runtimeNote('xess'), '')
  s.isNvidiaGpu = () => false
  s.packages = [{ id: 'mfg', status: 'Missing' }]
  assert.equal(s.runtimeNote('dlss'), '')
})

test('inline install targets only the active provider, including Auto and a custom unlocker', () => {
  for (const [arch, multiplier, mode, custom, expected] of [
    ['ada', '2x', 'off', '', []], ['blackwell', '4x', 'off', '', []],
    ['ada', '3x', 'off', '', ['mfg']], ['turing', '2x', 'off', 'custom.dll', []],
    ['ampere', '2x', 'm-perf', '', ['dlss-int8']], ['ampere', '2x', 'off', '', ['mfg']],
  ]) {
    const s = fixture()
    s.runtimesChecked = true
    s.hardware.arch = arch
    s.values.frame_generation = multiplier
    Object.assign(s.config.launch, { useMfgUnlocker: true, mfgUnlocker: custom, dlssInt8: mode })
    s.packages = ['streamline', 'dlss', 'mfg', 'dlss-int8'].map(id =>
      ({ id, status: ['dlss', 'streamline'].includes(id) ? 'Verified' : 'Missing' }))
    assert.deepEqual([...s.dlssFgStackState().missingIds], expected)
    assert.equal(s.runtimeNote('dlss').includes('MFG Unlocker'), expected.includes('mfg'))
    assert.equal(s.runtimeNote('dlss').includes('DLSS INT8'), expected.includes('dlss-int8'))
    s.packages[0].status = 'Missing'
    assert.deepEqual([...s.dlssFgStackState().missingIds], ['streamline', ...expected])
    // RTX 20/30 load their hook for a live switch in F10, so it still needs its packages.
    const older = ['turing', 'ampere'].includes(arch)
    for (const values of [{ frame_generator: 'fsr' }, { frame_generator: 'dlss', frame_generation: 'off' }]) {
      Object.assign(s.values, values)
      assert.deepEqual([...s.dlssFgStackState().missingIds], older ? ['streamline', ...expected] : [], arch)
      assert.equal(s.runtimeNote('dlss').includes('data-action="install-dlss-fg"'), older, arch)
    }
    // openNR keeps the unlocker out. INT8 stays.
    s.values.neural_rendering = 'on'
    assert.deepEqual([...s.dlssFgStackState().missingIds], older && mode !== 'off' ? ['streamline', ...expected] : [], arch)
    s.values.neural_rendering = 'off'
    Object.assign(s.values, { frame_generator: 'xess', frame_generation: multiplier })
    assert.deepEqual([...s.dlssFgStackState().missingIds], [], arch)
  }
})

test('Play and Settings install only missing components and preserve a custom graphics mix', async () => {
  for (const tab of ['Play', 'Settings']) {
    const s = fixture()
    s.tab = tab
    s.runtimesChecked = true
    s.packages = [{ id: 'dlss', status: 'Verified' }, { id: 'mfg', status: 'Installed' }, { id: 'streamline', status: 'Missing' }]
    s.config.launch.useMfgUnlocker = true
    Object.assign(s.values, {
      frame_generation: '3x', frame_generator: 'dlss', upscaler: 'fsr', upscaler_mode: 'performance', reflex: 'off',
    })
    const before = structuredClone([s.config, s.values])
    const installs = []
    s.installRuntimeIds = async ids => {
      installs.push(...ids)
      for (const pkg of s.packages) if (ids.includes(pkg.id)) pkg.status = 'Verified'
    }
    const note = s.runtimeNote('dlss')
    assert.match(note, /Install Streamline \+ MFG Unlocker/)
    assert.equal(note.match(/data-action="install-dlss-fg"/g)?.length, 1)
    await s.runAction('install-dlss-fg', { dataset: {} })
    assert.deepEqual(installs, ['streamline', 'mfg'])
    assert.deepEqual([s.config, s.values], before)
    assert.deepEqual(s.writes, [])
    assert.equal(s.runtimeNote('dlss'), '')
  }
})

test('Play can join an automatic runtime download while manual installation and preparation stay exclusive', () => {
  const s = fixture()
  for (const id of ['topbar-launch', 'launch-more', 'prepare-play', 'shader-progress', 'play-after-label', 'play-after']) {
    s.elements[id] = { classList: { toggle() {} } }
  }
  s.runtimeBusy = true
  s.updateActionbar()
  assert.equal(s.elements['topbar-launch'].disabled, true)
  s.runtimeBusy = false
  s.runtimeAuto = { active: Promise.resolve([]) }
  s.packages = [{ id: 'dlss', title: 'DLSS' }]
  s.runtimeProgress = { id: 'dlss', bytes: 44, total: 100 }
  for (s.starting of [false, true]) {
    s.updateActionbar()
    assert.equal(s.elements['topbar-launch'].disabled, false)
    assert.match(s.elements['topbar-launch'].innerHTML, s.starting ? /Play now/ : /Play</)
    assert.equal(s.statusText()[0], s.starting ? 'Installing… then starting · 44%' : 'Installing DLSS… · 44%')
    assert.equal(s.elements['prepare-play'].disabled, true)
  }
  s.runtimeAuto.canceling = true
  s.updateActionbar()
  assert.equal(s.elements['topbar-launch'].disabled, true)
})

test('DLSS frame generation needs Streamline only with FSR or TAAU upscaling on Ada at 2×', () => {
  for (const upscaler of ['fsr', 'off']) {
    const s = fixture()
    s.runtimesChecked = true
    Object.assign(s.values, { upscaler, frame_generation: '2x', frame_generator: 'dlss' })
    s.packages = [{ id: 'dlss', status: 'Missing' }, { id: 'streamline', status: 'Verified' }]
    assert.deepEqual([...s.dlssFgStackState().missingIds], [])
    assert.equal(s.runtimeNote('dlss'), '')
    s.packages[1].status = 'Missing'
    assert.deepEqual([...s.dlssFgStackState().missingIds], ['streamline'])
  }
})
