import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { registerHooks } from 'node:module'
import test from 'node:test'
import { runInNewContext } from 'node:vm'
import ts from 'typescript'
import { launcherScript, modules, statements } from './launcher-source.mjs'
import {
  upscalingTabFields, titleSwitchOff, decorationResolution,
  launchFields, dualsenseFields, advancedEngineFields, friendlyDescriptions, allowsNative, defaultUpscalerMode, renderDimensions, segmentedTitleControls,
  advancedGroups, runtimeHighlights, keybindGroups, sprintModeOptions, promptStyleOptions, autoCenterOptions, hdrSliderFields, autoPadLayoutControl, pathsReady,
} from '../src/controls.ts'
import { getLanguage, LAUNCHER_LANGUAGES, setLanguage, systemLocale, t } from '../src/i18n.ts'
import { PALETTE_PRESETS } from '../src/palette.ts'
import { bindingConflicts } from '../src/pages/settings/bindings.ts'
import { settingCopy } from '../src/pages/settings/copy.ts'
import { ShaderStats } from '../src/shaderStats.ts'

// Resolve the extensionless imports that Vite normally handles.
registerHooks({
  resolve(specifier, context, next) {
    return next(specifier.startsWith('.') && !specifier.endsWith('.ts') ? specifier + '.ts' : specifier, context)
  },
})
const { groups } = await import('../src/pages/settings/sections.ts')
const { backendText } = await import('../src/backend-text.ts')
const { esc, renderChoices, renderSwitch } = await import('../src/ui.ts')
const read = file => readFileSync(new URL(file, import.meta.url), 'utf8')
const languages = LAUNCHER_LANGUAGES.map(([code]) => code).filter(code => !['en', 'auto'].includes(code))
globalThis.document = { documentElement: {} }

test('native shader warnings keep the affected paths and point to the localized controls', async () => {
  const missing = 'Incomplete bundled shader pack (16 missing) in F:/old (backup)/shader-replace. This is the shader-replace folder next to the selected vodka.exe: restore it from the matching VODKA release, or select the vodka.exe of the new release in Settings → Launcher → Folders → VODKA core. Missing files: test.dxil'
  const foreign = 'Warning: found 2 foreign file(s) in shader-replace. Foreign shader packs can cause missing pipelines or a black 3D world. Open System → Health → Remove foreign shaders to clean it.'
  for (const lang of languages) {
    await setLanguage(lang, null)
    const message = backendText(missing)
    for (const detail of ['16', 'F:/old (backup)/shader-replace', 'test.dxil', t('Folders'), t('VODKA core')]) {
      assert.ok(message.includes(detail), lang + ' ' + detail)
    }
    assert.ok(backendText(foreign).includes(t('Health')), lang)
  }
  await setLanguage('en', null)
})

test('Windows display language, regional aliases and manual overrides', async () => {
  for (const [tag, expected] of [
    ['ar-SA', 'ar'], ['es_MX', 'es'], ['pt-PT', 'pt-BR'], ['zh-SG', 'zh-CN'],
    ['zh-HK', 'zh-TW'], ['zh-Hans-HK', 'zh-CN'], ['zh-Hant', 'zh-TW'], ['xx', 'en'],
  ]) assert.equal(systemLocale([tag]), expected)
  assert.equal(systemLocale(['?', 'ko-KR']), 'ko')
  assert.equal(systemLocale(['ja-JP']), 'ja')
  assert.equal(await setLanguage('auto', 'ar-EG'), 'auto')
  assert.deepEqual(document.documentElement, { lang: 'ar', dir: 'rtl' })
  assert.match(t('Play'), /\p{Script=Arabic}/u)
  assert.match(t('Missing: {0}', 'abc.ini'), /\u2068abc.ini\u2069/)
  assert.ok(t('{0}/{1} Verified', 2, 4).includes('\u2066\u20682\u2069/\u20684\u2069\u2069'))
  assert.equal(t('{0} / {1}', '٢٤٠', '٤٨٠'), '\u2066\u2068٢٤٠\u2069 / \u2068٤٨٠\u2069\u2069')
  assert.match(t('{0} MiB', 5.7) + ' / ' + t('{0} MiB', 9.5), /5\.7.*MiB\u2069\u200e \/ \u200e\u2066.*9\.5.*MiB/)
  await setLanguage('en', 'ar-EG')
  assert.deepEqual(document.documentElement, { lang: 'en', dir: 'ltr' })
  assert.equal(t('Play'), 'Play')
  await Promise.all([setLanguage('fr', null), setLanguage('de', null)])
  assert.equal(getLanguage(), 'de')
  assert.equal(t('toString'), 'toString')
})

test('Game Default labels only the upscaler and preserves the saved off value', () => {
  const button = key => segmentedTitleControls[key].find(option => option.value === 'off')
  assert.equal(button('upscaler').label, 'Game Default (TAAU)')
  assert.equal(button('reflex').label, 'Off')
  assert.equal(renderDimensions('series-s', 'default', 'native', button('upscaler').value, true), '')
})

test('DLSS sharpener keeps RCAS as default and selects NIS in every language', async () => {
  const key = 'upscaler_sharpener'
  const options = segmentedTitleControls[key]
  assert.deepEqual(options.map(o => [o.value, o.label]), [['default', 'RCAS'], ['cas', 'CAS'], ['nis', 'NIS']])
  for (const code of languages) {
    await setLanguage(code, null)
    const hint = t(friendlyDescriptions[key])
    assert.notEqual(hint, friendlyDescriptions[key], code)
    for (const { label } of options) assert.ok(hint.includes(label), code)
    for (const current of ['default', 'rcas', 'cas', 'nis']) {
      const html = renderChoices('setting', key, 'Sharpener', current, options)
      const checked = [...html.matchAll(/data-seg-value="([^"]+)"\s+aria-checked="true"/g)]
      assert.deepEqual(checked.map(m => m[1]), [current === 'rcas' ? 'default' : current], code)
    }
  }
})

test('FSR offers NIS on Radeon and RTX without changing the saved DLSS filter', () => {
  const key = 'upscaler_sharpener'
  const names = ['renderSegmentedHtml', 'getFieldDimState']
  const functions = statements.filter(node => ts.isFunctionDeclaration(node) && names.includes(node.name?.text))
  const values = { upscaler: 'fsr', upscaler_sharpening: '0.5' }
  const context = {
    config: { launch: {} }, definitions: new Map(),
    settingValue: key => values[key], hdrSliderFields, renderChoices, t,
  }
  runInNewContext(launcherScript(functions.map(node => node.getText()).join('\n')), context)
  for (const nvidia of [false, true]) {
    context.isNvidiaGpu = () => nvidia
    for (const up of ['fsr', 'default', 'off', 'xess']) {
      values.upscaler = up
      assert.equal(context.getFieldDimState(key).disabled, ['off', 'xess'].includes(up))
      const render = value => context.renderSegmentedHtml('setting', key, value, segmentedTitleControls[key])
      assert.match(render('nis'), /data-seg-value="nis"\s+aria-checked="true"/)
      if (up === 'fsr' || !nvidia) {
        assert.doesNotMatch(render('cas'), /data-seg-value="cas"/)
        assert.match(render('cas'), /data-seg-value="default"\s+aria-checked="true"/)
      }
    }
  }
  values.upscaler = 'dlss'
  assert.match(context.renderSegmentedHtml('setting', key, 'cas', segmentedTitleControls[key]), /data-seg-value="cas"\s+aria-checked="true"/)
  values.upscaler_sharpening = 'off'
  assert.ok(context.getFieldDimState(key).disabled)
})

test('Series S native mode matches supported DLSS output sizes', () => {
  for (const mode of ['dlss', 'default']) {
    for (const size of ['default', '1280x720', '1280x800', '1664x936', '1680x1050', '1920x1080', '1920x1200', '2560x1440']) assert.ok(allowsNative('series-s', size, mode, true))
    for (const size of ['2560x1600', '3440x1440', '3840x2160', '3840x2400', 'unknown']) assert.ok(!allowsNative('series-s', size, mode, true))
  }
  for (const mode of ['fsr', 'xess', 'off']) assert.ok(!allowsNative('series-s', '1280x720', mode, true))
  assert.ok(!allowsNative('series-s', '1280x720', 'default', false))
  assert.ok(allowsNative('series-x', '3840x2160', 'dlss', true))
})

test('DLSS preview follows the output resolution on both profiles', () => {
  for (const profile of ['series-s', 'series-x']) {
    for (const [mode, size] of Object.entries({
      native: '1920×1080', 'ultra quality': '1472×832', quality: '1280×720',
      balanced: '1120×624', performance: '960×544', 'ultra performance': '640×368',
    })) assert.equal(renderDimensions(profile, '1920x1080', mode, 'dlss', true), size)
  }
  assert.equal(renderDimensions('series-s', '3440x1440', 'balanced', 'dlss', true), '2000×832')
  assert.equal(renderDimensions('series-s', '3440x1440', 'native', 'dlss', true), '2288×960')
  assert.equal(renderDimensions('series-x', '3440x1440', 'native', 'dlss', true), '3440×1440')
  assert.equal(renderDimensions('series-x', '3440x1440', 'performance', 'dlss', true), '1728×720')
  assert.equal(renderDimensions('series-s', '2560x1440', 'balanced', 'dlss', true), '1488×832')
  assert.equal(renderDimensions('series-s', 'default', 'native', 'default', true), '1920×1080')
  assert.equal(renderDimensions('series-s', '2560x1440', 'quality', 'dlss', true), '1712×960')
  assert.equal(renderDimensions('series-s', '3840x2160', 'native', 'dlss', true), '2560×1440')
  assert.equal(renderDimensions('series-x', 'default', 'native', 'dlss', true), '3840×2160')
  assert.equal(renderDimensions('series-s', 'default', 'performance', 'fsr', true), '960×544')
  assert.equal(renderDimensions('series-s', 'default', 'performance', 'off', true), '')
})

test('Auto with Ultrawide previews the native display size and its Series S native limit', () => {
  const wide = { displayWidth: 3840, displayHeight: 1600 }
  const preview = (profile, mode, display, ultrawide) => renderDimensions(profile, 'default', mode, 'dlss', true, display, ultrawide)
  assert.equal(preview('series-x', 'native', wide, true), '3840×1600')
  assert.equal(preview('series-x', 'performance', wide, true), '1920×800')
  assert.equal(preview('series-x', 'native', wide, false), '3440×1440')
  assert.equal(preview('series-x', 'native', { displayWidth: 5120, displayHeight: 2160 }, true), '5120×2160')
  assert.ok(allowsNative('series-s', 'default', 'dlss', true, wide, false))
  assert.ok(!allowsNative('series-s', 'default', 'dlss', true, wide, true))
  assert.ok(allowsNative('series-s', 'default', 'dlss', true, { displayWidth: 1920, displayHeight: 1080 }, true))
  assert.equal(preview('series-s', 'native', wide, true), preview('series-s', 'quality', wide, true))
})

test('Auto follows the console for all host backends while explicit Performance and TAAU stay separate', () => {
  for (const [backend, nvidia] of [['dlss', true], ['fsr', false], ['xess', false], ['default', true], ['default', false]]) {
    for (const profile of ['series-x', 'series-s', 'series-x']) {
      const seriesS = profile === 'series-s'
      const preview = (resolution, mode) => renderDimensions(profile, resolution, mode, backend, nvidia)
      for (const mode of ['default', 'auto']) {
        assert.equal(preview('default', mode), seriesS ? '1280×720' : '1920×1088')
        assert.equal(preview('1920x1080', mode), seriesS ? '1280×720' : '960×544')
        assert.equal(preview('3840x2160', mode), seriesS ? '2560×1440' : '1920×1088')
        assert.equal(renderDimensions(profile, '1920x1080', mode, 'off', nvidia), '')
      }
      assert.equal(preview('1920x1080', 'performance'), '960×544')
      assert.equal(preview('1920x1080', 'quality'), '1280×720')
      assert.equal(preview('3440x1440', 'performance'), '1728×720')
    }
  }
})

test('localized Auto selection follows profile changes without overwriting the saved choice', async () => {
  const names = ['renderUpscalerModeSelectHtml', 'displayChoice', 'choicesFor', 'nativeAvailable',
    'formatChoiceLabel', 'settingValue', 'setLaunchOptionValue', 'launchChoiceLabel']
  const functions = statements.filter(node => ts.isFunctionDeclaration(node) && names.includes(node.name?.text))
  const cases = statements.find(node => ts.isVariableStatement(node) && node.declarationList.declarations[0].name.getText() === 'TITLE_CASE')
  const launch = { console: 'series-x', resolution: '1920x1080' }
  const values = { upscaler: 'dlss' }
  let html
  const state = {
    config: { launch }, values, definitions: new Map(), pendingSettingWrites: {}, launchFields,
    t, esc, tx: (...args) => esc(t(...args)), icons: {}, getLanguage, isNvidiaGpu: () => true,
    allowsNative, defaultUpscalerMode, renderDimensions, saveConfig: async () => {},
    refreshSettingsViewPreservingFocus() { html = state.renderUpscalerModeSelectHtml('quick-upscaler-mode') },
  }
  runInNewContext(launcherScript([cases, ...functions].map(node => node.getText()).join('\n')), state)
  assert.equal(languages.length, 13)
  for (const code of ['en', ...languages]) {
    await setLanguage(code, null)
    const hint = t(friendlyDescriptions.upscaler_mode)
    if (code !== 'en') assert.notEqual(hint, friendlyDescriptions.upscaler_mode, code)
    assert.ok(hint.trim(), code)
    for (const profile of ['series-x', 'series-s', 'series-x']) {
      state.setLaunchOptionValue('console', profile)
      const seriesS = profile === 'series-s'
      const label = t('Auto ({0})', t(seriesS ? 'Quality' : 'Performance'))
      const size = seriesS ? '1280×720' : '960×544'
      assert.ok(html.includes(`value="default" selected>${esc(label)} · \u2066${size}\u2069</option>`), code)
      assert.equal(values.upscaler_mode, undefined)
    }
    values.upscaler_mode = 'performance'
    state.setLaunchOptionValue('console', 'series-s')
    assert.ok(html.includes(`value="performance" selected>${esc(t('Performance'))} · \u2066960×544\u2069`), code)
    assert.equal(values.upscaler_mode, 'performance')
    delete values.upscaler_mode
    values.upscaler = 'off'
    const disabled = state.renderUpscalerModeSelectHtml('setting-upscaler_mode', true)
    assert.ok(disabled.includes('disabled') && !disabled.includes('×'), code)
    values.upscaler = 'dlss'
  }
  await setLanguage('en', null)
})

test('texture controls explain defaults and retain numeric values in every language', async () => {
  const names = ['renderLaunchFieldRow', 'renderTitleSettingRow', 'handleLaunchInput', 'formatChoiceLabel']
  const functions = statements.filter(node => ts.isFunctionDeclaration(node) && names.includes(node.name?.text))
  const launch = { mipBias: null, streamBudget: null }
  const bias = launchFields.find(field => field.key === 'mipBias')
  const stream = launchFields.find(field => field.key === 'streamBudget')
  const def = {
    key: 'decoration_resolution_shift', label: 'Decoration texture shift', advanced: true,
    choices: ['0', '1', '2', '3'],
  }
  const state = {
    config: { launch }, launchFields, HTMLInputElement: class {}, icons: {}, TITLE_CASE: {},
    setLaunchOptionValue(key, value) { launch[key] = value },
    getFieldDimState: () => ({ disabled: false }), isLaunchModified: () => false,
    isTitleModified: () => false, isBinarySwitchDef: () => false, percentageKeys: new Set(),
    titleSwitchOff, segmentedTitleControls, friendlyDescriptions, decorationResolution, hdrSliderFields,
    t, esc, tx: (...args) => esc(t(...args)),
  }
  runInNewContext(launcherScript(functions.map(node => node.getText()).join('\n')), state)
  const enter = (field, value) => state.handleLaunchInput(Object.assign(new state.HTMLInputElement(), {
    type: 'number', value, valueAsNumber: value === '' ? NaN : Number(value), reportValidity: () => true,
  }), field.key)
  assert.equal(bias.placeholder, 'Default (off)')
  assert.match(bias.description, /-0\.5 to -1\.0.*shimmer/)
  assert.match(stream.description, /streaming memory in MB.*Leave blank/)
  assert.deepEqual(Object.values(decorationResolution.choices), [
    '0 (Full resolution)', '1 (Half)', '2 (Quarter)', '3 (One eighth)',
  ])
  assert.match(friendlyDescriptions[def.key], /3 = 1\/8.*Restart/)
  for (const code of ['en', ...languages]) {
    await setLanguage(code, null)
    const keys = [bias.placeholder, bias.description, stream.description, decorationResolution.label,
      friendlyDescriptions[def.key], ...Object.values(decorationResolution.choices)]
    if (code !== 'en') for (const key of keys) assert.notEqual(t(key), key, code + ' ' + key)
    const empty = state.renderLaunchFieldRow(bias)
    assert.ok(empty.includes(`placeholder="${esc(t(bias.placeholder))}"`) && empty.includes(esc(t(bias.description))), code)
    assert.match(empty, /value=""\s+step="any"/)
    assert.ok(state.renderLaunchFieldRow(stream).includes(esc(t(stream.description))), code)
    for (const [field, value] of [[bias, -0.5], [bias, -1], [bias, 0], [stream, 6000]]) {
      enter(field, String(value))
      assert.equal(launch[field.key], value)
      assert.ok(state.renderLaunchFieldRow(field).includes(`value="${value}"`))
      enter(field, '')
      assert.equal(launch[field.key], null)
    }
    for (const choice of ['default', ...def.choices]) {
      state.displayChoice = () => choice
      const row = state.renderTitleSettingRow(def)
      assert.ok(row.includes(esc(t(decorationResolution.label))), code)
      assert.ok(row.includes(esc(t(friendlyDescriptions[def.key]))), code)
      const label = t(decorationResolution.choices[choice] ?? 'Auto')
      assert.ok(row.includes(`<option value="${choice}" selected>${esc(label)}</option>`), code)
    }
  }
  await setLanguage('en', null)
})

test('rendering thread choices save numeric overrides and return to Auto', async () => {
  const key = 'subrenderWorkers'
  const field = launchFields.find(f => f.key === key)
  assert.deepEqual(field.choices.map(([id]) => id), ['0', '5', '6', '7', '8'])
  const names = ['renderLaunchFieldRow', 'getFieldDimState', 'launchChoiceLabel', 'isLaunchModified',
    'handleLaunchInput', 'setLaunchOptionValue']
  const functions = statements.filter(node => ts.isFunctionDeclaration(node) && names.includes(node.name?.text))
  const config = { launch: { [key]: 0 } }
  const state = {
    config, boot: { defaultLaunch: { ...config.launch } }, launchFields, dualsenseFields, hdrSliderFields,
    getLanguage, t, esc, tx: (...args) => esc(t(...args)), icons: {}, HTMLInputElement: class {},
    isNvidiaGpu: () => false, settingValue: () => 'default', refreshSettingsViewPreservingFocus() {},
    saveConfig: async () => {},
  }
  runInNewContext(launcherScript(functions.map(node => node.getText()).join('\n')), state)
  for (const code of ['en', ...languages]) {
    await setLanguage(code, null)
    for (const value of ['5', '6', '7', '8', '0']) {
      state.handleLaunchInput({ value, reportValidity: () => true }, key)
      assert.equal(config.launch[key], Number(value))
      assert.equal(state.isLaunchModified(key), value !== '0')
      const label = t(value === '0' ? 'Auto' : value)
      assert.ok(state.renderLaunchFieldRow(field).includes(`<option value="${value}" selected>${esc(label)}</option>`), code)
    }
  }
})

test('PlayStation input uses one localized select and preserves effects while SDL is selected', async () => {
  const [input, ...effects] = dualsenseFields
  assert.equal(input, 'dsInput')
  assert.deepEqual(effects, ['dsTriggers', 'dsTriggerStrength', 'dsLightbar', 'dsHaptics'])
  const field = key => launchFields.find(f => f.key === key)
  assert.equal(field(input).control, 'select')
  assert.deepEqual(field(input).choices.map(([id]) => id), ['auto', 'native', 'sdl'])
  const names = ['renderLaunchFieldRow', 'getFieldDimState', 'launchChoiceLabel', 'isLaunchModified',
    'handleLaunchInput', 'setLaunchOptionValue']
  const functions = statements.filter(node => ts.isFunctionDeclaration(node) && names.includes(node.name?.text))
  const prefs = { dsTriggers: true, dsTriggerStrength: 'weak', dsLightbar: 'amber', dsHaptics: false }
  const config = { launch: { dsInput: 'auto', ...prefs } }
  const sdl = { id: 'sdl', missing: [], mismatched: [] }
  let notice
  const state = {
    config, boot: { defaultLaunch: { ...config.launch } }, launchFields, dualsenseFields, hdrSliderFields,
    getLanguage, t, esc, tx: (...args) => esc(t(...args)), icons: {}, renderSwitch,
    HTMLInputElement: class {}, isNvidiaGpu: () => false, settingValue: () => 'default',
    packages: [sdl], runtimesChecked: true, refreshSettingsViewPreservingFocus() {},
    saveConfig: async text => { notice = text },
  }
  runInNewContext(launcherScript(functions.map(node => node.getText()).join('\n')), state)
  const render = key => state.renderLaunchFieldRow(field(key))
  for (const code of ['en', ...languages]) {
    await setLanguage(code, null)
    const labels = [t('Auto'), code === 'en' ? 'Native' : t('Native input'), 'SDL']
    assert.equal(new Set(labels).size, 3, code)
    for (const [value, label] of [['sdl', labels[2]], ['native', labels[1]], ['auto', labels[0]]]) {
      state.handleLaunchInput({ value, reportValidity: () => true }, input)
      assert.equal(notice, t('PlayStation input') + ': ' + label, code)
      assert.deepEqual(config.launch, { dsInput: value, ...prefs })
      const html = render(input)
      assert.match(html, /<select [^>]*data-option="dsInput">/)
      assert.ok(html.includes('<option value="' + value + '" selected>' + esc(label) + '</option>'), code)
      for (const key of effects) {
        const row = render(key)
        assert.equal(/<(?:select|input)\b[^>]* disabled>/.test(row), value === 'sdl' && key !== 'dsHaptics', code + ' ' + key)
        assert.equal(/<button\b[^>]* disabled>/.test(row), value === 'sdl' && key !== 'dsHaptics', code + ' ' + key)
      }
      if (value !== 'sdl') continue
      assert.ok(html.includes('SDL') && html.includes('USB'), code)
      for (const checked of [true, false]) {
        const target = Object.assign(new state.HTMLInputElement(), { type: 'checkbox', checked, reportValidity: () => true })
        state.handleLaunchInput(target, 'dsHaptics')
        assert.deepEqual(config.launch, { dsInput: 'sdl', ...prefs, dsHaptics: checked })
      }
      const warning = esc(t('Check SDL3.dll in Runtimes or in your custom SDL folder.'))
      assert.ok(!html.includes(warning))
      sdl.missing = ['sdl3-license.txt']
      assert.ok(!render(input).includes(warning))
      for (const property of ['missing', 'mismatched']) {
        sdl[property] = ['SDL3.dll']
        assert.ok(render(input).includes(warning), code)
        sdl[property] = []
      }
    }
  }
})

test('Display groups the F9 size with its switch and translates both the label and hint', async () => {
  const overlay = groups.display.find(([, keys]) => keys.includes('perfOverlay'))[1]
  assert.deepEqual(overlay.slice(0, 3), ['perfOverlay', 'panel_scale', 'perf_alerts'])
  for (const code of languages) {
    const catalog = (await import('../src/locales/' + code + '.ts')).default
    assert.ok(catalog[settingCopy.panel_scale.label], code)
    assert.ok(catalog[launchFields.find(field => field.key === 'perfOverlay').description]?.includes('F9'), code)
    assert.ok(catalog[friendlyDescriptions.panel_scale]?.includes('F9'), code)
  }
})

test('All three performance alert modes and the F11 hint are localized', async () => {
  const key = 'perf_alerts'
  const about = friendlyDescriptions[key]
  const label = settingCopy[key].label
  const options = segmentedTitleControls[key]
  assert.deepEqual(options.map(o => o.value), ['auto', 'always', 'off'])
  for (const code of languages) {
    await setLanguage(code, null)
    assert.notEqual(t(label), label, code)
    assert.notEqual(t(about), about, code)
    assert.ok(t(about).includes('F11'), code)
    for (const current of ['default', 'auto', 'always', 'off']) {
      const html = renderChoices('setting', key, label, current, options)
      const checked = [...html.matchAll(/data-seg-value="([^"]+)"\s+aria-checked="true"/g)]
      assert.deepEqual(checked.map(m => m[1]), [current === 'default' ? 'auto' : current], code)
    }
  }
})

test('Frame Warp and reach show localized requirements and preserve degree choices', async () => {
  const warp = { key: 'frame_warp', label: 'Reflex 2 Frame Warp' }
  const reach = { key: 'frame_warp_reach', label: 'Frame Warp reach', defaultDetail: '1.9', choices: ['1.0', '1.5', '1.9', '2.5', '3.0', '4.0'] }
  assert.equal(upscalingTabFields[upscalingTabFields.indexOf(warp.key) + 1], reach.key)
  const names = ['renderTitleSettingRow', 'getFieldDimState', 'formatChoiceLabel']
  const functions = statements.filter(node => ts.isFunctionDeclaration(node) && names.includes(node.name?.text))
  const values = { upscaler: 'fsr', frame_generation: '2x' }
  const value = key => values[key] ?? 'default'
  const state = {
    config: { launch: {} }, isNvidiaGpu: () => true, settingValue: value, displayChoice: value,
    isTitleModified: () => false, isBinarySwitchDef: () => false, percentageKeys: new Set(),
    titleSwitchOff, segmentedTitleControls, friendlyDescriptions, hdrSliderFields, TITLE_CASE: {}, icons: {},
    t, esc, tx: (...args) => esc(t(...args)), renderSwitch,
  }
  runInNewContext(launcherScript(functions.map(node => node.getText()).join('\n')), state)
  const hint = 'Frame Warp with Frame Generation requires DLSS Frame Generation.'
  for (const code of languages) {
    await setLanguage(code, null)
    values.frame_generator = 'xess'
    const blocked = state.renderTitleSettingRow(warp)
    assert.match(blocked, /data-title-switch="frame_warp"[^>]* disabled>/, code)
    assert.notEqual(t(hint), hint, code)
    assert.ok(blocked.includes(esc(t(hint))) && t(hint).includes('DLSS'), code)

    values.frame_generator = 'dlss'
    const enabled = state.renderTitleSettingRow(warp)
    assert.doesNotMatch(enabled, /data-title-switch="frame_warp"[^>]* disabled>/, code)
    const description = t(friendlyDescriptions.frame_warp)
    assert.notEqual(description, friendlyDescriptions.frame_warp, code)
    assert.ok(enabled.includes(esc(description)), code)
    assert.ok(description.includes('RTX') && !description.includes('.dll'), code)

    values.frame_warp = 'on'
    const row = state.renderTitleSettingRow(reach)
    assert.ok(row.includes(esc(t(reach.label))), code)
    const help = t(friendlyDescriptions.frame_warp_reach)
    assert.notEqual(help, friendlyDescriptions.frame_warp_reach, code)
    assert.ok(row.includes(esc(help)) && /1[.,]9/.test(help), code)
    assert.ok(row.includes(esc(t('Auto ({0})', '1.9'))), code)
    for (const choice of reach.choices) assert.ok(row.includes('<option value="' + choice + '">'), code)
    delete values.frame_warp
  }
})

test('the shared shell keeps preparation results and cancellation available during setup', () => {
  const render = statements.find(node => ts.isFunctionDeclaration(node) && node.name?.text === 'launchNotices')
  const state = { tx: esc, icons: {}, updateMenu: () => '' }
  const bar = statements.find(node => ts.isFunctionDeclaration(node) && node.name?.text === 'actionbar')
  runInNewContext(launcherScript(render.getText().replace(/^export /, '') + '\n' + bar.getText()), state)
  const ok = { state: 'ok' }
  for (const dataDir of [{ state: 'missing' }, ok]) {
    const paths = { gameDir: ok, larpExe: ok, cacheDir: ok, dataDir }
    assert.equal(pathsReady('shaders', paths), true)
    state.ready = pathsReady('play', paths)
    const html = state.launchNotices()
    assert.match(html, /id="crash-card"/)
    assert.doesNotMatch(html, /quick-graphics|play-profile/)
    const footer = state.actionbar()
    assert.equal(footer.split('data-action="topbar-launch"').length, 2)
    for (const id of ['shader-progress', 'shader-pct', 'shader-track', 'shader-eta', 'play-after']) {
      assert.equal(footer.split(`id="${id}"`).length, 2, id)
    }
    for (const id of ['shader-result', 'shader-drawer', 'shader-compile-limit']) {
      assert.equal(html.split(`id="${id}"`).length, 2, id)
    }
  }
  assert.match(read('../src/shell.ts'), /launchNotices\(\)/)
  assert.match(read('../src/pages/settings.ts'), /renderProfileControls\(\)/)
})

test('shader progress toggle and drawer messages are translated in all 13 locales', async () => {
  const field = launchFields.find(field => field.key === 'hidePipelineBanner')
  assert.equal(field.control, 'toggle')
  assert.equal(field.label, 'Hide shader progress')
  assert.equal(field.description, 'Hides the on-screen shader loading bar.')
  assert.deepEqual([...languages].sort(), ['ar', 'de', 'es', 'fr', 'it', 'ja', 'ko', 'pl', 'pt-BR', 'ru', 'tr', 'zh-CN', 'zh-TW'])
  const keys = [field.label, field.description, 'Preparing shaders', 'Translating shaders in compatibility mode', 'Finishing…']
  for (const code of languages) {
    const catalog = (await import('../src/locales/' + code + '.ts')).default
    await setLanguage(code, null)
    for (const key of keys) {
      assert.ok(catalog[key]?.trim(), code + ' missing ' + key)
      assert.notEqual(catalog[key], key, code + ' untranslated ' + key)
      assert.equal(t(key), catalog[key], code + ' ' + key)
    }
  }
  await setLanguage('en', null)
})

test('the Prepare drawer localizes memory limits separately from progress and clears them between runs', async () => {
  const names = ['resetLiveMetrics', 'ingestLogMetrics', 'updateShaderDrawer']
  const functions = statements.filter(node => ts.isFunctionDeclaration(node) && names.includes(node.name?.text))
  const notice = {}, progress = {}, percent = {}
  const elements = { 'shader-drawer': {}, 'shader-compile-limit': notice, 'shader-msg': progress, 'shader-pct': percent, 'shader-c-translated': {} }
  const state = { process: { active: true, kind: 'shaders' }, ShaderStats, el: id => elements[id], t, getLanguage }
  runInNewContext(launcherScript(functions.map(fn => fn.getText()).join('\n')), state)
  state.resetLiveMetrics('shaders')
  const log = text => state.ingestLogMetrics({ source: 'stdout', text })
  log('PROGRESS 2/5')
  for (const code of languages) {
    await setLanguage(code, null)
    log('COMPILE_LIMIT commit 2')
    assert.equal(notice.hidden, false)
    assert.equal(notice.textContent, t('Windows is near its commit limit. Worker limit reduced to {0}.', 2), code)
    log('COMPILE_LIMIT ram 1')
    assert.equal(notice.textContent, t('Available RAM is low. Worker limit reduced to {0}.', 1), code)
    assert.equal(progress.textContent, t('Preparing shaders'), code)
    assert.equal(elements['shader-c-translated'].textContent, t('{0} / {1}', (2).toLocaleString(code), (5).toLocaleString(code)), code)
    assert.equal(percent.textContent, '40%')
    log('COMPILE_LIMIT none 0')
    assert.equal(notice.hidden, true)
    assert.equal(notice.textContent, '')
  }
  log('COMPILE_LIMIT ram 2')
  state.process.active = false
  state.updateShaderDrawer()
  assert.equal(notice.textContent, '')
  state.resetLiveMetrics('shaders')
  state.process.active = true
  state.updateShaderDrawer()
  assert.equal(notice.hidden, true)
  await setLanguage('en', null)
})

test('shader preparation modes are available in Advanced and use translated labels', async () => {
  const field = launchFields.find(field => field.key === 'prepareMode')
  assert.equal(field.control, 'select')
  assert.deepEqual(field.choices.map(([value]) => value), ['full', 'balanced', 'fast'])
  assert.equal(advancedEngineFields.filter(key => key === field.key).length, 1)
  for (const code of languages) {
    const catalog = (await import('../src/locales/' + code + '.ts')).default
    const labels = field.choices.map(([, label]) => catalog[label])
    assert.ok(labels.every(label => label?.trim()), code)
    assert.equal(new Set(labels).size, 3, code)
    assert.ok(catalog['Balanced requires a newer VODKA core. Update or choose Fast or Full.']?.includes('VODKA'), code)
  }
})

test('segmented controls translate visible labels without changing stored values', async () => {
  const groups = [
    ...Object.entries(segmentedTitleControls).map(([key, options]) => ['setting', key, options]),
    ...launchFields.filter(f => f.control === 'segmented').map(f =>
      ['option', f.key, f.choices.map(([value, label]) => ({ value, label }))]),
    ['kb-prompts', 'prompts', promptStyleOptions],
    ['kb-autocenter', 'vehicleAutoCenter', autoCenterOptions],
    ['kb-sprint', 'sprintMode', sprintModeOptions],
  ]
  for (const code of languages) {
    await setLanguage(code, null)
    const catalog = (await import('../src/locales/' + code + '.ts')).default
    for (const [kind, key, options] of groups) {
      const html = renderChoices(kind, key, key, options[0].value, options)
      const attr = kind.startsWith('kb-') ? kind : 'seg-value'
      for (const { value, label } of options) {
        assert.ok(html.includes('data-' + attr + '="' + esc(value) + '"'), code + ' ' + key + ' ' + value)
        assert.ok(html.includes('>' + esc(catalog[label] ?? label) + '</button>'), code + ' ' + key + ' ' + label)
      }
    }
  }
})

test('DLSS choices preserve model letters, precision and sparsity in every language', async () => {
  const technical = label => (label.match(/(?<!\p{L})(?:[A-Z]|FP16|INT8|2:4)(?!\p{L})/gu) ?? []).sort()
  for (const code of languages) {
    await setLanguage(code, null)
    for (const key of ['dlssInt8', 'dlssPreset']) {
      const { choices } = launchFields.find(field => field.key === key)
      for (const [, label] of choices) assert.deepEqual(technical(t(label)), technical(label), code + ' ' + label)
    }
  }
})

// Run just the launcher's formatter with an identity translator. This gives us
// the exact catalog keys used in save notices and search, including numeric
// prefixes such as "1 level down", without booting the launcher.
function titleChoiceLabels(settings) {
  const declarations = statements.filter(node =>
    (ts.isVariableStatement(node) && node.declarationList.declarations.some(d => d.name.getText() === 'TITLE_CASE')) ||
    (ts.isFunctionDeclaration(node) && node.name?.text === 'formatChoiceLabel'))
  const source = declarations.map(node => node.getText()).join('\n') + '\nformatChoiceLabel'
  const format = runInNewContext(launcherScript(source), { t: text => text })
  return [...settings.matchAll(/\bc\(\s*"([^"]+)",/g)].map(([, value]) => format(value))
}

function requiredMessages() {
  const required = new Set([...advancedGroups, ...Object.values(runtimeHighlights)])
  for (const section of Object.values(groups)) for (const [label] of section) required.add(label)
  const stats = new ShaderStats()
  required.add(stats.label)
  stats.compatibility = true
  required.add(stats.label)
  for (const { actions } of keybindGroups) for (const { pad } of actions) required.add(pad)
  for (const { name, tagline } of PALETTE_PRESETS) {
    required.add(name)
    required.add(tagline)
  }
  for (const { key, choices } of launchFields) {
    for (const [value, label] of choices ?? []) {
      // Language names are autonyms. Only the system default is localized.
      if (key !== 'gameLanguage' || value === 'auto') required.add(label)
    }
  }
  const settings = read('../../crates/larp-game/src/settings.rs')
  for (const label of titleChoiceLabels(settings)) required.add(label)
  for (const root of modules) {
    function scan(node) {
      if (ts.isStringLiteralLike(node)) {
        const p = node.parent
        const call = ts.isCallExpression(p) && (
          (['t', 'tx', 'backendText'].includes(p.expression.getText()) && p.arguments[0] === node) ||
          (['renderSwitch', 'renderChoices'].includes(p.expression.getText()) && p.arguments[2] === node) ||
          (p.expression.getText() === 'renderBindingSwitch' && p.arguments.indexOf(node) > 0)
        )
        // Status fields reach backendText later, including conditional path details.
        const expr = ts.isConditionalExpression(p) && p.condition !== node ? p : node
        const prop = expr.parent
        const field = ts.isPropertyAssignment(prop) && prop.initializer === expr &&
          (/^(label|shortLabel|help|hint|description|placeholder|title|offHint|tagline|message|detail)$/.test(prop.name.getText()) ||
            ['TITLE_CASE', 'friendlyDescriptions'].includes(prop.parent.parent.name?.getText()))
        const pathError = ts.isBinaryExpression(p) && p.operatorToken.kind === ts.SyntaxKind.QuestionQuestionToken &&
          p.right === node && ts.isPropertyAccessExpression(p.left) && p.left.name.text === 'reason'
        if (call || field || pathError || (root.fileName === 'backend-text.ts' && ts.isArrayLiteralExpression(p))) required.add(node.text)
      }
      ts.forEachChild(node, scan)
    }
    scan(root)
  }
  for (const match of settings.matchAll(/(?:label: |untested\("[^"]+", )"([^"]+)"/g)) required.add(match[1])
  for (const match of read('../src-tauri/src/runtimes.rs').matchAll(/detail: "([^"]+)"/g)) required.add(match[1])
  // Native diagnostics and status messages that reach the UI without a frontend literal.
  const rules = read('../src-tauri/src/process/crash.rs').split('#[cfg(test)]')[0]
  for (const [, message] of rules.matchAll(/"([A-Z][^"\n]+\.)"/g)) required.add(message)
  const nativeSources = ['main', 'process', 'process/diagnose', 'runtimes', 'pcsetup', 'pcsetup/shaders',
    'platform/windows/checks', 'save_import']
    .map(name => read('../src-tauri/src/' + name + '.rs')).join('\n')
  for (const message of [
    "The graphics card shown here does not support hardware scheduling.",
    "Enabled in Windows settings but still inactive on this card. You may need to restart Windows.",
    "Enabled in Windows settings. The current state could not be checked.",
    "Disabled in Windows settings. The current state could not be checked.",
    "Check pending. Recheck when the installation is no longer in use.",
    "The driver's shader heap is raised for vodka.exe (fewer 0x887A0005 device resets).",
    "Missing shader-replace folder next to vodka.exe. Extract the full vodka-win64.zip archive (including shader-replace) into one folder.",
    "Downloading official archive",
    "Verifying archive files",
    "Installing verified files",
    "Another launcher operation is in progress",
    "Stop the current operation before importing saves.",
    "Choose a save folder separate from the current VODKA saves.",
    "Backup already exists. Please retry the import.",
    "AMD shader compiler crashed (0xC0000005). Update your Radeon driver. If it happens again, share launcher.log.",
    "Crash (0xC0000005 in AMD shader compiler): Update your AMD Radeon driver, try Series S, and share launcher.log if the crash repeats.",
  ]) {
    assert.ok(nativeSources.includes(JSON.stringify(message)), 'Native message changed: ' + message)
    required.add(message)
  }
  const processSource = read('../src-tauri/src/process.rs') + '\n' + read('../src-tauri/src/process/runner.rs')
  for (const [, message] of processSource.matchAll(/output\.message\("([^"]+)"\)/g)) required.add(message)
  // Completion notices also arrive over IPC, assembled from the process kind.
  const completion = processSource.match(/let message = if output\.status\.cancelled\b(.*?)output\.note\(&message\)/s)[1]
  for (const [, message] of completion.matchAll(/"([^"]+)"\.into\(\)/g)) required.add(message)
  const finished = completion.match(/format!\("([^"]+)", kind\.label\(\)\)/)[1]
  const kindLabels = processSource.match(/fn label\(self\).*?match self \{([^}]+)}/s)[1]
  for (const [, label] of kindLabels.matchAll(/Self::\w+ => "([^"]+)"/g)) required.add(finished.replace('{}', label))
  const brands = /^(?:Xbox|PlayStation|DLSS|XeSS|FSR|RCAS|CAS|NIS|NVIDIA Reflex|VODKA|HDR10|Series [XS]|USB|LS\+RS|[LR][SBT]|[A-Z]|MB|GB|MiB|GiB|vodka\.exe)$/
  return [...required].filter(key => /[a-z]/i.test(key) && !brands.test(key))
}

test('startup recovery renders localized notices and opens only the relevant destination', async () => {
  const names = [
    'refineFailureNotice', 'setNotice', 'renderNotice', 'renderNoticeActions', 'runAction', 'normalizeTab', 'selectTab', 'refreshRuntimes', 'selectSettingsSection',
    'pickPath', 'wireEvents', 'handleBindingClick', 'handleBindingChange', 'handleBindingRange', 'createLogRowElement', 'formatPlainLog',
  ]
  const functions = statements.filter(node => ts.isFunctionDeclaration(node) && names.includes(node.name?.text))
  const calls = []
  const canvas = { scrollTop: 800 }
  let reveals = 0
  const host = {
    classList: { toggle() {} },
    scrollIntoView({ block }) { assert.equal(block, 'nearest'); reveals++; canvas.scrollTop = 0 },
  }
  const handlers = {}, capture = {}
  class Element {
    closest(selector) {
      if (selector === 'button' || selector.includes('#notice button')) return this.button
      return null
    }
  }
  const state = {
    primaryTab: () => state.tab, subTabs: {}, navigate: () => false,
    Element, capturedButton: null, drawSettingsTabContent() {}, settingsTab: "keybinds", async refreshPcChecks() {}, updateSystemBadge() {},
    app: { addEventListener(type, handler) { handlers[type] = handler } },
    document: {
      querySelector() {}, addEventListener(type, handler) { capture[type] = handler },
      createElement() { return { dataset: {}, append(...children) { this.children = children } } },
    },
    window: { addEventListener() {}, setInterval() {} },
    mouseButtonToToken: () => 'Mouse1', domKeyToToken: event => event.key,
    commitCapturedKey: token => calls.push(['binding', token]),
    t, esc, backendText, tx: (...args) => esc(t(...args)), icons: {}, notice: undefined,
    setupChecks: [{ fix: true }], isBulkSetupFix: () => true,
    config: { paths: { gameDir: 'F:/old', larpExe: 'F:/vodka.exe' } },
    pathFields: [{ key: 'gameDir', label: 'Game Folder' }], updateInstalling: false, updateRevision: 0,
    tab: 'Play', capturingBind: {}, runtimeBusy: false, runtimeRequest: 0, renderPane() {},
    el(id) {
      if (id === 'notice') return host
      if (id === 'canvas') return canvas
      if (id === 'package-agility') return { scrollIntoView: () => calls.push(id) }
      if (id.startsWith('tab-')) return { focus: () => calls.push(id) }
    },
    async invoke(command) { calls.push(command); return { packages: [], mismatch: null } },
    async open(options) {
      assert.equal(options.directory, true)
      assert.equal(options.defaultPath, 'F:/old')
      calls.push('picker')
      return state.selection
    },
    async changePath(key, path) { calls.push([key, path]) },
  }
  runInNewContext(launcherScript(functions.map(node => node.getText().replace(/^export /, '')).join('\n')), state)
  const show = startupError => {
    const { text, actions } = state.refineFailureNotice({ startupError, message: 'original diagnostic' })
    state.setNotice(text, true, actions)
    assert.equal(actions.length, 2)
    assert.equal(actions[0].primary, true)
    assert.equal(actions[1].action, 'open-logs')
    assert.notEqual(backendText(text), text)
    assert.ok(host.innerHTML.includes(esc(backendText(text))))
    for (const { label } of actions) assert.ok(host.innerHTML.includes(esc(t(label))))
    return host.innerHTML.match(/class="btn sm primary" data-action="([^"]+)"/)[1]
  }
  for (const code of languages) {
    await setLanguage(code, null)
    assert.equal(show('agility'), 'notice-open-runtimes')
    assert.match(host.innerHTML, /0x887E0003/)
    assert.notEqual(t('Open Runtimes'), 'Open Runtimes')
    assert.equal(show('gameBuild'), 'notice-pick-game')
    assert.match(host.innerHTML, /game_scarlett_master\.exe/)
    const incomplete = { kind: 'shaders', message: 'Shader preparation incomplete', startupError: null }
    const empty = state.refineFailureNotice({ ...incomplete, total: 0 })
    state.setNotice(empty.text, true, empty.actions)
    assert.ok(host.innerHTML.includes(esc(t(incomplete.message))))
    assert.equal(empty.actions[0].action, 'notice-pick-game')
    assert.equal(empty.actions[1].action, 'open-logs')
    const skipped = state.refineFailureNotice({ ...incomplete, total: 2 })
    assert.equal(skipped.actions.length, 1)
    assert.equal(skipped.actions[0].action, 'open-logs')
  }
  assert.deepEqual(calls, [])
  const init = 'VODKA could not initialize Direct3D 12 ({0}). See launcher.log for details.'
  for (const code of ['en', ...languages]) {
    await setLanguage(code, null)
    for (const [startupError, expected, hex] of [
      [{ d3d12: 0x8007000E }, init, '0x8007000E'],
      [{ d3d12: 0x887A0004 }, init, '0x887A0004'],
      ['enhancedBarriers', 'VODKA requires Direct3D 12 enhanced barriers, which are unavailable on the selected GPU (0x887A0004).', '0x887A0004'],
    ]) {
      const { text, actions } = state.refineFailureNotice({ kind: 'play', startupError, message: 'Play ended with exit code 1' })
      const localized = t(expected, hex)
      if (code !== 'en') assert.notEqual(localized, expected.replace('{0}', hex))
      assert.ok(localized.includes(hex))
      assert.equal(actions.length, 1)
      assert.equal(actions[0].action, 'open-logs')
      assert.equal(actions[0].primary, true)
      canvas.scrollTop = 800
      state.setNotice(text, true, actions)
      assert.equal(canvas.scrollTop, 0)
      assert.ok(host.innerHTML.includes(esc(localized)))
      assert.ok(host.innerHTML.includes(esc(t('Open Logs Folder'))))
      await state.runAction(actions[0].action)
      assert.deepEqual(calls.splice(0), ['open_logs'])
    }
  }
  const line = { source: 'stderr', timestamp: '12:00', text: 'Error: VODKA could not initialize Direct3D 12 (0x8007000E).' }
  assert.equal(state.createLogRowElement(line).children[2].textContent, line.text)
  assert.equal(state.formatPlainLog(line), '[12:00] [stderr] ' + line.text + '\n')
  state.wireEvents()
  for (const key of [null, 'Enter', ' ']) {
    for (const failure of ['agility', 'gameBuild']) {
      state.tab = 'Settings'
      state.capturingBind = { action: 'jump', index: 0 }
      canvas.scrollTop = 800
      const previous = reveals
      const action = show(failure)
      assert.equal(canvas.scrollTop, 0)
      const before = state.notice
      canvas.scrollTop = 120
      show(failure)
      state.renderNotice()
      assert.equal(reveals, previous + 1)
      assert.equal(canvas.scrollTop, 120)
      assert.deepEqual(calls, [])
      const button = Object.assign(new Element(), { dataset: { action } })
      button.button = button
      const target = key ? button : Object.assign(new Element(), { button }) // nested label
      const event = {
        target, button: 0, detail: key ? 0 : 1, key,
        preventDefault: () => assert.fail('blocked notice action'),
        stopPropagation: () => assert.fail('swallowed notice action'),
      }
      capture[key ? 'keydown' : 'mousedown'](event)
      capture.click(event)
      await handlers.click(event)
      assert.equal(state.capturingBind, null)
      assert.equal(state.notice, before)
      if (failure === 'agility') {
        assert.equal(state.tab, 'System')
        assert.deepEqual(calls.splice(0), ['runtime_status', 'tab-System', 'package-agility'])
      } else {
        assert.deepEqual(calls.splice(0), ['picker'])
      }
    }
  }
  for (const action of ['notice-open-setup', 'notice-open-graphics']) {
    state.tab = 'Settings'
    state.settingsTab = 'keybinds'
    state.capturingBind = { action: 'jump', index: 0 }
    const button = Object.assign(new Element(), { dataset: { action } })
    button.button = button
    const event = { target: button, button: 0, detail: 1 }
    capture.mousedown(event)
    capture.click(event)
    await handlers.click(event)
    capture.mousedown({ target: new Element(), button: 0, preventDefault: () => assert.fail('hidden capture') })
    assert.equal(state.capturingBind, null)
    assert.deepEqual(calls.splice(0), action === 'notice-open-setup' ? ['runtime_status', 'tab-System'] : [])
  }
  state.selection = 'F:/supported'
  await state.runAction(show('gameBuild'))
  await state.runAction(state.notice.actions[1].action)
  assert.deepEqual(calls, ['picker', ['gameDir', 'F:/supported'], 'open_logs'])
  for (const message of [
    'Play ended with exit code 1', 'internal VODKA error: 0x887E0003', 'D3D12 XDXR Error:',
    'title said: ' + line.text, 'Error: VODKA requires Direct3D 12 enhanced barriers (0x887A0004).',
  ]) {
    const result = state.refineFailureNotice({ message, startupError: null })
    assert.equal(result.text, message)
    assert.ok(result.actions.every(a => !['notice-open-runtimes', 'notice-pick-game'].includes(a.action)))
  }
})

test('GPU removal preserves the verified reason and reserves memory advice for VRAM', async () => {
  const refine = statements.find(node => ts.isFunctionDeclaration(node) && node.name?.text === 'refineFailureNotice')
  const state = {
    t, launchFields, defaultUpscalerMode, config: { launch: { gpuCrashDiagnostics: false, console: 'series-x' } },
    setupChecks: [{ title: 'Pagefile', fix: true }], isBulkSetupFix: () => true, settingValue: () => 'default',
  }
  runInNewContext(launcherScript(refine.getText()), state)
  const notice = (message, kind = 'play') => state.refineFailureNotice({ kind, message, startupError: null })
  const prefix = 'GPU failure (0x887A0005). '
  const hung = 'DXGI_ERROR_DEVICE_HUNG (0x887A0006)'
  const reset = 'DXGI_ERROR_DEVICE_RESET (0x887A0007)'
  const details = launchFields.find(field => field.key === 'gpuCrashDiagnostics')
  for (const code of ['en', ...languages]) {
    await setLanguage(code, null)
    for (const reason of [hung, reset]) {
      const { text, actions } = notice(prefix + reason + '.')
      assert.ok(text.includes(t('GPU failure (0x{0})', '887A0005')) && text.includes(reason), code)
      assert.ok(text.includes(t(details.label)) && text.includes(t(details.description)), code)
      assert.equal(actions.length, 1)
      assert.equal(actions[0].action, 'open-logs')
      assert.equal(actions[0].primary, true)
    }
  }
  await setLanguage('en', null)
  state.config.launch.gpuCrashDiagnostics = true
  for (const suffix of ['Check the driver and see launcher.log for details.', 'debug layer: ' + hung + '.',
    hung.replace('0006', '0007') + '.', reset + '. ' + hung + '.']) {
    assert.equal(notice(prefix + suffix).text, 'GPU failure (0x887A0005)')
  }
  assert.equal(notice(prefix + hung + '.', 'shaders').text, 'GPU failure (0x887A0005)')
  assert.equal(notice('Out of VRAM').actions[0].action, 'setup-apply-all')
  assert.match(notice('Out of VRAM').text, /PC recommendations in System/)
  assert.equal(notice('Out of VRAM').actions[1].label, 'Open System')
  assert.equal(notice('Windows ran out of virtual memory / pagefile').actions[0].label, 'Open System')
  state.setupChecks = []
  assert.equal(notice(prefix + hung + '.').text, 'GPU failure (0x887A0005) · ' + hung)
  assert.match(notice('Out of VRAM').text, /To reduce GPU memory pressure: .*Texture Detail/)
  assert.equal(notice('Out of VRAM').actions[0].action, 'notice-open-graphics')
  assert.doesNotMatch(notice('Out of VRAM').text, /lower Upscaler Mode/)
  state.config.launch.console = 'series-s'
  assert.match(notice('Out of VRAM').text, /lower Upscaler Mode/)
  state.settingValue = key => key === 'upscaler' ? 'off' : 'quality'
  assert.doesNotMatch(notice('Out of VRAM').text, /lower Upscaler Mode/)
})

test('save import results and option changes render localized, escaped labels', async () => {
  const functions = statements.filter(node => ts.isFunctionDeclaration(node) &&
    ['renderSaves', 'saveDate', 'slotCount', 'isBusyProcess', 'saveChangesBlocked', 'setLaunchOptionValue', 'launchChoiceLabel'].includes(node.name?.text))
  const source = functions.map(node => node.getText().replace(/^export /, '')).join('\n') + '\n;({ renderSaves, setLaunchOptionValue })'
  const path = 'F:/Old & new'
  const setupResults = {}
  const config = { paths: { dataDir: 'F:/Current' }, launch: {} }
  let notice
  const { renderSaves, setLaunchOptionValue } = runInNewContext(launcherScript(source), {
    config, launchFields, getLanguage, t, esc, backendText, selectedFrameGenProvider: () => 'none', tx: (...args) => esc(t(...args)),
    icons: {}, saveSources: [{ label: 'Backup', dataDir: path, slots: 1 }], setupResults, setupBusy: false,
    saveConfig: async text => { notice = text }, refreshSettingsViewPreservingFocus() {},
  })
  const field = launchFields.find(f => f.key === 'dlssInt8')
  const preset = field.choices.find(([id]) => id === 'm-perf')[1]
  for (const code of languages) {
    await setLanguage(code, null)
    setLaunchOptionValue('dlssInt8', 'm-perf')
    assert.equal(config.launch.dlssInt8, 'm-perf')
    assert.equal(notice, t(field.label) + ': ' + t(preset), code)
    const imported = t('Imported {0} save files.', '3')
    for (const [raw, expected] of [
      ['Imported 3 save files.', imported],
      ['Imported 3 save files. Your previous VODKA saves were kept in ' + path + '.',
        imported + t(' Your previous VODKA saves were kept in {0}.', path)],
      ['No story saves in ' + path, t('No story saves in {0}', path)],
      ['Unusable save containers: Player, SARC0000. Choose another backup.',
        t('Unusable save containers: {0}. Choose another backup.', 'Player, SARC0000')],
    ]) {
      setupResults['saves:' + JSON.stringify([config.paths.dataDir, path])] = raw
      assert.ok(renderSaves().includes('<p class="runtime-files-note">' + esc(expected) + '</p>'), code + ' ' + raw)
    }
  }
})

test('trigger hints keep the correct pressure shortcuts in every language', async () => {
  const actions = keybindGroups.flatMap(group => group.actions)
  for (const code of ['en', ...languages]) {
    await setLanguage(code, null)
    for (const [key, hold, digits] of [['LT', 'U', '7/8'], ['RT', 'O', '9/0']]) {
      const { description } = actions.find(action => action.key === key)
      const hint = t(description)
      if (code !== 'en') assert.notEqual(hint, description, code + ' ' + key)
      const shortcuts = hint.match(/\b[UO]\b|\d\/\d/g)
      assert.deepEqual(new Set(shortcuts), new Set([hold, digits]), code + ' ' + key)
    }
  }
})

function keyboardFixture() {
  const functions = statements.filter(node =>
    ts.isFunctionDeclaration(node) && ['renderBindingSwitch', 'renderKeybindsTab'].includes(node.name?.text))
  const state = {
    bindingsLoading: false, bindingsSource: undefined, bindingsState: { keys: {}, aimSensitivity: 0.0015, sensitivity: 0.135 },
    bindingConflicts, autoPadLayoutControl, keybindGroups, boot: { singleKeyActions: [] }, capturingBind: null, lookKeysOpen: false,
    promptStyleOptions, autoCenterOptions, sprintModeOptions, icons: {}, dualsenseFields: [], renderFieldByKey: () => '',
    t, tx: (...args) => esc(t(...args)), esc, renderSwitch, renderChoices,
  }
  runInNewContext(launcherScript(functions.map(node => node.getText()).join('\n')), state)
  return state
}

test('Map / View stays rebindable and explains the camera shortcuts in every language', async () => {
  const actions = keybindGroups.flatMap(group => group.actions)
  const view = actions.find(action => action.key === 'View')
  const down = actions.find(action => action.key === 'DpadDown')
  assert.equal(view.label, 'Map / View')
  assert.equal(view.pad, 'View')
  assert.match(view.description, /Opens the map.*D-Pad Down.*Space.*cycle cameras/)
  const runtime = read('../../crates/larp-hle/src/modules/gameinput/mnk.rs').replaceAll('\r\n', '\n')
  for (const [row, binding] of [[view, 'V'], [down, 'Down']]) {
    const meta = runtime.split('\n').find(line => line.includes('ControlMeta { key: "' + row.key + '"'))
    assert.ok(meta.includes(row.label) && meta.includes('default_text: "' + binding + '"'))
    assert.ok(runtime.includes('\n' + row.key + ' = ' + binding + '\n'))
  }
  const state = keyboardFixture()
  state.formatKeyLabel = String
  state.bindingsState.keys = { View: ['V'] }
  for (const code of ['en', ...languages]) {
    await setLanguage(code, null)
    const html = state.renderKeybindsTab()
    assert.match(html, /data-kb-capture="View"[^>]*>V<\/button>/, code)
    for (const text of [view.label, view.description, down.description]) {
      if (code !== 'en') assert.notEqual(t(text), text, code)
      assert.ok(html.includes(esc(t(text))), code)
    }
    assert.match(t(view.description), /Space/, code)
    assert.match(t(down.description), /Space/, code)
  }
})

test('on-foot layout is a single localized switch reflecting the saved preference', async () => {
  const state = keyboardFixture()
  for (const code of ['en', ...languages]) {
    await setLanguage(code, null)
    for (const enabled of [false, true]) {
      state.bindingsState.autoPadLayout = enabled
      state.renderSubviewLink = () => ''
      const html = state.renderKeybindsTab(false)
      const controls = html.match(/<input [^>]*data-kb-bool="autoPadLayout"[^>]*>/g)
      assert.equal(controls?.length, 1, code)
      assert.equal(controls[0].includes(' checked'), enabled, code)
      assert.doesNotMatch(html, /data-kb-capture="autopadlayout"/i)
      assert.ok(controls[0].includes(esc(t(autoPadLayoutControl.label))), code)
      assert.ok(html.includes(esc(t(autoPadLayoutControl.description))), code)
    }
  }
})

test('conflict buttons name the binding they remove and distinguish multiple keys', async () => {
  await setLanguage('en', null)
  const state = keyboardFixture()
  state.bindingsState.keys = { Headlights: ['H'], Horn: ['H'], B: ['Space', 'Backspace'], X: ['Space'] }
  state.formatKeyLabel = String
  const html = state.renderKeybindsTab()
  assert.match(html, /data-kb-remove="B" data-kb-index="0"\s*aria-label="(Clear [^"]+) · Space">\1<\/button>/)
  assert.match(html, /Also bound to Horn ·\s*<button [^>]*data-kb-remove="Headlights" data-kb-index="0"\s*>Clear Headlights<\/button>/)
  assert.match(html, /Also bound to Headlights ·\s*<button [^>]*data-kb-remove="Horn" data-kb-index="0"\s*>Clear Horn<\/button>/)
})

test('aircraft bindings match F10 defaults and have translated controls', async () => {
  const runtime = read('../../crates/larp-hle/src/modules/gameinput/mnk.rs').replaceAll('\r\n', '\n')
  const aircraft = keybindGroups.find(group => group.title === 'Vehicles and aircraft').actions
  for (const [key, pad, binding] of [
    ['AircraftPitchForward', 'LS Up', 'Shift'],
    ['AircraftPitchBack', 'LS Down', 'Ctrl'],
    ['AircraftGear', 'LS', 'G'],
  ]) {
    const rows = aircraft.filter(action => action.key === key)
    assert.equal(rows.length, 1, key)
    const [row] = rows
    assert.equal(row.pad, pad)
    const control = runtime.split('\n').find(line => line.includes('ControlMeta { key: "' + key + '"'))
    assert.ok(control?.includes('default_text: "' + binding + '"'), key)
    assert.ok(control.includes(row.description), key)
    assert.ok(runtime.includes('\n' + key + ' = ' + binding + '\n'), key)
    for (const code of languages) {
      const catalog = (await import('../src/locales/' + code + '.ts')).default
      for (const text of [row.label, row.description]) {
        assert.ok(catalog[text]?.trim() && catalog[text] !== text, code + ' ' + key)
      }
    }
  }
})

test('all 13 catalogs and English fallback cover the stick messages', async () => {
  globalThis.document = { documentElement: {} }
  const stickKeys = ['left_stick_sensitivity', 'right_stick_sensitivity', 'left_stick_curve', 'right_stick_curve']
  const title = read('../../crates/larp-game/src/settings.rs')
  const messages = new Set(stickKeys.flatMap(key => [
    title.split('key: "' + key + '"')[1].match(/label: "([^"]+)"/)[1],
    friendlyDescriptions[key],
    ...(segmentedTitleControls[key] ?? []).map(o => o.label),
  ]))
  assert.equal(messages.size, 9)
  assert.match(friendlyDescriptions.first_person, /F7/)
  const locales = LAUNCHER_LANGUAGES.map(([code]) => code).filter(code => code !== 'auto' && code !== 'en')
  assert.equal(new Set(locales).size, 13)
  try {
    for (const code of locales) {
      const catalog = (await import('../src/locales/' + code + '.ts')).default
      await setLanguage(code, null)
      for (const message of messages) {
        assert.ok(catalog[message]?.trim(), code + ' missing ' + message)
        assert.equal(t(message), catalog[message], code + ' ' + message)
      }
    }
  } finally {
    await setLanguage('en', null)
  }
  for (const message of messages) assert.equal(t(message), message)
})

test('catalogs cover launcher controls, messages and runtime descriptions', async () => {
  const required = requiredMessages()
  const tokens = text => (text.match(/\{\d+\}|<\/?[a-z]+>/gi) ?? []).sort()
  for (const code of languages) {
    const catalog = (await import('../src/locales/' + code + '.ts')).default
    assert.deepEqual(required.filter(key => !Object.hasOwn(catalog, key) || !catalog[key].trim()), [], code)
    assert.equal(catalog.VODKA, 'VODKA', code)
    for (const { tagline } of PALETTE_PRESETS) {
      assert.notEqual(catalog[tagline], tagline, code + ' untranslated ' + tagline)
    }
    for (const [source, text] of Object.entries(catalog)) {
      assert.deepEqual(tokens(text), tokens(source), code + ' ' + source)
    }
    await setLanguage(code, null)
    assert.equal(t('Play'), catalog.Play)
    for (const key of ['Dynamic weather fix', 'Rain fix', 'Neural Rendering']) {
      assert.doesNotMatch(catalog[key], /[(（]/, code + ' duplicates a row tag for ' + key)
    }
    assert.equal(backendText('containers   scanning for shaders (files scanned: 9, unique shaders: 7, processed: 4)'),
      t('{0} files scanned · {1} shaders found · {2} processed', '9', '7', '4'))
    assert.equal(backendText('Headlights accepts only one key. Remove extra bindings before saving.'),
      t('{0}: {1}', 'Headlights', t('Keep only one key for this action.')), code)
    assert.ok(backendText('Custom, up to 42 GB.').includes('42'))
    assert.notEqual(backendText('Custom, up to 42 GB.'), 'Custom, up to 42 GB.')
    assert.notEqual(backendText('The cache folder does not exist yet. Prepare shaders first.'), 'The cache folder does not exist yet. Prepare shaders first.')
    assert.notEqual(backendText('The game could not read packs.rpf. Verify your game files and try again.'), 'The game could not read packs.rpf. Verify your game files and try again.')
    assert.equal(backendText('untouched diagnostic 0x1234'), 'untouched diagnostic 0x1234')
    const trap = 'VODKA could not resolve the import libHttpClient.GDK.dll!HCInitialize (0xC0000409). See launcher.log for details.'
    const translated = backendText(trap)
    assert.notEqual(translated, trap, code)
    assert.ok(translated.includes('libHttpClient.GDK.dll!HCInitialize') && translated.includes('0xC0000409'), code)
    for (const reason of ['Certificate verification failed.', 'DNS lookup failed.', 'Connection timed out.',
      'Network request failed.', 'Connection failed.', 'HTTP error 503.']) {
      const message = backendText('Could not download SDL3 3.4.20. ' + reason)
      assert.ok(message.includes('SDL3 3.4.20') && !message.includes(reason), code + ' ' + message)
      if (reason.startsWith('HTTP')) assert.ok(message.includes('503'))
    }
  }
})

test('PC Setup guides and reviewed-change details are translated in every catalog', async () => {
  // Guide steps reach tx() through a lookup table, so the literal scan above cannot see them.
  const file = ts.createSourceFile('setup-review.ts', read('../src/pages/setup-review.ts'), ts.ScriptTarget.Latest, true)
  const table = file.statements.filter(ts.isVariableStatement)
    .flatMap(s => s.declarationList.declarations).find(d => d.name.getText() === 'guides')
  assert.ok(table?.initializer, 'setup-review.ts guides table')
  const strings = []
  const visit = node => {
    if (ts.isStringLiteral(node) || ts.isNoSubstitutionTemplateLiteral(node)) {
      const parent = node.parent
      // Skip property keys; keep intro and step text.
      if (!(ts.isPropertyAssignment(parent) && parent.name === node)) strings.push(node.text)
    }
    ts.forEachChild(node, visit)
  }
  visit(table.initializer)
  assert.ok(strings.length >= 15, 'guide text found')
  const samples = [
    ['System managed, but only 7 GB free on C:. Windows needs about 20 GB free to grow the pagefile, or the game can crash with os error 1455.', ['7', 'C:']],
    ['Configured with a system-managed pagefile on D:. Restart Windows to apply it.', ['D:']],
    ['The NVIDIA driver profile "Example Profile" turns DXR off for vodka.exe, so the game cannot use ray tracing.', ['Example Profile', 'vodka.exe']],
    ['Could not be checked (feature query: 0x887A0004).', ['887A0004']],
  ]
  for (const code of languages) {
    const catalog = (await import('../src/locales/' + code + '.ts')).default
    assert.deepEqual(strings.filter(key => !Object.hasOwn(catalog, key) || !catalog[key].trim()), [], code)
    await setLanguage(code, null)
    for (const [message, kept] of samples) {
      const translated = backendText(message)
      assert.notEqual(translated, message, code + ' ' + message)
      for (const value of kept) assert.ok(translated.includes(value), code + ' keeps ' + value)
      assert.ok(!translated.includes('\u2014'), code + ' em dash')
    }
    assert.ok(backendText('Could not be checked (feature query: 0x887A0004).').includes(t('feature query')), code)
  }
  await setLanguage('en', null)
})

test('Play: repeated zero reads have a distinct localized archive hint', async () => {
  const hint = 'The game read only zeros from a compressed archive entry twice. Verify your game files and check the storage drive.'
  const packs = 'The game could not read packs.rpf. Verify your game files and try again.'
  assert.ok(read('../src-tauri/src/process/evidence.rs').includes(JSON.stringify(hint)), 'Native archive hint changed')
  await setLanguage('en', null)
  assert.equal(backendText(hint), hint)
  for (const code of languages) {
    await setLanguage(code, null)
    const translated = backendText(hint)
    assert.ok(translated.trim(), code)
    assert.notEqual(translated, hint, code)
    assert.notEqual(translated, backendText(packs), code)
    assert.equal(translated, t(hint), code)
  }
})

test('Bindings: saving a stale edit explains how to recover in each language', async () => {
  const conflict = 'Bindings changed on disk. Your edit was not saved. Reload and try again.'
  assert.ok(read('../src-tauri/src/bindings.rs').includes('"bindings-changed"'))
  assert.ok(modules.some(file => file.text.includes("error === 'bindings-changed'")))
  assert.ok(modules.some(file => file.text.includes(conflict)))
  for (const code of languages) {
    await setLanguage(code, null)
    assert.notEqual(backendText(conflict), conflict, code)
    assert.equal(backendText(conflict), t(conflict), code)
  }
})

test('Play: the missing shader-replace launch error is localized and keeps its path', async () => {
  const literal = /"(Missing 'shader-replace' folder next to vodka\.exe \(\{\}\)\.[^"]*)"/.exec(read('../src-tauri/src/process/environment.rs'))?.[1]
  assert.ok(literal, 'The launch environment no longer sends this message')
  const path = 'F:\\Games (SSD)\\VODKA\\shader-replace'
  const message = literal.replace('{}', path)
  const key = 'Missing shader-replace folder next to vodka.exe. Extract the full vodka-win64.zip archive (including shader-replace) into one folder.'
  await setLanguage('en', null)
  assert.equal(backendText(message), message)
  for (const code of languages) {
    await setLanguage(code, null)
    assert.notEqual(backendText(message), message, code + ' shows the English backend text')
    assert.equal(backendText(message), t(key) + ' (' + path + ')', code)
  }
})

test('Play: the first shader scan line is not shown as raw tool output', async () => {
  const sent = /println!\("(containers\s+scanning for shaders)"\)/.exec(read('../../apps/larp/src/translate/prepare.rs'))?.[1]
  assert.ok(sent, 'prepare.rs no longer prints this line')
  for (const code of [...languages, 'en']) {
    await setLanguage(code, null)
    assert.notEqual(backendText(sent), sent, code + ' shows the raw tool output')
    assert.equal(backendText(sent), t('Scanning game shader archives (~1–2 min on first pass)…'), code)
  }
})

test('Updater: a failed download is not shown as a download in progress', async () => {
  // main.rs formats the context chain as "outer: cause" in its IPC reply.
  const contexts = [...read('../src-tauri/src/updater.rs').matchAll(/\.context\("(Downloading [^"]+)"\)/g)].map(match => match[1])
  assert.ok(contexts.includes('Downloading SHA256SUMS.txt') && contexts.includes('Downloading vodka-win64.zip'))
  const cause = 'error sending request for url (https://example.invalid/file)'
  for (const code of languages) {
    await setLanguage(code, null)
    for (const context of contexts) {
      const message = context + ': ' + cause
      assert.equal(backendText(message), message, code)
      assert.equal(backendText(context), t('Downloading {0}', context.slice('Downloading '.length)), code)
    }
  }
})

test('key capture distinguishes numpad digits and respects layout letters', () => {
  const capture = statements.find(node => ts.isFunctionDeclaration(node) && node.name?.text === 'domKeyToToken')
  const token = runInNewContext(launcherScript(capture.getText() + '\ndomKeyToToken'))
  for (const [code, key, expected] of [
    ['Numpad8', '8', 'Num8'], ['Numpad2', '2', 'Num2'], ['Numpad8', 'ArrowUp', 'Num8'],
    ['Digit8', '8', '8'], ['Digit2', 'é', '2'], ['KeyQ', 'a', 'A'], ['KeyA', 'Q', 'Q'],
    ['KeyW', 'ц', 'W'], ['NumpadEnter', 'Enter', 'Enter'],
  ]) assert.equal(token({ code, key }), expected, code)
})

// The updater's progress lines reach the update banner as English text over IPC.
// Read them from the native source so a pattern here cannot drift from what is sent.
function updaterProgress() {
  const updater = read('../src-tauri/src/updater.rs')
  const lines = [...updater.matchAll(/emit_progress\(\s*app,\s*"(\w+)",\s*(?:format!\(\s*)?"([^"]+)"/g)]
    .map(([, stage, message]) => ({ stage, message }))
  assert.equal(lines.length, [...updater.matchAll(/emit_progress\(\s*app\s*,/g)].length, 'unrecognized updater progress line')
  for (const stage of ['checking', 'downloading', 'verifying', 'installing', 'restarting']) {
    assert.ok(lines.some(line => line.stage === stage), 'no ' + stage + ' line found in updater.rs')
  }
  return lines
}

test('every updater progress line is shown in the selected language', async () => {
  const lines = updaterProgress()
  const restart = lines.find(line => line.stage === 'restarting').message.replace('{}', '0.7.1')
  for (const code of languages) {
    await setLanguage(code, null)
    for (const { message } of lines) {
      const sent = message.replace('{}', '0.7.1')
      assert.notEqual(backendText(sent), sent, code + ' shows the English line: ' + sent)
    }
    assert.equal(backendText(restart), t('Updated to v{0} — restarting VODKA…', '0.7.1'), code)
  }
  await setLanguage('en', null)
})

test('updater lines without a version are translated whole, never as a file name', async () => {
  const fixed = updaterProgress().map(line => line.message).filter(message => !message.includes('{}'))
  assert.ok(fixed.includes('Verifying SHA-256 checksum…'))
  for (const code of languages) {
    const catalog = (await import('../src/locales/' + code + '.ts')).default
    await setLanguage(code, null)
    assert.equal(backendText('Verifying SDL3.dll'), t('Verifying {0}', 'SDL3.dll'), code)
    for (const message of fixed) {
      assert.ok(catalog[message]?.trim(), code + ' has no translation for: ' + message)
      assert.equal(backendText(message), catalog[message], code)
    }
  }
  await setLanguage('en', null)
})

test('profile labels, dialogs and errors use all 13 catalogs and keep stable option values', async () => {
  const names = ['renderProfileSelect', 'renderProfileControls', 'profileLabel', 'profileError']
  const handlers = statements.filter(node => ts.isFunctionDeclaration(node) && names.includes(node.name.text))
  const state = {
    config: { activeProfile: 'Default', profiles: { 'Profile 1': {}, 'A <B> & "C"': {} } },
    esc, t, tx: (...args) => esc(t(...args)), icons: {},
  }
  runInNewContext(launcherScript(handlers.map(node => node.getText()).join('\n')), state)
  const source = read('../src/profiles.ts')
  const keys = [...source.matchAll(/\btx?\('([^']+)'/g)].map(match => match[1])
  keys.push('Manage profiles', 'Choose the settings to use next time you play.')
  assert.equal(languages.length, 13)
  for (const code of ['en', ...languages]) {
    await setLanguage(code, null)
    if (code !== 'en') {
      for (const key of keys) assert.notEqual(t(key), key, code + ' ' + key)
    }
    const play = state.renderProfileSelect('play-profile')
    const settings = state.renderProfileControls()
    for (const html of [play, settings]) {
      assert.ok(html.includes('value="Default" selected>' + esc(t('Default')) + '</option>'))
      assert.ok(html.includes('value="Profile 1">' + esc(t('Profile {0}', 1)) + '</option>'))
      assert.ok(html.includes('value="">' + esc(t('New profile')) + '</option>'))
      assert.ok(html.includes(esc('A <B> & "C"')))
      assert.doesNotMatch(html, /<B>/)
    }
    for (const action of ['Import', 'Export', 'Rename', 'Delete', 'Save']) {
      assert.ok(settings.includes('aria-label="' + esc(t(action + ' profile')) + '"'))
    }
    assert.match(settings, /data-action="profile-delete"[^>]* disabled>/)
    assert.match(settings, /data-action="profile-rename"[^>]* disabled>/)
    assert.equal(state.profileError('invalid-profile'), t('Choose a valid profile JSON file up to 256 KiB.'))
    assert.equal(state.profileError('profile-root'), t('The profile must be a JSON object.'))
    assert.equal(state.profileError('profile-name'), t('Use a profile name of 1 to 40 characters.'))
    for (const message of [
      'Choose a folder outside the VODKA source tree',
      'Stop the current VODKA operation before installing runtimes',
      'The VODKA executable needs a parent directory',
    ]) {
      if (code !== 'en') assert.notEqual(t(message), message, code)
      assert.match(t(message), /VODKA/)
    }
    const error = state.profileError('profile-field:' + JSON.stringify([
      'invalid', 'settings.crowd_density', '"55%"', '"50%", "65%"',
    ]))
    for (const token of ['settings.crowd_density', '"55%"', '"50%", "65%"']) {
      assert.ok(error.includes(token), code + ' ' + error)
    }
    assert.doesNotMatch(error, /\{\d+\}|256 KiB/)
    assert.equal(state.profileError('profile-field:bad'), state.profileError('invalid-profile'))
  }
  await setLanguage('en', null)
})
