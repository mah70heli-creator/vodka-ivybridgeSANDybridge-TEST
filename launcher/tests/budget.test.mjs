import assert from 'node:assert/strict'
import { readFileSync, readdirSync } from 'node:fs'
import { registerHooks } from 'node:module'
import test from 'node:test'
import { runInNewContext } from 'node:vm'
import ts from 'typescript'
import { fitBadges, outputSize } from '../src/controls.ts'
import { launcherScript, modules, statements } from './launcher-source.mjs'

registerHooks({
  resolve(specifier, context, next) {
    return next(specifier === './controls' ? specifier + '.ts' : specifier, context)
  },
})
const { evaluateConfigFit, fitHardware, fitSignature, trimEdits, presetAdvice } = await import('../src/budget.ts')
const cases = JSON.parse(readFileSync(new URL('budget-cases.json', import.meta.url)))
const config = (launch = {}) => ({
  launch: { console: 'series-s', resolution: 'default', dlssPreset: 'default', dlssInt8: 'off', ...launch },
  paths: { dataDir: 'data' },
})
const ampere = { arch: 'ampere', vendorId: 0x10de, vramBytes: 8 * 2 ** 30 }
const stacked = {
  frame_rate: '60', ray_reconstruction: 'on', neural_rendering: 'on', frame_warp: 'on',
  frame_generation: '4x', upscaler_mode: 'native', texture_detail: 'full',
}

for (const c of cases) {
  test('Shared GPU case - ' + c.name, () => {
    const hw = { driverVersion: '1.0', gpu: c.gpu, arch: c.arch, vramBytes: c.gb * 2 ** 30 }
    const cfg = config(c.launch)
    const observation = c.observed && { schema: 1, gpu: c.gpu, driverVersion: '1.0', windows: 3, medianBudgetMb: c.observed }
    const fit = evaluateConfigFit(hw, cfg, c.settings, observation)
    assert.deepEqual(fit, evaluateConfigFit(hw, cfg, c.settings, observation))
    assert.equal(fit.verdict, c.verdict, c.gpu)
    assert.equal(fit.estimated_gb * 1024, c.estimate, c.gpu)
    assert.equal(fit.budget_gb * 1024, c.budget, c.gpu)
    assert.deepEqual(fit.flagged_controls, c.flagged, c.gpu)
    assert.deepEqual(fit.trim_actions.map(a => a.key), c.trim, c.gpu)
    assert.ok(fit.reasons.length <= 3)
    assert.equal(fit.reasons.length === 0, c.verdict === 'fits')
    assert.equal(fit.segments.reduce((sum, s) => sum + s.gb * 1024, 0), c.estimate)
    if (c.wineEstimate != null) {
      const wine = evaluateConfigFit(hw, { ...cfg, linux: { pins: {} } }, c.settings, observation)
      assert.equal(wine.estimated_gb * 1024, c.wineEstimate)
      assert.equal(wine.verdict, c.verdict)
    }
  })
}

test('trim and undo contain only affected controls and skip inactive features and pinned settings', () => {
  const cfg = config({ console: 'series-x', dlssPreset: 'M' })
  const values = Object.freeze({ ...stacked })
  const fit = evaluateConfigFit(ampere, cfg, values)
  assert.equal(fit.estimated_gb * 1024, 11076)
  assert.equal(fit.segments.find(s => s.id === 'neural_rendering').labelKey, 'Neural Rendering')
  assert.deepEqual(fit.trim_actions.map(a => a.key), [
    'neural_rendering', 'ray_reconstruction', 'frame_warp', 'dlssPreset', 'texture_detail', 'texture_detail', 'frame_generation', 'upscaler_mode',
  ])
  const { apply, undo } = trimEdits(cfg, values, fit.trim_actions)
  assert.deepEqual(apply.launch, { dlssPreset: 'default' })
  assert.deepEqual(undo.launch, { dlssPreset: 'M' })
  const after = evaluateConfigFit(ampere, config({ ...cfg.launch, ...apply.launch }), { ...values, ...apply.settings })
  assert.equal(after.verdict, 'tight')
  assert.deepEqual(after.trim_actions, [])
  assert.match(after.reasons[0].key, /Distant textures/)
  assert.deepEqual({ ...values, ...apply.settings, ...undo.settings }, values)
  for (const edit of [apply, undo]) assert.ok(!('frame_rate' in edit.settings))
  const linux = { ...cfg, linux: { pins: { frame_generation: '3x', upscaler_mode: 'quality' } } }
  const pinned = evaluateConfigFit(ampere, linux, values)
  assert.ok(!pinned.segments.some(s => s.id === 'neural_rendering'))
  assert.equal(pinned.segments.find(s => s.id === 'frame_generation').gb * 1024, 620)
  assert.ok(!pinned.trim_actions.some(a => a.key in linux.linux.pins))
  const off = evaluateConfigFit(ampere, cfg, { ...values, upscaler: 'off', frame_generation: 'off' })
  assert.deepEqual(off.trim_actions, [])
  const fallback = evaluateConfigFit(ampere, config({ resolution: '3840x2160' }), { upscaler_mode: 'native' })
  // Series S cannot use DLAA at 4K. The selector falls back to Quality.
  assert.equal(fallback.estimated_gb * 1024, 7022)
  assert.deepEqual(fallback, evaluateConfigFit(ampere, config({ resolution: '3840x2160' }), { upscaler_mode: 'quality' }))
  const disabled = evaluateConfigFit(ampere, cfg, { ...values, frame_generator: 'fsr' })
  assert.ok(!disabled.segments.some(s => s.id === 'frame_warp'))
})

test('Radeon estimates imported DLSS multi-frame settings as FSR 2x and preserves the observation signature', () => {
  const cfg = config()
  for (const [gpu, arch, gb] of [['RX 6600', 'rdna2', 8], ['RX 9070 XT', 'rdna4', 16]]) {
    const hw = { gpu, arch, vendorId: 0x1002, vramBytes: gb * 2 ** 30, driverVersion: '1.0' }
    const fsr = evaluateConfigFit(hw, cfg, { frame_generator: 'fsr', frame_generation: '2x' })
    for (const multiplier of ['3x', '4x']) {
      const saved = Object.freeze({ frame_generator: 'dlss', frame_generation: multiplier })
      const fields = JSON.parse(fitSignature(hw, cfg, saved)).at(-1)
      assert.equal(fields.frameGenerator, 'dlss')
      assert.equal(fields.frameGeneration, multiplier)
      const observed = { ...fields, schema: 1, gpu, driverVersion: hw.driverVersion, windows: 3 }
      const fit = evaluateConfigFit(hw, cfg, saved, observed)
      assert.equal(fit.observed, observed)
      assert.equal(fit.estimated_gb, fsr.estimated_gb)
      assert.deepEqual(fit.segments, fsr.segments)
    }
  }
})

test('manual streaming estimates use pager Auto by physical size, available budget and Wine policy', () => {
  for (const [gb, budget, linux, streamBudget, delta] of [
    [8, 7200, false, 3600, 0], [8, 7600, false, 3600, 0], [8, 6800, false, 3400, 0],
    [8, 6801, false, 3405, 1], [10, 7200, false, 3977, 0], [12, 7200, false, 3600, -113],
    [0, 7200, false, 3600, 0], [0, 11000, false, 3977, 0],
    [8, 7200, true, 2400, 0], [8, 7200, true, 3600, 360], [12, 11000, true, 3000, 0],
    [8, 10000, true, 2730, 0], [8, 7201, true, 2405, 1],
  ]) {
    const hw = { ...ampere, gpu: 'RTX', driverVersion: '1', vramBytes: gb * 2 ** 30 }
    const observation = { schema: 1, windows: 3, gpu: hw.gpu, driverVersion: '1', medianBudgetMb: budget }
    const cfg = config()
    if (linux) cfg.linux = { pins: {} }
    const auto = evaluateConfigFit(hw, cfg, {}, observation)
    cfg.launch.streamBudget = streamBudget
    const manual = evaluateConfigFit(hw, cfg, {}, observation)
    assert.equal((manual.estimated_gb - auto.estimated_gb) * 1024, delta, JSON.stringify({ gb, budget, linux, streamBudget }))
  }
})

test('the pool split, override rounding and render scales use integer MiB', () => {
  const card = { ...ampere, vramBytes: 12 * 2 ** 30 }
  const cost = (options, settings) => evaluateConfigFit(card, config(options), settings).estimated_gb * 1024
  assert.equal(cost({ cardBudget: 10239 }, {}), 5650)
  assert.equal(cost({ cardBudget: 10240 }, {}), 6150)
  assert.equal(cost({ cardBudget: 10240, keptMipsMb: 416 }, {}), 6141)
  assert.equal(cost({ cardBudget: 10240, streamBudget: 3972 }, {}), 6148)
  assert.equal(cost({}, { upscaler: 'off', scaling_mode: '1/1' }), 6450)
  for (const [scale, delta] of [['100%', 420], ['75%', 350], ['50%', 300], ['25%', 270]]) {
    assert.equal(cost({}, { neural_rendering: 'on', neural_rendering_scale: scale }), 6150 + delta)
  }
  for (const upscaler of ['dlss', 'fsr', 'xess']) {
    assert.equal(cost({}, { upscaler, upscaler_mode: 'ultra performance' }), 5970)
    assert.equal(cost({}, { upscaler, upscaler_mode: 'native' }), upscaler === 'dlss' ? 6450 : 6150)
  }
})

test('unavailable Native uses Quality in the estimate, including Linux overrides, without changing the preference', () => {
  const amd = { ...ampere, vendorId: 0x1002, arch: 'rdna3' }
  for (const gpu of [amd, ampere]) {
    for (const upscaler of ['fsr', 'xess', 'default', 'dlss']) {
      const values = Object.freeze({ upscaler, upscaler_mode: 'native' })
      const cfg = config()
      const allowed = gpu === ampere && ['default', 'dlss'].includes(upscaler)
      const quality = evaluateConfigFit(gpu, cfg, { upscaler, upscaler_mode: 'quality' })
      const fit = evaluateConfigFit(gpu, cfg, values)
      assert.equal(fit.estimated_gb > quality.estimated_gb, allowed)
      if (!allowed) assert.deepEqual(fit, quality)
      assert.deepEqual(evaluateConfigFit(gpu, { ...cfg, linux: { pins: values } }, {}), fit)
    }
  }
})

test('badges follow the selected profile, default output size and experimental preset', () => {
  const { launch } = config()
  assert.deepEqual(fitBadges('resolution', launch), [])
  assert.deepEqual(fitBadges('console', launch), [])
  assert.deepEqual(fitBadges('dlssPreset', launch), [])
  assert.deepEqual(fitBadges('frame_warp', launch), ['Experimental'])
  assert.deepEqual(fitBadges('frame_generation', launch), ['Heavy VRAM'])
  for (const key of ['ray_reconstruction', 'neural_rendering']) {
    assert.deepEqual(fitBadges(key, launch), ['Experimental', 'Heavy VRAM'])
  }
  launch.console = 'series-x'
  for (const key of ['resolution', 'console']) assert.deepEqual(fitBadges(key, launch), ['Heavy VRAM'])
  for (const dlssPreset of ['L', 'M']) assert.deepEqual(fitBadges('dlssPreset', { ...launch, dlssPreset }), ['Experimental'])
})

// Run the real hint, meter and preset writer with the same host boundaries as Play.
const view = modules.find(file => file.fileName === 'vram-fit.ts')
const presets = modules.find(file => file.fileName === 'graphics-presets.ts')
const graphics = presets.statements.filter(node => !ts.isImportDeclaration(node))
const profileHandlers = statements.filter(node => ts.isFunctionDeclaration(node) &&
  ['profileEditBlocked', 'editProfile', 'profileError', 'isBusyProcess', 'applySetupFix', 'recommendedPreset'].includes(node.name?.text))
const script = launcherScript([...view.statements.filter(node => !ts.isImportDeclaration(node)), ...graphics, ...profileHandlers]
  .map(node => node.getText().replace(/^export /, '')).join('\n'))

function fixture() {
  const app = {
    config: config({ console: 'series-x', dlssPreset: 'M' }), hardware: ampere, hardwarePending: false,
    isNvidiaGpu: () => true, dlssFgStackState: () => ({}), t: String, refreshSettingsViewPreservingFocus() {},
    settingValue: key => app.pendingSettingWrites[key] ?? app.values[key] ?? 'default',
    settingsLoaded: true, values: { ...stacked }, pendingSettingWrites: {}, writes: [], evaluateConfigFit, trimEdits, fitHardware, fitSignature,
    tx: (key, ...params) => key.replace(/\{(\d+)\}/g, (_, index) => params[index]), icons: { close: 'X' },
    getLanguage: () => 'en', updateQuickGraphics() {}, saveConfig: async () => {},
    flushSettingWrites() { app.writes.push(app.pendingSettingWrites); app.pendingSettingWrites = {} },
  }
  runInNewContext(script, app)
  return app
}

test('the VRAM card holds the over-budget warning and compute advice, the headline only the trim', () => {
  const app = fixture()
  app.values.ray_reconstruction = 'off'
  const fit = app.currentFit()
  assert.equal(fit.verdict, 'over')
  assert.equal(fit.reasons[1].key, presetAdvice)
  assert.match(app.renderFitBar(fit), /Likely too much.*Try preset K/s)
  assert.match(app.renderFitHint(fit), /trim-fit/)
  assert.doesNotMatch(app.renderFitHint(fit), /Likely too much/)
})

test('the VRAM card lists what uses VRAM biggest first and opens only on request', () => {
  const app = fixture()
  const fit = app.currentFit()
  const bar = app.renderFitBar(fit)
  assert.match(bar, /aria-expanded="false"[^]*id="vram-uses" hidden/)
  assert.match(app.renderFitBar(fit, true), /aria-expanded="true"[^]*id="vram-uses">/)
  const sizes = [...bar.matchAll(/data-use="[^"]+">\s*<span>[^<]+<\/span> <bdi>([\d.]+) GB/g)].map(m => Number(m[1]))
  assert.equal(sizes.length, fit.segments.filter(part => part.id !== 'proDetail').length)
  assert.deepEqual(sizes, [...sizes].sort((a, b) => b - a))
})

test('a partial trim leaves the warning in the meter and the confirmation with Undo in the hint', () => {
  const app = fixture()
  app.config = config({ cardBudget: 5000 })
  app.values = { frame_generation: '2x' }
  app.handleFitAction('trim-fit')
  assert.match(app.renderFitBar(app.currentFit()), /Likely too much/)
  assert.match(app.renderFitHint(), /Graphics settings trimmed\..*undo-fit/s)
  assert.doesNotMatch(app.renderFitHint(), /trim-fit/)
  assert.doesNotMatch(app.renderFitHint(), /Likely too much/)
})

test('an untouched partial tier trim keeps Undo even with more granular trims available', () => {
  const app = fixture()
  app.config = config({ resolution: '3840x2160', cardBudget: 5000 })
  app.values = {}
  app.applyGraphicsPreset('quality')
  app.handleFitAction('trim-fit')
  const fit = app.currentFit()
  assert.equal(fit.verdict, 'over')
  assert.ok(fit.trim_actions.length)
  assert.match(app.renderFitHint(), /undo-fit/)
  assert.doesNotMatch(app.renderFitHint(), /trim-fit/)
  const writes = app.writes.length
  app.handleFitAction('trim-fit')
  assert.equal(app.writes.length, writes)
})

test('a new over-budget edit offers a second trim and Undo restores only that trim', () => {
  const app = fixture()
  app.handleFitAction('trim-fit')
  assert.equal(app.currentFit().verdict, 'tight')
  assert.match(app.renderFitHint(), /undo-fit/)
  app.values.neural_rendering = 'on'
  assert.equal(app.currentFit().verdict, 'over')
  const before = structuredClone(app.values)
  assert.match(app.renderFitHint(), /trim-fit/)
  app.handleFitAction('trim-fit')
  assert.notEqual(app.currentFit().verdict, 'over')
  assert.match(app.renderFitHint(), /undo-fit/)
  app.handleFitAction('undo-fit')
  assert.deepEqual(app.values, before)
})

test('changing console after a Pro trim discards all Pro detail Undo fields', async () => {
  for (const recommended of [true, false]) {
    const app = fixture()
    app.values = {}
    app.config = config({ resolution: '2560x1440' })
    app.applyConsoleProfile('ps5-pro')
    app.applyGraphicsPreset('quality')
    app.handleFitAction('trim-fit')
    assert.equal(app.activeConsoleProfile(), 'series-x')
    assert.match(app.renderFitHint(), /undo-fit/)
    if (recommended) {
      app.tab = 'System'
      app.setupResults = {}
      app.renderPane = () => {}
      assert.equal(await app.applySetupFix('preset'), true)
    } else app.config.launch.console = 'series-s'
    assert.equal(app.activeConsoleProfile(), 'series-s')
    assert.doesNotMatch(app.renderFitHint(), /undo-fit/)
    const writes = app.writes.length
    app.handleFitAction('undo-fit')
    assert.equal(app.writes.length, writes)
    assert.equal(app.settingValue('bvh_quality'), 'default')
  }
})

test('only over offers a trim and never from temporary startup values', () => {
  const app = fixture()
  assert.match(app.renderFitHint(), /trim-fit/)
  app.hardwarePending = true
  assert.equal(app.renderFitHint(), '')
  app.hardwarePending = false
  app.settingsLoaded = false
  app.values = {}
  assert.equal(app.renderFitHint(), '')
  app.handleFitAction('trim-fit')
  assert.equal(app.writes.length, 0)
  app.values = { ...stacked }
  app.settingsLoaded = true
  app.values.frame_rate = '40'
  assert.match(app.renderFitHint(), /trim-fit/)
  app.values.frame_generation = '3x'
  assert.match(app.renderFitHint(), /trim-fit/)
  app.values.frame_generation = '4x'
  assert.match(app.renderFitHint(), /trim-fit/)
  app.config = config({ dlssPreset: 'M' })
  app.values = {}
  assert.equal(app.renderFitHint(), '')
  assert.match(app.renderFitBar(app.currentFit()), /Try preset K/)
  for (const vramBytes of [0, null, undefined]) {
    app.hardware = { ...ampere, vramBytes }
    const fit = app.currentFit()
    assert.equal(fit.verdict, 'fits')
    assert.deepEqual(fit.reasons, [])
    assert.equal(app.renderFitBar(fit), '')
    assert.equal(app.renderFitHint(), '')
  }
  app.hardware = { arch: 'blackwell', vramBytes: 16 * 2 ** 30 }
  app.values = { ...stacked }
  assert.equal(app.renderFitHint(), '')
  const bar = app.renderFitBar(app.currentFit())
  assert.match(bar, /fit-meter fits/)
  assert.match(bar, /Approx. VRAM fit/)
  assert.match(bar, /Ray Reconstruction/)
  assert.match(bar, /Fits. Full texture detail./)
})

test('one click trim and Undo preserve intervening FPS and frame generation edits', () => {
  const app = fixture()
  const original = structuredClone(app.config)
  app.handleFitAction('trim-fit')
  assert.match(app.renderFitHint(), /undo-fit/)
  app.hardware = undefined
  assert.equal(app.renderFitHint(), '')
  app.hardware = ampere
  assert.equal(app.currentFit().verdict, 'tight')
  assert.equal(app.config.launch.console, 'series-x')
  app.values.frame_rate = '40'
  app.handleFitAction('undo-fit')
  assert.deepEqual(app.config, original)
  assert.deepEqual(app.values, { ...stacked, frame_rate: '40' })
  assert.equal(app.writes.length, 2)
  assert.ok(app.writes.every(batch => !('frame_rate' in batch)))
  app.handleFitAction('trim-fit')
  app.values.frame_generation = '2x'
  assert.match(app.renderFitHint(), /undo-fit/)
  app.handleFitAction('undo-fit')
  assert.deepEqual(app.values, { ...stacked, frame_rate: '40', frame_generation: '2x' })
  assert.ok(!('frame_generation' in app.writes.at(-1)))
})

test('trim clears INT8 on the launch config, undo restores it', () => {
  const app = fixture()
  app.config = config({ console: 'series-x', dlssInt8: 'm-perf' })
  app.values = { ray_reconstruction: 'on' }
  app.config.launch.dlssInt8 = 'm-int8'
  assert.match(app.renderFitHint(), /trim-fit/)
  app.handleFitAction('trim-fit')
  assert.equal(app.config.launch.dlssInt8, 'off')
  assert.deepEqual({ ...app.writes.at(-1) }, { ray_reconstruction: 'off' })
  assert.equal(app.currentFit().verdict, 'tight')
  app.handleFitAction('undo-fit')
  assert.equal(app.config.launch.dlssInt8, 'm-int8')
  assert.equal(app.values.ray_reconstruction, 'on')
})

test('editing a trimmed launch option preserves that edit while Undo still restores RR', () => {
  const app = fixture()
  app.config = config({ console: 'series-x', dlssInt8: 'm-int8' })
  app.values = { ray_reconstruction: 'on' }
  app.handleFitAction('trim-fit')
  assert.equal(app.config.launch.dlssInt8, 'off')
  app.config.launch.dlssInt8 = 'l-perf'
  app.handleFitAction('undo-fit')
  assert.equal(app.config.launch.dlssInt8, 'l-perf')
  assert.equal(app.values.ray_reconstruction, 'on')
})

test('trim restores inherited texture detail and never offers a no-op at a low cap', () => {
  const app = fixture()
  app.config = config({ cardBudget: 5350 })
  app.values = { frame_rate: '120' }
  assert.equal(app.currentFit().verdict, 'over')
  app.handleFitAction('trim-fit')
  assert.equal(app.values.texture_detail, '2 levels down')
  app.handleFitAction('undo-fit')
  assert.deepEqual(app.values, { frame_rate: '120' })
  assert.equal(app.writes.at(-1).texture_detail, 'default')
  app.config.launch.cardBudget = 5000
  app.values.texture_detail = '2 levels down'
  app.values.upscaler_mode = 'performance'
  assert.equal(app.currentFit().verdict, 'over')
  assert.equal(app.renderFitHint(), '')
})

test('only a matching run narrows the range and reports pressure', () => {
  const app = fixture()
  app.config = config()
  app.values = {}
  app.hardware = { ...ampere, gpu: 'RTX 3070', driverVersion: '1.2' }
  const bar = () => app.renderFitBar(app.currentFit())
  assert.match(bar(), /About 5\.2-5\.8 GB of ~7\.0 GB/)
  const fields = JSON.parse(fitSignature(app.hardware, app.config, {})).at(-1)
  app.vramObserved = { ...fields, schema: 1, windows: 3, gpu: 'RTX 3070', driverVersion: '1.2',
    peakUsedMb: 6144, medianBudgetMb: 6900, maxPressureLevel: 1, overTargetSamples: 1, totalSamples: 100 }
  assert.match(bar(), /About 5\.4-5\.7 GB of ~6\.7 GB/)
  assert.match(bar(), /Last run: 6\.0 GB peak of 6\.7 GB \(no memory slowdowns\)/)
  app.vramObserved.overTargetSamples++
  assert.match(bar(), /memory pressure seen/)
  app.vramObserved.overTargetSamples = 0
  app.vramObserved.maxPressureLevel++
  assert.match(bar(), /memory pressure seen/)
  for (const key of ['texture_detail', 'bvh_quality', 'vehicle_max_texture_quality', 'neural_rendering_scale', 'scaling_mode']) {
    app.values[key] = 'changed'
    assert.doesNotMatch(bar(), /Last run/)
    assert.equal(app.currentFit().budget_gb * 1024, 6900)
    delete app.values[key]
  }
  for (const key of ['streamBudget', 'keptMipsMb', 'cardBudget']) {
    app.config.launch[key] = 6200
    assert.doesNotMatch(bar(), /Last run/)
    delete app.config.launch[key]
  }
  app.vramObserved.driverVersion = 'old'
  assert.doesNotMatch(bar(), /Last run/)
  assert.equal(app.currentFit().budget_gb * 1024, 7209)
})

test('VRAM labels and all structured reasons are translated across the 13 catalogs', async () => {
  const locales = new URL('../src/locales/', import.meta.url)
  const files = readdirSync(locales).filter(file => file.endsWith('.ts'))
  assert.equal(files.length, 13)
  const keys = ['Approx. VRAM fit', 'About {0}-{1} GB of ~{2} GB', 'Heavy VRAM', 'Experimental', 'Trim to fit', 'Undo',
    'Graphics settings trimmed.', 'Dismiss', presetAdvice,
    'Fits.', 'Fits. Full texture detail.', 'Fits. Distant textures may soften in busy areas.', 'PS5 Pro detail',
    'Likely too much for this GPU. Expect stutter or softer textures.',
    'Last run: {0} GB peak of {1} GB (no memory slowdowns)', 'Last run: {0} GB peak of {1} GB (memory pressure seen)',
    ...fixture().currentFit().segments.slice(1).map(s => s.labelKey)]
  for (const file of files) {
    const { default: catalog } = await import(new URL(file, locales))
    for (const key of keys) {
      assert.ok(catalog[key]?.trim(), file + ' ' + key)
      assert.deepEqual(catalog[key].match(/\{\d+\}/g)?.sort(), key.match(/\{\d+\}/g)?.sort())
    }
  }
})

test('profile operations refresh fit and drop Trim Undo even for identical settings', async () => {
  for (const kind of ['select', 'create', 'import', 'delete']) {
    const app = fixture()
    app.handleFitAction('trim-fit')
    assert.match(app.renderFitHint(), /undo-fit/)
    const next = { ...structuredClone(app.config), activeProfile: kind === 'delete' ? 'Default' : 'New' }
    const values = { ...app.values }
    const calls = []
    Object.assign(app, {
      boot: {}, settingsRequest: 7, settingsLoaded: false,
      updateChrome() {}, el() {}, document: { querySelectorAll: () => [] },
      flushPendingWrites: async () => { calls.push('flush') },
      invoke: async command => { calls.push(command); return [next, values] },
      setNotice(message) { assert.equal(message, undefined) },
      renderPane() {
        calls.push('render')
        app.bar = app.renderFitBar(app.currentFit())
        app.hint = app.renderFitHint()
      },
    })
    await app.editProfile({ kind, name: 'New' })
    assert.deepEqual(calls, ['flush', 'edit_profile', 'render'])
    assert.equal(app.settingsRequest, 8)
    assert.equal(app.config, next)
    assert.equal(app.values, values)
    assert.match(app.bar, /Approx. VRAM fit/)
    assert.doesNotMatch(app.hint, /undo-fit/)
    app.handleFitAction('undo-fit')
    assert.equal(app.writes.length, 1)
  }
})

test('Auto uses monitor pixels, prefers matching aspect, and feeds the same budget as explicit output', () => {
  for (const [displayWidth, displayHeight, s, x] of [
    [undefined, undefined, '1920x1080', '3840x2160'],
    [3840, 2400, '1920x1200', '3840x2400'],
    [3840, 2160, '2560x1440', '3840x2160'],
    [3440, 1440, '2560x1440', '3440x1440'],
    [2880, 1800, '1920x1200', '2560x1600'],
    [1366, 768, '1280x720', '1280x720'],
    [1024, 600, '1280x720', '1280x720'],
  ]) {
    const hw = { ...ampere, displayWidth, displayHeight }
    for (const [console, resolution] of [['series-s', s], ['series-x', x]]) {
      assert.equal(outputSize(console, 'default', hw), resolution)
      assert.equal(outputSize(console, '3840x2400', hw), '3840x2400')
      assert.deepEqual(evaluateConfigFit(hw, config({ console }), {}), evaluateConfigFit(hw, config({ console, resolution }), {}))
    }
  }
})

test('Auto with Ultrawide shows and budgets the native display size', () => {
  for (const [displayWidth, displayHeight, s, x] of [
    [3840, 1600, '2560x1440', '3440x1440'],
    [5120, 2160, '2560x1440', '3840x2160'],
    [5120, 1440, '2560x1440', '3440x1440'],
    [3440, 1440, '2560x1440', '3440x1440'],
    [2560, 1080, '1920x1080', '1920x1080'],
    [1920, 1080, '1920x1080', '1920x1080'],
  ]) {
    const hw = { ...ampere, displayWidth, displayHeight }
    const native = `${displayWidth}x${displayHeight}`
    for (const [console, clamped] of [['series-s', s], ['series-x', x]]) {
      assert.equal(outputSize(console, 'default', hw), clamped)
      assert.equal(outputSize(console, 'default', hw, true), native)
      assert.equal(outputSize(console, '2560x1440', hw, true), '2560x1440')
      for (const [ultrawide, resolution] of [[true, native], [false, clamped]]) {
        assert.deepEqual(evaluateConfigFit(hw, config({ console, ultrawide }), {}),
          evaluateConfigFit(hw, config({ console, ultrawide, resolution }), {}))
        assert.deepEqual(fitBadges('resolution', { console, ultrawide, resolution: 'default' }, hw),
          fitBadges('resolution', { console, ultrawide, resolution }, hw))
      }
    }
  }
  // Without a usable display size the game keeps its standard choice.
  for (const display of [undefined, { displayWidth: 7681, displayHeight: 2160 }, { displayWidth: 5120, displayHeight: 4321 },
    { displayWidth: 639, displayHeight: 360 }, { displayWidth: 640, displayHeight: 359 }]) {
    assert.equal(outputSize('series-x', 'default', display, true), outputSize('series-x', 'default', display))
  }
})

test('Series S at Max FPS still offers granular Trim and Undo when over budget', () => {
  const app = fixture()
  app.config = config()
  app.config.launch.cardBudget = 6100
  app.values = { neural_rendering: 'on', ray_reconstruction: 'on' }
  app.applyGraphicsPreset('max-fps')
  const original = { ...app.values }
  assert.equal(app.currentFit().verdict, 'over')
  assert.match(app.renderFitHint(), /trim-fit/)
  app.handleFitAction('trim-fit')
  assert.deepEqual({ ...app.writes.at(-1) }, { neural_rendering: 'off' })
  assert.notEqual(app.currentFit().verdict, 'over')
  assert.equal(app.activeConsoleProfile(), 'series-s')
  assert.equal(app.graphicsPresets().find(app.matchesPreset).id, 'max-fps')
  assert.match(app.renderFitHint(), /undo-fit/)
  app.handleFitAction('undo-fit')
  assert.deepEqual(app.values, original)
  assert.equal(app.currentFit().verdict, 'over')
})

test('tier Undo skips manual draw, LOD, crowd and traffic edits, including pending writes', () => {
  const app = fixture()
  app.values = {}
  app.config = config({ resolution: '3840x2160' })
  app.applyConsoleProfile('ps5-pro')
  app.applyGraphicsPreset('quality')
  app.handleFitAction('trim-fit')
  assert.equal(app.graphicsPresets().find(app.matchesPreset).id, 'max-fps')
  const edits = { lod_scale: '75%', crowd_density: '50%', traffic_density: '75%' }
  Object.assign(app.values, edits)
  app.pendingSettingWrites.draw_scale = '80%'
  assert.match(app.renderFitHint(), /undo-fit/)
  app.handleFitAction('undo-fit')
  assert.equal(app.activeConsoleProfile(), 'ps5-pro')
  assert.equal(app.values.texture_detail, 'full')
  assert.equal(app.values.upscaler_mode, 'quality')
  assert.equal(app.writes.at(-1).draw_scale, '80%')
  for (const [key, value] of Object.entries(edits)) {
    assert.equal(app.values[key], value)
    assert.ok(!(key in app.writes.at(-1)))
  }
})

test('Undo disappears after all actual trim changes are replaced, even if the tier wrote unchanged defaults', () => {
  const app = fixture()
  app.values = {}
  app.config = config({ resolution: '3840x2160', cardBudget: 6900 })
  app.applyGraphicsPreset('quality')
  const original = { ...app.values }
  app.handleFitAction('trim-fit')
  assert.match(app.renderFitHint(), /undo-fit/)
  app.values = original
  assert.doesNotMatch(app.renderFitHint(), /undo-fit/)
  app.handleFitAction('undo-fit')
  assert.equal(app.writes.length, 2)
})

test('Trim simulates whole profile and tier steps and restores both with one Undo', () => {
  for (const [gb, resolution, profile, tier] of [
    [9, 'default', 'series-x', 'quality'],
    [8, 'default', 'series-s', 'quality'],
    [8, '3840x2160', 'series-s', 'max-fps'],
  ]) {
    const app = fixture()
    app.values = {}
    app.config = config({ resolution, useMfgUnlocker: false })
    app.hardware = { ...ampere, vramBytes: 12 * 2 ** 30 }
    app.applyConsoleProfile('ps5-pro')
    app.applyGraphicsPreset('quality')
    app.hardware = { ...ampere, vramBytes: gb * 2 ** 30 }
    assert.equal(app.currentFit().verdict, 'over')
    app.handleFitAction('trim-fit')
    assert.equal(app.activeConsoleProfile(), profile)
    assert.equal(app.graphicsPresets().find(app.matchesPreset).id, tier)
    assert.equal(app.writes.length, 3)
    assert.notEqual(app.currentFit().verdict, 'over')
    assert.equal(app.config.launch.resolution, resolution)
    assert.equal(app.values.frame_generation, '2x')
    assert.equal(app.presetHistory()?.undo, undefined)
    assert.match(app.renderFitHint(), /Graphics settings trimmed\..*undo-fit/s)
    app.handleFitAction('undo-fit')
    assert.doesNotMatch(app.renderFitHint(), /undo-fit/)
    assert.equal(app.activeConsoleProfile(), 'ps5-pro')
    assert.equal(app.graphicsPresets().find(app.matchesPreset).id, 'quality')
    assert.equal(app.values.tree_tessellation_enabled, 'off')
  }
})
