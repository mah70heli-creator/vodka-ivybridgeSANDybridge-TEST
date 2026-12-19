import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { registerHooks } from 'node:module'
import test from 'node:test'
import {
  fovSlider, fovSetting, postfxFields, graphicsTabFields, hdrSliderFields, automaticSwitchOptions, isBinarySwitchDef, launchFields, pathsReady,
  segmentedTitleControls, titleSwitchOff,
} from '../src/controls.ts'
import { setLanguage, t } from '../src/i18n.ts'

// Vite resolves extensionless local modules. Keep the tests independent of Tauri.
registerHooks({
  resolve(specifier, context, next) {
    return next(specifier.startsWith('./locales/') || specifier === './i18n' ? specifier + '.ts' : specifier, context)
  },
})
const { navigationIndex, renderChoices, renderSwitch, esc } = await import('../src/ui.ts')

test('Play, shader preparation and driver profile require only their own validated paths', () => {
  const required = {
    play: ['gameDir', 'larpExe', 'dataDir', 'cacheDir'],
    shaders: ['gameDir', 'larpExe', 'cacheDir'],
    profile: ['larpExe'],
  }
  for (let mask = 0; mask < 16; mask++) {
    const states = Object.fromEntries(required.play.map((key, i) =>
      [key, { state: mask & (1 << i) ? 'ok' : i % 2 ? 'missing' : 'error' }]))
    for (const [kind, keys] of Object.entries(required)) {
      assert.equal(pathsReady(kind, states), keys.every(k => states[k].state === 'ok'), kind + ' mask ' + mask)
    }
  }
})

test('binary switches preserve the exact Off writes and never absorb an Auto position', () => {
  assert.equal(titleSwitchOff.hdr, 'default')
  assert.equal(titleSwitchOff.ray_reconstruction, 'off')
  assert.equal(titleSwitchOff.motion_blur, undefined)
  assert.equal(isBinarySwitchDef({ choices: ['off', 'on'] }), true)
  assert.equal(isBinarySwitchDef({ choices: ['off', 'on', 'boost'] }), false)
  assert.deepEqual(automaticSwitchOptions.map(opt => opt.value), ['default', 'off', 'on'])
  assert.deepEqual(segmentedTitleControls.motion_blur, automaticSwitchOptions)
  for (const field of launchFields.filter(f => f.control === 'toggle')) {
    const html = renderSwitch('option', field.key, field.label, true)
    assert.ok(html.includes(`id="option-${field.key}" data-option="${field.key}"`))
    assert.ok(html.includes(`aria-label="${esc(field.label)}" checked`))
    assert.match(html, /type="checkbox" role="switch"/)
  }
  const disabled = renderSwitch('title-switch', 'hdr', 'HDR', false, true)
  assert.match(disabled, /id="setting-hdr" data-title-switch="hdr"/)
  assert.match(disabled, / disabled>/)
  assert.doesNotMatch(disabled, / checked/)
})

test('one enabled radio is tabbable even with an unavailable or unknown selection', () => {
  const options = [
    { value: 'default', matches: ['default', 'off'], label: 'Off' },
    { value: '2x', label: '2×' },
    { value: '3x', label: '3×', disabled: true, title: 'A & B' },
  ]
  for (const [value, selected, entry] of [['off', 0, 0], ['2x', 1, 1], ['3x', 2, 0], ['unknown', -1, 0]]) {
    const html = renderChoices('setting', 'frame_generation', 'Frame generation', value, options)
    const buttons = html.match(/<button[^>]*>/g)
    assert.equal(buttons.length, 3)
    assert.match(html, /role="radiogroup" aria-label="Frame generation"/)
    assert.doesNotMatch(html, /aria-pressed/)
    assert.match(buttons[2], /title="A &amp; B" disabled/)
    for (const [i, button] of buttons.entries()) {
      assert.ok(button.includes('role="radio"'))
      assert.ok(button.includes(`aria-checked="${i === selected}"`))
      assert.ok(button.includes(`tabindex="${i === entry ? 0 : -1}"`))
      assert.ok(button.includes(`data-seg-value="${options[i].value}"`))
    }
  }
  const disabled = renderChoices('setting', 'frame_generator', 'Frame generator', 'default', options, true)
  assert.doesNotMatch(disabled, /tabindex="0"/)
  assert.equal(disabled.match(/ disabled>/g).length, 3)
})

test('arrow navigation wraps and mirrors only horizontal keys in RTL', () => {
  for (const rtl of [false, true]) {
    const move = (key, index) => navigationIndex(key, index, 4, rtl)
    assert.equal(move('ArrowLeft', 0), rtl ? 1 : 3)
    assert.equal(move('ArrowRight', 3), rtl ? 2 : 0)
    assert.equal(move('ArrowUp', 0), 3)
    assert.equal(move('ArrowDown', 3), 0)
    assert.equal(move('Home', 2), 0)
    assert.equal(move('End', 2), 3)
    for (const key of ['Tab', 'Enter', ' ', 'Escape']) assert.equal(move(key, 1), null)
  }
  assert.equal(navigationIndex('Home', -1, 0, false), null)
})

test('Arabic labels, keybind and console data bindings survive shared rendering', async () => {
  globalThis.document = { documentElement: {} }
  await setLanguage('ar', null)
  try {
    const toggle = renderSwitch('kb-bool', 'invertY', 'Invert Y axis', true)
    assert.ok(toggle.includes(`aria-label="${esc(t('Invert Y axis'))}"`))
    assert.match(toggle, /data-kb-bool="invertY"/)
    assert.match(toggle, /\p{Script=Arabic}/u)
    const group = renderChoices('log-filter', 'console', 'Console output filter', 'all', [
      { value: 'all', label: 'All', count: 42 },
    ])
    assert.ok(group.includes(`aria-label="${esc(t('Console output filter'))}"`))
    assert.match(group, /data-log-filter="all"/)
    assert.match(group, /id="log-count-all">42</)
  } finally {
    await setLanguage('en', null)
    delete globalThis.document
  }
})

test('first-person FOV includes default and every angle in both slider directions', () => {
  const choices = Array.from({ length: 51 }, (_, i) => String(i + 70))
  assert.equal(postfxFields[postfxFields.indexOf('first_person') + 1], 'first_person_fov')
  for (const [position, value] of ['default', ...choices].entries()) {
    const slider = fovSlider(choices, value, 'Default')
    assert.equal(slider.index, position)
    assert.equal(slider.text, position ? value + '°' : 'Default')
    assert.equal(fovSetting(choices, slider.index), value)
  }
  assert.equal(fovSlider(choices, '120', 'Default').pct, 100)
  assert.equal(fovSlider(choices, 'invalid', 'Default').index, 0)
  assert.equal(fovSetting(choices, 52), 'default')
})

test('HDR sliders follow HDR10 and step through the runtime choices with their unit', () => {
  const at = graphicsTabFields.indexOf('hdr') + 1
  assert.deepEqual(graphicsTabFields.slice(at, at + hdrSliderFields.length), hdrSliderFields)
  const settings = readFileSync(new URL('../../crates/larp-game/src/settings.rs', import.meta.url), 'utf8')
  for (const key of hdrSliderFields) assert.ok(settings.includes(`key: "${key}",`), key)
  const choices = ['400', '1000', '4000']
  const nits = choice => choice + ' nits'
  assert.equal(fovSlider(choices, 'default', 'Default', nits).text, 'Default')
  assert.equal(fovSlider(choices, '1000', 'Default', nits).text, '1000 nits')
  assert.equal(fovSetting(choices, fovSlider(choices, '4000', 'Default', nits).index), '4000')
})
