import assert from 'node:assert/strict'
import { posix } from 'node:path'
import test from 'node:test'
import { runInNewContext } from 'node:vm'
import ts from 'typescript'
import { launcherScript, modules, statements } from './launcher-source.mjs'

test('launcher modules have no import cycles and pages never import the shell', () => {
  const graph = new Map()
  for (const file of modules) {
    const imports = file.statements.filter(ts.isImportDeclaration)
      .map(node => node.moduleSpecifier.text)
      .filter(path => path.startsWith('.') && !path.endsWith('.css'))
      .map(path => posix.join(posix.dirname(file.fileName), path.replace(/\.ts$/, '') + '.ts'))
    graph.set(file.fileName, imports)
    if (file.fileName.startsWith('pages/')) {
      assert.ok(!imports.includes('shell.ts') && !imports.includes('main.ts'), file.fileName)
    }
  }
  const visited = new Set()
  function visit(name, stack) {
    if (visited.has(name)) return
    assert.ok(!stack.includes(name), [...stack, name].join(' -> '))
    for (const dependency of graph.get(name) ?? []) visit(dependency, [...stack, name])
    visited.add(name)
  }
  for (const name of graph.keys()) visit(name, [])
})

const names = ['getTopbarSubtitle', 'primaryTab', 'sectionTabs', 'selectSub', 'selectTab', 'normalizeTab', 'runAction', 'renderPane', 'applySetupFix', 'selectSettingsSection', 'resetActiveSettingsTab', 'updateSystemBadge']
const handlers = statements.filter(node => ts.isFunctionDeclaration(node) && names.includes(node.name.text))
assert.equal(handlers.length, names.length)
const registry = statements.find(node => ts.isVariableStatement(node) &&
  node.declarationList.declarations[0].name.getText() === 'pages')
const tabs = statements.filter(node => ts.isVariableStatement(node) &&
  ['primary', 'subTabs'].includes(node.declarationList.declarations[0].name.getText()))
const script = launcherScript([registry, ...tabs, ...handlers].map(node => node.getText().replace(/^export /, '')).join('\n') + '\nObject.keys(pages)')

function fixture() {
  const calls = []
  const canvas = { dataset: {}, scrollTop: 120, classList: { toggle: (_, active) => { canvas.logs = active } } }
  const pane = { setAttribute: (key, value) => { pane[key] = value } }
  const page = label => ({ render: () => label })
  const state = {
    esc: String, tx: String, document: { querySelector: () => ({ focus: () => calls.push('focus row') }) },
    tab: 'Play', icons: {}, canvas, pane, calls,
    playPage: page('play'), settingsPage: page('settings'), savesPage: page('saves'),
    modsPage: page('mods'), systemPage: page('system'), logsPage: page('logs'),
    pathStates: { dataDir: { state: 'ok' } },
    el(id) {
      if (id === 'canvas') return canvas
      if (id === 'pane') return pane
      return { dataset: {}, querySelector() {}, scrollTo() {}, focus: () => calls.push('focus ' + id), scrollIntoView: () => calls.push('scroll ' + id) }
    },
    updateChrome() {},
    renderProfileControls: () => 'PROFILE BAR',
    refreshPcChecks: async () => calls.push('checks'),
    selectedRuntimes: () => ({ pending: [] }), setupChecks: [], t: (text, ...args) => text.replace(/\{(\d+)\}/g, (_, i) => args[i]),
    refreshSettings() {},
    refreshRuntimes: () => calls.push('runtimes'),
    refreshSaveSources: () => calls.push('saves'),
  }
  const ids = runInNewContext(script, state)
  const original = state.el
  state.badge = {}
  state.tabSystem = { ...original('tab-System'), setAttribute(k, v) { this[k] = v }, removeAttribute(k) { delete this[k] } }
  state.el = id => id === 'nav-badge-system' ? state.badge : id === 'tab-System' ? state.tabSystem : original(id)
  assert.deepEqual([...ids], ['Play', 'Settings', 'Saves', 'Mods', 'System', 'Logs'])
  for (const id of ids) assert.equal(state.normalizeTab(id), id)
  return state
}

test('legacy links focus the new tab and reveal the right System section', () => {
  const s = fixture()
  s.selectTab('Runtimes', true)
  assert.equal(s.pane.innerHTML, 'system')
  assert.equal(s.pane['aria-labelledby'], 'tab-System')
  assert.deepEqual(s.calls.splice(0), ['checks', 'runtimes', 'focus tab-System', 'scroll runtime-section'])
  s.canvas.scrollTop = 600
  s.selectTab('Setup', true)
  assert.equal(s.canvas.scrollTop, 0)
  assert.equal(s.canvas.dataset.sub, 'Health')
  assert.deepEqual(s.calls.splice(0), ['checks', 'runtimes', 'focus tab-System'])
  s.selectTab('Console', true)
  assert.equal(s.pane.innerHTML, 'logs')
  assert.equal(s.canvas.logs, true)
  assert.deepEqual(s.calls, ['focus tab-System'])
})

test('same-page and cross-page section selection show the panel named by Reset', async () => {
  for (const tab of ['Play', 'Settings']) {
    const s = fixture()
    s.tab = tab
    s.search = 'resolution'
    s.changedOnly = true
    s.settingsTab = 'graphics'
    s.definitions = new Map()
    s.settingsSections = () => [{ id: 'game', label: 'Game' }, { id: 'graphics', label: 'Display' }]
    s.drawSettingsTabContent = s.settingsPage.mounted = () => { s.panel = s.settingsSections().find(item => item.id === s.settingsTab).label }
    s.confirmSection = label => { s.prompt = label; return false }
    s.selectSettingsSection('game', s.selectTab)
    await s.resetActiveSettingsTab({})
    assert.equal(s.search, '')
    assert.equal(s.changedOnly, false)
    assert.equal(s.canvas.scrollTop, 0)
    assert.equal(s.panel, 'Game')
    assert.equal(s.prompt, s.panel)
    assert.equal(s.calls.at(-1), 'focus row')
  }
})

test('System combines checks and runtime counts, and installation opens its own progress even after failure', async () => {
  const s = fixture()
  s.runtimesChecked = true
  s.selectedRuntimes = () => ({ pending: [{}, {}] })
  s.setupChecks = [{ status: 'bad' }, { status: 'ok' }]
  s.updateSystemBadge()
  assert.equal(s.badge.textContent, '3')
  assert.match(s.tabSystem['aria-description'], /PC checks needing attention · 1 · Runtimes pending · 2/)
  s.runtimeBusy = true
  s.runtimeProgress = { id: 'fsr' }
  s.process = { active: false, failed: true }
  const original = s.el
  s.el = id => id === 'progress-fsr' ? { closest: () => original('row-fsr') } : original(id)
  await s.runAction('rail-status')
  assert.equal(s.tab, 'System')
  assert.ok(s.calls.includes('scroll row-fsr'))
  assert.ok(!s.calls.includes('runtimes'))
})

test('import shortcut opens Saves without running PC or runtime checks', async () => {
  const s = fixture()
  s.tab = 'Settings'
  await s.runAction('show-saves')
  assert.equal(s.pane.innerHTML, 'saves')
  assert.deepEqual(s.calls, ['saves', 'focus saves-heading', 'scroll saves-heading'])
})

test('finishing a PC fix unlocks imports if the player switched to Saves', async () => {
  const s = fixture()
  const fix = Promise.withResolvers()
  s.setupResults = {}
  s.invoke = () => fix.promise
  s.selectTab('System')
  const done = s.applySetupFix('pagefile')
  s.selectTab('Saves')
  assert.equal(s.setupBusy, 'pagefile')
  s.pane.innerHTML = 'locked'
  fix.resolve('done')
  assert.equal(await done, true)
  assert.equal(s.setupBusy, null)
  assert.equal(s.pane.innerHTML, 'saves')
})

test('Manage profiles opens Settings, focuses the selector and removes the bar when leaving', async () => {
  const s = fixture()
  const bar = { showPopover() { this.open = true } }
  const el = s.el
  s.el = id => id === 'settings-profile-bar' ? bar : el(id)
  await s.runAction('manage-profiles')
  assert.equal(s.tab, 'Settings')
  assert.equal(bar.open, true)
  assert.deepEqual(s.calls, ['focus settings-profile'])
  s.selectTab('Saves')
  assert.equal(s.pane.innerHTML, 'saves')
})
