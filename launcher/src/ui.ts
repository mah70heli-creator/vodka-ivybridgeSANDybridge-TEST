import type { SegmentedOption } from './controls'
import { t } from './i18n'

export function esc(value: unknown): string {
  return String(value ?? '').replace(/[&<>"']/g, ch => ({
    '&': '&amp;',
    '<': '&lt;',
    '>': '&gt;',
    '"': '&quot;',
    "'": '&#39;',
  })[ch]!)
}

type SwitchKind = 'option' | 'kb-bool' | 'title-switch' | 'autoscroll' | 'mod' | 'launcher'

export function renderSwitch(kind: SwitchKind, key: string, label: string, checked: boolean, disabled = false): string {
  const id = kind === 'title-switch' ? 'setting' : kind
  return `<span class="switch">
    <input type="checkbox" role="switch" id="${id}-${esc(key)}" data-${kind}="${esc(key)}"
      aria-label="${esc(t(label))}"${checked ? ' checked' : ''}${disabled ? ' disabled' : ''}>
    <span class="switch-track" aria-hidden="true"></span>
  </span>`
}

type ChoiceKind = 'setting' | 'option' | 'kb-prompts' | 'kb-autocenter' | 'kb-sprint' | 'ui-scale' | 'log-filter'

export function renderChoices(
  kind: ChoiceKind,
  key: string,
  label: string,
  current: string,
  options: (SegmentedOption & { count?: number })[],
  disabled = false,
): string {
  const selected = options.findIndex(opt => opt.matches?.includes(current) ?? opt.value === current)
  // A saved choice may be unavailable on this device. Keep the group reachable.
  const entry = selected >= 0 && !options[selected].disabled ? selected : options.findIndex(opt => !opt.disabled)
  const buttons = options.map((opt, index) => {
    const value = esc(opt.value)
    const binding = kind === 'setting' || kind === 'option'
      ? `data-seg-kind="${kind}" data-seg-key="${esc(key)}" data-seg-value="${value}"`
      : `data-${kind}="${value}"`
    const title = opt.title ? ` title="${esc(t(opt.title))}"` : ''
    const count = opt.count == null ? '' : `<span class="filter-pill-count" id="log-count-${value}">${opt.count}</span>`
    return `<button type="button" class="seg-btn" role="radio" id="${kind}-${esc(key)}-${index}" ${binding}
      aria-checked="${index === selected}" tabindex="${!disabled && index === entry ? 0 : -1}"${title}${disabled || opt.disabled ? ' disabled' : ''}>${esc(t(opt.label))}${count}</button>`
  }).join('')
  return `<div class="segmented" role="radiogroup" aria-label="${esc(t(label))}">${buttons}</div>`
}

/** The caller passes only enabled items in DOM order, including in RTL. */
export function navigationIndex(key: string, index: number, length: number, rtl: boolean): number | null {
  if (index < 0 || length < 1) return null
  switch (key) {
    case 'Home': return 0
    case 'End': return length - 1
    case 'ArrowUp': return (index + length - 1) % length
    case 'ArrowDown': return (index + 1) % length
    case 'ArrowLeft': return (index + (rtl ? 1 : length - 1)) % length
    case 'ArrowRight': return (index + (rtl ? length - 1 : 1)) % length
    default: return null
  }
}
