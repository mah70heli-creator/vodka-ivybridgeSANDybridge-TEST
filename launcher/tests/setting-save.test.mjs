import assert from 'node:assert/strict'
import { createContext, Script } from 'node:vm'
import test from 'node:test'
import ts from 'typescript'
import { launcherScript, statements } from './launcher-source.mjs'
import { fovSlider, friendlyDescriptions, hdrSliderFields, percentageKeys, segmentedTitleControls, titleSwitchOff } from '../src/controls.ts'
import { settingCopy } from '../src/pages/settings/copy.ts'
import { vendor } from '../src/runtimePlan.ts'

// Evaluate the real launcher handlers without booting Tauri (same pattern as rollback.test.mjs).
const names = [
  'saveTitleSetting', 'formatChoiceLabel', 'settingValue', 'frameGenerationOptions', 'isNvidiaGpu', 'isIntelGpu', 'neuralRenderingGpu',
  'detectHardware', 'compactGpuName', 'getFieldDimState', 'renderTitleSettingRow', 'refreshSettings',
  'formatSliderReadout', 'selectedFrameGenProvider', 'frameGenProvider', 'launchHook', 'selectedLaunchHook', 'unlockerRelevant', 'warnNeuralRendering', 'neuralRenderingWarning',
  'saveSegmentedSetting', 'setLaunchOptionValue',
]
const variables = ['TITLE_CASE']
const launcherState = statements.find(node => ts.isClassDeclaration(node) && node.name.text === 'LauncherState')
const pending = launcherState.members.find(member => member.name.text === 'hardwarePending')
assert.equal(pending.initializer.kind, ts.SyntaxKind.TrueKeyword)
const parts = statements.filter(node =>
  (ts.isFunctionDeclaration(node) && names.includes(node.name?.text)) ||
  (ts.isVariableStatement(node) && variables.includes(node.declarationList.declarations[0].name.getText())))
assert.equal(parts.length, names.length + variables.length)
const script = new Script(launcherScript(parts.map(node => node.getText().replace(/^export /, '')).join('\n')), { filename: 'launcher:settings' })

function launcher(hardware, saved) {
  const state = {
    values: { ...saved }, pendingSettingWrites: {}, settingsRequest: 0, settingFlushTimer: undefined,
    definitions: new Map([
      ['frame_generation', { key: 'frame_generation', label: 'Frame generation' }], ['frame_generator', { key: 'frame_generator', label: 'Frame generator' }],
      ['hdr', { label: 'HDR' }], ['display_mode', { label: 'Display mode' }], ['texture_detail', { label: 'Texture detail' }],
    ]),
    settingCopy, friendlyDescriptions, hdrSliderFields, segmentedTitleControls, titleSwitchOff, t: text => text, flashes: [],
    vendor, hardware, hardwarePending: true,
    flushSettingWrites(message) {
      state.flashes.push(message)
      state.batch = { ...state.pendingSettingWrites }
      state.pendingSettingWrites = {}
    },
    window: {
      clearTimeout() { state.timer = undefined },
      setTimeout(callback) { state.timer = callback },
    },
  }
  script.runInContext(createContext(state))
  return state
}

const intel = { vendorId: 0x8086 }, amd = { vendorId: 0x1002 }, nvidia = { vendorId: 0x10de }

function detecting(tab, saved) {
  const app = launcher(undefined, saved)
  const probe = Promise.withResolvers()
  Object.assign(app, {
    tab, probe, config: { paths: { dataDir: 'A' }, launch: {} }, savingCount: 0,
    invoke(command) { assert.equal(command, 'hardware_info'); return probe.promise },
    updateChrome() {}, updateFactsBar() {}, el() {},
    updateQuickGraphics() { app.drawSettingsTabContent() },
    drawSettingsTabContent() { app.html = app.renderTitleSettingRow(app.definitions.get('frame_generator')) + app.renderTitleSettingRow(app.definitions.get('frame_generation')) },
    renderSegmentedHtml(_kind, key, _current, _options, disabled) {
      return key.startsWith('frame_gen') ? key + (disabled ? '-disabled' : '-enabled') : ''
    },
    icons: {}, friendlyDescriptions: {}, esc: String, tx: String, isTitleModified: () => true,
    percentageKeys: new Set(), displayChoice: app.settingValue, renderResolutionSelectHtml: () => '', renderUpscalerModeSelectHtml: () => '',
    consoleField: { label: 'Console profile', description: '' }, renderConsoleProfileControl: () => '',
    renderPresetRow: () => '', runtimeNote: () => '', renderFitHint: () => '',
  })
  if (tab === 'Play') app.updateQuickGraphics()
  else app.drawSettingsTabContent()
  app.done = app.detectHardware()
  return app
}

test('Graphics controls wait for GPU detection before accepting Auto or reset, then save once', async () => {
  for (const [tab, gpu, amount] of [['Play', amd, '3x'], ['Settings', intel, '4x']]) {
    const app = detecting(tab, { frame_generator: 'xess', frame_generation: amount })
    assert.match(app.html, /frame_generator-disabled/)
    if (tab === 'Settings') assert.match(app.html, /data-revert-key="frame_generator"[^>]* disabled>/)
    app.probe.resolve(gpu)
    await app.done
    assert.match(app.html, tab === 'Play' ? /frame_generation-enabled/ : /frame_generator-enabled/)
    assert.doesNotMatch(app.html, /data-revert-key="frame_generator"[^>]* disabled>/)
    assert.equal(app.settingValue('frame_generation'), amount)
    assert.equal(app.flashes.length, 0)
    app.saveTitleSetting('frame_generator', 'default')
    assert.deepEqual(app.batch, { frame_generator: 'default', frame_generation: '2x' })
    assert.equal(app.flashes.length, 1)
  }
})

test('NVIDIA, unknown and failed probes unlock Auto without rewriting high multipliers', async () => {
  for (const gpu of [nvidia, { gpu: null }, undefined]) {
    const app = detecting('Play', { frame_generator: 'xess', frame_generation: '4x' })
    if (gpu) {
      app.probe.resolve(gpu)
      await app.done
    } else {
      app.probe.reject(new Error('GPU unavailable'))
      await assert.rejects(app.done, /GPU unavailable/)
      assert.equal(app.compactGpuName(undefined), 'No GPU reported')
    }
    assert.match(app.html, /frame_generation-enabled/)
    assert.equal(app.flashes.length, 0)
    app.saveTitleSetting('frame_generator', 'default')
    assert.deepEqual(app.batch, { frame_generator: 'default' })
    assert.equal(app.settingValue('frame_generation'), '4x')
  }
})

test('probe completion cannot edit an Auto profile loaded during startup or undo a later Off choice', async () => {
  const app = detecting('Settings', { frame_generator: 'xess', frame_generation: '3x' })
  app.config.paths.dataDir = 'B'
  app.values = { frame_generation: '4x' }
  app.probe.resolve(amd)
  await app.done
  assert.deepEqual(app.values, { frame_generation: '4x' })
  assert.equal(app.flashes.length, 0)

  const off = detecting('Play', { frame_generation: '4x' })
  off.saveTitleSetting('frame_generation', 'default')
  off.probe.resolve(intel)
  await off.done
  assert.match(off.html, /frame_generation-enabled/)
  assert.deepEqual(off.batch, { frame_generation: 'default' })
  assert.equal(off.flashes.length, 1)
})

test('a debounced edit invalidates an older read and keeps its timer when detection settles', async () => {
  const app = detecting('Play', { frame_generation: '3x' })
  const read = Promise.withResolvers()
  app.invoke = command => {
    if (command === 'load_vram_observed') return Promise.resolve(null)
    assert.equal(command, 'load_settings')
    return read.promise
  }
  const loading = app.refreshSettings()
  app.saveTitleSetting('gamma', '15', undefined, 180)
  read.resolve({ gamma: '1', frame_generation: '4x' })
  app.probe.resolve(amd)
  await Promise.all([loading, app.done])
  assert.deepEqual(app.values, { gamma: '15', frame_generation: '3x' })
  assert.equal(app.flashes.length, 0)
  app.timer()
  assert.deepEqual(app.batch, { gamma: '15' })
})

test('switching from XeSS 4x to Auto on Intel saves the FSR limit with the generator change', () => {
  const app = launcher(intel, { frame_generator: 'xess', frame_generation: '4x' })
  assert.ok(!app.frameGenerationOptions().find(opt => opt.value === '4x').disabled, '4x is offered with XeSS on Arc')
  app.saveTitleSetting('frame_generator', 'default')
  const four = app.frameGenerationOptions().find(opt => opt.value === '4x')
  assert.equal(four.disabled, true, 'the launcher itself says Auto is FSR, 2x only')
  assert.equal(app.settingValue('frame_generation'), '2x', 'a multiplier the launcher disables must not stay saved and selected')
  assert.deepEqual(app.batch, { frame_generator: 'default', frame_generation: '2x' })
})

test('Auto on AMD, explicit FSR and XeSS off Intel clamp high multipliers', () => {
  for (const [gpu, generator] of [[amd, 'default'], [intel, 'fsr'], [nvidia, 'xess']]) {
    const app = launcher(gpu, { frame_generator: 'dlss', frame_generation: '3x' })
    app.saveTitleSetting('frame_generator', generator)
    assert.deepEqual(app.batch, { frame_generator: generator, frame_generation: '2x' })
    assert.equal(app.settingValue('frame_generation'), '2x')
  }
})

test('Auto preserves the multiplier on NVIDIA and unknown GPUs, and valid choices stay untouched', () => {
  for (const [gpu, generator, amount] of [
    [nvidia, 'default', '4x'], [undefined, 'default', '4x'], [{ gpu: 'Unknown' }, 'default', '4x'],
    [intel, 'xess', '4x'], [amd, 'default', '2x'], [amd, 'default', 'off'],
  ]) {
    const app = launcher(gpu, { frame_generator: 'dlss', frame_generation: amount })
    app.saveTitleSetting('frame_generator', generator)
    assert.equal(app.settingValue('frame_generation'), amount)
    assert.deepEqual(app.batch, { frame_generator: generator })
  }
})

test('manual multipliers and INT8 changes save only the effective unlocker and refresh its warning', () => {
  for (const arch of ['ada', 'blackwell', 'ampere', 'turing']) {
    const app = launcher({ ...nvidia, arch }, { neural_rendering: 'on' })
    const launch = { useMfgUnlocker: true, dlssInt8: 'off' }
    const writes = []
    Object.assign(app, {
      hardwarePending: false, config: { launch }, tx: String, launchFields: [],
      saveConfig: async () => { writes.push({ ...launch }) }, refreshSettingsViewPreservingFocus() {},
    })
    const older = ['ampere', 'turing'].includes(arch)
    for (const value of ['2x', '3x', '4x', '2x']) {
      app.saveSegmentedSetting('frame_generation', value)
      const unlock = older || (arch === 'ada' && value !== '2x')
      assert.equal(launch.useMfgUnlocker, unlock)
      assert.equal(app.getFieldDimState('useMfgUnlocker').disabled, !unlock)
      assert.equal(app.neuralRenderingWarning().includes('openNR'), unlock)
    }
    app.values.upscaler = 'fsr'
    assert.equal(app.getFieldDimState('dlssInt8').disabled, !older)
    assert.equal(app.getFieldDimState('ray_reconstruction').disabled, true)
    app.setLaunchOptionValue('dlssInt8', 'm-int8')
    assert.equal(writes.at(-1).useMfgUnlocker, false)
    assert.equal(app.getFieldDimState('useMfgUnlocker').disabled, true)
    assert.equal(app.neuralRenderingWarning(), '')
    app.setLaunchOptionValue('dlssInt8', 'off')
    assert.equal(writes.at(-1).useMfgUnlocker, older)
    app.saveSegmentedSetting('frame_generator', 'fsr')
    assert.equal(app.getFieldDimState('dlssInt8').disabled, true)
    assert.equal(launch.useMfgUnlocker, older, 'FSR keeps the choice for the next switch to DLSS')
    // With openNR on, the unlocker loads only for a saved DLSS choice.
    assert.equal(app.getFieldDimState('useMfgUnlocker').disabled, true)
    app.values.neural_rendering = 'off'
    assert.equal(app.getFieldDimState('useMfgUnlocker').disabled, !older)
    app.values.neural_rendering = 'on'
    assert.equal(app.neuralRenderingWarning(), '')
    app.saveSegmentedSetting('frame_generator', 'dlss')
    assert.equal(launch.useMfgUnlocker, older)
    app.saveSegmentedSetting('frame_generation', 'default')
    assert.equal(launch.useMfgUnlocker, older, 'RTX 20/30 stay ready while frame generation is off')
    assert.equal(app.getFieldDimState('useMfgUnlocker').disabled, true)
    app.values.neural_rendering = 'off'
    assert.equal(app.getFieldDimState('useMfgUnlocker').disabled, !older)
    app.values.neural_rendering = 'on'
    assert.equal(app.neuralRenderingWarning(), '')
    launch.useMfgUnlocker = false
    app.saveSegmentedSetting('frame_generation', 'off')
    assert.equal(launch.useMfgUnlocker, false, 'turning frame generation off never opts back in')
  }
})

test('the save confirmation names the selected default option', () => {
  for (const [key, label] of [['frame_generation', 'Frame generation'], ['display_mode', 'Display mode'], ['texture_detail', 'Texture quality']]) {
    const app = launcher(nvidia, {})
    const clicked = segmentedTitleControls[key].find(opt => opt.value === 'default')
    assert.notEqual(clicked.label, 'Auto')
    app.saveTitleSetting(key, clicked.value)
    assert.deepEqual(app.flashes, [label + ': ' + clicked.label])
  }
})

test('switching HDR off confirms Off, the label of the switch position', () => {
  const app = launcher(nvidia, { hdr: 'on' })
  app.saveTitleSetting('hdr', titleSwitchOff.hdr)
  assert.deepEqual(app.flashes, ['HDR: Off'])
})

test('HDR controls remain gated and use the runtime choices in the split renderer', () => {
  const app = launcher(nvidia, { hdr: 'default' })
  Object.assign(app, {
    config: { launch: {} }, fovSlider, percentageKeys,
    t: (text, ...args) => text.replace(/\{(\d+)\}/g, (_, index) => String(args[Number(index)])),
  })
  for (const [key, choices, expected] of [
    ['hdr_peak_brightness', ['400', '1000', '4000'], '1000 nits'],
    ['hdr_black_level', ['0', '5', '10'], '5'],
    ['hdr_brightness', ['0', '50', '100'], '50'],
    ['hdr_paper_white', ['80', '200', '400'], '200 nits'],
  ]) {
    app.definitions.set(key, { choices, defaultDetail: choices[1] })
    for (const hdr of ['default', 'off', 'on']) {
      app.values.hdr = hdr
      assert.equal(app.getFieldDimState(key).disabled, hdr !== 'on', `${key}: ${hdr}`)
    }
    assert.equal(app.formatSliderReadout(key, choices[1]).text, expected)
    const reset = app.formatSliderReadout(key, 'default')
    assert.equal(reset.index, 0)
    assert.equal(reset.text, `Auto (${expected})`)
    assert.equal(app.formatSliderReadout(key, choices[0]).index, 1)
  }
})

test('save feedback follows non-default option labels and retains ordinary Auto labels', () => {
  for (const [key, value, label] of [
    ['texture_detail', '1 level down', 'Half'], ['texture_detail', '2 levels down', 'Quarter'],
    ['perf_alerts', 'always', 'Always'], ['upscaler', 'off', 'Game Default (TAAU)'], ['taa', '0', 'Off'], ['taa', '1', 'On'], ['taa', '2', 'On (alternate)'], ['motion_blur', 'default', 'Auto'],
  ]) {
    const app = launcher(nvidia, {})
    app.saveTitleSetting(key, value)
    assert.deepEqual(app.flashes, [settingCopy[key].label + ': ' + label])
    assert.equal(app.batch[key], value)
  }
})

test('the save flash uses the short label and keeps the full detail in the tooltip', () => {
  const pill = { classList: { add() {}, remove() {}, toggle() {} } }
  const state = {
    el: () => pill, tab: 'Settings', savingCount: 0, tx: String, t: String,
    saveFlashText: 'Saved · Frame generation: 3×',
  }
  const update = statements.find(node => ts.isFunctionDeclaration(node) && node.name?.text === 'updateSyncPill')
  new Script(launcherScript(update.getText())).runInNewContext(state)
  state.updateSyncPill()
  assert.match(pill.innerHTML, /<span>Saved<\/span>/)
  assert.doesNotMatch(pill.innerHTML, /Frame generation/)
  assert.equal(pill.title, state.saveFlashText)
  state.saveFlashText = ''
  state.updateSyncPill()
  assert.equal(pill.title, 'Changes save automatically')
})

test('Neural Rendering recognizes only explicitly branded RTX workstation models', () => {
  const app = launcher(nvidia)
  for (const name of [
    'RTX A400', 'RTX A500 Laptop GPU', 'RTX A1000 6GB Laptop GPU', 'RTX A2000', 'RTX A2000 8GB Laptop GPU',
    'RTX A2000 12GB', 'RTX A3000 12GB Laptop GPU', 'RTX A4000 Mobile', 'NVIDIA RTX A4500',
    '  nViDia  rTx\ta4500 Laptop GPU\0\0', 'RTX A5000', 'RTX A5500 Mobile GPU', 'RTX A6000',
    'RTX 2000 Ada Generation', 'RTX 3000 Ada Generation Laptop GPU', 'RTX 3500 Ada Laptop GPU',
    'NVIDIA RTX 4000 Ada Generation', 'RTX 4000 SFF Ada Generation', 'RTX 5000 Ada', 'RTX 6000 ADA GENERATION',
    'RTX PRO 500 Blackwell Generation Laptop GPU', 'RTX PRO 1000 Blackwell Mobile', 'RTX PRO 2000 Blackwell',
    'RTX PRO 3000 Blackwell Laptop GPU', 'RTX PRO 4000 Blackwell SFF Edition', 'RTX PRO 4500 Blackwell',
    ' nvidia RTX pro  5000 Blackwell Generation Laptop GPU ', 'NVIDIA RTX PRO 6000 Blackwell Workstation Edition',
    'RTX PRO 6000 Blackwell Max-Q Workstation Edition',
  ]) assert.equal(app.neuralRenderingGpu(name), true, name)
  for (const name of [
    'GeForce RTX 5000', 'RTX 5000', 'RTX 4000 SFF', 'GeForce RTX 5000 Ada', 'NVIDIA Quadro RTX 5000',
    'NVIDIA XRTX A4500', 'RTX A4500fake', 'RTX A45000', 'RTX A9999', 'RTX A4500 Laptop GPU extra',
    'RTX A4500 Blackwell', 'RTX 5000 SFF Ada Generation', 'RTX 5000 AdaFake', 'RTX 5000 Ada GenerationX',
    'RTX 9000 Ada Generation', 'RTX PRO 6000', 'RTX PRO 6000 Ada Generation', 'RTX PRO 6000 BlackwellFake',
    'RTX PRO 6000 Blackwell Server Edition', 'RTX PRO 6000 Blackwell Workstation Edition Laptop GPU',
    'RTX PRO 60000 Blackwell', 'RTX PRO 7000 Blackwell', 'RTX 5000 Blackwell', '',
  ]) assert.equal(app.neuralRenderingGpu(name), false, name)
})

test('Neural Rendering is opt-in on eligible native RTX GPUs with an upscaler and stale preferences can be disabled', () => {
  const rtx = { ...nvidia, gpu: 'NVIDIA GeForce RTX 5070 Ti' }
  const dim = (gpu, saved = {}, runnerChoices = []) => {
    const app = launcher(gpu, saved)
    app.config = { launch: {} }
    app.boot = { platform: { runnerChoices } }
    app.friendlyDescriptions = { neural_rendering: 'Experimental DLSS 5' }
    return key => app.getFieldDimState(key).disabled
  }
  for (const gpu of [
    amd, intel, undefined, { gpu: rtx.gpu }, { ...amd, gpu: rtx.gpu }, { ...intel, gpu: rtx.gpu },
    { ...amd, gpu: 'NVIDIA RTX A4500' }, { ...intel, gpu: 'RTX PRO 6000 Blackwell' },
    ...['GeForce GTX 1660 Ti', 'GeForce GTX 2080', 'RTX 5000', 'GeForce RTX 2000',
      'GeForce RTX 50900', 'GeForce RTX 4070fake', 'GeForce RTX 6090'].map(gpu => ({ ...nvidia, gpu })),
  ]) {
    assert.equal(dim(gpu)('neural_rendering'), true)
    assert.equal(dim(gpu, { neural_rendering: 'on' })('neural_rendering'), false)
    assert.equal(dim(gpu, { neural_rendering: 'on' })('neural_rendering_scale'), true)
  }
  for (const name of ['GeForce RTX 2050 Laptop GPU', 'GeForce RTX 2080Ti', 'nvidia geforce rtx 3060',
    'NVIDIA GeForce RTX 4080 SUPER', 'GeForce RTX 4090D', rtx.gpu, 'NVIDIA RTX A4500',
    'RTX 5000 Ada Generation', 'RTX PRO 6000 Blackwell Workstation Edition']) {
    const gpu = { ...nvidia, gpu: name }
    const wine = ['proton', 'wine']
    assert.equal(dim(gpu, {}, wine)('neural_rendering'), true, name)
    const stale = dim(gpu, { neural_rendering: 'on' }, wine)
    assert.equal(stale('neural_rendering'), false, name)
    assert.equal(stale('neural_rendering_scale'), true, name)
    for (const upscaler of ['default', 'dlss', 'fsr', 'xess']) {
      const off = dim(gpu, { upscaler })
      assert.equal(off('neural_rendering'), false, name)
      assert.equal(off('neural_rendering_scale'), true, name)
      assert.equal(dim(gpu, { upscaler, neural_rendering: 'on' })('neural_rendering_scale'), false, name)
    }
  }
  for (const upscaler of ['off', 'unknown']) {
    assert.equal(dim(rtx, { upscaler })('neural_rendering'), true)
    assert.equal(dim(rtx, { upscaler, neural_rendering: 'on' })('neural_rendering'), false)
    assert.equal(dim(rtx, { upscaler, neural_rendering: 'on' })('neural_rendering_scale'), true)
  }
  assert.equal(titleSwitchOff.neural_rendering, 'off')
  assert.deepEqual(segmentedTitleControls.neural_rendering_scale.map(o => o.value), ['default', '75%', '50%', '25%'])
  const app = launcher(rtx, { neural_rendering: 'on' })
  app.saveTitleSetting('neural_rendering_scale', '25%')
  assert.deepEqual(app.batch, { neural_rendering_scale: '25%' })
  assert.equal(app.settingValue('neural_rendering'), 'on')
})

test('Frame Warp works with DLSS or Auto Frame Generation on NVIDIA regardless of upscaler brand', () => {
  for (const upscaler of ['default', 'dlss', 'fsr', 'xess']) {
    for (const frame_generator of ['dlss', 'default']) {
      for (const frame_generation of ['2x', '3x', '4x']) {
        const app = launcher(nvidia, { upscaler, frame_generator, frame_generation, frame_warp: 'off' })
        app.config = { launch: {} }
        const dim = app.getFieldDimState('frame_warp')
        assert.equal(dim.disabled, false, [upscaler, frame_generator, frame_generation].join(' '))
        assert.equal(dim.offHint, undefined)
        assert.equal(app.getFieldDimState('frame_warp_reach').disabled, true)
        app.saveTitleSetting('frame_warp', 'on')
        assert.deepEqual(app.batch, { frame_warp: 'on' })
        assert.equal(app.getFieldDimState('frame_warp_reach').disabled, false)
      }
    }
  }
})

test('FSR and XeSS block Frame Warp only while generating frames and allow clearing a saved conflict', () => {
  for (const frame_generator of ['fsr', 'xess']) {
    const saved = launcher(nvidia, { upscaler: 'dlss', frame_generator, frame_generation: '2x', frame_warp: 'on' })
    saved.config = { launch: {} }
    assert.equal(saved.getFieldDimState('frame_warp').disabled, false, frame_generator)
    assert.equal(saved.getFieldDimState('frame_warp_reach').disabled, true, frame_generator)
    saved.saveTitleSetting('frame_warp', titleSwitchOff.frame_warp)
    assert.deepEqual(saved.batch, { frame_warp: 'off' })
    const blocked = saved.getFieldDimState('frame_warp')
    assert.equal(blocked.disabled, true, frame_generator)
    assert.equal(blocked.offHint, 'Frame Warp with Frame Generation requires DLSS Frame Generation.')

    for (const off of ['off', 'default']) {
      saved.saveTitleSetting('frame_generation', off)
      assert.equal(saved.getFieldDimState('frame_warp').disabled, false, frame_generator)
    }
  }
})

test('Frame Warp reports GPU and upscaler requirements before generator conflicts', () => {
  for (const [gpu, upscaler, hint] of [
    [amd, 'fsr', friendlyDescriptions.frame_warp],
    [intel, 'off', friendlyDescriptions.frame_warp],
    [nvidia, 'off', 'Choose DLSS, FSR or XeSS to adjust this.'],
  ]) {
    const app = launcher(gpu, { upscaler, frame_generator: 'fsr', frame_generation: '2x' })
    app.config = { launch: {} }
    const dim = app.getFieldDimState('frame_warp')
    assert.equal(dim.disabled, true)
    assert.equal(dim.offHint, hint)
  }
})

test('Frame Warp is an NVIDIA switch that can always be turned off', () => {
  assert.equal(titleSwitchOff.frame_warp, 'off')
  for (const gpu of [nvidia, amd, intel, undefined]) {
    for (const upscaler of ['default', 'dlss', 'fsr', 'xess', 'off']) {
      const app = launcher(gpu, { upscaler })
      app.config = { launch: {} }
      const unavailable = gpu !== nvidia || upscaler === 'off'
      assert.equal(app.getFieldDimState('frame_warp').disabled, unavailable)
      assert.equal(app.getFieldDimState('frame_warp_reach').disabled, true)
      app.saveTitleSetting('frame_warp', 'on')
      assert.deepEqual(app.batch, { frame_warp: 'on' })
      assert.equal(app.getFieldDimState('frame_warp').disabled, false)
      assert.equal(app.getFieldDimState('frame_warp_reach').disabled, unavailable)
      app.saveTitleSetting('frame_warp', titleSwitchOff.frame_warp)
      assert.deepEqual(app.batch, { frame_warp: 'off' })
      assert.equal(app.getFieldDimState('frame_warp_reach').disabled, true)
    }
  }
})

test('the FPS cap control offers exactly the runtime frame_rate choices, 120 included', async () => {
  const { readFileSync } = await import('node:fs')
  const rust = readFileSync(new URL('../../crates/larp-game/src/settings.rs', import.meta.url), 'utf8')
  const block = rust.slice(rust.indexOf('key: "frame_rate"'))
  const choices = [...block.slice(0, block.indexOf('when:')).matchAll(/c\("(\d+)", \d+\.0\)/g)].map(match => match[1])
  assert.deepEqual(choices, ['20', '30', '40', '60', '120'])
  assert.deepEqual(segmentedTitleControls.frame_rate.map(option => option.value), ['default', ...choices])
  assert.deepEqual(segmentedTitleControls.frame_rate.slice(1).map(option => option.label), choices)
})

const writeHandlers = ['applySetupFix', 'applyPresetSettings', 'flushSettingWrites', 'reportSaveFailure',
  'saveConfig', 'listenForClose', 'closeAfterSaving', 'flushPendingWrites', 'runAction']
const writesScript = new Script(launcherScript(statements
  .filter(node => ts.isFunctionDeclaration(node) && writeHandlers.includes(node.name?.text))
  .map(node => node.getText().replace(/^export /, '')).join('\n')))

function writeFixture() {
  const calls = [], notices = []
  const appWindow = {
    async onCloseRequested(handler) { appWindow.request = handler; return () => calls.push('unlisten') },
    async close() { calls.push('close') },
  }
  const app = {
    config: { activeProfile: 'Mine', paths: { dataDir: 'data' }, launch: { console: 'series-x' } },
    values: { bvh_quality: 'ultra' }, pendingSettingWrites: {}, settingsRequest: 0, savingCount: 0,
    setupResults: {}, tab: 'System', structuredClone, t: String, el() {}, updateSyncPill() {},
    configQueue: Promise.resolve(), settingsQueue: Promise.resolve(), bindingsQueue: Promise.resolve(),
    renderPane() {}, refreshSettings() {}, flashSaved() {}, window: { clearTimeout() {} },
    setTimeout, clearTimeout, CLOSE_FLUSH_TIMEOUT_MS: 5000,
    recommendedPreset: () => ({ console: 'series-s', texture: 'default' }),
    consoleProfileEdit: console => ({ launch: { console }, settings: { bvh_quality: 'default' } }),
    setNotice(error) { notices.push(String(error)) }, notices, calls, appWindow,
    closing: false, closeFlushFailed: false, closeListener: undefined, updateLocksClose: () => false,
    isTauri: () => true, getCurrentWindow: () => appWindow,
    async invoke(cmd, args) {
      if (cmd === 'save_config') calls.push(args.config.launch.console)
      else if (cmd === 'save_settings') {
        calls.push({ ...args.changes })
        return app.saveIni()
      } else if (cmd === 'finish_close') {
        calls.push('finish_close')
        return app.finishClose ? app.finishClose() : true
      } else assert.fail(cmd)
    },
  }
  writesScript.runInNewContext(app)
  return app
}

test('PC Setup rolls back the saved console and reports a rejected INI write', async () => {
  const app = writeFixture()
  app.saveIni = () => { throw Error('settings.ini read only') }
  assert.equal(await app.applySetupFix('preset'), false)
  assert.deepEqual(app.calls, ['series-s', { bvh_quality: 'default' }, 'series-x'])
  assert.equal(app.config.launch.console, 'series-x')
  assert.match(app.setupResults.preset, /read only/)
  assert.match(app.notices[0], /read only/)
})

test('custom and native close drain debounce timers and call finish_close without unlistening', async () => {
  for (const native of [false, true]) {
    const app = writeFixture()
    const ini = Promise.withResolvers()
    app.saveIni = () => ini.promise
    app.settingFlushTimer = 1
    app.colorSaveTimer = 2
    app.pendingSettingWrites.gamma = '15'
    app.listenForClose()
    const close = native
      ? app.appWindow.request({ preventDefault() { app.calls.push('prevented') } })
      : app.runAction('win-close')
    await new Promise(resolve => setImmediate(resolve))
    assert.equal(app.settingFlushTimer, undefined)
    assert.equal(app.colorSaveTimer, undefined)
    assert.deepEqual(app.calls, [...(native ? ['prevented'] : []), 'series-x', { gamma: '15' }])
    app.pendingSettingWrites.gamma = '16'
    app.settingFlushTimer = 3
    ini.resolve({ gamma: '15' })
    await close
    // Listener stays registered and window closes via finish_close (safe across F5 reload and busy refusals).
    assert.deepEqual(app.calls.slice(-2), [{ gamma: '16' }, 'finish_close'])
    assert.ok(!app.calls.includes('unlisten'))
    assert.ok(!app.calls.includes('close'))
    assert.ok(app.closeListener)
  }
})

test('a failed close flush keeps the window open, skips finish_close, and lets a second close exit', async () => {
  const app = writeFixture()
  app.saveIni = () => { throw Error('write failed') }
  app.pendingSettingWrites.gamma = '15'
  app.listenForClose()
  await app.appWindow.request({ preventDefault() { app.calls.push('prevented') } })
  assert.deepEqual(app.calls, ['prevented', { gamma: '15' }])
  assert.match(app.notices.at(-1), /write failed/)
  assert.ok(!app.calls.includes('finish_close'))
  // Second close after failure exits without getting stuck forever.
  await app.runAction('win-close')
  assert.equal(app.calls.at(-1), 'finish_close')
})
