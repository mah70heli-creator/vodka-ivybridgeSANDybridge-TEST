import assert from 'node:assert/strict'
import test from 'node:test'
import { setImmediate as tick } from 'node:timers/promises'
import { Script } from 'node:vm'
import ts from 'typescript'
import { launcherScript, statements } from './launcher-source.mjs'

// Run the actual bindings handlers against a simulated read-only game folder.
const names = ['bindingPaths', 'applyBindings', 'refreshBindings', 'persistBindings', 'showProcessResult', 'handleProcessStatus']
const handlers = statements.filter(node => ts.isFunctionDeclaration(node) && names.includes(node.name?.text))
assert.equal(handlers.length, names.length)
const script = new Script(launcherScript(handlers.map(node => node.getText()).join('\n')), { filename: 'launcher:bindings' })

function fixture() {
  const paths = { gameDir: 'game', dataDir: 'data', bindings: '' }
  const toolbar = { title: 'game/bindings.ini', textContent: 'game/bindings.ini (will be created on edit)' }
  const calls = [], saved = []
  const state = {
    config: { paths }, bindingsRevision: 0, bindingsQueue: Promise.resolve(), bindingsSaveTimer: undefined,
    bindingsState: undefined, bindingsSource: undefined, bindingsLoading: false, bindingsError: undefined, capturingBind: null,
    tab: 'Settings', settingsTab: 'keybinds', savingCount: 0, structuredClone, t: String,
    process: { active: true }, stopping: false, telemetry: {}, setNotice() {}, updateChrome() {}, refreshSettings() {},
    el: id => id === 'kb-toolbar-path' ? toolbar : null,
    window: { clearTimeout() {} }, updateSyncPill() {}, flashSaved() {}, drawSettingsTabContent() {}, syncSettingsCounts() {},
    saveConfig() { saved.push(paths.bindings) }, reportSaveFailure(error) { state.failure = error },
    invoke(command, { bindingsPath, gameDir, dataDir, expected }) {
      calls.push([command, bindingsPath, gameDir, dataDir, structuredClone(expected)])
      const source = command === 'load_bindings'
        ? { path: 'game/bindings.ini', digest: null }
        : { path: 'data/bindings.ini', digest: 'saved' }
      return { source, bindings: { keys: {} }, error: null }
    },
  }
  script.runInNewContext(state)
  return { state, toolbar, calls, saved }
}

test('first edit shows and pins the fallback file, and reset reuses it', async () => {
  const { state, toolbar, calls, saved } = fixture()
  await state.refreshBindings()
  await state.persistBindings()
  assert.equal(toolbar.title, 'data/bindings.ini')
  assert.equal(toolbar.textContent, toolbar.title)
  await state.persistBindings('Reset', true)
  assert.deepEqual(saved, ['data/bindings.ini'])
  assert.deepEqual(calls, [
    ['load_bindings', '', 'game', 'data', undefined],
    ['save_bindings', '', 'game', 'data', { path: 'game/bindings.ini', digest: null }],
    ['reset_bindings', 'data/bindings.ini', 'game', 'data', { path: 'data/bindings.ini', digest: 'saved' }],
  ])
})

test('queued edits follow the revision written by the previous save, including a first fallback', async () => {
  const { state, calls, saved } = fixture()
  await state.refreshBindings()
  const first = state.persistBindings()
  state.bindingsState.keys.A = ['K']
  const second = state.persistBindings()
  await Promise.all([first, second])
  assert.deepEqual(calls[2][4], { path: 'data/bindings.ini', digest: 'saved' })
  assert.deepEqual(saved, ['data/bindings.ini'])
})

test('a changed target blocks save and reset until a fresh load, without pinning the stale draft', async () => {
  for (const reset of [false, true]) {
    const { state, saved } = fixture()
    await state.refreshBindings()
    const invoke = state.invoke
    state.invoke = () => Promise.reject('bindings-changed')
    await state.persistBindings('Saving', reset)
    assert.match(state.failure, /Bindings changed on disk/)
    assert.equal(state.bindingsState, undefined)
    assert.equal(state.bindingsSource, undefined)
    assert.deepEqual(saved, [])
    state.invoke = invoke
    await state.refreshBindings()
    await state.persistBindings()
    assert.deepEqual(saved, ['data/bindings.ini'])
  }
})

test('Play ending reloads the F10 mapping before an unrelated edit', async () => {
  const { state } = fixture()
  await state.refreshBindings()
  const calls = []
  state.invoke = (command, args) => {
    calls.push([command, structuredClone(args)])
    return { source: { path: 'data/bindings.ini', digest: 'f10' }, bindings: { keys: { A: ['X'] } }, error: null }
  }
  state.handleProcessStatus({ kind: 'play', active: false })
  await tick()
  state.bindingsState.keys.B = ['C']
  await state.persistBindings()
  assert.deepEqual(calls.map(([op]) => op), ['load_bindings', 'save_bindings'])
  assert.deepEqual(calls[1][1].expected, { path: 'data/bindings.ini', digest: 'f10' })
  assert.deepEqual(calls[1][1].bindings.keys, { A: ['X'], B: ['C'] })
})

test('editing the fallback for a missing configured path pins the file actually written', async () => {
  const { state, calls, saved } = fixture()
  state.config.paths.bindings = 'moved/custom.ini'
  await state.refreshBindings()
  await state.persistBindings()
  assert.deepEqual(calls[1], [
    'save_bindings', 'moved/custom.ini', 'game', 'data', { path: 'game/bindings.ini', digest: null },
  ])
  assert.deepEqual(saved, ['data/bindings.ini'])
})

test('only a loaded revision can be reset, including a file that failed to parse', async () => {
  const { state, calls } = fixture()
  await state.persistBindings('Reset', true)
  assert.deepEqual(calls, [])
  state.applyBindings({ source: { path: 'game/bindings.ini', digest: 'invalid' }, bindings: null, error: 'Invalid key' })
  assert.equal(state.bindingsState, undefined)
  assert.equal(state.bindingsError, 'Invalid key')
  await state.persistBindings('Reset', true)
  assert.deepEqual(calls[0], [
    'reset_bindings', '', 'game', 'data', { path: 'game/bindings.ini', digest: 'invalid' },
  ])
})
