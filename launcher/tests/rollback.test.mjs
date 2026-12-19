import assert from 'node:assert/strict'
import { setImmediate as tick } from 'node:timers/promises'
import { Script } from 'node:vm'
import test from 'node:test'
import ts from 'typescript'
import { launcherScript, statements } from './launcher-source.mjs'

// Run the actual event handlers without booting Tauri, making network calls,
// opening native dialogs, or starting a process. Replace only their host APIs.
const names = ['drawUpdateUi', 'showCheckResult', 'releaseSummary', 'showUpdate', 'dismissUpdate', 'guardRepeat', 'updateBusy', 'showPreviousVersions', 'installUpdate', 'isBusyProcess', 'checkForUpdates', 'updateLocksClose',
  'setUpdateEditingLocked', 'pickPath', 'changePath', 'savePath', 'flushPendingWrites', 'saveConfig', 'reportSaveFailure']
const handlers = statements.filter(node => ts.isFunctionDeclaration(node) && names.includes(node.name?.text))
assert.equal(handlers.length, names.length)
const script = new Script(launcherScript("const laterKey = 'vodka.updateLater'\n" + handlers.map(node => node.getText()).join('\n')), { filename: 'launcher:updater' })
const releases = [{ latestVersion: '0.6.2', assetSize: 123 }, { latestVersion: '0.5.5' }]
const core = 'F:\\fixture\\vodka.exe'

function fixture(renderMenu = false) {
  const requests = [], notices = []
  const regions = Array.from({ length: 5 }, () => ({ inert: false }))
  const state = {
    modsBusy: false, setupBusy: null, updateRevision: 0, capturingBind: null, regions,
    pathFields: [], cacheEdit: undefined, el: () => null, esc: String, backendText: String,
    starting: false, process: undefined, runtimeBusy: false, updateInstalling: false, updateChecking: false,
    config: { paths: { larpExe: core } }, notices, requests, icons: { chevron: '' },
    t: (text, arg) => text.replace('{0}', arg), tx: text => text, formatBytes: String,
    setNotice: error => notices.push(String(error)),
    updateChrome() {}, boot: {}, updateInfo: null, colorSaveTimer: undefined, bindingsSaveTimer: undefined,
    settingFlushTimer: undefined, configQueue: Promise.resolve(), settingsQueue: Promise.resolve(),
    bindingsQueue: Promise.resolve(), lastSaveFailure: null, flushSettingWrites() {},
    structuredClone, savingCount: 0, updateSyncPill() {},
    invoke(command, args) {
      const request = Promise.withResolvers()
      requests.push({ command, args, ...request })
      return request.promise
    },
    app: { append(dialog) { state.dialog = dialog } },
    Option: class { constructor(text, value) { this.text = text; this.value = value } },
    document: {
      querySelector: key => key === '#app' ? state.app : state.dialog,
      querySelectorAll: () => regions,
      createElement(tag) {
        assert.equal(tag, 'dialog')
        const button = () => ({
          click(detail = 1) { if (!this.disabled && !this.hidden) this.onclick({ detail }) },
          focus() { state.focus = this },
        })
        const fields = {
          h2: {}, p: {},
          select: {
            parentElement: { hidden: true }, options: [], value: '',
            add(option) { this.options.push(option) },
            choose(value) { this.value = value; this.onchange() },
            focus() { state.focus = this },
          },
        }
        const cancel = button(), next = { ...button(), hidden: true, disabled: true }
        return {
          cancel, next, picker: fields.select, title: fields.h2, status: fields.p,
          setAttribute() {}, querySelector: key => fields[key], querySelectorAll: () => [cancel, next],
          showModal() { this.open = true }, close() { this.open = false; this.onclose() },
          remove() { state.dialog = null },
        }
      },
    },
  }
  script.runInNewContext(state)
  if (!renderMenu) state.drawUpdateUi = () => {}
  return state
}

async function open(state, list = releases) {
  const ready = state.showPreviousVersions()
  const request = state.requests.at(-1)
  assert.equal(request.command, 'previous_releases')
  request.resolve(list)
  await ready
  return state.dialog
}

test('closing before a deferred reply leaves a fresh picker untouched', async () => {
  const s = fixture()
  const late = s.showPreviousVersions()
  const old = s.dialog
  await s.showPreviousVersions()
  assert.equal(s.requests.length, 1)
  old.cancel.click()
  const fresh = await open(s)
  s.requests[0].resolve([{ latestVersion: '0.4.15' }])
  await late
  assert.equal(old.picker.options.length, 0)
  assert.equal(s.dialog, fresh)
  assert.deepEqual(fresh.picker.options.map(o => o.value), ['', '0.6.2', '0.5.5'])
  assert.equal(fresh.next.disabled, true)
  fresh.picker.choose('0.5.5')
  fresh.next.click()
  fresh.cancel.click()
  fresh.next.click()
  await tick()
  assert.equal(s.requests.length, 2)
  const again = await open(s)
  assert.equal(again.picker.value, '')
  assert.equal(again.next.disabled, true)
})

test('approval pins the selected tag across a concurrent latest check and waits for save completion', async () => {
  const s = fixture(), save = Promise.withResolvers()
  s.flushPendingWrites = () => save.promise
  const latest = s.checkForUpdates(false)
  const dialog = await open(s)
  dialog.picker.choose('0.4.0')
  dialog.next.click()
  assert.equal(dialog.picker.parentElement.hidden, false)
  dialog.picker.choose('0.5.5')
  dialog.next.click()
  assert.match(dialog.title.textContent, /v0\.5\.5/)
  assert.equal(s.focus, dialog.cancel)
  dialog.next.click(2) // second half of double click is not confirmation
  assert.equal(dialog.open, true)
  s.requests[0].resolve({ updateAvailable: true, latestVersion: '0.7.0' })
  await latest
  dialog.picker.value = '0.6.2'
  for (const [key, repeat, suppressed] of [['Enter', true, true], [' ', true, true], ['Enter', false, false], ['Escape', true, false]]) {
    let prevented = false
    dialog.onkeydown({ key, repeat, preventDefault() { prevented = true } })
    assert.equal(prevented, suppressed)
  }
  dialog.next.click(0) // keyboard approval
  assert.equal(s.updateInstalling, true)
  await s.installUpdate()
  await s.showPreviousVersions()
  assert.equal(s.requests.length, 2)
  save.resolve()
  await tick()
  assert.equal(s.requests.length, 3)
  const request = s.requests[2]
  assert.equal(request.command, 'install_update')
  assert.equal(request.args.version, 'v0.5.5')
  assert.equal(request.args.larpExe, core)
  assert.equal(s.updateInfo.latestVersion, '0.7.0')
  request.reject('fixture install failed')
  await tick()
  assert.equal(s.updateInstalling, false)
  assert.equal(s.updateProgress, undefined)
  assert.deepEqual(s.notices, ['fixture install failed'])
  const forward = s.installUpdate()
  await tick()
  assert.equal(s.requests[3].args.version, null)
  s.requests[3].resolve({})
  await forward
})

test('busy or unsaved state stops a previously opened rollback', async () => {
  for (const block of [{ starting: true }, { process: { active: true } }, { runtimeBusy: true },
    { async flushPendingWrites() { throw new Error('fixture save failure') } }]) {
    const s = fixture(), dialog = await open(s)
    dialog.picker.choose('0.6.2')
    dialog.next.click()
    Object.assign(s, block)
    dialog.next.click()
    await tick()
    assert.equal(s.requests.length, 1)
    assert.equal(s.notices.length, 1)
    assert.equal(s.updateInstalling, false)
  }
})

test('failed and empty histories never expose an install action and can be retried', async () => {
  const s = fixture()
  const failed = s.showPreviousVersions()
  s.requests[0].reject('offline')
  await failed
  assert.match(s.dialog.status.textContent, /Could not load/)
  assert.equal(s.dialog.next.hidden, true)
  s.dialog.cancel.click()
  const empty = await open(s, [])
  assert.match(empty.status.textContent, /No older versions/)
  assert.equal(empty.next.hidden, true)
  empty.cancel.click()
  assert.equal((await open(s)).next.hidden, false)
})

test('user close stays available until files are being installed and returns on failure', () => {
  const s = fixture()
  s.updateInstalling = true
  for (const stage of ['checking', 'downloading', 'verifying', 'installing', 'restarting']) {
    s.updateProgress = { stage }
    assert.equal(s.updateLocksClose(), stage === 'installing' || stage === 'restarting')
  }
  s.updateInstalling = false
  assert.equal(s.updateLocksClose(), false)
})

test('a failed runner save cannot redirect a later update or unrelated write', async () => {
  const s = fixture()
  const other = 'F:/other/vodka.exe'
  const editing = s.changePath('larpExe', other)
  s.requests[0].resolve()
  await tick()
  assert.equal(s.requests[1].command, 'save_config')
  assert.equal(s.requests[1].args.config.paths.larpExe, other)
  assert.equal(s.config.paths.larpExe, core)
  const unrelated = s.saveConfig()
  s.requests[1].reject('fixture write failure')
  assert.equal(await editing, false)
  await tick()
  assert.equal(s.requests[2].args.config.paths.larpExe, core)
  s.requests[2].resolve()
  await unrelated
  const update = s.installUpdate()
  await tick()
  assert.equal(s.requests[3].command, 'install_update')
  assert.equal(s.requests[3].args.larpExe, core)
  s.requests[3].resolve({})
  await update
})

test('rollback drains nested writes and ignores late path validation and stale picker replies', async () => {
  const s = fixture(), picker = Promise.withResolvers(), pendingConfig = Promise.withResolvers()
  s.open = () => picker.promise
  const choosing = s.pickPath('larpExe')
  const validating = s.changePath('larpExe', 'F:/other/vodka.exe')
  assert.equal(s.requests[0].command, 'check_path')
  const bindings = Promise.withResolvers()
  s.bindingsQueue = bindings.promise.then(() => { s.configQueue = pendingConfig.promise })
  const install = s.installUpdate('v0.5.5')
  assert.ok(s.regions.every(region => region.inert))
  bindings.resolve()
  await tick()
  assert.equal(s.requests.length, 1)
  pendingConfig.resolve()
  await tick()
  assert.equal(s.requests[1].command, 'install_update')
  assert.equal(s.requests[1].args.larpExe, core)
  await s.changePath('larpExe', 'F:/changed/vodka.exe')
  s.requests[0].resolve()
  await validating
  assert.equal(s.config.paths.larpExe, core)
  s.requests[1].reject('download failed')
  await install
  assert.ok(s.regions.every(region => !region.inert))
  picker.resolve('F:/stale/vodka.exe')
  await choosing
  assert.equal(s.requests.length, 2)
  assert.equal(s.config.paths.larpExe, core)
})

test('forward review guards double clicks, held keys, concurrent work and repeated approval', async () => {
  const s = fixture()
  s.updateInfo = { latestVersion: '0.7.2', updateAvailable: true, notes: '## Changes\n- Fix a display issue' }
  assert.equal(s.releaseSummary(s.updateInfo), 'Fix a display issue')
  for (const lock of ['starting', 'runtimeBusy', 'modsBusy', 'setupBusy', 'updateInstalling', 'updateChecking']) {
    s[lock] = true
    s.showUpdate()
    assert.equal(s.dialog, undefined, lock)
    s[lock] = false
  }
  s.showUpdate()
  const dialog = s.dialog
  assert.match(dialog.innerHTML, /Fix a display issue/)
  assert.match(dialog.innerHTML, /settings, saves and shader cache are kept/)
  assert.match(dialog.innerHTML, /will verify the download against the SHA-256 checksum/)
  assert.doesNotMatch(dialog.innerHTML, /Verified with SHA-256/)
  let repeats = 0
  for (const key of ['Enter', ' ', 'Escape']) dialog.onkeydown({ key, repeat: true, preventDefault() { repeats++ } })
  assert.equal(repeats, 2)
  dialog.next.onclick({ detail: 2 })
  assert.equal(dialog.open, true)
  s.runtimeBusy = true
  dialog.next.onclick({ detail: 1 })
  assert.equal(s.requests.length, 0)
  s.runtimeBusy = false
  s.showUpdate()
  const next = s.dialog.next
  next.onclick({ detail: 0 })
  next.onclick({ detail: 0 })
  await tick()
  assert.equal(s.requests.length, 1)
  assert.equal(s.requests[0].command, 'install_update')
  assert.equal(s.requests[0].args.version, null)
  s.requests[0].resolve({})
})

test('manual checking keeps the trigger focusable, ignores duplicates and shows both versions', async () => {
  const s = fixture(true)
  const button = () => ({ classList: { toggle() {} }, setAttribute(key, value) { this[key] = value } })
  const rail = button(), check = button()
  const elements = { 'menu-check': check, 'rail-update-btn': rail, 'update-result': button(), 'update-menu': { matches: () => true } }
  s.boot = { appVersion: '0.7.1' }
  s.icons.download = '<svg/>'
  s.el = id => elements[id]
  for (const error of [false, true]) {
    const before = s.requests.length
    const pending = s.checkForUpdates(true)
    assert.equal(check['aria-disabled'], 'true')
    assert.ok(!check.disabled)
    await s.checkForUpdates(true)
    assert.equal(s.requests.length, before + 1)
    if (error) s.requests.at(-1).reject('offline')
    else s.requests.at(-1).resolve({ updateAvailable: true, latestVersion: '0.7.2' })
    await pending
    assert.equal(check['aria-disabled'], 'false')
    assert.ok(!check.disabled)
    assert.match(rail['aria-label'], /0\.7\.1.*0\.7\.2/)
    assert.match(rail.innerHTML, /rail-update-ver.*0\.7\.1.*rail-update-label.*0\.7\.2/)
  }
})

test('Later survives reload only for that release and manual checks always give feedback', async () => {
  const saved = new Map()
  const storage = { getItem: key => saved.get(key), setItem: (key, value) => saved.set(key, value) }
  const first = fixture()
  first.localStorage = storage
  first.updateInfo = { latestVersion: '0.7.2' }
  first.dismissUpdate()
  const s = fixture()
  s.localStorage = storage
  const result = { classList: { toggle() {} } }
  s.el = id => id === 'update-result' ? result : { matches: () => true }
  const automatic = s.checkForUpdates(false)
  s.requests.at(-1).resolve({ updateAvailable: true, latestVersion: '0.7.2' })
  await automatic
  assert.equal(s.dismissedVersion, '0.7.2')
  const retry = s.checkForUpdates(true)
  s.requests.at(-1).resolve({ updateAvailable: true, latestVersion: '0.7.3' })
  await retry
  assert.notEqual(s.dismissedVersion, s.updateInfo.latestVersion)
  assert.match(result.textContent, /0\.7\.3/)
  const latest = s.checkForUpdates(true)
  s.requests.at(-1).resolve({ updateAvailable: false })
  await latest
  assert.equal(result.textContent, "You're up to date")
  const offline = s.checkForUpdates(true)
  s.requests.at(-1).reject('offline')
  await offline
  assert.equal(result.textContent, 'offline')
})
