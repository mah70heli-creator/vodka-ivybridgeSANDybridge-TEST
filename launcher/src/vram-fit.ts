import { evaluateConfigFit, fitHardware, fitSignature, trimEdits, type ConfigFit } from './budget'
import { icons } from './controls'
import {
  activeConsoleProfile, applyPreset, clearPresetHistory, consoleProfileEdit,
  graphicsPresets, matchesPreset, presetUndo, type GraphicsPreset,
} from './graphics-presets'
import { getLanguage } from './i18n'
import { tx } from './render'
import { state } from './state'
import { views } from './views'
import './vram-fit.css'

let lastTrim: { context: string; signature: string; apply: GraphicsPreset; undo: GraphicsPreset } | undefined

// Identical fit signatures can belong to different profiles.
export function clearTrimUndo(profileChanged = false): void {
  if (profileChanged) clearPresetHistory()
  lastTrim = undefined
}

function fitValues() {
  return { ...state.values, ...state.pendingSettingWrites }
}

function trimContext() {
  // Console and its detail overrides must be undone together.
  return JSON.stringify([state.config.paths.dataDir, state.config.launch.console, ...fitHardware(state.hardware)])
}

// Drop unchanged tier defaults and relinquish individual fields as soon as
// the player edits them. A missing INI override is the saved 'default' value.
function refreshTrimUndo() {
  if (!lastTrim) return
  if (lastTrim.context !== trimContext()) {
    lastTrim = undefined
    return
  }
  const { apply, undo } = lastTrim
  const current = presetUndo(undo)
  for (const key of Object.keys(undo.launch) as (keyof GraphicsPreset['launch'])[]) {
    if (undo.launch[key] === apply.launch[key] || current.launch[key] !== apply.launch[key]) delete undo.launch[key]
  }
  for (const key of Object.keys(undo.settings)) {
    if (undo.settings[key] === apply.settings[key] || current.settings[key] !== apply.settings[key]) delete undo.settings[key]
  }
  if (!Object.keys(undo.launch).length && !Object.keys(undo.settings).length) lastTrim = undefined
}

export function currentFit(): ConfigFit {
  // Hardware detection and the first settings read race at startup. Don't
  // offer to trim based on temporary defaults.
  const hardware = state.settingsLoaded && !state.hardwarePending ? state.hardware : undefined
  if (hardware) refreshTrimUndo()
  return evaluateConfigFit(hardware, state.config, fitValues(), state.vramObserved)
}

function number(value: number) {
  return value.toLocaleString(getLanguage(), { minimumFractionDigits: 1, maximumFractionDigits: 1 })
}

function reasonText({ key, params }: ConfigFit['reasons'][number]) {
  return tx(key, ...params.map(value => Number.isFinite(Number(value)) ? number(Number(value)) : value))
}

/** What uses VRAM, biggest first. PS5 Pro detail is part of the console choice. */
function contributors(fit: ConfigFit) {
  const pro = fit.segments.find(part => part.id === 'proDetail')?.gb ?? 0
  return fit.segments.filter(part => part.id !== 'proDetail')
    .map(part => part.id === 'console' && pro ? { ...part, gb: part.gb + pro, labelKey: 'PS5 Pro' } : part)
    .sort((a, b) => b.gb - a.gb)
}

export function renderFitBar(fit: ConfigFit, open = false): string {
  if (!fit.budget_gb) return ''
  const scale = Math.max(fit.estimated_gb, fit.total_vram_gb, fit.budget_gb)
  const last = fit.observed
  const uncertainty = last ? 0.15 : 0.3
  const [low, high] = [fit.estimated_gb - uncertainty, fit.estimated_gb + uncertainty].map(number)
  const range = tx('About {0}-{1} GB of ~{2} GB', low, high, number(fit.budget_gb))
  const history = last && tx(last.maxPressureLevel <= 1 && last.overTargetSamples * 100 <= last.totalSamples
    ? 'Last run: {0} GB peak of {1} GB (no memory slowdowns)'
    : 'Last run: {0} GB peak of {1} GB (memory pressure seen)',
    number(last.peakUsedMb / 1024), number(fit.budget_gb))
  const detail = fitValues().texture_detail
  const reasons = fit.verdict === 'fits'
    ? [['1 level down', '2 levels down'].includes(detail) ? tx('Fits.') : tx('Fits. Full texture detail.')]
    : fit.reasons.map(reasonText)
  const percent = (gb: number) => 100 * gb / scale
  // Keep all contributors visible even if the estimate exceeds physical memory.
  const parts = contributors(fit)
  const spread = Math.min(uncertainty, scale - fit.estimated_gb)
  return `<section class="fit-meter ${fit.verdict}${open ? ' open' : ''}" aria-label="${tx('Approx. VRAM fit')}">
    <button type="button" id="vram-toggle" data-action="toggle-vram" aria-expanded="${open}" aria-controls="vram-uses"
      title="${tx('Show what uses VRAM')}" aria-label="${tx('VRAM')} · ${range}">
      <strong>${tx('VRAM')}</strong>
      <span class="fit-range">${tx('{0} of {1} GB', '\u0000', number(fit.budget_gb)).replace('\u0000', `<b>${low}–${high}</b>`)}</span>
      ${icons.chevron}
    </button>
    <div class="fit-track" aria-hidden="true" style="--limit:${percent(fit.budget_gb)}%">${
      parts.map(part => `<i data-segment="${part.id}" style="width:${percent(part.gb)}%"></i>`).join('')
    }${spread > 0 ? `<i class="fit-spread" style="width:${percent(spread)}%"></i>` : ''}</div>
    <div class="fit-uses" id="vram-uses"${open ? '' : ' hidden'}>
      ${reasons.map(text => `<p class="fit-reason">${text}</p>`).join('')}
      ${parts.map(part => `<button type="button" id="uses-${part.id}" data-use="${part.id}">
        <span>${tx(part.labelKey)}</span> <bdi>${tx('{0} GB', number(part.gb))}</bdi></button>`).join('')}
      ${history ? `<p class="fit-history">${history}</p>` : ''}
    </div>
  </section>`
}

// Try a smaller texture adjustment before changing profiles. Keep the tier and frame generation
// whenever possible and commit the whole trim as one undoable settings batch.
function lowerTier(fit: ConfigFit) {
  const presets = graphicsPresets()
  const active = presets.findIndex(matchesPreset)
  const profile = activeConsoleProfile()
  if (active < 0 && profile !== 'ps5-pro') return undefined // Custom: use granular trims.

  const edit: GraphicsPreset = { launch: {}, settings: {} }
  const measure = () => evaluateConfigFit(state.hardware,
    { ...state.config, launch: { ...state.config.launch, ...edit.launch } },
    { ...fitValues(), ...edit.settings }, state.vramObserved)
  let result = fit
  for (const action of fit.trim_actions) {
    if (action.key !== 'texture_detail') continue
    edit.settings.texture_detail = action.value
    if (measure().verdict !== 'over') return edit
  }
  delete edit.settings.texture_detail
  for (const id of profile === 'ps5-pro' ? ['series-x', 'series-s'] : profile === 'series-x' ? ['series-s'] : []) {
    const profileEdit = consoleProfileEdit(id)
    Object.assign(edit.launch, profileEdit.launch)
    Object.assign(edit.settings, profileEdit.settings)
    result = measure()
    if (result.verdict !== 'over') return edit
  }
  for (let i = active - 1; i >= 0; i--) {
    for (const [key, value] of Object.entries(presets[i].settings)) {
      if (key !== 'frame_generator' && key !== 'frame_generation') edit.settings[key] = value
    }
    result = measure()
    if (result.verdict !== 'over') return edit
  }
  return result.estimated_gb < fit.estimated_gb ? edit : undefined
}

// Keep Undo for an untouched partial trim, even if a further reduction is possible.
function canTrim(fit: ConfigFit): boolean {
  return fit.verdict === 'over' && fit.trim_actions.length > 0 &&
    (!lastTrim || lastTrim.signature !== fitSignature(state.hardware, state.config, fitValues()))
}

/** The action beside the headline: trim when over budget, then undo that trim. */
export function renderFitHint(fit = currentFit()): string {
  if (!fit.budget_gb) return ''
  const undo = lastTrim ? `<button type="button" class="link-btn" id="undo-fit" data-action="undo-fit">${tx('Undo')}</button>` : ''
  if (canTrim(fit)) return `<button type="button" class="link-btn" id="trim-fit" data-action="trim-fit">${tx('Trim to fit')}</button>${undo}`
  return lastTrim ? `<span class="fit-hint">${tx('Graphics settings trimmed.')} ${undo}</span>` : ''
}

export function handleFitAction(action: 'trim-fit' | 'undo-fit') {
  if (!state.settingsLoaded || state.hardwarePending || !state.hardware || state.editingProfile) return
  const fit = currentFit()
  if (action === 'undo-fit' && lastTrim) {
    applyPreset(lastTrim.undo)
    lastTrim = undefined
  } else if (action === 'trim-fit' && canTrim(fit)) {
    const tier = lowerTier(fit)
    clearPresetHistory()
    const { apply, undo } = tier ? { apply: tier, undo: presetUndo(tier) }
      : trimEdits(state.config, fitValues(), fit.trim_actions)
    applyPreset(apply)
    lastTrim = { context: trimContext(), signature: fitSignature(state.hardware, state.config, fitValues()), apply, undo }
  }
  views.updateQuickGraphics()
}
