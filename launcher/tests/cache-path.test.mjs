import assert from 'node:assert/strict'
import test from 'node:test'
import { setImmediate as tick } from 'node:timers/promises'
import { Script } from 'node:vm'
import ts from 'typescript'
import { launcherScript, statements } from './launcher-source.mjs'
import { pathFields, gameTabPathKeys } from '../src/controls.ts'

// Run delegated handlers and readiness redraws against deferred IPC, without Tauri.
const names = ['launchProcess', 'saveConfig', 'wireEvents', 'handleBindingClick', 'handleBindingChange', 'handleBindingRange', 'runAction', 'changePath', 'savePath', 'pickPath', 'setUpdateEditingLocked',
  'refreshReady', 'pathIndicator', 'renderPathSettingRow', 'replaceContent']
const handlers = statements.filter(node => ts.isFunctionDeclaration(node) && names.includes(node.name?.text))
assert.equal(handlers.length, names.length)
const script = new Script(launcherScript(handlers.map(node => node.getText()).join('\n')), { filename: 'launcher:cache-path' })

function fixture() {
  const events = {}, capture = {}, checks = [], opened = [], saves = []
  class HTMLElement {
    constructor(dataset) { this.dataset = dataset }
    closest(selector) { return selector === 'button' ? this : null }
    setAttribute(key, value) { this[key] = value }
    focus(options) { assert.equal(options.preventScroll, true); state.document.activeElement = this }
  }
  const input = Object.assign(new HTMLElement({ path: 'cacheDir' }), { value: 'F:/old', id: 'path-cacheDir' })
  const button = Object.assign(new HTMLElement({ action: 'open-cache' }), { id: 'open-cache', isConnected: true })
  const label = {}, dot = {}
  const state = {
    requiredSetupFailure: () => undefined, pathFields, gameTabPathKeys, pathStates: { cacheDir: { state: 'missing', detail: 'Not set' } },
    config: { paths: { cacheDir: input.value } }, ready: false, pathsReady: () => true,
    updateInstalling: false, updateRevision: 0, cacheEdit: undefined, capturingBind: null, capturedButton: null,
    tab: 'Settings', settingsTab: 'launcher', HTMLElement, icons: {}, t: String, tx: String, esc: String, backendText: String,
    el: id => ({ 'path-cacheDir': input, 'open-cache': button, 'path-state-cacheDir': label, 'path-dot-cacheDir': dot })[id],
    app: { addEventListener(type, handler) { events[type] = handler } },
    document: { addEventListener(type, handler) { capture[type] = handler }, querySelectorAll: () => [] },
    window: { addEventListener() {}, setInterval() {} },
    drawSettingsTabContent() { button.isConnected = false },
    updateChrome() {}, setNotice(message) { state.notice = message },
    started: [], starting: false, runtimeBusy: false, modsBusy: false, telemetry: {},
    setPlayWhenDone() {}, resetLiveMetrics() {}, isBusyProcess: () => state.starting, flushPendingWrites: () => state.configQueue,
    cacheWrite: undefined, structuredClone, configQueue: Promise.resolve(), savingCount: 0,
    updateSyncPill() {}, flashSaved() {}, reportSaveFailure(error) { state.notice = error },
    open: () => state.pick,
    invoke(command, { key, path, config }) {
      if (command === 'start_process') { state.started.push(config.paths.cacheDir); return }
      if (command === 'save_config') { saves.push(config.paths.cacheDir); return state.write }
      if (command === 'open_cache') { opened.push(path); return }
      assert.equal(command, 'check_path')
      if (key !== 'cacheDir') return Promise.resolve()
      const check = Promise.withResolvers()
      checks.push({ path, ...check })
      return check.promise
    },
  }
  script.runInNewContext(state)
  state.wireEvents()
  function type(value) {
    input.value = value
    events.input({ target: input })
  }
  function press(value) {
    type(value)
    capture.mousedown({ target: button, button: 0 })
    events.change({ target: input })
    state.document.activeElement = button
  }
  function click() {
    assert.ok(button.isConnected, 'redraw swallowed the click')
    const event = { target: button, button: 0, detail: 1 }
    capture.click(event)
    return events.click(event)
  }
  return Object.assign(state, { type, press, click, input, button, checks, saves, opened, dot, label })
}

test('Open waits for validation, saving and readiness even when blur finishes before click', async () => {
  for (const earlyClick of [true, false]) {
    const s = fixture(), write = Promise.withResolvers()
    s.write = write.promise
    s.press(' F:/new ')
    const opening = earlyClick && s.click()
    assert.deepEqual(s.opened, [])
    assert.equal(s.checks[0].path, 'F:/new')
    s.checks[0].resolve()
    await tick()
    assert.deepEqual(s.saves, ['F:/new'])
    assert.deepEqual(s.opened, [])
    write.resolve()
    await tick()
    assert.equal(s.checks[1].path, 'F:/new')
    s.checks[1].resolve()
    await tick()
    assert.equal(s.button.isConnected, true)
    assert.equal(s.document.activeElement, s.button)
    assert.equal(s.input['aria-invalid'], 'false')
    assert.equal(s.label.textContent, 'Ready')
    assert.equal(s.dot.className, 'dot ok')
    await (opening || s.click())
    assert.deepEqual(s.opened, ['F:/new'])
  }
})

test('a settings redraw restores Open focus and preserves a cache draft', async () => {
  const s = fixture()
  const host = { contains: () => true, set innerHTML(html) { this.html = html; s.document.activeElement = null } }
  s.type('F:/draft')
  s.document.activeElement = s.button
  s.replaceContent(host, s.renderPathSettingRow('cacheDir'))
  assert.match(host.html, /id="open-cache" data-action="open-cache"/)
  assert.match(host.html, /value="F:\/draft"/)
  assert.equal(s.document.activeElement, s.button)
  const opening = s.click()
  assert.equal(s.checks[0].path, 'F:/draft')
  s.checks[0].resolve()
  await tick()
  s.checks[1].resolve()
  await opening
  assert.deepEqual(s.opened, ['F:/draft'])
})

test('invalid typed or picked folders never fall back to opening the old folder', async () => {
  for (const picker of [true, false]) {
    const s = fixture()
    s.pick = 'bad'
    if (picker) void s.pickPath('cacheDir')
    else s.press('bad')
    await tick()
    assert.equal(s.checks[0].path, 'bad')
    const opening = picker && s.click()
    s.checks[0].reject('invalid folder')
    await tick()
    await (opening || s.click())
    assert.equal(s.notice, 'invalid folder')
    assert.equal(s.input.value, 'F:/old')
    assert.deepEqual(s.opened, [])
    assert.deepEqual(s.saves, [])
  }
})

test('new input supersedes old validation and its Open, even before the next blur', async () => {
  for (const lateError of [false, true]) {
    const s = fixture()
    s.press('F:/first')
    const stale = s.click()
    s.type('F:/draft')
    assert.match(s.renderPathSettingRow('cacheDir'), /value="F:\/draft"/)
    if (lateError) {
      s.checks[0].reject('late error')
      await stale
      assert.equal(s.input.value, 'F:/draft')
      assert.equal(s.notice, undefined)
    }
    s.press('F:/last')
    const latest = s.click()
    s.checks[1].resolve()
    await tick()
    s.checks[2].resolve()
    await latest
    s.checks[0].resolve()
    await stale
    assert.equal(s.config.paths.cacheDir, 'F:/last')
    assert.deepEqual(s.saves, ['F:/last'])
    assert.deepEqual(s.opened, ['F:/last'])
  }
})

test('save errors, update locks, stale buttons and failed readiness checks cancel a waiting Open', async () => {
  for (const reason of ['save', 'update', 'detached', 'readiness', 'typing']) {
    const s = fixture(), write = Promise.withResolvers()
    s.write = write.promise
    s.press('F:/pending')
    const opening = s.click()
    s.checks[0].resolve()
    await tick()
    if (reason === 'update') {
      s.setUpdateEditingLocked(true)
      s.setUpdateEditingLocked(false)
    }
    if (reason === 'typing') s.type('F:/draft')
    if (reason === 'detached') s.button.isConnected = false
    if (reason === 'save') write.reject('save failed')
    else write.resolve()
    await tick()
    if (reason === 'readiness') s.checks[1].reject('not writable')
    else s.checks[1]?.resolve()
    await opening
    assert.deepEqual(s.opened, [], reason)
    if (reason === 'typing') assert.equal(s.input.value, 'F:/draft')
    if (reason === 'save') {
      assert.equal(s.notice, 'save failed')
      assert.equal(s.config.paths.cacheDir, 'F:/old')
      assert.equal(s.input.value, 'F:/old')
    }
    if (reason === 'readiness') assert.equal(s.input['aria-invalid'], 'true')
  }
})

test('equivalent edits wait for persistence and a locked update cannot commit a failed path', async () => {
  for (const reason of ['equivalent', 'update']) {
    const s = fixture(), write = Promise.withResolvers()
    s.write = write.promise
    s.press('F:/A')
    const first = s.click()
    s.checks[0].resolve()
    await tick()
    if (reason === 'equivalent') s.press('F:/A ')
    else {
      s.setUpdateEditingLocked(true)
      s.setUpdateEditingLocked(false)
    }
    const next = s.click()
    await tick()
    assert.deepEqual(s.opened, [])
    assert.deepEqual(s.saves, ['F:/A'])
    assert.equal(s.checks.length, 1)
    write.reject('save failed')
    await Promise.all([first, next])
    assert.equal(s.config.paths.cacheDir, 'F:/old')
    assert.equal(s.input.value, 'F:/old')
    assert.deepEqual(s.opened, [])
    await s.click()
    assert.deepEqual(s.opened, ['F:/old'])
  }
})

test('unrelated config writes use the last successfully saved cache path', async () => {
  for (const success of [true, false]) {
    const s = fixture(), write = Promise.withResolvers()
    s.write = write.promise
    s.press('F:/A')
    s.checks[0].resolve()
    await tick()
    const other = s.saveConfig()
    s.write = undefined
    if (success) write.resolve()
    else write.reject('save failed')
    await other
    assert.deepEqual(s.saves, ['F:/A', success ? 'F:/A' : 'F:/old'])
    s.checks[1]?.resolve()
  }
})

test('retyping a pending path opens once after its successful write and readiness check', async () => {
  const s = fixture(), write = Promise.withResolvers()
  s.write = write.promise
  s.press('F:/A')
  const first = s.click()
  s.checks[0].resolve()
  await tick()
  s.press('F:/A ')
  const second = s.click()
  write.resolve()
  await tick()
  assert.deepEqual(s.opened, [])
  assert.deepEqual(s.saves, ['F:/A'])
  assert.equal(s.checks[1].path, 'F:/A')
  s.checks[1].resolve()
  await Promise.all([first, second])
  assert.deepEqual(s.opened, ['F:/A'])
})

test('launch waits for the latest cache folder or cancels if it fails or changes', async () => {
  for (const result of ['success', 'invalid', 'superseded']) {
    const s = fixture(), write = Promise.withResolvers()
    s.write = write.promise
    s.press('F:/first')
    s.checks[0].resolve()
    await tick()
    s.press('F:/second')
    const launch = s.launchProcess('shaders')
    write.resolve()
    await tick()
    assert.deepEqual(s.started, [])
    assert.equal(s.checks[1].path, 'F:/second')
    if (result === 'invalid') s.checks[1].reject('invalid')
    else {
      if (result === 'superseded') s.type('F:/new draft')
      s.checks[1].resolve()
      await tick()
      if (result === 'success') {
        assert.deepEqual(s.started, [])
        s.checks[2].resolve()
      }
    }
    await launch
    assert.deepEqual(s.started, result === 'success' ? ['F:/second'] : [])
    assert.equal(s.starting, false)
  }
})

test('a cache error that arrives before the launch click stays visible and the next launch can retry', async () => {
  for (const kind of ['play', 'shaders']) {
    for (const failure of ['validation', 'save']) {
      const s = fixture()
      let resets = 0
      s.resetLiveMetrics = () => { resets++ }
      s.press('F:/bad')
      if (failure === 'validation') s.checks[0].reject('invalid folder')
      else {
        s.checks[0].resolve()
        s.write = Promise.reject('cannot save')
      }
      await tick()
      const message = failure === 'validation' ? 'invalid folder' : 'cannot save'
      assert.equal(s.notice, message)
      await s.launchProcess(kind)
      assert.deepEqual(s.started, [])
      assert.equal(s.notice, message)
      assert.equal(resets, 0, 'keep the previous result until a process starts')
      await s.launchProcess(kind)
      assert.deepEqual(s.started, ['F:/old'])
      assert.equal(s.notice, undefined)
    }
  }
})

test('Apply NV Profile needs only the executable even after a rejected cache edit', async () => {
  const s = fixture()
  s.press('bad')
  s.checks[0].reject('invalid path')
  await tick()
  await s.launchProcess('profile')
  assert.equal(s.started.length, 1)
})
