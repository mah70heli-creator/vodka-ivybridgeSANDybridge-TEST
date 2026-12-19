import assert from 'node:assert/strict'
import test from 'node:test'
import { runInNewContext } from 'node:vm'
import ts from 'typescript'
import { launcherScript, statements } from './launcher-source.mjs'
import { t } from '../src/i18n.ts'
import { runtimePlan } from '../src/runtimePlan.ts'

const names = [
  'tx', 'esc', 'larpRootDir', 'openRuntimeFolder', 'updateMenu', 'checkForUpdates', 'showPreviousVersions',
  'installUpdate', 'runRunnerAction', 'runnerBlocked', 'editRunner', 'commitRunner', 'restoreRunnerField',
  'requiredSetupFailure', 'syncRunnerControls', 'firstRunReady', 'launchProcess', 'changedSettings', 'resetOverrides',
  'resetSetting', 'resetActiveSettingsTab', 'refreshPcChecks', 'saveConfig', 'settingValue', 'reviewLauncherImport',
  'resolvePendingImport', 'updateActionbar', 'firstRunPlayHint',
]
const functions = statements.filter(n => ts.isFunctionDeclaration(n) && names.includes(n.name.text))
assert.equal(functions.length, names.length)
const script = launcherScript(functions.map(n => n.getText().replace(/^export /, '')).join('\n'))

function fixture() {
  const calls = []
  const config = {
    launch: {}, paths: { larpExe: '/install/vodka.exe', gameDir: '/game' },
    linux: { runner: 'proton', wine: '', pins: { frame_generation: 'off' } },
  }
  const platform = {
    updateMode: 'manual', archive: 'vodka-linux-x86_64.tar.gz', profile: false, agility: false,
    defaultPins: { frame_generation: 'off' }, requiredChecks: ['setup'], runnerChoices: ['proton', 'wine'], actions: ['checkSetup', 'installCompiler'],
    pickers: [['gameDir', 'fileOrDirectory'], ['wine', 'file'], ['proton', 'directory']],
    runtimeDir: '/install', core: config.paths.larpExe, messages: [],
  }
  const s = {
    calls, config, boot: { config, platform, appVersion: '1' }, t, structuredClone, icons: {},
    values: { frame_generation: '2x' }, pendingSettingWrites: {}, savingCount: 0, configQueue: Promise.resolve(),
    updateSyncPill() {}, flashSaved() {}, updateChrome() {}, redraw() {}, flushPendingWrites() {},
    reportSaveFailure(error) { calls.push(['failure', error]) },
    bindingDefaults: {}, definitions: new Map(), search: '', settingsTab: 'launcher', launchAfter: false, focusAfterStart: false,
    playWhenDone: () => false, updateTopbarLiveChip() {}, updateShaderDrawer() {}, renderPane() {},
    setupChecks: [], setupRevision: 0, setupReport: {}, ready: true, tab: 'Settings',
    document: { getElementById() {}, querySelectorAll() { return [] }, querySelector() {}, body: {}, activeElement: null },
    drawSettingsTabContent() {}, syncSettingsCounts() {}, updateSetupBadge() {}, settingValue: () => '', setNotice() {},
    pathsReady: () => true, pinKeys: ['frame_rate', 'display_mode', 'upscaler', 'upscaler_mode', 'frame_generation'],
    pendingEdit: undefined, invalidPath: undefined, backendText: String, isBusyProcess: () => false,
    runnerLabels: { wine: 'Wine executable', proton: 'Proton folder' },
    invoke: async (key, args) => { calls.push([key, args]) },
  }
  runInNewContext(script, s)
  return s
}

test('System opens the selected component or root by ID and never asks for a directory', async () => {
  const s = fixture()
  await s.openRuntimeFolder('dlss')
  await s.openRuntimeFolder('')
  assert.deepEqual(structuredClone(s.calls), [
    ['open_runtime_folder', { larpExe: '/install/vodka.exe', id: 'dlss' }],
    ['open_runtime_folder', { larpExe: '/install/vodka.exe', id: null }],
  ])
})

test('manual releases exclude updater calls and Agility even with a stale catalog', async () => {
  const s = fixture()
  assert.match(s.updateMenu(), /vodka-linux-x86_64\.tar\.gz[^]*data-link="releases"/)
  assert.doesNotMatch(s.updateMenu(), /check-update|previous-versions/)
  await s.checkForUpdates(false)
  await s.checkForUpdates(true)
  await s.showPreviousVersions()
  await s.installUpdate('0.7.0')
  assert.deepEqual(s.calls, [])
  const catalog = [{ id: 'agility' }, { id: 'sdl' }]
  const plan = runtimePlan(catalog, undefined, {}, false)
  assert.deepEqual([...plan.recommended, ...plan.optional].map(pkg => pkg.id), ['sdl'])
  s.boot.platform.updateMode = 'automatic'
  assert.match(s.updateMenu(), /check-update[^]*previous-versions/)
  assert.deepEqual(runtimePlan(catalog, undefined, {}).recommended, catalog)
})

test('dry check, denied consent, confirmed install and failed recheck stay distinct', async () => {
  const s = fixture()
  s.checkSetup = async c => s.calls.push(['dry', c])
  s.installCompiler = async (consent, c) => {
    s.calls.push(['installer', consent, c])
    return { installed: 'ok', recheck: { Err: 'Select the Wine executable' } }
  }
  s.backendText = String
  s.confirmAction = async () => false
  await s.runRunnerAction('check')
  assert.equal(s.setupReport.current.error, false)
  await s.runRunnerAction('compiler')
  assert.deepEqual(s.calls, [['dry', s.config]])
  s.confirmAction = async () => true
  s.checkSetup = async config => { s.calls.push(['recheck', config]); throw 'Select the Wine executable' }
  await s.runRunnerAction('compiler')
  assert.deepEqual(s.calls[1], ['installer', true, undefined])
  assert.deepEqual(s.calls[2], ['recheck', s.config])
  assert.equal(s.setupReport.current.error, true)
  assert.match(s.setupReport.current.details, /installed.*Wine/)
  s.runtimeBusy = true
  await s.runRunnerAction('compiler')
  assert.equal(s.calls.length, 3)
})

test('Wine uses an unfiltered file picker, with validation before a durable runner edit', async () => {
  const s = fixture()
  s.open = async options => {
    assert.equal(options.directory, false)
    assert.equal(options.filters, undefined)
    return '/usr/bin/wine'
  }
  await s.runRunnerAction('wine')
  assert.deepEqual(s.calls.map(([key]) => key), ['check_path', 'save_config'])
  assert.equal(s.config.linux.wine, '/usr/bin/wine')
  await s.editRunner('runner', 'wine')
  assert.equal(s.config.linux.runner, 'wine')
  s.invoke = async () => { throw new Error('read-only') }
  await assert.rejects(s.editRunner('runner', 'proton'), /read-only/)
  assert.equal(s.config.linux.runner, 'wine')
  assert.equal(s.setupBusy, null)
})

test('releasing a pin restores the previous value without a title settings write', async () => {
  const s = fixture()
  assert.equal(s.settingValue('frame_generation'), 'off')
  await s.editRunner('frame_generation', '')
  assert.equal(s.settingValue('frame_generation'), '2x')
  assert.deepEqual(s.calls.map(([key]) => key), ['save_config'])
})

test('cancelling both import choices leaves the prior settings pending', async () => {
  const s = fixture()
  s.boot.platform.importPath = '/config/vodka/launcher.json'
  s.confirmAction = async () => false
  await s.reviewLauncherImport()
  assert.equal(s.calls.length, 0)
  assert.match(s.boot.notice, /Review/)
  assert.equal(s.firstRunReady(), false)
  await s.launchProcess('play')
  await assert.rejects(s.saveConfig(), /Review/)
  assert.equal(s.calls.length, 0)
  s.importLauncherSettings = async accept => s.calls.push(['import', accept])
  s.invoke = async () => { const boot = structuredClone(s.boot); boot.platform.importPath = null; return boot }
  s.setLanguage = async () => {}
  s.confirmAction = async () => true
  await s.reviewLauncherImport()
  assert.deepEqual(s.calls, [['import', true]])
  assert.equal(s.firstRunReady(), true)
})

function actionbar(s) {
  const elements = {}
  for (const key of ['topbar-launch', 'launch-more', 'prepare-play', 'shader-progress', 'play-after-label', 'play-after']) {
    elements[key] = { classList: { toggle() {} } }
  }
  s.el = key => elements[key]
  s.updateChrome = () => { s.syncRunnerControls(); s.updateActionbar() }
  return elements['topbar-launch']
}

function control(s, dataset = {}) {
  return {
    dataset, focus() { s.document.activeElement = this },
    removeAttribute(key) { delete this[key] },
    setAttribute(key, value) { this[key] = value },
    getAttribute(key) { return this[key] },
  }
}

async function launched(s) {
  await s.launchProcess('play')
  const [command, args] = s.calls.at(-1)
  assert.equal(command, 'start_process')
  return structuredClone(args.config.linux)
}

test('N01/N04 keyboard saves keep the selector mounted and unlock Play on success and rejection', async () => {
  const s = fixture()
  const play = actionbar(s)
  const field = control(s, { runnerField: 'frame_rate' })
  s.document.getElementById = id => id === 'runner-frame_rate' ? field : undefined
  s.document.querySelectorAll = selector => selector === '[data-runner-field]' ? [field] : []
  field.focus()
  for (const value of ['20', '30']) {
    field.value = value
    const edit = s.editRunner('frame_rate', value)
    assert.equal(play.disabled, true)
    assert.equal(field.disabled, false)
    await edit
    assert.equal(play.disabled, false)
    assert.equal(s.document.activeElement, field)
  }
  // Key repeat must not silently discard the last choice during a slow save.
  await Promise.all([s.editRunner('frame_rate', '40'), s.editRunner('frame_rate', '50')])
  assert.equal(field.value, '50')
  const invoke = s.invoke
  s.invoke = async () => { throw Error('read-only') }
  field.value = '60'
  await assert.rejects(s.editRunner('frame_rate', '60'), /read-only/)
  assert.equal(field.value, '50')
  assert.equal(play.disabled, false)
  s.invoke = invoke
  assert.equal((await launched(s)).pins.frame_rate, '50')
})

test('N02 Changed counts and row/section resets use the shipped pins without changing title settings', async () => {
  const s = fixture()
  s.settingsSections = (_, pins) => [{ id: 'launcher', label: 'Launcher', keys: pins.map(key => 'runner-' + key) }]
  const changed = () => [...s.changedSettings(s.settingsSections(null, s.pinKeys))]
  assert.deepEqual(changed(), [])
  await s.editRunner('frame_rate', '30')
  await s.editRunner('frame_generation', '')
  assert.deepEqual(changed(), ['runner-frame_rate', 'runner-frame_generation'])
  await s.resetSetting('runner-frame_rate', {})
  assert.deepEqual(changed(), ['runner-frame_generation'])
  assert.equal(s.settingValue('frame_generation'), '2x')
  await s.editRunner('display_mode', 'windowed')
  s.confirmSection = async () => false
  await s.resetActiveSettingsTab({})
  assert.equal(changed().length, 2)
  s.confirmSection = async () => true
  s.flushSettingWrites = () => assert.deepEqual(s.pendingSettingWrites, {})
  await s.resetActiveSettingsTab({})
  assert.deepEqual(changed(), [])
  assert.deepEqual((await launched(s)).pins, s.boot.platform.defaultPins)
  assert.equal(s.values.frame_generation, '2x')
  assert.equal(s.settingValue('frame_generation'), 'off')
})

test('N06 busy transitions and failed saves keep the visible, checked and launched runner identical', async () => {
  const s = fixture()
  const field = control(s, { runnerField: 'runner' })
  const button = control(s, { runnerAction: 'check' })
  s.document.getElementById = id => id === 'runner-runner' ? field : undefined
  s.document.querySelectorAll = selector => selector === '[data-runner-field]' ? [field] : [button]
  s.updateChrome = s.syncRunnerControls
  for (const key of ['runtimeBusy', 'updateInstalling', 'stopping']) {
    s[key] = true
    s.updateChrome()
    assert.ok(field.disabled && button.disabled)
    field.value = 'wine'
    await s.editRunner('runner', field.value)
    assert.equal(field.value, 'proton')
    s[key] = false
    s.updateChrome()
    assert.ok(!field.disabled && !button.disabled)
  }
  const invoke = s.invoke
  field.value = 'wine'
  s.invoke = async () => { throw Error('read-only') }
  await assert.rejects(s.editRunner('runner', field.value), /read-only/)
  assert.equal(field.value, 'proton')
  s.invoke = invoke
  field.value = 'wine'
  await s.editRunner('runner', field.value)
  let checked
  s.checkSetup = async config => { checked = config.linux.runner }
  await s.runRunnerAction('check')
  assert.equal(checked, 'wine')
  assert.equal((await launched(s)).runner, field.value)
})

test('N07/N08 Check waits for blur validation, restores keyboard position and focuses invalid input', async () => {
  const s = fixture()
  const field = control(s)
  const button = control(s)
  s.document.getElementById = id => ({ 'runner-check': button, 'runner-wine': field })[id]
  s.updateChrome = () => { if (s.setupBusy === 'runner-check') s.document.activeElement = s.document.body }
  const validation = Promise.withResolvers()
  const invoke = s.invoke
  s.invoke = (cmd, args) => cmd === 'check_path' ? validation.promise : invoke(cmd, args)
  let checked
  s.checkSetup = async config => { checked = config.linux.wine }
  const edit = s.editRunner('wine', '/opt/wine')
  button.focus()
  const check = s.runRunnerAction('check')
  assert.equal(checked, undefined)
  validation.resolve()
  await Promise.all([edit, check])
  assert.equal(checked, '/opt/wine')
  assert.equal(s.document.activeElement, button)
  checked = undefined
  s.invoke = async () => { throw Error('missing path') }
  const invalid = s.editRunner('wine', '/bad')
  await Promise.all([assert.rejects(invalid, /missing path/), s.runRunnerAction('check')])
  await s.runRunnerAction('check')
  assert.equal(checked, undefined)
  assert.equal(s.document.activeElement, field)
  s.invoke = invoke
  assert.equal(s.setupReport.current, undefined)
  s.notice = { error: true, text: 'Error: missing path' }
  s.setNotice = () => { s.notice = undefined }
  await s.editRunner('wine', '/fixed/wine')
  assert.equal(s.notice, undefined)
  assert.equal(field['aria-invalid'], undefined)
  await s.runRunnerAction('check')
  assert.equal(checked, '/fixed/wine')
  assert.equal((await launched(s)).wine, checked)
})

test('N12 deferred import has a focused review action and can resume without relaunching', async () => {
  const s = fixture()
  s.boot.platform.importPath = '/config/launcher.json'
  const review = control(s)
  const prompt = Promise.withResolvers()
  review.focus = () => prompt.resolve()
  s.document.getElementById = id => id === 'review-import' ? review : {}
  const app = {}
  const choices = [false, false, false, true]
  s.confirmAction = async () => choices.shift()
  s.importLauncherSettings = async accept => { assert.equal(accept, false) }
  const invoke = s.invoke
  s.invoke = async cmd => {
    assert.equal(cmd, 'bootstrap')
    const boot = structuredClone(s.boot)
    boot.platform.importPath = null
    boot.config.linux.runner = 'wine'
    return boot
  }
  s.setLanguage = async () => {}
  const startup = s.resolvePendingImport(app)
  await prompt.promise
  assert.match(app.innerHTML, /Review previous settings/)
  assert.doesNotMatch(app.innerHTML, /data-process/)
  assert.equal(s.firstRunReady(), false)
  review.onclick()
  await startup
  s.invoke = invoke
  assert.equal((await launched(s)).runner, 'wine')
})

test('N13/N14 only a current successful retry clears the required failure and permits launch', async () => {
  const s = fixture()
  const play = actionbar(s)
  s.setupChecks = [{ id: 'optional', status: 'warn' }]
  assert.equal(s.firstRunReady(), true)
  s.checkSetup = async () => { throw Error('Missing runner') }
  await s.runRunnerAction('check')
  assert.equal(s.firstRunReady(), false)
  assert.equal(play.disabled, true)
  await s.launchProcess('play')
  await s.launchProcess('shaders')
  assert.equal(s.calls.length, 0)
  s.checkSetup = async () => { s.config.linux.runner = 'wine' }
  await s.runRunnerAction('check')
  assert.equal(s.firstRunReady(), false)
  s.checkSetup = async config => assert.equal(config.linux.runner, 'wine')
  await s.runRunnerAction('check')
  assert.equal(play.disabled, false)
  assert.deepEqual(Array.from(s.setupChecks, row => row.status), ['warn', 'ok'])
  assert.equal((await launched(s)).runner, 'wine')
})

test('N14 a delayed background scan cannot reinstate an obsolete setup failure', async () => {
  const s = fixture()
  const scan = Promise.withResolvers()
  s.invoke = async cmd => {
    assert.equal(cmd, 'pc_checks')
    return scan.promise
  }
  s.checkSetup = async () => {}
  const old = s.refreshPcChecks()
  await s.runRunnerAction('check')
  scan.resolve([{ id: 'setup', status: 'bad', detail: 'Missing runner' }])
  await old
  assert.equal(s.firstRunReady(), true)
  assert.deepEqual(Array.from(s.setupChecks, row => row.status), ['ok'])
  assert.equal(s.setupReport.current.error, false)
})
