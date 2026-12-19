import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'
import { runInNewContext } from 'node:vm'
import ts from 'typescript'
import { launcherScript, modules, statements } from './launcher-source.mjs'
import { defaultUpscalerMode, launchFields, outputSize, segmentedTitleControls } from '../src/controls.ts'

const source = modules.find(m => m.fileName === 'graphics-presets.ts')
const names = ['runtimeInstallStatus', 'runtimePercent', 'drawRuntimeProgress', 'frameGenProvider', 'warnNeuralRendering', 'launchHook', 'selectedLaunchHook', 'unlockerRelevant', 'selectedFrameGenProvider', 'neuralRenderingWarning', 'settingValue', 'dlssFgStackState', 'renderPresetRow', 'graphicsSummary',
  'applySetupFix', 'recommendedPreset', 'frameGenerationOptions', 'frameGeneratorNotes', 'selectedRuntimes', 'runtimePlan', 'vendor', 'isTitleModified',
  'renderConsoleProfileControl', 'renderChoices', 'renderSegmentedHtml', 'renderLaunchFieldRow', 'fields',
  'displayChoice', 'renderPlayProfiles', 'renderDlssRuntimeCallouts', 'defaultResolutionLabel', 'formatChoiceLabel']
const nodes = [
  ...source.statements.filter(node => !ts.isImportDeclaration(node)),
  ...statements.filter(node => ts.isFunctionDeclaration(node) && names.includes(node.name?.text) ||
    ts.isVariableStatement(node) && node.declarationList.declarations[0].name.getText() === 'TITLE_CASE'),
]
const script = launcherScript(nodes.map(node => node.getText().replace(/^export /, '')).join('\n'))
const title = readFileSync(new URL('../../crates/larp-game/src/settings.rs', import.meta.url), 'utf8')
const advanced = [...title.matchAll(/untested\("([^"]+)".*/g)]
const t = (text, ...args) => text.replace(/\{(\d+)\}/g, (_, i) => args[i])

function fixture(arch = 'ampere') {
  const app = {
    config: { activeProfile: 'Default', profiles: {}, launch: { console: 'series-s', resolution: 'default',
      useMfgUnlocker: false, dlssInt8: 'off' }, paths: { dataDir: 'data', larpExe: 'test' } },
    settingsLoaded: true, hardwarePending: false, hardware: { arch, vramBytes: 12 * 2 ** 30, displayWidth: 1920, displayHeight: 1080 },
    definitions: new Map(advanced.map(([, key]) => [key, { key, advanced: true }])),
    values: { frame_rate: '40', motion_blur: 'on', depth_of_field: 'off', hdr: 'on', gamma: '10', panel_scale: '75%' },
    hdrSliderFields: [], writes: [], pendingSettingWrites: {}, packages: [], runtimesChecked: true,
    t, tx: t, listSeparator: () => ', ', esc: String, icons: {}, launchFields, consoleField: launchFields.find(f => f.key === 'console'),
    isLaunchModified: () => false, defaultUpscalerMode, outputSize, segmentedTitleControls,
    isNvidiaGpu: () => arch !== 'rdna3', isBusyProcess: () => false, getFieldDimState: () => ({ disabled: false }),
    renderFitHint: () => '', renderResolutionSelectHtml: () => app.defaultResolutionLabel(),
    renderProfileSelect: () => '<select>',
    forkDefaultProfile() { app.config.activeProfile = 'Mine' },
    refreshSettingsViewPreservingFocus() {}, saveConfig: async () => {},
    flushSettingWrites() { app.writes.push(app.pendingSettingWrites); app.pendingSettingWrites = {} },
  }
  runInNewContext(script, app)
  return app
}

test('all four graphics tiers preserve the console profile and personal choices on both vendors', () => {
  for (const arch of ['blackwell', 'rdna3']) {
    const app = fixture(arch)
    app.packages = [{ id: 'streamline', status: 'Verified' }]
    const personal = { ...app.values }
    const nvidia = arch === 'blackwell'
    app.applyConsoleProfile('ps5-pro')
    assert.equal(app.activeConsoleProfile(), 'ps5-pro')
    assert.equal(app.config.launch.console, 'series-x')
    assert.match(app.graphicsSummary(), /^PS5 Pro/)
    const pro = app.writes[0]
    assert.equal(pro.tree_tessellation_enabled, 'off')
    assert.equal(pro.bvh_quality, 'ultra')
    assert.equal(pro.ray_reconstruction, nvidia ? 'on' : 'default')
    assert.equal(pro.reflex, nvidia ? 'boost' : 'default')
    assert.equal(app.experimentalOverrides().length, 0)
    for (const [key, value] of Object.entries(pro)) {
      const line = advanced.find(([, name]) => key === name)?.[0]
      if (!line) {
        assert.ok(title.includes('key: "' + key + '"'), key)
        continue
      }
      if (value === 'default') continue
      const table = line.match(/, (QUALITY|SWITCH), When::/)?.[1]
      const choices = table ? title.split('const ' + table + ':')[1].split('];')[0] : line
      assert.ok(choices.includes('c("' + value + '",'), key + '=' + value)
    }
    for (const key of ['desired_fps', 'graphics_quality_preset', 'first_person', 'resolution', ...Object.keys(personal)]) {
      assert.ok(!(key in pro), key)
    }
    assert.equal(app.graphicsPresets().length, 4)
    for (const [id, mode, draw, density] of [
      ['max-fps', 'performance', '50%', '40%'], ['performance', 'balanced', '70%', '50%'],
      ['balanced', 'quality', '80%', '75%'], ['quality', 'quality', '100%', '100%'],
    ]) {
      app.values.lod_scale = '0.25'
      app.applyGraphicsPreset(id)
      const batch = app.writes.at(-1)
      assert.deepEqual(Object.keys(batch).sort(), Object.keys(app.writes[1]).sort())
      for (const key of Object.keys(pro)) {
        assert.ok(!(key in batch), key)
        assert.equal(app.settingValue(key), pro[key])
      }
      assert.equal(batch.draw_scale, draw)
      assert.equal(batch.lod_scale, 'default')
      assert.equal(batch.crowd_density, density)
      assert.equal(batch.traffic_density, density)
      assert.equal(batch.texture_detail, id === 'max-fps' ? '1 level down' : 'full')
      assert.equal(batch.upscaler_mode, mode)
      assert.equal(batch.upscaler, nvidia ? 'dlss' : 'fsr')
      assert.equal(batch.frame_generator, batch.upscaler)
      assert.equal(batch.frame_generation, '2x')
      assert.equal(app.activeConsoleProfile(), 'ps5-pro')
      assert.equal(app.config.launch.resolution, 'default')
      for (const [key, value] of Object.entries(personal)) assert.equal(app.values[key], value)
      assert.equal(app.graphicsPresets().find(app.matchesPreset).id, id)
    }
    assert.equal(app.writes.length, 5)
    for (const id of ['series-x', 'series-s']) {
      assert.equal(app.activeConsoleProfile(), 'ps5-pro')
      app.applyConsoleProfile(id)
      const reset = app.writes.at(-1)
      assert.deepEqual(Object.keys(reset).sort(), Object.keys(pro).sort())
      for (const [key, value] of Object.entries(reset)) {
        assert.equal(value, key === 'reflex' && nvidia ? 'on' : 'default', key)
      }
      assert.equal(app.activeConsoleProfile(), id)
      assert.equal(app.graphicsPresets().find(app.matchesPreset).id, 'quality')
      app.undoGraphicsPreset()
      assert.equal(app.activeConsoleProfile(), 'ps5-pro')
    }
  }
})

test('Series S and X switches and Undo only change the console, preserving custom detail, RR and Reflex', () => {
  const app = fixture()
  Object.assign(app.values, {
    bvh_quality: 'high', tree_tessellation_enabled: 'on', ray_reconstruction: 'on', reflex: 'boost',
  })
  const values = { ...app.values }
  const launch = { ...app.config.launch }
  for (const console of ['series-x', 'series-s']) {
    app.applyConsoleProfile(console)
    assert.deepEqual(app.config.launch, { ...launch, console })
    assert.deepEqual(app.values, values)
  }
  app.values.reflex = 'off'
  app.undoGraphicsPreset()
  assert.equal(app.activeConsoleProfile(), 'series-x')
  assert.deepEqual(app.values, { ...values, reflex: 'off' })
  assert.equal(app.writes.length, 0)
})

test('downgrading customized Pro removes each unchanged override and preserves personal choices', () => {
  for (const id of ['series-x', 'series-s']) {
    const app = fixture()
    app.tab = 'Settings'
    app.applyConsoleProfile('ps5-pro')
    const pro = app.writes[0]
    const custom = { bvh_quality: 'high', reflex: 'off', ray_reconstruction: 'off' }
    Object.assign(app.values, custom)
    assert.equal(app.activeConsoleProfile(), 'ps5-pro')
    app.applyConsoleProfile(id)
    assert.equal(app.activeConsoleProfile(), id)
    for (const key of Object.keys(pro)) {
      assert.equal(app.settingValue(key), custom[key] ?? 'default', key)
      assert.equal(key in app.writes.at(-1), !(key in custom), key)
    }
    assert.doesNotMatch(app.fields(['console', 'preset']), /undo-preset/)
  }
})

test('Radeon treats imported DLSS generation as Auto, limits it to 2× and keeps the saved preference for Undo', () => {
  const app = fixture('rdna3')
  app.hardware.vendorId = 0x1002
  app.packages = ['fsr', 'streamline', 'mfg'].map(id => ({ id, status: 'Missing' }))
  Object.assign(app.values, { frame_generator: 'dlss', frame_generation: '4x', upscaler: 'off' })
  assert.equal(app.settingValue('frame_generator'), 'default')
  assert.equal(app.isTitleModified('frame_generator'), true)
  const options = app.frameGenerationOptions()
  assert.deepEqual(options.filter(o => o.disabled).map(o => o.value), ['3x', '4x'])
  const render = (key, choices) => app.renderSegmentedHtml('setting', key, app.settingValue(key), choices)
  assert.match(render('frame_generation', options), /data-seg-value="2x"\s+aria-checked="true"/)
  assert.match(render('frame_generator', segmentedTitleControls.frame_generator), /data-seg-value="default"\s+aria-checked="true"/)
  assert.deepEqual(Array.from(app.selectedRuntimes().recommended, pkg => pkg.id), ['fsr'])
  assert.match(app.frameGeneratorNotes('frame_generator').info[0], /FSR Frame Generation supports 2× only/)
  assert.equal(app.selectedFrameGenProvider(), 'none')
  app.applyGraphicsPreset('balanced')
  app.undoGraphicsPreset()
  assert.equal(app.values.frame_generator, 'dlss')
  assert.equal(app.values.frame_generation, '4x')
})

test('Recommended settings clear Pro when switching to Series S and preserve ordinary Series X tweaks', async () => {
  for (const pro of [true, false]) {
    const app = fixture()
    app.tab = 'System'
    app.setupResults = {}
    app.renderPane = () => {}
    let cleared = false
    app.clearTrimUndo = () => { cleared = true }
    app.applyConsoleProfile(pro ? 'ps5-pro' : 'series-x')
    if (!pro) Object.assign(app.values, { bvh_quality: 'high', ray_reconstruction: 'on', reflex: 'boost' })
    app.hardware.vramBytes = 8 * 2 ** 30
    assert.equal(await app.applySetupFix('preset'), true)
    assert.equal(cleared, true)
    assert.equal(app.activeConsoleProfile(), 'series-s')
    assert.equal(app.settingValue('bvh_quality'), pro ? 'default' : 'high')
    assert.equal(app.settingValue('ray_reconstruction'), pro ? 'default' : 'on')
    assert.equal(app.settingValue('reflex'), pro ? 'on' : 'boost')
    assert.equal(app.writes.length, pro ? 2 : 0)
    if (pro) assert.deepEqual(Object.keys(app.writes[1]).sort(), Object.keys(app.writes[0]).sort())
  }
})

test('smart 2x requires verified runtimes for older RTX, respects Linux pins and never unlocks Blackwell or AMD', () => {
  for (const arch of ['turing', 'ampere', 'ada', 'blackwell', 'rdna3']) {
    const app = fixture(arch)
    for (const status of ['Missing', 'Verified']) {
      app.packages = [{ id: 'streamline', status: 'Verified' }, { id: 'mfg', status }]
      const fg = app.smartFrameGeneration()
      const unlock = status === 'Verified' && ['turing', 'ampere'].includes(arch)
      assert.equal(fg.launch.useMfgUnlocker, unlock)
      assert.equal(fg.settings.frame_generator, unlock || ['ada', 'blackwell'].includes(arch) ? 'dlss' : 'fsr')
    }
    const off = app.smartFrameGeneration(false)
    assert.ok(!('useMfgUnlocker' in off.launch), 'turning frame generation off keeps the unlocker ready for F10')
    assert.equal(off.settings.frame_generation, 'default')
    app.config.linux = { pins: { upscaler: 'fsr', upscaler_mode: 'balanced', frame_generation: 'off' } }
    app.applyGraphicsPreset('quality')
    for (const key of Object.keys(app.config.linux.pins)) assert.ok(!(key in app.writes[0]))
    assert.equal(app.config.launch.useMfgUnlocker, false)
    assert.equal(app.graphicsPresets().find(app.matchesPreset).id, 'quality')
    assert.match(app.graphicsSummary(), /FSR Balanced.*1920×1080/)
  }
})

test('smart presets use Streamline and preserve neural rendering when choosing 2x', () => {
  for (const arch of ['turing', 'ampere', 'ada', 'blackwell', 'rdna3', 'unknown']) {
    const app = fixture(arch)
    app.values.neural_rendering = 'on'
    app.config.launch.useMfgUnlocker = true
    app.packages = [{ id: 'mfg', status: 'Verified' }]
    for (const mode of ['off', 'm-int8', 'auto-performance']) {
      app.config.launch.dlssInt8 = mode
      app.packages = app.packages.filter(pkg => pkg.id !== 'streamline')
      assert.equal(app.smartFrameGeneration().settings.frame_generator, 'fsr')
      app.packages.push({ id: 'streamline', status: 'Verified' })
      const native = ['ada', 'blackwell'].includes(arch)
      const int8 = ['turing', 'ampere'].includes(arch) && mode !== 'off'
      const fg = app.smartFrameGeneration()
      assert.equal(fg.settings.frame_generator, native || int8 ? 'dlss' : 'fsr', arch + mode)
      assert.equal(fg.settings.frame_generation, '2x')
      assert.equal(fg.launch.useMfgUnlocker, false)
      app.applyGraphicsPreset('balanced')
      assert.equal(app.config.launch.useMfgUnlocker, false)
      assert.equal(app.values.neural_rendering, 'on')
      assert.doesNotMatch(app.neuralRenderingWarning(), /openNR/)
    }
  }
})

test('Play warns about a manual DLSS conflict before launch and clears it at native 2x', () => {
  const app = fixture('ada')
  Object.assign(app.values, { neural_rendering: 'on', frame_generation: '3x' })
  assert.match(app.neuralRenderingWarning(), /role="note".*openNR.*GPU hang/s)
  app.values.frame_generation = '2x'
  app.config.launch.useMfgUnlocker = true
  assert.doesNotMatch(app.neuralRenderingWarning(), /openNR/)
})

test('Graphics shows the active preset, gated Pro and a profile-scoped one-step Undo', () => {
  const app = fixture()
  const html = app.fields(['preset','console'])
  assert.match(html, /Quality preset.*Console profile/s)
  assert.match(html, /data-profile="balanced"/)
  assert.doesNotMatch(app.renderPresetRow(), /aria-checked="true"/)
  assert.match(app.defaultResolutionLabel(), /Auto \(1920x1080\)/)
  const { displayWidth, displayHeight } = app.hardware
  Object.assign(app.hardware, { displayWidth: 3840, displayHeight: 1600 })
  app.config.launch.ultrawide = true
  assert.match(app.defaultResolutionLabel(), /Auto \(3840x1600\)/)
  app.config.launch.ultrawide = false
  assert.doesNotMatch(app.defaultResolutionLabel(), /3840x1600/)
  Object.assign(app.hardware, { displayWidth, displayHeight })
  const choices = [...html.matchAll(/data-seg-key="console" data-seg-value="([^"]+)"/g)].map(m => m[1])
  assert.deepEqual(choices, ['series-s', 'series-x', 'ps5-pro'])
  assert.deepEqual(segmentedTitleControls.frame_generation.map(o => o.value), ['default', '2x', '3x', '4x'])
  assert.deepEqual(segmentedTitleControls.frame_rate.map(o => o.value), ['default', '20', '30', '40', '60', '120'])
  app.hardware.vramBytes = 11.49 * 2 ** 30
  assert.doesNotMatch(app.renderConsoleProfileControl(), /data-seg-value="ps5-pro"[^>]*disabled/)
  assert.doesNotMatch(app.renderConsoleProfileControl(), /quick-hint/)
  app.applyConsoleProfile('ps5-pro')
  assert.equal(app.activeConsoleProfile(), 'ps5-pro')
  assert.match(app.renderConsoleProfileControl(), /quick-hint reason">Needs 12 GB VRAM/)
  assert.match(app.fields(['console']), /quick-hint reason">Needs 12 GB VRAM/)
  app.hardware.vramBytes = 12 * 2 ** 30
  assert.doesNotMatch(app.renderConsoleProfileControl(), /Needs 12 GB VRAM/)
  app.hardware.vramBytes = 0
  assert.doesNotMatch(app.renderConsoleProfileControl(), /Needs 12 GB VRAM/)
  app.hardware.vramBytes = 8 * 2 ** 30
  assert.match(app.renderConsoleProfileControl(), /quick-hint reason">Needs 12 GB VRAM/)
  assert.equal(app.config.activeProfile, 'Mine')
  app.applyGraphicsPreset('performance')
  app.config.launch.resolution = '1280x720'
  Object.assign(app.values, { frame_rate: '60', hdr: 'off', motion_blur: 'off', depth_of_field: 'on', frame_generation: 'off' })
  assert.equal(app.graphicsPresets().find(app.matchesPreset).id, 'performance')
  app.values.draw_scale = '90%'
  assert.doesNotMatch(app.renderPresetRow(), /aria-checked="true"/)
  assert.match(app.renderPresetRow(), /undo-preset/)
  app.config.activeProfile = 'Other'
  app.undoGraphicsPreset()
  assert.equal(app.writes.length, 2)
  app.config.activeProfile = 'Mine'
  app.undoGraphicsPreset()
  app.undoGraphicsPreset()
  assert.equal(app.writes.length, 3)
  assert.equal(app.activeConsoleProfile(), 'ps5-pro')
  assert.equal(app.values.frame_rate, '60')
  assert.equal(app.config.launch.resolution, '1280x720')
  assert.doesNotMatch(app.renderPresetRow(), /undo-preset/)
})

test('console switch and Undo leave Quality, independent frame generation, and the 8 GB default intact', () => {
  const app = fixture()
  app.hardware.vramBytes = 8 * 2 ** 30
  app.applyGraphicsPreset('quality')
  assert.equal(app.activeConsoleProfile(), 'series-s')
  assert.equal(app.config.launch.console, 'series-s')
  app.hardware.vramBytes = 12 * 2 ** 30
  app.tab = 'Settings'
  app.applyConsoleProfile('ps5-pro')
  assert.match(app.fields(['console']), /data-seg-value="ps5-pro"\s+aria-checked="true".*undo-preset/s)
  app.values.frame_generation = 'off'
  app.undoGraphicsPreset()
  assert.equal(app.activeConsoleProfile(), 'series-s')
  assert.equal(app.settingValue('tree_tessellation_enabled'), 'default')
  assert.equal(app.values.frame_generation, 'off')
  assert.equal(app.graphicsPresets().find(app.matchesPreset).id, 'quality')
  app.applyConsoleProfile('ps5-pro')
  app.values.ray_reconstruction = 'off'
  assert.equal(app.activeConsoleProfile(), 'ps5-pro')
  app.values.tree_tessellation_enabled = 'on'
  assert.equal(app.activeConsoleProfile(), 'ps5-pro')
  app.values.upscaler = 'fsr'
  app.applyConsoleProfile('series-s')
  assert.equal(app.settingValue('tree_tessellation_enabled'), 'on')
  assert.equal(app.settingValue('ray_reconstruction'), 'off')
  assert.equal(app.settingValue('reflex'), 'default')
  app.applyConsoleProfile('ps5-pro')
  assert.match(app.fields(['console']), /undo-preset/)
  app.applyConsoleProfile('series-s')
  assert.equal(app.settingValue('reflex'), 'default')
  assert.doesNotMatch(app.fields(['console']), /undo-preset/)
  app.applyConsoleProfile('series-x')
  assert.doesNotMatch(app.fields(['console']), /undo-preset/)
})

test('INT8 install is offered once when DLSS uses it for both upscaling and frame generation', () => {
  const app = fixture('ampere')
  app.config.launch.dlssInt8 = 'auto-precision'
  app.packages = [{ id: 'dlss-int8', status: 'Missing' }]
  assert.match(app.renderDlssRuntimeCallouts(), /data-runtime="dlss-int8"/)
  app.values.frame_generation = '2x'
  assert.equal(app.renderDlssRuntimeCallouts(), '')
  assert.ok(app.dlssFgStackState().missingIds.includes('dlss-int8'))
  app.values.frame_generator = 'fsr'
  assert.match(app.renderDlssRuntimeCallouts(), /data-runtime="dlss-int8"/)
})

test('experimental reset keeps curated Pro controls and targeted runtime installs track the GPU', () => {
  for (const arch of ['blackwell', 'ada']) {
    const app = fixture(arch)
    app.applyConsoleProfile('ps5-pro')
    app.values.lod_scale = '2'
    assert.equal(app.experimentalOverrides().length, 1)
    app.resetExperimental()
    assert.equal(app.activeConsoleProfile(), 'ps5-pro')
    app.values.neural_rendering = 'on'
    app.values.frame_warp = 'on'
    app.packages = ['dlss-nr', 'dlss-nr-compat', 'dlss-latewarp'].map(id => ({ id, status: 'Missing' }))
    const html = app.renderDlssRuntimeCallouts()
    assert.match(html, /Install Neural Rendering/)
    assert.doesNotMatch(html, /DLSS 5/)
    assert.ok(html.includes('data-runtime="' + (arch === 'blackwell' ? 'dlss-nr' : 'dlss-nr-compat') + '"'))
    assert.equal(html.match(/data-runtime=/g).length, 2)
    assert.match(html, /data-runtime="dlss-latewarp"/)
    for (const pkg of app.packages) pkg.status = 'Verified'
    assert.equal(app.renderDlssRuntimeCallouts(), '')
  }
})

test('Graphics distinguishes queued, installing and manual DLSS and updates only the progress text', () => {
  const s = fixture()
  s.tab = 'Settings'
  s.packages = [{ id: 'dlss', status: 'Missing' }]
  s.runtimeAuto = { manages: () => true, queuedIds: [] }
  assert.equal(s.renderDlssRuntimeCallouts(), '')
  s.runtimeAuto.queuedIds.push('dlss')
  s.runtimeProgress = { id: 'sdl', bytes: 4, total: 5 }
  assert.match(s.renderDlssRuntimeCallouts(), /Installing DLSS…/)
  assert.doesNotMatch(s.renderDlssRuntimeCallouts(), /button|80%/)
  s.runtimeProgress = { id: 'dlss', bytes: 52, total: 100 }
  assert.match(s.renderDlssRuntimeCallouts(), /data-runtime-percent="dlss">52%/)
  const slot = { dataset: { runtimePercent: 'dlss' } }
  s.document = { querySelectorAll: () => [slot] }
  s.runtimeProgress.bytes = 73
  s.drawRuntimeProgress()
  assert.equal(slot.textContent, '73%')
  s.runtimeProgress = undefined
  s.runtimeAuto = { manages: () => false, queuedIds: [] }
  assert.match(s.renderDlssRuntimeCallouts(), /data-runtime="dlss"/)
})
