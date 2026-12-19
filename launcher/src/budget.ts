import { allowsNative, defaultUpscalerMode, outputSize } from './controls'
import type { Config, Hardware, LaunchOptions, Values } from './types'
import m from './vram-model.json' with { type: 'json' }

type Segment = { id: string; labelKey: string; gb: number; kind: 'base' | 'feature' | 'experimental' }
type Reason = { key: string; params: string[] }
export const presetAdvice = 'DLSS preset {0} is demanding on this GPU. Try preset K.'
const trims = [
  ['neural_rendering', 'off'], ['ray_reconstruction', 'off'], ['frame_warp', 'off'],
  ['dlssInt8', 'off'], ['dlssPreset', 'default'], ['texture_detail', '1 level down'],
  ['texture_detail', '2 levels down'], ['frame_generation', 'off'], ['upscaler_mode', 'performance'], ['console', 'series-s'],
] as const
type TrimKey = typeof trims[number][0]
type TrimAction = { key: TrimKey; value: string }
type LaunchTrimKey = Extract<TrimKey, keyof LaunchOptions>

function isLaunchTrim(key: TrimKey): key is LaunchTrimKey {
  return key === 'console' || key === 'dlssPreset' || key === 'dlssInt8'
}

export interface ConfigFit {
  verdict: 'fits' | 'tight' | 'over'
  estimated_gb: number
  budget_gb: number
  total_vram_gb: number
  arch: Hardware['arch']
  segments: Segment[]
  flagged_controls: string[]
  reasons: Reason[]
  trim_actions: TrimAction[]
  observed?: VramObserved
}

function signatureFields(hw: Hardware | undefined, launch: LaunchOptions, v: Values) {
  return {
    console: launch.console, resolution: outputSize(launch.console, launch.resolution, hw, launch.ultrawide),
    dlssPreset: launch.dlssPreset, dlssInt8: launch.dlssInt8,
    streamBudget: launch.streamBudget ?? 0, cardBudget: launch.cardBudget ?? 0, keptMipsMb: launch.keptMipsMb ?? 0,
    upscaler: v.upscaler ?? 'default', upscalerMode: v.upscaler_mode ?? 'default', scalingMode: v.scaling_mode ?? 'default',
    rayReconstruction: v.ray_reconstruction ?? 'default', frameGeneration: v.frame_generation ?? 'default',
    frameGenerator: v.frame_generator ?? 'default', textureDetail: v.texture_detail ?? 'default',
    frameWarp: v.frame_warp ?? 'default', neuralRendering: v.neural_rendering ?? 'default',
    neuralRenderingScale: v.neural_rendering_scale ?? 'default',
    bvhQuality: v.bvh_quality ?? 'default', vehicleMaxTextureQuality: v.vehicle_max_texture_quality ?? 'default',
    proDetail: launch.console === 'series-x' && v.bvh_quality === 'ultra' && v.vehicle_max_texture_quality === 'ultra',
  }
}

export type VramObserved = ReturnType<typeof signatureFields> & {
  schema: number; gpu: string; driverVersion: string; windows: number
  peakUsedMb: number; medianUsedMb: number; medianBudgetMb: number
  maxPressureLevel: number; overTargetSamples: number; totalSamples: number
}

export function fitHardware(hw: Hardware | undefined) {
  return [hw?.gpu, hw?.driverVersion, hw?.arch, hw?.vendorId, hw?.vramBytes]
}

export function fitSignature(hw: Hardware | undefined, config: Config, values: Values): string {
  return JSON.stringify([...fitHardware(hw),
    signatureFields(hw, config.launch, { ...values, ...config.linux?.pins })])
}

const clamp = (value: number, low: number, high: number) => Math.max(low, Math.min(value, high))
// Match Rust f64::round, including negative half-MiB adjustments.
const round = (value: number) => Math.sign(value) * Math.round(Math.abs(value))

// Match pager::auto_category_target, including its 64 KiB alignment. Only
// fall back to the process budget for the size check if VRAM is unknown.
function autoStreamMiB(bytes: number, budget: number, nvidiaWine: boolean, x: boolean) {
  const physical = bytes / 2 ** 20 || budget
  const available = Math.min(physical, budget)
  if (available <= 0 || (!nvidiaWine && physical >= m.split)) return x ? m.stream_x : m.stream_s
  const divisor = nvidiaWine ? m.stream_wine_divisor : m.stream_divisor
  const cap = nvidiaWine ? m.stream_wine_cap_mib : m.stream_cap_mib
  return Math.min(Math.floor(available * 16 / divisor) / 16, cap)
}

function measure(hw: Hardware | undefined, launch: LaunchOptions, values: Values, linux: boolean, observedBudget: number): ConfigFit {
  const arch = hw?.arch ?? 'unknown'
  const total = Math.round((hw?.vramBytes ?? 0) / 2 ** 20)
  const reserve = clamp(Math.floor(total * m.reserve_percent / 100), m.reserve_min, m.reserve_max)
  let budget = observedBudget > 0 ? observedBudget : Math.max(0, total - reserve)
  if (launch.cardBudget && launch.cardBudget > 0) budget = Math.min(launch.cardBudget, budget)
  const tier = budget < m.split ? 0 : 1
  const s = signatureFields(hw, launch, values)
  const x = s.console === 'series-x'
  const nvidia = hw?.vendorId === 0x10de || ['turing', 'ampere', 'ada', 'blackwell'].includes(arch)
  const amd = hw?.vendorId === 0x1002 || arch.startsWith('rdna')
  const enabled = s.upscaler !== 'off'
  const dlss = nvidia && ['dlss', 'default'].includes(s.upscaler)
  const rr = dlss && s.rayReconstruction === 'on'
  const scales: Record<string, number[]> = m.scales
  // Match the mode selector without changing the saved preference or observation signature.
  const mode = s.upscalerMode === 'native' && !allowsNative(s.console, s.resolution, s.upscaler, nvidia, hw)
    ? 'quality' : s.upscalerMode
  const ratio = Object.hasOwn(scales, mode) ? scales[mode] : []
  const [a, b] = enabled ? ratio : s.scalingMode.split('/').map(Number)
  const [da, db] = scales[defaultUpscalerMode(s.console)]
  const scale = a > 0 && b >= a ? a / b : da / db
  const [w, h] = s.resolution.split('x').map(Number)
  const pixels = w > 0 && h > 0 && w <= 65535 && h <= 65535 ? w * h : m.output_pixels
  const out = pixels / 1e6
  const delta = out - m.output_pixels / 1e6
  const output = clamp(round(delta * m.output_rate), m.output_min, m.output_max)
  const internal = clamp(round((out * scale * scale - m.internal_pixels / 1e6) * m.internal_rate), m.internal_min, m.internal_max)
  let base = (x ? m.series_x : m.series_s)[tier] + Math.min(output, 0) + Math.min(internal, 0)
  if (amd) base += m.amd[tier]
  if (s.textureDetail === '1 level down') base -= m.texture_one[tier]
  if (s.textureDetail === '2 levels down') base -= m.texture_two[tier]
  if (s.streamBudget > 0) {
    const auto = autoStreamMiB(hw?.vramBytes ?? 0, budget, linux && nvidia, x)
    base += clamp(round((s.streamBudget - auto) * m.stream_percent / 100), m.stream_min, m.stream_max)
  }
  if (s.keptMipsMb > 0) {
    const auto = clamp(Math.floor(budget / m.kept_divisor), m.kept_min, m.kept_max)
    base += round((s.keptMipsMb - auto) * m.kept_percent / 100)
  }

  const segments: Segment[] = []
  let estimate = 0
  function add(id: string, labelKey: string, cost: number, kind: Segment['kind']) {
    if (cost <= 0) return
    estimate += cost
    segments.push({ id, labelKey, gb: cost / 1024, kind })
  }
  add('console', x ? 'Series X' : 'Series S', base, 'base')
  if (s.proDetail) add('proDetail', 'PS5 Pro detail', m.pro[tier], 'base')
  add('resolution', 'Resolution', output, 'base')
  add('upscaler_mode', 'Upscaler mode', internal, 'feature')
  const extra = Math.max(0, round(delta * m.feature_rate))
  if (rr) add('ray_reconstruction', 'Ray Reconstruction',
    m.rr[tier] - (s.dlssInt8 !== 'off' ? m.int8_discount : 0) + extra, 'experimental')
  if (nvidia && enabled && s.neuralRendering === 'on' && !linux) {
    const nr = ['25%', '50%', '75%'].includes(s.neuralRenderingScale) ? parseInt(s.neuralRenderingScale) / 100 : 1
    add('neural_rendering', 'Neural Rendering',
      m.neural_base + round(m.neural_rate * (out / (m.output_pixels / 1e6)) * nr * nr), 'experimental')
  }
  // An imported DLSS preference falls back to FSR without changing the saved signature.
  const fallback = !nvidia && s.frameGenerator === 'dlss'
  const multiplier = fallback && ['3x', '4x'].includes(s.frameGeneration) ? '2x' : s.frameGeneration
  const fg = enabled ? m.fg[['2x', '3x', '4x'].indexOf(multiplier)] : 0
  const alternate = fallback || ['fsr', 'xess'].includes(s.frameGenerator)
  if (fg) add('frame_generation', 'Frame generation', fg + (alternate ? m.alternate_generator : 0) + extra, 'feature')
  if (nvidia && enabled && s.frameWarp === 'on' && (!fg || !alternate)) {
    add('frame_warp', 'Reflex Frame Warp',
      (fg ? m.warp_with_fg : m.warp) + Math.max(0, round(delta * m.warp_rate)), 'experimental')
  }

  const over = budget > 0 && estimate >= budget + m.over
  const tight = budget > 0 && estimate + Math.max(Math.floor(budget / m.margin_divisor), m.margin_min) >= budget
  const flagged_controls: string[] = []
  const reasons: Reason[] = []
  if (tight) {
    flagged_controls.push(...segments.map(s => s.id).filter(id => id !== 'console' || x))
    if (s.textureDetail !== '2 levels down') flagged_controls.push('texture_detail')
    reasons.push({ key: over ? 'Likely too much for this GPU. Expect stutter or softer textures.'
      : 'Fits. Distant textures may soften in busy areas.', params: [] })
  }
  const int8Preset = ['m-int8', 'm-perf'].includes(launch.dlssInt8) ? 'M'
    : ['l-int8', 'l-perf'].includes(launch.dlssInt8) ? 'L' : undefined
  const preset = int8Preset ?? launch.dlssPreset
  const compute = budget > 0 && dlss && !rr
    && (arch === 'turing' || arch === 'ampere') && ['M', 'L'].includes(preset)
  if (compute) {
    flagged_controls.push(int8Preset ? 'dlssInt8' : 'dlssPreset')
    reasons.push({ key: presetAdvice, params: [preset] })
  }
  return {
    verdict: over ? 'over' : tight || compute ? 'tight' : 'fits',
    estimated_gb: estimate / 1024, budget_gb: budget / 1024, total_vram_gb: total / 1024,
    arch, segments, flagged_controls, reasons, trim_actions: [],
  }
}

export function evaluateConfigFit(hw: Hardware | undefined, config: Config, settings: Values, last?: VramObserved): ConfigFit {
  const launch = { ...config.launch }
  const values: Values = { ...settings, ...config.linux?.pins }
  const observed = last?.schema === 1 && last.windows >= 3 && last.gpu && last.gpu === hw?.gpu
    && last.driverVersion && last.driverVersion === hw.driverVersion ? last : undefined
  const measureCurrent = () => measure(hw, launch, values, !!config.linux, observed?.medianBudgetMb ?? 0)
  const fit = measureCurrent()
  if (observed && Object.entries(signatureFields(hw, launch, values)).every(([key, value]) =>
    observed[key as keyof VramObserved] === value)) fit.observed = observed
  let current = fit
  for (const [key, value] of trims) {
    if (current.verdict === 'fits') break
    if (current.verdict !== 'over' && key !== 'dlssInt8' && key !== 'dlssPreset') continue
    if (!current.flagged_controls.includes(key) || Object.hasOwn(config.linux?.pins ?? {}, key)) continue
    if (key === 'texture_detail' && values[key] === value) continue
    if (isLaunchTrim(key)) launch[key] = value
    else values[key] = value
    const next = measureCurrent()
    if (next.estimated_gb >= current.estimated_gb && key !== 'dlssInt8' && key !== 'dlssPreset') {
      if (isLaunchTrim(key)) launch[key] = config.launch[key]
      else values[key] = settings[key]
      continue
    }
    fit.trim_actions.push({ key, value })
    current = next
  }
  return fit
}

// Capture only changed fields. A missing override is restored by a default write.
export function trimEdits(config: Config, settings: Values, actions: TrimAction[]) {
  const edit = () => ({ launch: {} as Partial<Pick<LaunchOptions, LaunchTrimKey>>, settings: {} as Values })
  const apply = edit(), undo = edit()
  for (const { key, value } of actions) {
    if (isLaunchTrim(key)) {
      apply.launch[key] = value
      undo.launch[key] = config.launch[key]
    } else {
      apply.settings[key] = value
      undo.settings[key] = settings[key] ?? 'default'
    }
  }
  return { apply, undo }
}
