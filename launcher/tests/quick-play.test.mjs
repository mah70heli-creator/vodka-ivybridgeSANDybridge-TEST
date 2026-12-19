import assert from 'node:assert/strict'
import test from 'node:test'
import { Script } from 'node:vm'
import ts from 'typescript'
import { launcherScript, statements } from './launcher-source.mjs'

const names = ['main', 'listenForProcessStatus', 'handleProcessStatus', 'showProcessResult', 'refineFailureNotice']
const handlers = statements.filter(node => ts.isFunctionDeclaration(node) && names.includes(node.name?.text))
assert.equal(handlers.length, names.length)
const script = new Script(launcherScript(handlers.map(node => node.getText().replace(/^export /, '')).join('\n')),
  { filename: 'launcher:quick-play' })

async function open(startupStatus, duringLoad = []) {
  const listeners = new Map(), notices = [], chrome = []
  let mounted = false
  const state = {
    async listen(name, handler) { listeners.set(name, handler) },
    async invoke(name) {
      assert.equal(name, 'bootstrap')
      assert.ok(listeners.has('process-status'))
      return { config: { paths: {} }, definitions: [], configPath: 'private-config-path', startupStatus }
    },
    async setLanguage() {
      for (const payload of duringLoad) listeners.get('process-status')({ payload })
    },
    tab: 'Play', telemetry: {}, window: { addEventListener() {}, setTimeout() {} },
    mountShell() {}, startBootSplash() {}, playBrandIntro() {}, wireEvents() {}, applyThemeToDocument() {}, applyUiScale() {},
    renderPane() { mounted = true }, syncWindowMaxState() {}, drawUpdateUi() {},
    refreshReady() {}, refreshSettings() {}, refreshBindings() {}, refreshSetup() {},
    async detectHardware() {}, resetLiveMetrics() {},
    setNotice(text, error, actions) { notices.push({ text, error, actions }) },
    updateChrome() {
      assert.ok(mounted && listeners.has('update-progress'))
      chrome.push(state.process)
    },
  }
  script.runInNewContext(state)
  await state.main()
  return { chrome, notices, send: payload => listeners.get('process-status')({ payload }) }
}

const running = { kind: 'play', active: true, failed: false, message: 'Game running' }
const failure = { kind: 'play', active: false, failed: true, message: 'original error', startupError: 'agility', crash: null }

test('quick play restores the same recovery actions as a live exit without appending configPath', async () => {
  const { chrome, notices, send } = await open(failure)
  assert.deepEqual(chrome, [failure])
  assert.equal(notices[0].actions[0].action, 'notice-open-runtimes')
  assert.ok(!notices[0].text.includes('private-config-path'))
  send(failure)
  assert.equal(notices.length, 2)
  assert.equal(notices[0].text, notices[1].text)
  const crash = { ...failure, crash: { id: 'crash-1' } }
  const result = await open(crash)
  assert.equal(result.chrome[0].crash, crash.crash)
})

test('an exit during UI startup wins over an active snapshot, with no dropped or duplicate events', async () => {
  const { chrome, notices, send } = await open(running, [running, failure])
  assert.deepEqual(chrome, [running, failure])
  assert.equal(notices.length, 1)
  send(running)
  assert.deepEqual(chrome, [running, failure, running])
  assert.deepEqual((await open(failure, [failure])).chrome, [failure])
  assert.deepEqual((await open(null)).chrome, [])
})

test('Dawn waits for bootstrap even after the animation and a slow startup', () => {
  const functions = ['startBootSplash', 'scheduleSplashDismiss', 'dismissSplashNow', 'playBrandIntro']
  const handlers = statements.filter(node => ts.isFunctionDeclaration(node) && functions.includes(node.name?.text))
  let now = 0
  const timers = []
  const classes = []
  const splash = { classList: { add: name => classes.push(name) }, addEventListener() {}, remove() {} }
  const app = {
    splashDismissRequested: false, splashDismissed: false, splashStartedAt: null,
    el: () => splash, performance: { now: () => now }, requestAnimationFrame: cb => cb(),
    document: { visibilityState: 'visible' }, window: { setTimeout: (cb, delay) => timers.push({ cb, delay }) },
  }
  new Script(launcherScript(handlers.map(node => node.getText()).join('\n'))).runInNewContext(app)
  app.startBootSplash()
  now = 5000
  for (const timer of timers.splice(0)) if (timer.delay <= now) timer.cb()
  assert.deepEqual(classes, ['is-playing'])
  app.playBrandIntro()
  assert.equal(timers[0].delay, 0)
  timers[0].cb()
  assert.deepEqual(classes, ['is-playing', 'is-leaving'])
})
