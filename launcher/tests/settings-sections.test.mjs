import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { registerHooks } from 'node:module'
import test from 'node:test'
import { runInNewContext } from 'node:vm'
import ts from 'typescript'
import { launcherScript, statements } from './launcher-source.mjs'
import {
  autoPadLayoutControl, dualsenseFields, friendlyDescriptions, launchFields, pathFields, percentageKeys, percentageSlider, segmentedTitleControls, sprintModeOptions,
} from '../src/controls.ts'
import { LAUNCHER_LANGUAGES, setLanguage, t } from '../src/i18n.ts'
import {
  actionContexts, bindingChanged, bindingConflicts, bindingDefaults, defaultKeys, resetBinding,
} from '../src/pages/settings/bindings.ts'
registerHooks({
  resolve(specifier, context, next) {
    return next(specifier.startsWith('.') && !specifier.endsWith('.ts') ? specifier + '.ts' : specifier, context)
  },
})
const { settingsSections, startOnly, parents } = await import('../src/pages/settings/sections.ts')
const { renderChoices } = await import('../src/ui.ts')
const { highlighted, matchesTerms, searchAliases, searchTerms } = await import('../src/pages/settings/search.ts')
const rust = path => readFileSync(new URL(path, import.meta.url), 'utf8')
const bindings = rust('../src-tauri/src/bindings.rs')
const title = rust('../../crates/larp-game/src/settings.rs')
const singles = JSON.parse(bindings.match(/const SINGLE_KEY_ACTIONS:[^=]+= &(\[[^;]+\]);/)[1].replace(/,\s*\]/, ']'))
const regular = [...title.matchAll(/key: "([^"]+)"[\s\S]*?target: ([^,\n]+)[\s\S]*?when: When::(\w+)/g)]
const raw = [...title.matchAll(/untested\("([^"]+)".*When::(\w+)/g)]
const definitions = [
  ...regular.map(([, key]) => ({ key, advanced: false })),
  ...raw.map(([, key]) => ({ key, advanced: true })),
]

function runHandlers(context, ...names) {
  const handlers = statements.filter(node => ts.isFunctionDeclaration(node) && names.includes(node.name?.text))
  assert.equal(handlers.length, names.length)
  runInNewContext(launcherScript(handlers.map(node => node.getText().replace(/^export /, '')).join('\n')), context)
}

test('Arabic VRAM ranges isolate both ends together while each value stays isolated', async () => {
  globalThis.document = { documentElement: {} }
  const key = 'About {0}-{1} GB of ~{2} GB'
  try {
    await setLanguage('ar', null)
    const numbers = [9.4, 10, 12].map(n => n.toLocaleString('ar', { minimumFractionDigits: 1 }))
    const range = t(key, ...numbers)
    assert.ok(range.includes(`\u2066\u2068${numbers[0]}\u2069-\u2068${numbers[1]}\u2069\u2069`))
  } finally {
    await setLanguage('en', null)
  }
  assert.equal(t(key, '9.4', '10.0', '12.0'), 'About 9.4-10.0 GB of ~12.0 GB')
})

test('the search box advertises all three shortcuts', () => {
  const s = { search: '', settingsTabs: [], config: {}, icons: {}, tx: String, esc: String,
    profileLabel: String, renderProfileControls: () => '' }
  runHandlers(s, 'renderSettings')
  assert.match(s.renderSettings(), /id="setting-search"[^>]*aria-keyshortcuts="\/ Control\+k Control\+f"/)
})

test('each editable launcher, title, path and binding setting has exactly one section', () => {
  const sections = settingsSections(definitions)
  assert.equal(sections.length, 9)
  assert.equal(raw.length, 81)
  assert.deepEqual(sections.find(s => s.id === 'experimental').keys, raw.map(m => m[1]))
  const actions = [...bindings.match(/const ACTION_KEYS:[^=]+= &(\[[^;]+\]);/)[1].matchAll(/"(\w+)"/g)].map(m => m[1])
  const expected = [
    ...[...launchFields, ...pathFields, ...definitions].map(f => f.key),
    ...actions, ...Object.keys(bindingDefaults),
    'theme', 'palette', 'language', 'uiScale', 'version', 'experimental', 'keybinds', 'preset', 'driverProfile',
    'rememberWindowState', 'desktopShortcut',
  ]
  const keys = sections.flatMap(s => s.keys)
  assert.equal(keys.length, new Set(keys).size)
  assert.deepEqual(keys.sort(), expected.sort())
  assert.deepEqual(Object.keys(actionContexts).sort(), actions.sort())
  assert.deepEqual([...startOnly].sort(), [
    ...regular.filter(m => m[3] === 'Start').map(m => m[1]),
    ...raw.filter(m => m[2] === 'Start').map(m => m[1]), 'prompts',
  ].sort())
})

test('Graphics offers all three console profiles and F10 retains the live rain override', () => {
  const game = settingsSections(definitions).find(s => s.id === 'game')
  const toggle = launchFields.find(f => f.key === 'rainFix')
  assert.equal(toggle.label, 'Rain Fix (Experimental)')
  assert.equal(toggle.control, 'toggle')
  assert.ok(game.keys.includes('rainFix'))
  assert.equal(game.keys[game.keys.indexOf('rainFix') + 1], 'rain_fix')
  const advanced = settingsSections(definitions).find(s => s.id === 'advanced')
  assert.ok(!advanced.keys.includes('rain_fix') && !advanced.keys.includes('console'))
  assert.ok(settingsSections(definitions).find(s => s.id === 'graphics').keys.includes('console'))
  const field = launchFields.find(f => f.key === 'console')
  assert.equal(field.label, 'Console profile')
  assert.deepEqual(field.choices.map(([id]) => id), ['series-s', 'series-x', 'ps5-pro'])
  assert.equal(regular.find(m => m[1] === 'rain_fix')[3], 'Now')
})

const stickKeys = ['left_stick_sensitivity', 'left_stick_curve', 'right_stick_sensitivity', 'right_stick_curve']

test('Controller lists each live stick setting exactly once after DualSense', () => {
  const sections = settingsSections(definitions)
  assert.deepEqual(sections.find(s => s.id === 'controls').keys.slice(-9), [...dualsenseFields.slice(0, 3), 'dsHaptics', 'dsLightbar', ...stickKeys])
  for (const key of stickKeys) {
    assert.equal(sections.flatMap(s => s.keys).filter(k => k === key).length, 1, key)
    assert.equal(regular.find(m => m[1] === key)[3], 'Now', key)
  }
})

test('both curve controls select Linear for missing and explicit linear values', () => {
  for (const key of ['left_stick_curve', 'right_stick_curve']) {
    const options = segmentedTitleControls[key]
    assert.deepEqual(options.map(o => [o.value, o.label]), [['default', 'Linear'], ['quadratic', 'Quadratic']])
    for (const value of ['default', 'linear', 'quadratic']) {
      const html = renderChoices('setting', key, key, value, options)
      const selected = [...html.matchAll(/aria-checked="true"[^>]*>([^<]+)<\/button>/g)]
      assert.deepEqual(selected.map(m => m[1]), [value === 'quadratic' ? 'Quadratic' : 'Linear'], key + ' ' + value)
    }
  }
})

test('percentage sliders round-trip all runtime choices, including irregular steps and 100% defaults', () => {
  assert.deepEqual([...percentageKeys].sort(), [
    'crowd_density', 'draw_scale', 'left_stick_sensitivity', 'panel_scale', 'right_stick_sensitivity', 'traffic_density',
  ])
  for (const key of percentageKeys) {
    const name = title.split('key: "' + key + '"')[1].match(/choices: (\w+)/)[1]
    const choices = [...title.split('const ' + name + ':')[1].split('];')[0].matchAll(/c\("(\d+%)"/g)].map(m => m[1])
    if (key.endsWith('_stick_sensitivity')) {
      assert.deepEqual(choices, [
        '25%', '50%', '60%', '70%', '80%', '90%', '100%', '110%', '120%', '130%', '140%', '150%', '175%', '200%',
      ], key)
    }
    assert.ok(choices.length >= 5)
    for (const [index, value] of choices.entries()) {
      const slider = percentageSlider(choices, value)
      assert.equal(slider.index, index)
      assert.equal(slider.text, value)
      assert.equal(slider.isDefault, false)
      assert.equal(slider.max, choices.length - 1)
    }
    const auto = percentageSlider(choices, 'default')
    assert.equal(auto.text, '100%')
    assert.equal(auto.isDefault, true)
    assert.equal(auto.index, choices.indexOf('100%'))
  }
})

test('search combines translated and source hints, keys, raw settings, and safely highlighted punctuation', async () => {
  globalThis.document = { documentElement: {} }
  await setLanguage('de', null)
  const translated = t('Console profile')
  assert.notEqual(translated, 'Console profile')
  assert.ok(matchesTerms(searchAliases('console'), searchTerms(translated + ' Series S')))
  const rawSetting = { key: 'bvh_quality', label: 'Ray-tracing structure quality', description: 'Ray detail', choices: ['high'] }
  assert.ok(matchesTerms(searchAliases(rawSetting.key, rawSetting), searchTerms('BVH_ detail high')))
  assert.ok(!matchesTerms(searchAliases('Horn'), searchTerms('headlights')))
  assert.equal(highlighted('A+B <b> a+b', searchTerms('a+b')), '<mark>A+B</mark> &lt;b&gt; <mark>a+b</mark>')
  assert.equal(highlighted('<script>', searchTerms('<')), '<mark>&lt;</mark>script&gt;')
  await setLanguage('en', null)
})

test('both DLSS 5 spellings find neural rendering and its resolution in every language', async () => {
  globalThis.document = { documentElement: {} }
  const scale = { label: 'Neural Rendering resolution' }
  try {
    for (const [language] of LAUNCHER_LANGUAGES) {
      if (language === 'auto') continue
      await setLanguage(language, null)
      assert.doesNotMatch(t('Neural Rendering'), /DLSS 5/, language)
      for (const query of ['DLSS5', 'dlss5', 'DLSS 5']) {
        for (const key of ['neural_rendering', 'neural_rendering_scale']) {
          assert.ok(matchesTerms(searchAliases(key), searchTerms(query)), [language, key, query].join(' '))
        }
      }
      const aliases = searchAliases('neural_rendering_scale', scale)
      assert.ok(matchesTerms(aliases, searchTerms('DLSS5 resolution')))
      assert.ok(matchesTerms(aliases, searchTerms('DLSS 5 ' + t(scale.label))))
      assert.ok(!matchesTerms(searchAliases('frame_generation'), searchTerms('DLSS5')))
    }
  } finally {
    await setLanguage('en', null)
  }
})

test('binding row defaults exactly match Rust, with the non-editable enabled flag left untouched', () => {
  const defaults = bindings.split('impl Default for Bindings')[1].split('fn default_path')[0]
  const expected = Object.fromEntries([...defaults.matchAll(/\("(\w+)", &(\[[^\]]*\])\[\.\.\]\)/g)].map(m => [m[1], JSON.parse(m[2])]))
  assert.deepEqual(defaultKeys, expected)
  const props = Object.fromEntries([...defaults.matchAll(/^\s+(\w+): ("[^"]+"|true|false|[\d.]+)(?:\.to_owned\(\))?,/gm)]
    .map(m => [m[1].replace(/_(.)/g, (_, c) => c.toUpperCase()), JSON.parse(m[2])]))
  assert.deepEqual({ enabled: true, ...bindingDefaults }, props)
  const b = { enabled: false, ...bindingDefaults, keys: structuredClone(defaultKeys) }
  b.keys.A.reverse()
  b.invertY = true
  for (const key of ['A', 'invertY']) {
    assert.equal(bindingChanged(b, key), true)
    resetBinding(b, key)
    assert.equal(bindingChanged(b, key), false)
  }
  assert.equal(b.enabled, false)
  assert.notEqual(b.keys.A, defaultKeys.A)
})

test('aim sensitivity accepts its default and Controls and Keybinds both flag disabled native input', () => {
  const s = {
    bindingsState: { ...bindingDefaults, enabled: false, keys: {} },
    boot: { singleKeyActions: [] }, bindingConflicts, keybindGroups: [], autoPadLayoutControl, icons: {},
    t, tx: t, esc: String, renderSubviewLink: () => '', renderBindingSwitch: () => '', renderChoices: () => '',
    autoCenterOptions: [], promptStyleOptions: [], sprintModeOptions,
  }
  runHandlers(s, 'renderKeybindsTab')
  const controls = s.renderKeybindsTab(false)
  const input = controls.match(/<input [^>]*id="kb-num-aimSensitivity"[^>]*>/)[0]
  const { min, max, step, value } = Object.fromEntries([...input.matchAll(/(min|max|step|value)="([\d.]+)"/g)]
    .map(([, key, value]) => [key, Number(value) * 1e6]))
  assert.equal(value, 1500)
  assert.ok(min <= value && value <= max && (value - min) % step === 0)
  for (const html of [controls, s.renderKeybindsTab()]) {
    assert.match(html, /role="note".*Keyboard and mouse.*Native input.*Off.*bindings\.ini.*Enabled = 0/s)
  }
  assert.equal(s.bindingsState.enabled, false)
  s.bindingsState.enabled = true
  assert.doesNotMatch(s.renderKeybindsTab(false) + s.renderKeybindsTab(), /Enabled = 0/)
})

test('#1564 Space and Shift stay available for on-foot prompts, with clashes on the same action context only', () => {
  assert.equal(bindingConflicts(defaultKeys, singles).size, 0)
  const conflicts = bindingConflicts({ ...defaultKeys, B: ['R', '0x20'], Sprint: ['RShift'] }, singles)
  assert.deepEqual(conflicts.get('X'), [{ index: 0, others: ['B'] }])
  // B also cancels in the vehicle context. It collides with both actions,
  // while Jump and Handbrake never collide with each other.
  assert.deepEqual(conflicts.get('B'), [{ index: 1, others: ['X', 'Handbrake'] }])
  assert.deepEqual(conflicts.get('Handbrake'), [{ index: 0, others: ['B'] }])
  assert.deepEqual(conflicts.get('A'), [{ index: 0, others: ['Sprint'] }])
  assert.ok(!conflicts.has('AircraftPitchForward'))
  assert.equal(bindingConflicts({ A: ['LShift'], Sprint: ['0xA1'] }, singles).size, 0)
})

test('#278 Horn, driving, aircraft, crouch and dive respect seat-specific overrides and single-key slots', () => {
  const keys = { Horn: ['LCtrl'], LS: ['Ctrl'], Dive: ['Ctrl'], AircraftPitchBack: ['Ctrl'], Handbrake: ['Space'] }
  assert.equal(bindingConflicts(keys, singles).size, 0)
  const conflicts = bindingConflicts({ ...keys, Horn: ['Space', 'H'], Headlights: ['H'], AircraftGear: ['0xA2'] }, singles)
  assert.deepEqual(conflicts.get('Horn'), [{ index: 0, others: ['Handbrake'] }])
  assert.ok(!conflicts.has('Headlights'))
  assert.deepEqual(conflicts.get('AircraftGear'), [{ index: 0, others: ['AircraftPitchBack'] }])
  assert.deepEqual(bindingConflicts({ Horn: ['0x48'], Headlights: ['H'] }, singles).get('Horn'), [{ index: 0, others: ['Headlights'] }])
})

test('Clear removes one colliding slot and saves once, preserving unrelated keys and actions', () => {
  const handlers = statements.filter(n => ts.isFunctionDeclaration(n) && ['handleBindingClick', 'commitCapturedKey'].includes(n.name?.text))
  const saves = []
  const state = {
    boot: { singleKeyActions: singles }, bindingsState: { keys: { B: ['R', 'Space', 'Backspace'], X: ['Space'], Horn: ['H'] } },
    drawSettingsTabContent() {}, el() {}, t: String, persistBindings(label) { saves.push(label) },
  }
  runInNewContext(launcherScript(handlers.map(h => h.getText()).join('\n')), state)
  assert.equal(state.handleBindingClick({ dataset: { kbRemove: 'B', kbIndex: '1' } }), true)
  assert.deepEqual(structuredClone(state.bindingsState.keys), { B: ['R', 'Backspace'], X: ['Space'], Horn: ['H'] })
  state.capturingBind = { action: 'Horn', index: null }
  state.commitCapturedKey('N')
  assert.deepEqual(state.bindingsState.keys.Horn, ['H'])
  assert.deepEqual(saves, ['Keybind removed'])
})

function resetFixture() {
  const names = ['fields', 'changedSettings', 'resetActiveSettingsTab', 'isFieldModified', 'isTitleModified', 'isLaunchModified', 'settingValue']
  const handlers = statements.filter(node => ts.isFunctionDeclaration(node) && names.includes(node.name?.text))
  const calls = []
  const state = {
    tab: 'Settings', settingsTab: 'graphics', search: '', changedOnly: false, t, settingsSections,
    definitions: new Map(definitions.map(d => [d.key, { ...d, launchOnly: d.key === 'resolution' }])),
    config: { launch: { console: 'series-x', resolution: 'default' }, language: 'auto', paths: { gameDir: 'game', bindings: 'custom.ini' } },
    boot: { defaultLaunch: { console: 'series-s', resolution: 'default' } },
    values: { frame_rate: '30', draw_scale: '85%', bvh_quality: 'high' }, pendingSettingWrites: { frame_rate: '60' },
    bindingDefaults, bindingChanged, bindingsState: { ...bindingDefaults, invertY: true, keys: defaultKeys },
    hasCustomTokenOverrides: () => false, detectActivePreset: () => 'ember', readUiScale: () => 'auto',
    activeConsoleProfile: () => 'series-x', clearTrimUndo(all) { state.cleared = all },
    confirmSection: async () => false, saveConfig: () => calls.push('config'),
    flushSettingWrites: () => calls.push({ ...state.pendingSettingWrites }), drawSettingsTabContent() {},
  }
  runInNewContext(launcherScript(handlers.map(node => node.getText().replace(/^export /, '')).join('\n')), state)
  return { state, calls, changed: () => [...state.changedSettings(settingsSections(definitions))].sort() }
}

test('Changed combines live edits, optional paths, bindings and raw settings without counting install paths', () => {
  const { state, changed } = resetFixture()
  assert.deepEqual(changed(), ['bindings', 'bvh_quality', 'console', 'draw_scale', 'frame_rate', 'invertY'])
  state.pendingSettingWrites.frame_rate = 'default'
  state.config.paths.bindings = ''
  state.bindingsState.invertY = false
  state.config.language = 'de'
  state.readUiScale = () => '1.3'
  state.hasCustomTokenOverrides = () => true
  assert.deepEqual(changed(), ['bvh_quality', 'console', 'draw_scale', 'language', 'theme', 'uiScale'])
  state.config.rememberWindowState = false
  assert.deepEqual(changed(), ['bvh_quality', 'console', 'draw_scale', 'language', 'rememberWindowState', 'theme', 'uiScale'])
})

test('Graphics reset clears Pro detail with the tier and preserves Display edits', async () => {
  const { state, calls } = resetFixture()
  state.confirmSection = async () => true
  state.activeConsoleProfile = () => 'ps5-pro'
  state.consoleProfileEdit = id => {
    assert.equal(id, 'series-s')
    return { settings: { bvh_quality: 'default', ray_reconstruction: 'default', reflex: 'on' } }
  }
  Object.assign(state.values, { bvh_quality: 'ultra', ray_reconstruction: 'on', reflex: 'boost' })
  await state.resetActiveSettingsTab({})
  assert.equal(state.cleared, true)
  assert.deepEqual(calls, [
    { frame_rate: '60', bvh_quality: 'default', ray_reconstruction: 'default', reflex: 'default', draw_scale: 'default' }, 'config',
  ])
  assert.equal(state.config.launch.console, 'series-s')
  assert.deepEqual(state.values, { frame_rate: '30' })
})

test('confirmed Graphics reset invalidates both Undo paths even when console is unchanged', async () => {
  const { state } = resetFixture()
  state.config.launch.console = state.boot.defaultLaunch.console
  await state.resetActiveSettingsTab({})
  assert.equal(state.cleared, undefined)
  state.confirmSection = async () => true
  await state.resetActiveSettingsTab({})
  assert.equal(state.cleared, true)
  assert.equal(state.pendingSettingWrites.draw_scale, 'default')
})

test('section reset requires confirmation, cannot run through filters and only resets that section', async () => {
  const { state, calls, changed } = resetFixture()
  await state.resetActiveSettingsTab({})
  state.confirmSection = async () => true
  state.changedOnly = true
  await state.resetActiveSettingsTab({})
  state.changedOnly = false
  state.search = 'frame'
  await state.resetActiveSettingsTab({})
  assert.deepEqual(calls, [])
  state.search = ''
  await state.resetActiveSettingsTab({})
  assert.deepEqual(calls, [{ frame_rate: '60', draw_scale: 'default' }, 'config'])
  assert.deepEqual(changed(), ['bindings', 'bvh_quality', 'frame_rate', 'invertY'])
  assert.equal(state.config.launch.console, 'series-s')
})

test('the six settings tabs link to distinct subviews and expose automatic runtime installation', () => {
  const sections = settingsSections(definitions)
  assert.deepEqual(sections.filter(s => !parents[s.id]).map(s => s.label),
    ['Graphics', 'Display', 'Controls', 'Game', 'Launcher', 'Advanced'])
  assert.deepEqual(parents, { keybinds: 'controls', experimental: 'advanced', version: 'launcher' })
  for (const [link, parent] of Object.entries(parents)) {
    assert.ok(sections.find(s => s.id === parent).keys.includes(link))
  }
  const launcher = sections.find(s => s.id === 'launcher')
  assert.ok(launcher.keys.includes('autoRuntimes'))
  const field = launchFields.find(field => field.key === 'autoRuntimes')
  assert.equal(field.label, 'Install runtimes automatically')
  assert.match(field.description, /before you play/)
})

test('resetting Controls saves mouse and keyboard preferences together and keeps custom keys', async () => {
  const { state, calls } = resetFixture()
  state.settingsTab = 'controls'
  state.confirmSection = async () => true
  state.bindingsState.nativeAim = !bindingDefaults.nativeAim
  state.bindingsState.keys = { ...defaultKeys, Horn: ['Z'] }
  state.resetBinding = resetBinding
  state.persistBindings = () => calls.push('bindings')
  await state.resetActiveSettingsTab({})
  assert.deepEqual(calls, [{ frame_rate: '60' }, 'bindings'])
  assert.equal(state.bindingsState.nativeAim, bindingDefaults.nativeAim)
  assert.equal(state.bindingsState.invertY, bindingDefaults.invertY)
  assert.deepEqual(state.bindingsState.keys.Horn, ['Z'])
})

test('the F10 rain override is hidden at default, counted when set, and cleared by Game reset', async () => {
  const { state, changed } = resetFixture()
  state.renderFieldByKey = key => key
  state.hdrSliderFields = []
  state.settingsTab = 'game'
  state.confirmSection = async () => true
  assert.doesNotMatch(state.fields(['rain_fix'], true), /rain_fix/)
  state.values.rain_fix = 'off'
  assert.match(state.fields(['rain_fix']), /rain_fix/)
  assert.ok(changed().includes('rain_fix'))
  await state.resetActiveSettingsTab({})
  assert.equal(state.pendingSettingWrites.rain_fix, 'default')
  assert.doesNotMatch(state.fields(['rain_fix']), /rain_fix/)
  assert.ok(!changed().includes('rain_fix'))
})

test('a malformed bindings file can be reset after confirmation, preserving the source revision', async () => {
  const { state, calls } = resetFixture()
  state.settingsTab = 'keybinds'
  state.bindingsError = 'invalid'
  state.bindingsState = undefined
  state.bindingsSource = { digest: 'broken' }
  state.persistBindings = (label, reset) => calls.push([label, reset, state.bindingsSource.digest])
  await state.resetActiveSettingsTab({})
  assert.deepEqual(calls, [])
  state.confirmSection = async () => true
  await state.resetActiveSettingsTab({})
  assert.deepEqual(calls, [['Keybinds reset', true, 'broken']])
})

test('picker labels reflect controller events and TAA flags, and preset help describes its scope', async () => {
  const { settingCopy } = await import('../src/pages/settings/copy.ts')
  assert.deepEqual(sprintModeOptions.map(({ value, label }) => [value, label]),
    [['tap', 'Tap A'], ['holda', 'Hold A'], ['click', 'Click LS'], ['hold', 'Hold LS']])
  assert.deepEqual(segmentedTitleControls.taa.map(({ value, label }) => [value, label]),
    [['default', 'Auto'], ['0', 'Off'], ['1', 'On'], ['2', 'On (alternate)']])
  assert.match(settingCopy.preset.description, /upscaling.*frame generation.*texture quality.*draw distance.*crowd and traffic density.*LOD.*except frame generation shows Custom/i)
  assert.equal(settingCopy.rain_fix.label, 'Rain fix override (F10)')
  assert.match(settingCopy.sync_interval.description, /limit is off/)
  assert.match(settingCopy.sprintMode.description, /controller layout/)
})

test('settings shortcuts follow keyboard focus even after hover and ignore modified keys', () => {
  const handlers = statements.filter(node => ts.isFunctionDeclaration(node) && ['rowShortcut', 'navigate'].includes(node.name?.text))
  const calls = []
  const rows = ['first', 'second', 'hovered'].map(name => ({
    name, classList: { contains: () => name === 'hovered' }, getClientRects: () => [1],
    focus: () => calls.push(name), scrollIntoView() {},
    querySelector: () => ({ click: () => calls.push('reset ' + name) }),
  }))
  const state = {
    document: { documentElement: {}, activeElement: { closest: () => rows[0] }, querySelectorAll: () => rows },
    stepRow: row => calls.push('step ' + row.name), showRow() {},
  }
  runInNewContext(launcherScript(handlers.map(node => node.getText().replace(/^export /, '')).join('\n')), state)
  const event = { target: { closest: () => null }, preventDefault() {} }
  for (const modifier of ['ctrlKey', 'altKey', 'metaKey', 'shiftKey']) {
    for (const key of ['r', 'ArrowRight', 'ArrowDown', 'q', 'e']) {
      const modified = { ...event, key, [modifier]: true }
      assert.equal(state.rowShortcut(modified), false)
      assert.equal(state.navigate(modified), false)
    }
  }
  for (const key of ['r', 'ArrowRight', 'ArrowDown']) assert.ok(state.rowShortcut({ ...event, key }))
  assert.deepEqual(calls, ['reset first', 'step first', 'second'])
})

function enterRow(buttons, list, { querySelector, repeat = false } = {}) {
  const selector = statements.find(node => ts.isFunctionDeclaration(node) && node.name?.text === 'rowShortcut').getSourceFile()
  const source = selector.statements.filter(node => !ts.isImportDeclaration(node))
    .map(node => node.getText().replace(/^export /, '')).join('\n')
  const row = {
    classList: { contains: () => true }, getClientRects: () => [1],
    closest: selector => selector === '#settings-content .setting-row' ? row : null,
    querySelector: querySelector ?? (selector => selector === '.picker select' ? list : selector.includes('button:not') ? buttons[0] : null),
    querySelectorAll: selector => selector === '[role=radio], .theme-chip' ? buttons : [],
  }
  const app = { document: { activeElement: row, querySelectorAll: () => [row] }, HTMLInputElement: class {} }
  runInNewContext(launcherScript(source), app)
  app.rowShortcut({ target: row, key: 'Enter', repeat, preventDefault() {} })
}

test('Enter on a conflicting binding starts capture once and never clicks Remove', () => {
  const clicks = []
  const querySelector = selector => {
    // The conflict warning's Remove button precedes the binding in document order.
    if (selector.includes('button:not') && !selector.includes('[data-kb-remove]'))
      return { click: () => clicks.push('remove') }
    if (selector.includes('[data-kb-capture]')) return { click: () => clicks.push('capture') }
    return null
  }
  enterRow([], null, { querySelector })
  enterRow([], null, { querySelector, repeat: true })
  assert.deepEqual(clicks, ['capture'])
})

test('holding Enter into key capture waits for a fresh key press', () => {
  const events = {}, bound = []
  const app = {
    app: { addEventListener() {} }, document: { addEventListener(key, handler) { events[key] = handler } },
    window: { addEventListener() {}, setInterval() {} }, Element: class {},
    capturingBind: { action: 'Horn', index: 0 }, domKeyToToken: event => event.key,
    commitCapturedKey: key => bound.push(key),
  }
  runHandlers(app, 'wireEvents')
  app.wireEvents()
  const event = { key: 'Enter', preventDefault() {}, stopPropagation() {} }
  events.keydown({ ...event, repeat: true })
  assert.deepEqual(bound, [])
  events.keydown({ ...event, repeat: false })
  assert.deepEqual(bound, ['Enter'])
})

test('Enter on Console focuses Series X without selecting Series S', () => {
  let current = 'series-x', focused
  enterRow(['series-s', 'series-x', 'ps5-pro'].map(id => ({
    matches: selector => selector.includes('[aria-checked=true]') && id === current,
    click() { current = id }, focus() { focused = id },
  })))
  assert.equal(current, 'series-x')
  assert.equal(focused, current)
})

test('Enter on a custom Theme focuses the first available chip without applying its colors', () => {
  let theme = { accent: '#123456' }, focused
  enterRow(['ember', 'ice'].map(id => ({
    matches: () => false, click() { theme = id }, focus() { focused = id },
  })))
  assert.deepEqual(theme, { accent: '#123456' })
  assert.equal(focused, 'ember')
})

test('Enter respects the pressed Theme and skips disabled chips', () => {
  for (const active of ['ice', 'ember']) {
    let focused
    enterRow(['ember', 'sand', 'ice'].map(id => ({
      disabled: id === 'ember', matches: selector => selector.includes('[aria-pressed=true]') && id === active,
      click() { assert.fail('Unexpected selection') }, focus() { focused = id },
    })))
    assert.equal(focused, active === 'ice' ? 'ice' : 'sand')
  }
})

test('Enter opens only enabled native pickers', () => {
  const calls = []
  const list = {
    disabled: true, focus() { calls.push('focus') },
    showPicker() {
      if (this.disabled) throw new DOMException('Disabled', 'InvalidStateError')
      calls.push('show')
    },
  }
  enterRow([], list)
  assert.deepEqual(calls, [])
  list.disabled = false
  enterRow([], list)
  assert.deepEqual(calls, ['focus', 'show'])
})

test('removing a focused F10 override selects Rain fix even after hovering another row', () => {
  const fn = statements.find(node => ts.isFunctionDeclaration(node) && node.name?.text === 'replaceSettingsRows')
  const document = { activeElement: { closest: selector => selector === '#row-rain_fix' }, body: {} }
  const host = { contains: () => true, querySelector: () => ({ dataset: { rowKey: 'gameLanguage' } }) }
  const rain = { focus() { document.activeElement = rain } }
  const s = { document, el: id => id === 'row-rainFix' ? rain : null, replaceContent() { document.activeElement = document.body } }
  runInNewContext(launcherScript(fn.getText()), s)
  assert.equal(s.replaceSettingsRows(host, {}, 'category-game'), rain)
  assert.equal(document.activeElement, rain)
})

test('setting announcements include just the label and value while the visible description stays available', () => {
  const source = rust('../src/pages/settings.ts')
  assert.match(source, /id="row-info"><\/div>/)
  assert.match(source, /id="row-announcement"[^>]*aria-live="polite"/)
  const fn = statements.find(node => ts.isFunctionDeclaration(node) && node.name?.text === 'showRow')
  const inspector = { dataset: {}, scrollTop: 100 }
  const info = { closest: () => inspector, append() {} }, live = {}
  const s = {
    el: id => id === 'row-info' ? info : live, document: { querySelector: () => null },
    settingCopy: { rain_fix: { description: 'Override active.' } }, getFieldDimState: () => ({}),
    t: String, tx: String, esc: String, defaultText: () => '', choices: () => [{ textContent: 'Off' }], checked: () => true,
  }
  runInNewContext(launcherScript(fn.getText().replace(/^export /, '')), s)
  const row = { dataset: { rowKey: 'rain_fix' }, classList: { add() {}, contains: () => false },
    querySelector: selector => selector === '.setting-label' ? { textContent: 'Rain fix override (F10)' } : null,
    querySelectorAll: () => [] }
  s.showRow(row)
  assert.equal(live.textContent, 'Rain fix override (F10) · Off')
  assert.match(info.innerHTML, /Override active/)
  assert.equal(inspector.scrollTop, 0)
  inspector.scrollTop = 50
  s.showRow({ ...row })
  assert.equal(inspector.scrollTop, 50)
  s.settingCopy.rainFix = { description: 'Different row.' }
  s.showRow({ ...row, dataset: { rowKey: 'rainFix' } })
  assert.equal(inspector.scrollTop, 0)
})

test('frame generation disclaimers render in the right inspector instead of inline in the left list', () => {
  const renderSrc = rust('../src/render.ts')
  const rowsSrc = rust('../src/pages/settings/rows.ts')
  const settingsSrc = rust('../src/pages/settings.ts')
  const cssSrc = rust('../src/redesign.css')
  assert.doesNotMatch(renderSrc, /def\.key === 'frame_generator'\s*\?\s*neuralRenderingWarning\(\)/)
  assert.doesNotMatch(rowsSrc, /renderDlssRuntimeCallouts\(\)/)
  assert.match(settingsSrc, /id="inspector-notes"/)
  assert.doesNotMatch(cssSrc, /inset\s+-?3px\s+0\s+var\(--accent\)/)
  assert.doesNotMatch(cssSrc, /border-inline-start:\s*3px\s+solid\s+var\(--accent\)/)

  const fns = statements.filter(node => ts.isFunctionDeclaration(node) && ['frameGeneratorNotes', 'showRow'].includes(node.name?.text))
  const info = { closest: () => null, append() {} }, live = {}
  const values = { frame_generation: '3x', frame_generator: 'fsr', frame_warp: 'on' }
  const s = {
    el: id => id === 'row-info' ? info : live,
    document: { querySelector: () => null },
    settingCopy: {
      frame_generator: { description: 'Which technology generates the frames.' },
      useMfgUnlocker: { description: 'Unlocker note.' },
      dlssInt8: { description: 'INT8 note.' },
    },
    getFieldDimState: () => ({}),
    settingValue: key => values[key] ?? 'default',
    isNvidiaGpu: () => true,
    isIntelGpu: () => false,
    selectedFrameGenProvider: () => 'none',
    t: String, esc: String, tx: String,
    defaultText: () => 'Auto', choices: () => [{ textContent: 'FSR' }], checked: () => true,
  }
  runInNewContext(launcherScript(fns.map(node => node.getText().replace(/^export /, '')).join('\n')), s)
  const makeRow = () => ({
    dataset: { rowKey: 'frame_generator' },
    classList: { add() {}, contains: () => false },
    querySelector: selector => selector === '.setting-label' ? { textContent: 'Frame generation type' } : null,
    querySelectorAll: () => [],
  })
  s.showRow(makeRow())
  assert.match(info.innerHTML, /FSR Frame Generation supports 2× only\./)
  assert.match(info.innerHTML, /Frame Warp with Frame Generation requires DLSS Frame Generation\./)

  values.frame_generator = 'xess'
  s.showRow(makeRow())
  assert.match(info.innerHTML, /Intel XeSS Frame Generation runs at 2× on NVIDIA\/AMD GPUs/)

  values.frame_generator = 'dlss'
  s.selectedFrameGenProvider = () => 'unlocker'
  s.showRow(makeRow())
  assert.match(info.innerHTML, /Unlocker note\./)
  assert.doesNotMatch(info.innerHTML, /FSR Frame Generation supports 2× only\./)

  s.selectedFrameGenProvider = () => 'int8'
  s.showRow(makeRow())
  assert.match(info.innerHTML, /INT8 note\./)
})

test('renderInspectorNotes shows frame generation warnings and runtime callouts on the right panel', () => {
  const fn = statements.find(node => ts.isFunctionDeclaration(node) && node.name?.text === 'renderInspectorNotes')
  const s = {
    settingsTab: 'graphics',
    neuralRenderingWarning: () => '<div class="experimental-warning">openNR paused</div>',
    runtimeNote: () => '<div class="quick-runtime">Installing Streamline</div>',
    renderDlssRuntimeCallouts: () => '<div class="callout">Install XeSS</div>',
  }
  runInNewContext(launcherScript(fn.getText()), s)
  const host = { querySelector: () => null }
  const graphics = s.renderInspectorNotes(false, host)
  assert.match(graphics, /openNR paused/)
  assert.match(graphics, /Installing Streamline/)
  assert.match(graphics, /Install XeSS/)
  s.settingsTab = 'advanced'
  assert.equal(s.renderInspectorNotes(false, host), '<div class="experimental-warning">openNR paused</div>')
  s.settingsTab = 'display'
  assert.equal(s.renderInspectorNotes(false, host), '')
  assert.equal(s.renderInspectorNotes(true, { querySelector: () => ({}) }),
    '<div class="experimental-warning">openNR paused</div><div class="quick-runtime">Installing Streamline</div>')
})

test('settings redraw stays at the top and keeps the selected row in place once scrolled', () => {
  const row = top => ({ dataset: { rowKey: 'ray_reconstruction' }, getBoundingClientRect: () => ({ top, bottom: top + 40 }) })
  let next = row(290)
  const host = {
    dataset: { viewKey: 'graphics|0|' }, scrollTop: 0, setAttribute() {}, addEventListener() {},
    getBoundingClientRect: () => ({ top: 100, bottom: 300, height: 200 }),
    querySelector: selector => selector === '.setting-row.focused' ? row(250) : null,
  }
  const s = {
    settingsTab: 'graphics', changedOnly: false, search: '', definitions: new Map(), parents,
    el: id => id === 'settings-content' ? host : {}, searchTerms: () => [], settingsSections: () => [],
    document: { createDocumentFragment: () => ({ childElementCount: 1 }) },
    currentFit: () => ({}), replaceSettingsRows: () => next, syncSettingsCounts() {}, showRow() {},
    drawGraphicsTop() {}, showPreset() {}, drawVramCard() {},
    renderInspectorNotes: () => '', focusRow() {}, updateSyncPill() {}, updateChrome() {},
  }
  runHandlers(s, 'drawSettingsTabContent')
  s.drawSettingsTabContent()
  assert.equal(host.scrollTop, 0, 'first mount keeps the presets visible')
  s.drawSettingsTabContent()
  assert.equal(host.scrollTop, 0, 'a redraw does not move the page from the top')
  host.scrollTop = 30
  s.drawSettingsTabContent()
  assert.equal(host.scrollTop, 70, 'already scrolled views retain the relative row offset')
})

test('sliders keep pointer capture during input and restore focus when dependent rows refresh on commit', () => {
  for (const key of ['draw_scale', 'traffic_density', 'crowd_density', 'upscaler_sharpening', 'hdr_paper_white']) {
    let renders = 0, counts = 0, focused
    const slider = () => ({
      id: 'setting-' + key, dataset: { slider: key }, setAttribute() {}, style: { setProperty() {} },
      classList: { toggle() {} }, closest: () => null,
      focus(options) { assert.equal(options.preventScroll, true); focused = this },
    })
    const initial = slider()
    let current = initial
    const host = { contains: node => node === current, replaceChildren() { current = slider() } }
    const s = {
      tab: 'Settings', changedOnly: true, CSS: { escape: String }, HTMLElement: Object,
      document: { querySelector: () => current, activeElement: initial },
      el: id => id === current.id ? current : null, settingValue: () => 'default',
      formatSliderReadout: () => ({ index: 3, text: 'Auto', isDefault: true, pct: 30 }),
      syncSettingsCounts() { counts++ },
      drawSettingsTabContent() { renders++; s.replaceContent(host, {}) },
    }
    runHandlers(s, 'syncSliderInPlace', 'refreshSettingsViewPreservingFocus', 'replaceContent')
    s.syncSliderInPlace(key)
    s.syncSliderInPlace(key)
    assert.equal(renders, 0)
    assert.equal(counts, 2)
    assert.equal(current, initial)
    initial.onchange()
    assert.equal(renders, 1)
    assert.notEqual(current, initial)
    assert.equal(focused, current)
  }
})

test('index.html avoids inline <style> tags and Tauri CSP explicitly allows style-src-attr so VRAM bar inline styles always apply', () => {
  const html = rust('../index.html')
  const tauriConf = JSON.parse(rust('../src-tauri/tauri.conf.json'))
  assert.doesNotMatch(html, /<style[\s>]/i)
  assert.match(html, /<link\s+rel="stylesheet"\s+href="\/boot-splash\.css"/)
  assert.match(tauriConf.app.security.csp, /style-src-attr\s+'unsafe-inline'/)
})
