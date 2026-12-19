import { backendText } from './backend-text'
import {
  allowsNative,
  automaticSwitchOptions,
  decorationResolution,
  defaultUpscalerMode,
  fovSlider,
  hdrSliderFields,
  percentageKeys,
  percentageSlider,
  friendlyDescriptions,
  icons,
  isBinarySwitchDef,
  launchFields,
  pathFields,
  outputSize,
  resolutionChoices,
  renderDimensions,
  segmentedTitleControls,
  titleSwitchOff,
  type LaunchFieldMeta,
  type SegmentedOption,
} from './controls'
import { getLanguage, t } from './i18n'
import { frameGenProvider, launchHook, runtimePlan, vendor, warnNeuralRendering } from './runtimePlan'
import { state } from './state'
import { type Definition, type LaunchOptions, type Paths, type SetupCheck, type Values } from './types'
import { esc, renderChoices, renderSwitch } from './ui'

const TITLE_CASE: Values = {
  default: 'Auto',
  borderless: 'Borderless',
  windowed: 'Windowed',
  dlss: 'DLSS',
  fsr: 'FSR',
  xess: 'XeSS',
  rcas: 'RCAS',
  cas: 'CAS',
  nis: 'NIS',
  off: 'Off',
  on: 'On',
  boost: 'Boost',
  hardware: 'Hardware',
  native: 'Native / DLAA',
  quality: 'Quality',
  balanced: 'Balanced',
  performance: 'Performance',
  'ultra quality': 'Ultra Quality',
  'ultra performance': 'Ultra Performance',
  '2x': '2×',
  '3x': '3×',
  '4x': '4×',
  low: 'Low',
  medium: 'Medium',
  high: 'High',
  ultra: 'Ultra',
  full: 'Full',
  '1 level down': 'Half',
  '2 levels down': 'Quarter',
}

function el<T extends HTMLElement = HTMLElement>(id: string): T | null {
  return document.getElementById(id) as T | null
}

function tx(source: string, ...args: (string | number)[]): string {
  return esc(t(source, ...args))
}

function baseName(path: string): string {
  const clean = path.replace(/[\\/]+$/, '')
  return clean.split(/[\\/]/).pop() || clean
}

function formatBytes(bytes: number): string {
  if (bytes >= 1024 ** 3) return t('{0} GiB', (bytes / 1024 ** 3).toFixed(1).replace(/\.0$/, ''))
  if (bytes >= 1024 ** 2) return t('{0} MiB', (bytes / 1024 ** 2).toFixed(1).replace(/\.0$/, ''))
  if (bytes >= 1024) return t('{0} KiB', Math.round(bytes / 1024))
  return t('{0} B', bytes)
}

function formatDuration(ms: number): string {
  const totalSec = Math.max(0, Math.floor(ms / 1000))
  const hours = Math.floor(totalSec / 3600)
  const mins = Math.floor((totalSec % 3600) / 60)
  const secs = totalSec % 60
  const pad = (n: number) => String(n).padStart(2, '0')
  return hours > 0 ? `${pad(hours)}:${pad(mins)}:${pad(secs)}` : `${pad(mins)}:${pad(secs)}`
}

function formatTimestamp(): string {
  const d = new Date()
  const pad = (n: number) => String(n).padStart(2, '0')
  return `${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`
}

function compactGpuName(gpu: string | null | undefined): string {
  if (!gpu) return state.hardwarePending ? t('Detecting…') : t('No GPU reported')
  return gpu
    .replace(/\bNVIDIA\s+GeForce\s+/i, '')
    .replace(/\bAMD\s+Radeon\s+/i, 'Radeon ')
    .replace(/\bIntel\(R\)\s+/i, 'Intel ')
    .replace(/\(TM\)|\(R\)/g, '')
    .replace(/\s+/g, ' ')
    .trim()
}

function isNvidiaGpu(): boolean {
  return vendor(state.hardware) === 'nvidia'
}

// Keep workstation models and suffixes in sync with dlss/nr/runtime.rs.
function neuralRenderingGpu(gpu: string): boolean {
  const name = gpu.replace(/\0+$/, '').replace(/[ \t\n\r\f]+/g, ' ').replace(/^ | $/g, '')
  if (!/^(?:NVIDIA )?RTX /i.test(name)) {
    const match = /(?:^| )GeForce (.*)$/i.exec(name)
    return match !== null && /^RTX [2-5]0[1-9]\d(?:Ti|D)?(?: |$)/i.test(match[1])
  }
  const workstation = name.replace(/^(?:NVIDIA )?RTX /i, '')
  if (/^PRO (?:6000 Blackwell (?:Max-Q )?Workstation|4000 Blackwell SFF) Edition$/i.test(workstation)) return true
  const model = workstation.replace(/ (?:Laptop|Mobile)(?: GPU)?$/i, '')
  return /^(?:A400|A500|A1000(?: 6GB)?|A2000(?: (?:8|12)GB)?|A3000(?: 12GB)?|A4000|A4500|A5000|A5500|A6000)$/i.test(model)
    || /^(?:2000|3000|3500|4000(?: SFF)?|5000|6000) Ada(?: Generation)?$/i.test(model)
    || /^PRO (?:500|1000|2000|3000|4000|4500|5000|6000) Blackwell(?: Generation)?$/i.test(model)
}

function isIntelGpu(): boolean {
  return vendor(state.hardware) === 'intel'
}

function selectedRuntimes() {
  return runtimePlan(state.packages, state.hardware, {
    upscaler: settingValue('upscaler'), generator: settingValue('frame_generator'),
    generation: settingValue('frame_generation'), rr: settingValue('ray_reconstruction'),
    int8: state.config.launch.dlssInt8 !== 'off', unlocker: state.config.launch.useMfgUnlocker,
    customUnlocker: !!state.config.launch.mfgUnlocker, neuralRendering: settingValue('neural_rendering') === 'on',
    frameWarp: settingValue('frame_warp'),
  }, state.boot?.platform?.agility)
}

function frameGenerationOptions(): SegmentedOption[] {
  const gen = settingValue('frame_generator')
  const xessNonIntel = gen === 'xess' && !isIntelGpu()
  const fsrOnly2x = gen === 'fsr' || (!isNvidiaGpu() && gen === 'default')
  if (!xessNonIntel && !fsrOnly2x) return segmentedTitleControls.frame_generation
  const reason = fsrOnly2x
    ? 'FSR Frame Generation supports 2× only.'
    : 'Intel XeSS Frame Generation runs at 2× on NVIDIA/AMD GPUs (3×/4× require Intel Arc).'
  return segmentedTitleControls.frame_generation.map(opt =>
    opt.value === '3x' || opt.value === '4x' ? { ...opt, disabled: true, title: reason } : opt,
  )
}

function larpRootDir(): string {
  const facts = state.boot?.platform
  if (facts && (facts.core === state.config.paths.larpExe || !facts.pickers.some(([key]) => key === 'larpExe'))) {
    return facts.runtimeDir ?? ''
  }
  return state.config.paths.larpExe.replace(/[\\/][^\\/]+$/, '')
}

function isBusyProcess(): boolean {
  return state.starting || !!state.process?.active
}

function profileEditBlocked(): boolean {
  return state.editingProfile || isBusyProcess() || state.stopping || state.runtimeBusy || state.modsBusy ||
    !!state.setupBusy || state.updateInstalling || !!state.boot.platform?.importPath
}

function settingValue(key: string, source: 'effective' | 'saved' = 'effective'): string {
  const pins = state.config?.linux?.pins
  const value = pins?.[key as keyof typeof pins] ?? state.pendingSettingWrites[key] ?? state.values[key] ?? 'default'
  // Imported NVIDIA profiles use Auto (FSR) on known non-NVIDIA GPUs. Keep the INI intact for Undo and reset.
  if (source === 'effective' && key === 'frame_generator' && value === 'dlss' && !!state.hardware && !isNvidiaGpu()) return 'default'
  return value
}

function isTitleModified(key: string): boolean {
  if (state.config?.linux?.pins && Object.hasOwn(state.config.linux.pins, key)) return false
  return settingValue(key, 'saved') !== 'default'
}

function isLaunchModified(key: keyof LaunchOptions): boolean {
  return state.config.launch[key] !== state.boot.defaultLaunch[key]
}

function isFieldModified(key: string): boolean {
  if (key === 'resolution') return state.config.launch.resolution !== state.boot.defaultLaunch.resolution
  const def = state.definitions.get(key)
  if (def && !def.launchOnly) return isTitleModified(key)
  return isLaunchModified(key as keyof LaunchOptions)
}

function selectedFrameGenProvider(multiplier = settingValue('frame_generation'), generator = settingValue('frame_generator')) {
  const int8 = state.config.launch.dlssInt8
  return frameGenProvider(isNvidiaGpu() ? state.hardware?.arch : undefined, !!int8 && int8 !== 'off', multiplier, generator)
}

function selectedLaunchHook(multiplier = settingValue('frame_generation'), generator = settingValue('frame_generator')) {
  const int8 = state.config.launch.dlssInt8
  return launchHook(isNvidiaGpu() ? state.hardware?.arch : undefined, !!int8 && int8 !== 'off', multiplier, generator,
    settingValue('neural_rendering') === 'on')
}

function unlockerRelevant(): boolean {
  return selectedLaunchHook() === 'unlocker'
}

function dlssFgStackState(multiplier = settingValue('frame_generation'), generator = settingValue('frame_generator')) {
  const provider = selectedFrameGenProvider(multiplier, generator)
  const checked = state.runtimesChecked && state.packages.length > 0
  const ok = (id: string) => checked && state.packages.some(pkg => pkg.id === id && pkg.status === 'Verified')
  // Streamline ships nvngx_dlssg.dll. Only DLSS upscaling needs nvngx_dlss.dll.
  const required = ['streamline']
  const launch = state.config.launch
  const hook = selectedLaunchHook(multiplier, generator)
  const unlock = hook === 'unlocker' && launch.useMfgUnlocker
  if (hook === 'int8') required.push('dlss-int8')
  if (unlock && !launch.mfgUnlocker) required.push('mfg')
  // A hook that only stands by for F10 needs its packages too.
  const needed = provider !== 'none' || hook === 'int8' || unlock
  return {
    provider, streamlineReady: ok('streamline'), mfgReady: ok('mfg'),
    missingIds: checked && needed ? required.filter(id => !ok(id)) : [],
  }
}

function neuralRenderingWarning(): string {
  if (state.config.linux || !warnNeuralRendering(settingValue('neural_rendering') === 'on',
    selectedFrameGenProvider(), settingValue('frame_generation'), state.config.launch.useMfgUnlocker)) return ''
  return `<div class="quick-runtime experimental-warning" role="note">
    <span>${tx('With MFG Unlocker, openNR (DLSS 5) pauses automatically to prevent a known GPU hang. On RTX 40, use native 2×. On RTX 20/30, use DLSS INT8 or FSR Frame Generation.')}</span>
  </div>`
}

export function runtimePercent(id: string): string {
  const update = state.runtimeProgress
  return update?.id === id && update.total && update.total > 0
    ? Math.min(100, Math.round(update.bytes / update.total * 100)) + '%' : ''
}

// An empty string hides the prompt while the selection settles. Only a
// manual package (including a failed automatic attempt) needs a button.
export function runtimeInstallStatus(id: string, label: string): string | undefined {
  if (state.runtimeProgress?.id === id || state.runtimeAuto?.queuedIds.includes(id)) {
    return `${tx('Installing {0}…', label)} <span data-runtime-percent="${esc(id)}">${runtimePercent(id)}</span>`
  }
  return state.runtimeAuto?.manages(id) ? '' : undefined
}

function runtimeNote(id: 'dlss' | 'xess'): string {
  if (!state.runtimesChecked) return ''
  if (id === 'xess') {
    if (!state.packages.some(pkg => pkg.id === 'xess' && pkg.status === 'Missing')) return ''
    const status = runtimeInstallStatus(id, 'Intel XeSS')
    if (status !== undefined) return status && `<div class="quick-runtime" role="note">${status}</div>`
    return `<div class="quick-runtime" role="note">
      <span>${tx('Install {0} to use this option.', 'Intel XeSS')}</span>
      <button class="btn sm" type="button" data-runtime="xess" data-unavailable="${!state.config.paths.larpExe}">${tx('Install XeSS')}</button>
    </div>`
  }
  if (state.hardwarePending) return ''
  const { missingIds } = dlssFgStackState()
  if (!missingIds.length) return ''
  const names: Record<string, string> = { streamline: 'Streamline', mfg: 'MFG Unlocker', 'dlss-int8': 'DLSS INT8' }
  const pending = missingIds.map(id => ({ id, status: runtimeInstallStatus(id, names[id]) }))
  const progress = pending.find(item => item.id === state.runtimeProgress?.id) ?? pending.find(item => item.status)
  if (progress) return `<div class="quick-runtime" role="note">${progress.status}</div>`
  const manual = pending.filter(item => item.status === undefined)
  if (!manual.length) return ''
  return `<div class="quick-runtime" role="note">
    <span>${tx('Install {0} to use this option.', manual.map(item => names[item.id]).join(' + '))}</span>
    <button class="btn sm" type="button" data-action="install-dlss-fg">${tx('Install')}</button>
  </div>`
}

/** Contextual dimming rules inspired by Downhill Revived (`when` + `offHint`). */
function getFieldDimState(key: string): { disabled: boolean; offHint?: string } {
  if (state.config?.linux?.pins && Object.hasOwn(state.config.linux.pins, key)) {
    return { disabled: true, offHint: t('Pinned in Settings → Launcher') }
  }
  if (state.config.launch.dsInput === 'sdl' && ['dsTriggers', 'dsTriggerStrength', 'dsLightbar'].includes(key)) {
    return { disabled: true, offHint: t('SDL mode disables adaptive triggers and light bar. USB haptics still work.') }
  }
  if (key === 'first_person_fov' && settingValue('first_person') !== 'on') {
    return { disabled: true, offHint: t('Turn on {0} first.', t('First-person view')) }
  }
  const up = settingValue('upscaler')
  const fg = settingValue('frame_generation')
  const fgOff = fg === 'default' || fg === 'off'
  const gen = settingValue('frame_generator')

  if (key === 'frame_warp' || key === 'frame_warp_reach') {
    // A saved conflict can be switched off, but its reach cannot be adjusted.
    const enabled = settingValue('frame_warp') === 'on'
    if (key === 'frame_warp' && enabled) return { disabled: false }
    if (!isNvidiaGpu()) return { disabled: true, offHint: t(friendlyDescriptions.frame_warp) }
    if (up === 'off') return { disabled: true, offHint: t('Choose DLSS, FSR or XeSS to adjust this.') }
    const dlssGen = gen === 'dlss' || gen === 'default' // Auto selects DLSS on NVIDIA.
    if (!fgOff && !dlssGen) {
      return { disabled: true, offHint: t('Frame Warp with Frame Generation requires DLSS Frame Generation.') }
    }
    if (key === 'frame_warp_reach' && !enabled) return { disabled: true, offHint: t('Turn on {0} first.', t('Reflex Frame Warp')) }
  }
  if (key === 'neural_rendering' || key === 'neural_rendering_scale') {
    // A stale preference must always be switchable off. The runtime checks
    // the selected adapter, model signature and driver before collecting guides.
    const enabled = settingValue('neural_rendering') === 'on'
    if (key === 'neural_rendering' && enabled) return { disabled: false }
    if (state.boot?.platform?.runnerChoices?.length !== 0) {
      return { disabled: true, offHint: t(friendlyDescriptions.neural_rendering) }
    }
    if (state.hardware?.vendorId !== 0x10de || !neuralRenderingGpu(state.hardware.gpu ?? '')) {
      return { disabled: true, offHint: t(friendlyDescriptions.neural_rendering) }
    }
    if (!['default', 'dlss', 'fsr', 'xess'].includes(up)) {
      return { disabled: true, offHint: t('Choose DLSS, FSR or XeSS to adjust this.') }
    }
    if (key === 'neural_rendering_scale' && !enabled) return { disabled: true, offHint: t('Turn on {0} first.', t('Neural Rendering')) }
  }
  if (!isNvidiaGpu() && ['dlssPreset', 'dlssInt8', 'ray_reconstruction', 'reflex', 'mfgUnlocker', 'useMfgUnlocker'].includes(key)) {
    return { disabled: true, offHint: t('DLSS needs an RTX card. FSR works on most GPUs.') }
  }
  if (key === 'upscaler_mode' || key === 'upscaler_sharpening') {
    if (up === 'off') return { disabled: true, offHint: t('Choose DLSS, FSR or XeSS to adjust this.') }
  }
  // INT8 can supply DLSS frame generation independently of the upscaler.
  if (key === 'dlssInt8' && frameGenProvider(state.hardware?.arch, true, fg, gen) === 'int8') return { disabled: false }
  if (key === 'dlssPreset' || key === 'ray_reconstruction' || key === 'dlssInt8') {
    if (up === 'off' || up === 'fsr' || up === 'xess') {
      return { disabled: true, offHint: t('Only when Upscaler is set to DLSS or Auto.') }
    }
  }
  if (key === 'upscaler_sharpener') {
    if (up === 'off' || up === 'xess') {
      return { disabled: true, offHint: t('Only when Upscaler is set to DLSS, FSR or Auto.') }
    }
    const sharp = settingValue('upscaler_sharpening')
    if (sharp === 'off') {
      return { disabled: true, offHint: t('Only when Upscaler Sharpening is on.') }
    }
  }
  if (key === 'frame_generator') {
    if (fgOff) return { disabled: true, offHint: t('Turn on Frame Generation above to choose DLSS, FSR, or XeSS.') }
    // Resolve Auto at click time so the generator and multiplier share one save.
    if (state.hardwarePending) return { disabled: true, offHint: t('Detecting…') }
  }
  if (key === 'useMfgUnlocker') {
    if (unlockerRelevant()) return { disabled: false }
    if (fgOff) return { disabled: true, offHint: t('Turn on Frame Generation above to use MFG-Unlocker.') }
    if (gen === 'fsr' || gen === 'xess') return { disabled: true, offHint: t('Only used with DLSS Frame Generation.') }
    return { disabled: true }
  }
  if (hdrSliderFields.includes(key) && settingValue('hdr') !== 'on') {
    return { disabled: true, offHint: t('Turn on HDR10 above to adjust this.') }
  }
  return { disabled: false }
}

function formatChoiceLabel(value: string): string {
  if (TITLE_CASE[value]) return t(TITLE_CASE[value])
  if (/^\d+x\d+$/.test(value)) return value.replace('x', '×')
  return t(value.charAt(0).toUpperCase() + value.slice(1))
}

function renderSegmentedHtml(
  kind: 'setting' | 'option',
  key: string,
  current: string,
  options: SegmentedOption[],
  disabled = false,
): string {
  const label = kind === 'setting' ? state.definitions.get(key)?.label : launchFields.find(f => f.key === key)?.label
  if (!isNvidiaGpu() && (key === 'upscaler' || key === 'frame_generator')) {
    options = options.filter(option => option.value !== 'dlss')
    if (key === 'upscaler' && current === 'dlss') current = 'default'
  }
  if (key === 'frame_generation' && options.some(opt => opt.value === current && opt.disabled)) current = '2x'
  if (key === 'upscaler_sharpener' && (settingValue('upscaler') === 'fsr' || !isNvidiaGpu())) {
    // FSR uses its built-in RCAS for saved DLSS CAS profiles.
    options = options.filter(option => option.value !== 'cas')
    if (current === 'cas') current = 'default'
  }
  const pinned = !!state.config?.linux?.pins && Object.hasOwn(state.config.linux.pins, key)
  return renderChoices(kind, key, label ?? key, current, options, disabled || pinned)
}

function formatSliderReadout(
  key: string,
  val: string,
): { text: string; isDefault: boolean; index: number; min: number; max: number; pct: number } {
  if (percentageKeys.has(key)) {
    const def = state.definitions.get(key)
    return percentageSlider(def?.choices ?? [], val, def?.defaultDetail ?? '100%')
  }
  if (key === 'first_person_fov') {
    return fovSlider(state.definitions.get(key)?.choices ?? [], val, t('Default'))
  }
  if (hdrSliderFields.includes(key)) {
    const def = state.definitions.get(key)
    const nits = key === 'hdr_peak_brightness' || key === 'hdr_paper_white'
    const format = (choice: string) => nits ? t('{0} nits', choice) : choice
    const defaultLabel = def?.defaultDetail ? t('Auto ({0})', format(def.defaultDetail)) : t('Default')
    return fovSlider(def?.choices ?? [], val, defaultLabel, format)
  }
  if (key === 'upscaler_sharpening') {
    const steps = ['off', '0.1', '0.2', '0.3', '0.4', '0.5', '0.6', '0.7', '0.8', '0.9', '1']
    if (val === 'default') return { text: t('Auto (0.2)'), isDefault: true, index: 2, min: 0, max: 10, pct: 20 }
    if (val === 'off') return { text: t('Off'), isDefault: false, index: 0, min: 0, max: 10, pct: 0 }
    const idx = Math.max(0, steps.indexOf(val))
    const numeric = Number.parseFloat(val)
    return {
      text: Number.isFinite(numeric) ? numeric.toFixed(1) : val,
      isDefault: false,
      index: idx,
      min: 0,
      max: 10,
      pct: (idx / 10) * 100,
    }
  }
  if (val === 'default') {
    return { text: t('Auto (2.40)'), isDefault: true, index: 15, min: 0, max: 30, pct: 50 }
  }
  const num = Number.parseInt(val, 10)
  const clamped = Number.isFinite(num) ? Math.min(30, Math.max(0, num)) : 15
  const gammaVal = (clamped * 0.0533 + 1.6).toFixed(2)
  return {
    text: `${clamped} · ${gammaVal}γ`,
    isDefault: false,
    index: clamped,
    min: 0,
    max: 30,
    pct: (clamped / 30) * 100,
  }
}

function defaultResolutionLabel(): string {
  const { console: profile, ultrawide } = state.config.launch
  return t('Auto ({0})', outputSize(profile, 'default', state.hardware, ultrawide))
}

function renderResolutionSelectHtml(id: string): string {
  const resDef = state.definitions.get('resolution')
  const choices = resDef?.choices ?? resolutionChoices
  const current = state.config.launch.resolution
  const opts: [string, string][] = [
    ['default', defaultResolutionLabel()],
    ...choices.map(c => [c, formatChoiceLabel(c)] as [string, string]),
  ]
  return `
    <div class="select-wrap">
      <select id="${id}" class="select-native" aria-label="${tx('Resolution')}" data-option="resolution">
        ${opts.map(([v, l]) => `<option value="${esc(v)}"${current === v ? ' selected' : ''}>${tx(l)}</option>`).join('')}
      </select>
      <span class="select-chevron">${icons.chevron}</span>
    </div>`
}

function isSeriesS(): boolean {
  return state.config.launch.console === 'series-s'
}

function nativeAvailable(): boolean {
  const { console: profile, resolution, ultrawide } = state.config.launch
  return allowsNative(profile, resolution, settingValue('upscaler'), isNvidiaGpu(), state.hardware, ultrawide)
}

// Keep a saved Native preference when changing profile or resolution. Display
// the effective fallback without silently overwriting the player's INI.
function displayChoice(key: string): string {
  const value = settingValue(key)
  return key === 'upscaler_mode' && value === 'native' && !nativeAvailable() ? 'quality' : value
}

function choicesFor(key: string, choices: string[]): string[] {
  return key === 'upscaler_mode' && !nativeAvailable() ? choices.filter(c => c !== 'native') : choices
}

function renderUpscalerModeSelectHtml(id: string, disabled = false): string {
  const def = state.definitions.get('upscaler_mode')
  disabled ||= !!state.config?.linux?.pins.upscaler_mode
  const choices = choicesFor('upscaler_mode', def?.choices ?? ['native', 'ultra quality', 'quality', 'balanced', 'performance', 'ultra performance'])
  const current = displayChoice('upscaler_mode')
  const { console: profile, resolution, ultrawide } = state.config.launch
  const backend = settingValue('upscaler')
  const opts = ['default', ...choices].map(mode => {
    const size = renderDimensions(profile, resolution, mode, backend, isNvidiaGpu(), state.hardware, ultrawide)
    const label = mode === 'default' && size
      ? t('Auto ({0})', formatChoiceLabel(defaultUpscalerMode(profile))) : formatChoiceLabel(mode)
    return [mode, size ? `${label} · \u2066${size}\u2069` : label]
  })
  return `
    <div class="select-wrap">
      <select id="${id}" class="select-native" aria-label="${tx(def?.label ?? 'Upscaler mode')}" data-setting="upscaler_mode"${disabled ? ' disabled' : ''}>
        ${opts.map(([v, l]) => `<option value="${esc(v)}"${current === v ? ' selected' : ''}>${esc(l)}</option>`).join('')}
      </select>
      <span class="select-chevron">${icons.chevron}</span>
    </div>`
}

function renderTitleSettingRow(def: Definition): string {
  const decoration = def.key === 'decoration_resolution_shift' ? decorationResolution : undefined
  const label = decoration?.label ?? def.label
  const isRes = def.launchOnly && def.key === 'resolution'
  const current = isRes ? state.config.launch.resolution : displayChoice(def.key)
  const modified = isRes ? isLaunchModified('resolution') : isTitleModified(def.key)
  const dim = getFieldDimState(def.key)
  const id = 'setting-' + def.key
  const desc = dim.disabled && dim.offHint ? dim.offHint
    : def.key === 'upscaler_mode' && isSeriesS() && !nativeAvailable()
      ? 'Series S DLAA requires DLSS and a resolution up to 2560×1440.'
      : friendlyDescriptions[def.key] ?? (def.advanced ? '' : def.description)

  let controlHtml = ''
  let cellClass = 'setting-control-cell'

  if (!isRes && (def.key === 'upscaler_sharpening' || def.key === 'gamma' || def.key === 'first_person_fov' || hdrSliderFields.includes(def.key) || percentageKeys.has(def.key))) {
    const sl = formatSliderReadout(def.key, current)
    controlHtml = `
      <div class="slider-control">
        <input type="range" id="${id}" class="slider-input ${sl.isDefault ? 'is-default' : ''}"
          data-slider="${esc(def.key)}" min="${sl.min}" max="${sl.max}" step="1" value="${sl.index}"
          style="--fill:${sl.pct}%" aria-label="${tx(label)}" aria-valuetext="${esc(sl.text)}"${dim.disabled ? ' disabled' : ''}>
        <span class="slider-readout ${sl.isDefault ? 'is-default' : ''}" id="slider-readout-${esc(def.key)}">${esc(sl.text)}</span>
      </div>`
  } else if (def.key === 'upscaler_mode') {
    cellClass += ' wide'
    controlHtml = renderUpscalerModeSelectHtml(id, dim.disabled)
  } else if (!isRes && titleSwitchOff[def.key]) {
    controlHtml = renderSwitch('title-switch', def.key, label, current === 'on', dim.disabled)
  } else if (!isRes && segmentedTitleControls[def.key]) {
    const segOptions = def.key === 'frame_generation' ? frameGenerationOptions() : segmentedTitleControls[def.key]
    controlHtml = renderSegmentedHtml('setting', def.key, current, segOptions, dim.disabled)
  } else if (!isRes && isBinarySwitchDef(def)) {
    controlHtml = renderSegmentedHtml('setting', def.key, current, automaticSwitchOptions, dim.disabled)
  } else {
    cellClass += ' wide'
    const defaultLabel = isRes
      ? defaultResolutionLabel()
      : def.defaultDetail
        ? t('Auto ({0})', formatChoiceLabel(def.defaultDetail))
        : t('Auto')
    const opts: [string, string][] = [
      ['default', defaultLabel],
      ...def.choices.map(choice => [choice, decoration?.choices[choice] ?? formatChoiceLabel(choice)] as [string, string]),
    ]
    const attr = isRes ? 'data-option="resolution"' : `data-setting="${esc(def.key)}"`
    controlHtml = `
      <div class="select-wrap">
        <select id="${id}" class="select-native" ${attr}${dim.disabled ? ' disabled' : ''}>
          ${opts.map(([v, l]) => `<option value="${esc(v)}"${current === v ? ' selected' : ''}>${tx(l)}</option>`).join('')}
        </select>
        <span class="select-chevron">${icons.chevron}</span>
      </div>`
  }

  return `
    <div class="setting-row ${modified ? 'is-modified' : ''} ${dim.disabled ? 'is-dimmed' : ''}" data-row-key="${esc(def.key)}">
      <div class="setting-info">
        <div class="setting-label-row">
          ${!isRes && !titleSwitchOff[def.key] && (segmentedTitleControls[def.key] || isBinarySwitchDef(def))
            ? `<span class="setting-label">${tx(label)}</span>`
            : `<label class="setting-label" for="${id}">${tx(label)}</label>`}
          <span class="mod-dot" title="${esc(t('Modified from default'))}"></span>
        </div>
        ${desc ? '<p class="setting-desc">' + tx(desc) + '</p>' : ''}
        ${def.key === 'draw_scale' && settingValue('lod_scale') !== 'default' ? `<p class="setting-desc">
          ${tx('Object distance is set separately under {0}.', t('Engine overrides'))}
          <button type="button" class="link-btn" data-revert-kind="setting" data-revert-key="lod_scale">${tx('Reset')}</button>
        </p>` : ''}
      </div>
      <div class="${cellClass}">
        <button type="button" class="btn sm icon-only ghost revert-btn"
          data-revert-kind="${isRes ? 'option' : 'setting'}" data-revert-key="${esc(def.key)}"
          title="${tx('Reset {0}', t(label))}" aria-label="${tx('Reset {0}', t(label))}"${dim.disabled ? ' disabled' : ''}>${icons.revert}</button>
        ${controlHtml}
      </div>
    </div>`
}

// Some catalogs use "Native" for display resolution. Give controller input
// its own translation key while keeping the English selector compact.
function launchChoiceLabel(label: string): string {
  return label === 'Native input' && getLanguage() === 'en' ? 'Native' : t(label)
}

function renderLaunchFieldRow(field: LaunchFieldMeta, customControl?: string): string {
  const id = field.control === 'dll' ? 'path-mfgUnlocker' : 'option-' + field.key
  const val = state.config.launch[field.key]
  const modified = isLaunchModified(field.key)
  const dim = getFieldDimState(field.key)

  let desc = dim.disabled && dim.offHint ? dim.offHint : field.description

  if (field.key === 'dsInput' && val === 'native') {
    desc = t('Other controllers pause while a PlayStation controller is connected.')
  }
  if (field.key === 'dsInput' && val === 'sdl') {
    desc = t('SDL mode disables adaptive triggers and light bar. USB haptics still work.')
    // Runtime checks cover the executable folder only. A custom LARP_SDL_PATH
    // can still work, and a missing license alone does not prevent SDL loading.
    const sdl = state.runtimesChecked && state.packages.find(pkg => pkg.id === 'sdl')
    if (sdl && (sdl.missing.includes('SDL3.dll') || sdl.mismatched.includes('SDL3.dll'))) {
      desc += ' ' + t('Check SDL3.dll in Runtimes or in your custom SDL folder.')
    }
  }

  if (field.control === 'dll') {
    const strVal = String(val ?? '')
    return `
      <div class="setting-row is-path-row ${modified ? 'is-modified' : ''}" data-row-key="${esc(field.key)}">
        <div class="setting-path-head">
          <div class="setting-info">
            <div class="setting-label-row">
              <label class="setting-label" for="${id}">${tx(field.label)}</label>
              <span class="mod-dot" title="${tx('Modified from default')}"></span>
            </div>
            <p class="setting-desc">${tx(desc)}</p>
          </div>
          <button type="button" class="btn sm icon-only ghost revert-btn"
            data-revert-kind="option" data-revert-key="${esc(field.key)}"
            title="${tx('Clear {0}', t(field.label))}" aria-label="${tx('Clear {0}', t(field.label))}">${icons.revert}</button>
        </div>
        <div class="path-input-group">
          <input class="input" id="${id}" data-path="mfgUnlocker" spellcheck="false"
            value="${esc(strVal)}" placeholder="${tx('Auto · uses built-in mfg/MFGUnlocker.dll')}" title="${esc(strVal)}">
          ${strVal ? `<button type="button" class="btn sm icon-only ghost" data-clear-path="mfgUnlocker" title="${tx('Clear override')}" aria-label="${tx('Clear override')}">${icons.close}</button>` : ''}
          <button type="button" class="btn sm" id="browse-mfgUnlocker" data-pick="mfgUnlocker">${icons.folder}<span>${tx('Browse')}</span></button>
        </div>
      </div>`
  }

  let controlHtml = ''
  let cellClass = 'setting-control-cell'

  if (field.control === 'segmented' && field.choices) {
    controlHtml = customControl ?? renderSegmentedHtml(
      'option',
      field.key,
      String(val),
      field.choices.map(([v, l]) => ({ value: v, label: l })),
      dim.disabled,
    )
  } else if (field.control === 'select' && field.choices) {
    cellClass += ' wide'
    controlHtml = `
      <div class="select-wrap">
        <select id="${id}" class="select-native" data-option="${esc(field.key)}"${dim.disabled ? ' disabled' : ''}>
          ${field.choices.map(([v, l]) => `<option value="${esc(v)}"${String(val) === v ? ' selected' : ''}>${esc(launchChoiceLabel(l))}</option>`).join('')}
        </select>
        <span class="select-chevron">${icons.chevron}</span>
      </div>`
  } else if (field.control === 'toggle') {
    const checked = Boolean(val) && !(field.key === 'useMfgUnlocker' && dim.disabled)
    controlHtml = renderSwitch('option', field.key, field.label, checked, dim.disabled)
  } else {
    cellClass += field.key === 'mipBias' ? ' wide' : ' num-cell'
    controlHtml = `
      <div class="num-wrap ${field.unit ? 'has-unit' : ''}">
        <input id="${id}" class="input" type="number" data-option="${esc(field.key)}"
          value="${val == null ? '' : esc(val)}"
          ${field.min != null ? `min="${field.min}"` : ''}
          ${field.max != null ? `max="${field.max}"` : ''}
          step="${field.control === 'integer' ? '1' : 'any'}"
          placeholder="${esc(t(field.placeholder ?? ''))}"${dim.disabled ? ' disabled' : ''}>
        ${field.unit ? `<span class="num-unit">${esc(field.unit)}</span>` : ''}
      </div>`
  }

  return `
    <div class="setting-row ${modified ? 'is-modified' : ''} ${dim.disabled ? 'is-dimmed' : ''}" data-row-key="${esc(field.key)}">
      <div class="setting-info">
        <div class="setting-label-row">
          ${field.control === 'segmented'
            ? `<span class="setting-label">${tx(field.label)}</span>`
            : `<label class="setting-label" for="${id}">${tx(field.label)}</label>`}
          <span class="mod-dot" title="${esc(t('Modified from default'))}"></span>
        </div>
        ${desc ? '<p class="setting-desc">' + tx(desc) + '</p>' : ''}
      </div>
      <div class="${cellClass}">
        <button type="button" class="btn sm icon-only ghost revert-btn"
          data-revert-kind="option" data-revert-key="${esc(field.key)}"
          title="${tx('Reset {0}', t(field.label))}" aria-label="${tx('Reset {0}', t(field.label))}"${dim.disabled ? ' disabled' : ''}>${icons.revert}</button>
        ${controlHtml}
      </div>
    </div>`
}

function pathIndicator(key: keyof Paths) {
  const { state: status, detail } = state.pathStates[key]
  return {
    dot: 'dot ' + (status === 'ok' ? 'ok' : status === 'optional' ? 'hollow' : 'warn'),
    label: 'path-state-inline ' + (status === 'ok' ? 'ok' : status === 'optional' ? '' : 'warn'),
    invalid: status === 'error' || status === 'missing',
    detail: backendText(detail),
  }
}

function renderPathSettingRow(key: keyof Paths): string {
  const field = pathFields.find(f => f.key === key)!
  const facts = state.boot?.platform
  const fixed = key === 'larpExe' && facts && !facts.pickers.some(([id]) => id === key)
  const file = key === 'gameDir' && facts?.pickers.some(([id, type]) => id === key && type === 'fileOrDirectory')
  const help = fixed ? t('The core is bundled with the launcher.') : file ? t('Choose the game executable or its folder') : t(field.help)
  const val = key === 'cacheDir' && state.cacheEdit ? state.cacheEdit.value : state.config.paths[key]
  const status = pathIndicator(key)
  const clearBtn =
    field.optional && val
      ? `<button type="button" class="btn sm icon-only ghost" data-clear-path="${field.key}" title="${tx('Clear {0}', t(field.label))}" aria-label="${tx('Clear {0}', t(field.label))}">${icons.close}</button>`
      : ''

  return `
    <div class="setting-row is-path-row" data-path-row="${field.key}">
      <div class="setting-path-head">
        <div class="setting-info">
          <div class="setting-label-row">
            <span class="${status.dot}" id="path-dot-${field.key}"></span>
            <label class="setting-label" for="path-${field.key}">${tx(field.label)}</label>
            <span class="${status.label}" id="path-state-${field.key}">${esc(status.detail)}</span>
          </div>
          <p class="setting-desc">${esc(help)}</p>
        </div>
      </div>
      <div class="path-input-group">
        <input class="input" dir="ltr" id="path-${field.key}" ${fixed ? 'readonly' : `data-path="${field.key}"`} spellcheck="false"
          aria-describedby="path-state-${field.key}" aria-invalid="${status.invalid}"
          value="${esc(val)}" placeholder="${esc(help)}" title="${esc(val)}">
        ${clearBtn}
        ${field.key === 'cacheDir' ? `<button type="button" class="btn sm" id="open-cache" data-action="open-cache">${tx('Open shader cache')}</button>` : ''}
        ${file ? `<button type="button" class="btn sm" data-runner-action="gameFile">${tx('Choose file')}</button>` : ''}
        ${fixed ? (status.invalid && facts.runtimeDir ? `<button type="button" class="btn sm" data-runner-action="repair">${tx('Use bundled core')}</button>` : '')
          : `<button type="button" class="btn sm" id="browse-${field.key}" data-pick="${field.key}">${icons.folder}<span>${file ? tx('Choose folder') : tx('Browse')}</span></button>`}
      </div>
    </div>`
}

function renderFieldByKey(key: string): string {
  const def = state.definitions.get(key)
  if (def) return renderTitleSettingRow(def)
  const lf = launchFields.find(f => f.key === key)
  if (lf) return renderLaunchFieldRow(lf)
  return ''
}

// Keep the same keyboard target through synchronous UI redraws. A reset button
// disappears when the value returns to its default, so focus its control instead.
function replaceContent(host: HTMLElement, html: string | DocumentFragment): void {
  const active = document.activeElement
  const previous = active instanceof HTMLElement && host.contains(active) ? active : null
  const rowKey = previous?.dataset.revertKey ?? previous?.dataset.clearPath
  if (typeof html === 'string') host.innerHTML = html
  else host.replaceChildren(html)
  if (!previous) return
  const next = rowKey
    ? el('path-' + rowKey) ?? host.querySelector<HTMLElement>(`[data-row-key="${CSS.escape(rowKey)}"] :is(input, select, [role="radio"][tabindex="0"])`)
    : previous.id ? el(previous.id) : null
  next?.focus({ preventScroll: true })
}

// Opening links and removing files require an explicit click on their own row.
// Pagefile and DXR changes are reviewed one by one in their own preview.
function isBulkSetupFix(check: SetupCheck): boolean {
  return Boolean(check.fix) && !['gpu', 'driver', 'shaders', 'pagefile', 'dxr'].includes(check.id)
}

function focusPath(key: string): void {
  const input = el('path-' + key)
  input?.focus({ preventScroll: true })
  input?.closest('.setting-row')?.scrollIntoView({ block: 'center' })
}

export {
  baseName,
  compactGpuName,
  displayChoice,
  dlssFgStackState,
  el,
  focusPath,
  formatBytes,
  formatChoiceLabel,
  formatDuration,
  formatSliderReadout,
  formatTimestamp,
  frameGenerationOptions,
  getFieldDimState,
  isBulkSetupFix,
  isBusyProcess,
  isFieldModified,
  isIntelGpu,
  isNvidiaGpu,
  isLaunchModified,
  isTitleModified,
  larpRootDir,
  launchChoiceLabel,
  neuralRenderingWarning,
  pathIndicator,
  profileEditBlocked,
  renderFieldByKey,
  renderLaunchFieldRow,
  renderPathSettingRow,
  renderResolutionSelectHtml,
  renderSegmentedHtml,
  renderTitleSettingRow,
  renderUpscalerModeSelectHtml,
  replaceContent,
  runtimeNote,
  selectedFrameGenProvider,
  selectedRuntimes,
  unlockerRelevant,
  settingValue,
  tx,
}
