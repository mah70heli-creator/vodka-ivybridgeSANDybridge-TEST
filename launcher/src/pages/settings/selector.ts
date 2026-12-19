import { icons } from '../../controls'
import { getLanguage, t } from '../../i18n'
import {
  el, formatSliderReadout, getFieldDimState, isIntelGpu, isNvidiaGpu,
  selectedFrameGenProvider, settingValue, tx,
} from '../../render'
import { state } from '../../state'
import { esc } from '../../ui'
import { bindingDefaults, defaultKeys } from './bindings'
import { currentFit } from '../../vram-fit'
import { settingCopy, type SettingCopy } from './copy'

const radioSelector = '[role=radio], .theme-chip'
const choices = (row: Element) => [...row.querySelectorAll<HTMLButtonElement>(radioSelector)]
const checked = (item: Element) => item.matches('[aria-checked=true], [aria-pressed=true]')

function switchLabels(key: string): string[] {
  if (key === 'hidePipelineBanner') return [t('Shown'), t('Hidden')]
  if (key === 'autoMinimize') return [t('Keep open'), t('Minimize launcher')]
  return [t('Off'), t('On')]
}

export function prepareRow(row: HTMLElement, key: string): void {
  const copy = settingCopy[key]
  const label = row.querySelector<HTMLElement>('.setting-label')
  if (!label) return
  row.tabIndex = -1
  row.id = 'row-' + key
  if (copy) {
    label.textContent = t(copy.label)
    if (copy.tag) label.insertAdjacentHTML('afterend', `<small class="row-tag">${tx(copy.tag)}</small>`)
    row
      .querySelector('[role=radiogroup], [role=switch], .slider-input, select')
      ?.setAttribute('aria-label', t(copy.label))
  }
  row.setAttribute('role', 'group')
  row.setAttribute('aria-label', label.textContent ?? key)
  if (key === 'aimSensitivity' && !state.bindingsState?.nativeAim) {
    row.classList.add('is-dimmed')
    row.querySelectorAll('input').forEach((input) => {
      input.disabled = true
    })
  }
  const items = choices(row)
  relabel(row, key, items)
  // Both show every choice at once. Anything else is a switch or a stepper.
  if (key === 'console') {
    for (const item of items) item.innerHTML = `<span>${esc(item.textContent ?? '')}</span>`
  }
  if (key === 'console' || key === 'theme') return
  const group = row.querySelector<HTMLElement>('.segmented')
  const toggle = row.querySelector<HTMLInputElement>('.switch input')
  if (toggle && !wordedSwitches.includes(key)) return
  if (group && defaultSwitch(key, items)) {
    mirrorSwitch(row, key, group)
    return
  }
  const wrap = row.querySelector<HTMLElement>('.select-wrap')
  const control = group ?? wrap ?? toggle?.closest<HTMLElement>('.switch')
  if (!control) return
  const picker = document.createElement('div')
  picker.className = 'picker'
  const button = (dir: number) => `<button type="button" class="step" tabindex="-1" data-step="${dir}"
      aria-label="${tx(dir < 0 ? 'Previous' : 'Next')}">${icons.chevron}</button>`
  control.before(picker)
  picker.innerHTML = button(-1) + '<div class="choice"><span></span><div class="pips" aria-hidden="true"></div></div>' + button(1)
  const choice = picker.querySelector('.choice')!
  choice.prepend(control)
  // The value opens the full list. Radios and worded switches keep their save
  // handlers and follow a native list, which needs no popup of our own.
  if (!wrap) {
    const list = document.createElement('select')
    list.id = 'list-' + key
    list.className = 'choice-list'
    list.setAttribute('aria-label', label.textContent ?? key)
    const labels = toggle ? switchLabels(key) : items.map(item => item.textContent?.trim() ?? '')
    labels.forEach((text, index) => {
      const option = new Option(text, String(index))
      option.disabled = toggle ? toggle.disabled : items[index].disabled
      list.add(option)
    })
    list.onchange = () => {
      if (toggle) toggle.click()
      else items[list.selectedIndex]?.click()
    }
    control.hidden = true
    choice.prepend(list)
  }
  syncPicker(row)
}

// A switch reads On or Off. These two say what happens instead.
const wordedSwitches = ['hidePipelineBanner', 'autoMinimize']

function relabel(row: HTMLElement, key: string, items: HTMLButtonElement[]): void {
  if (state.definitions.get(key)?.advanced) {
    const baseline = row.querySelector('[data-seg-value="default"], option[value="default"]')
    if (baseline) baseline.textContent = t('Console')
  }
  if (key === 'upscaler') {
    const taau = items.find((item) => item.dataset.segValue === 'off')
    if (taau) {
      taau.textContent = 'TAAU'
      taau.parentElement!.append(taau)
      items.push(...items.splice(items.indexOf(taau), 1))
    }
  }
  const labels: Record<string, string[]> = {
    reflex: ['Auto', 'Off', 'On', 'On + Boost'],
    prompts: ['Auto', 'Keyboard', 'Xbox', 'PlayStation'],
    vehicleAutoCenter: ['1.5 s', 'Off', 'Console'],
  }
  if (key === 'frame_rate' && items.length) items[0].textContent = t('Auto ({0})', 60)
  items.forEach((item, index) => {
    if (labels[key]?.[index]) item.textContent = t(labels[key][index])
  })
}

// Auto, Off and On collapse into a switch only when the title itself says
// which of the two Auto means. Console baselines and unknown defaults stay lists.
function defaultSwitch(key: string, items: HTMLButtonElement[]): 'on' | 'off' | undefined {
  const def = state.definitions.get(key)
  const base = def?.defaultDetail
  return !def?.advanced && (base === 'on' || base === 'off') && items.length === 3 &&
    ['default', 'off', 'on'].every(value => items.some(item => item.dataset.segValue === value)) ? base : undefined
}

function mirrorSwitch(row: HTMLElement, key: string, group: HTMLElement): void {
  const items = choices(row)
  const base = defaultSwitch(key, items)
  const pick = (value: string) => items.find(item => item.dataset.segValue === value)
  const current = items.find(checked)?.dataset.segValue
  const mirror = document.createElement('span')
  mirror.className = 'switch'
  mirror.innerHTML = `<input type="checkbox" role="switch" id="list-${esc(key)}"><span class="switch-track" aria-hidden="true"></span>`
  const input = mirror.querySelector('input')!
  input.setAttribute('aria-label', row.querySelector('.setting-label')?.textContent ?? key)
  input.checked = (current === 'default' ? base : current) === 'on'
  input.disabled = items.every(item => item.disabled)
  input.onchange = () => {
    const value = input.checked ? 'on' : 'off'
    pick(value === base ? 'default' : value)?.click()
  }
  group.hidden = true
  group.before(mirror)
}

export function syncPicker(row: HTMLElement): void {
  const picker = row.querySelector<HTMLElement>('.picker')
  if (!picker) return
  const items = choices(row)
  const select = picker.querySelector('select')!
  const toggle = picker.querySelector('input')
  if (toggle) select.selectedIndex = Number(toggle.checked)
  else if (items.length) select.selectedIndex = items.findIndex(checked)
  const index = select.selectedIndex
  const custom = index < 0
  const text = select.selectedOptions[0]?.textContent ?? t('Custom')
  picker.querySelector<HTMLElement>('.choice > span:last-of-type')!.textContent =
    row.dataset.rowKey === 'upscaler_mode' ? text.split(' · ')[0] : text
  const count = select.length + Number(custom)
  const pips = picker.querySelector<HTMLElement>('.pips')!
  pips.classList.toggle('many', count > 7)
  pips.innerHTML = count > 12 ? '' : Array.from({ length: count },
    (_, i) => `<i class="${(custom ? count - 1 : index) === i ? 'on' : ''}"></i>`).join('')
  const open = (option: HTMLOptionElement) => !option.disabled
  const disabled = !!toggle?.disabled || select.disabled || ![...select.options].some(open)
  select.disabled = disabled
  const [previous, next] = picker.querySelectorAll<HTMLButtonElement>('.step')
  previous.disabled = disabled || (!custom && ![...select.options].slice(0, index).some(open))
  next.disabled = disabled || (!custom && ![...select.options].slice(index + 1).some(open))
  picker.classList.toggle('locked', disabled)
}

/** Move one choice and stop at either end. A switch turns off to the left and on to the right. */
export function stepRow(row: HTMLElement, dir: number): void {
  const picker = row.querySelector('.picker')
  const select = picker?.querySelector('select')
  const input = row.querySelector('input')
  if (select) {
    if (select.disabled) return
    const options = [...select.options].filter((option) => !option.disabled)
    const index = options.findIndex((option) => option.selected)
    const next = options[index < 0 ? (dir > 0 ? 0 : options.length - 1) : index + dir]
    if (!next) return
    next.selected = true
    select.dispatchEvent(new Event('change', { bubbles: true }))
    return
  }
  const items = choices(row).filter((item) => !item.disabled && item.getClientRects().length)
  if (items.length) {
    const next = items[items.findIndex(checked) + dir]
    if (!next) return
    const id = next.id
    next.click()
    el(id)?.focus({ preventScroll: true })
  } else if (input && !input.disabled) {
    if (input.type === 'checkbox' && input.checked !== dir > 0) input.click()
    if (input.type === 'range') {
      input.stepUp(dir)
      input.dispatchEvent(new Event('input', { bubbles: true }))
      input.dispatchEvent(new Event('change', { bubbles: true }))
    }
  }
}

function defaultText(row: HTMLElement, key: string): string {
  if (Object.hasOwn(defaultKeys, key)) return defaultKeys[key].join(' / ') || t('Off')
  const launch = state.boot.defaultLaunch
  const value = Object.hasOwn(launch, key)
    ? launch[key as keyof typeof launch]
    : Object.hasOwn(bindingDefaults, key)
      ? bindingDefaults[key as keyof typeof bindingDefaults]
      : undefined
  if (typeof value === 'boolean') return switchLabels(key)[Number(value)]
  if (key === 'rememberWindowState') return t('On')
  if (key === 'theme') return t('VODKA')
  if (key === 'preset') return t('Balanced')
  if (row.querySelector('[data-slider]')) return formatSliderReadout(key, 'default').text
  if (row.querySelector('[data-title-switch]')) return t('Off')
  const option = [...row.querySelectorAll('option')].find((o) => o.value === (value ?? 'default'))
  if (option) return option.textContent ?? ''
  const item = choices(row).find((button) =>
    Object.values(button.dataset).includes(String(value ?? 'default')),
  )
  if (item) return item.textContent?.trim() ?? ''
  if (value != null && value !== '') return String(value)
  return row.querySelector('.revert-btn') ? t('Auto') : ''
}

function frameGeneratorNotes(key: string): { info: string[]; warn: string[] } {
  const info: string[] = []
  const warn: string[] = []
  if (key !== 'frame_generator' && key !== 'frame_generation') return { info, warn }
  const fg = settingValue('frame_generation')
  if (fg === 'default' || fg === 'off') return { info, warn }
  const gen = settingValue('frame_generator')
  const nonDlss = gen === 'fsr' || gen === 'xess' || (!isNvidiaGpu() && gen === 'default')
  if (gen === 'fsr' || (!isNvidiaGpu() && gen === 'default')) {
    info.push(t('FSR Frame Generation supports 2× only.'))
  } else if (gen === 'xess' && !isIntelGpu()) {
    info.push(t('Intel XeSS Frame Generation runs at 2× on NVIDIA/AMD GPUs (3×/4× require Intel Arc).'))
  } else {
    const provider = selectedFrameGenProvider()
    if (provider === 'unlocker' && settingCopy.useMfgUnlocker?.description) {
      info.push(t(settingCopy.useMfgUnlocker.description))
    } else if (provider === 'int8' && settingCopy.dlssInt8?.description) {
      info.push(t(settingCopy.dlssInt8.description))
    }
  }
  if (nonDlss && settingValue('frame_warp') === 'on') {
    warn.push(t('Frame Warp with Frame Generation requires DLSS Frame Generation.'))
  }
  return { info, warn }
}

const raisesFps = ['frame_generation', 'upscaler', 'asyncCompute', 'dlssInt8']
// Higher is not always slower here, so name the effect without a direction.
const affectsFps = ['upscaler_mode', 'frame_rate', 'subrenderWorkers']
const lowersLag = ['reflex', 'frame_warp']

function renderCosts(key: string, impact: NonNullable<SettingCopy['impact']>): string {
  const level = (n: number) => t(['No', 'A little', 'Somewhat', 'A lot'][n])
  const rows: [string, string][] = []
  const load = Math.max(impact.GPU ?? 0, impact.CPU ?? 0)
  if (load) {
    rows.push(raisesFps.includes(key) ? [t('Raises FPS'), level(key === 'frame_generation' ? 3 : load)]
      : [affectsFps.includes(key) ? t('Affects FPS') : t('Lowers FPS'), level(load)])
  }
  if (impact.Latency) rows.push([lowersLag.includes(key) ? t('Lowers input delay') : t('Adds input delay'), level(impact.Latency)])
  if (impact.VRAM) {
    const gb = currentFit().segments.find(segment => segment.id === key)?.gb
    rows.push([t('Uses VRAM'), gb ? t('{0} GB', gb.toLocaleString(getLanguage(),
      { minimumFractionDigits: 1, maximumFractionDigits: 1 })) : level(impact.VRAM)])
  }
  return `<dl class="costs">${rows.map(([label, value]) => `<div><dt>${esc(label)}</dt><dd>${esc(value)}</dd></div>`).join('')}</dl>`
}

export function showRow(row?: HTMLElement): void {
  const info = el('row-info')
  if (!info) return
  delete info.dataset?.preset
  const announcement = el('row-announcement')!
  const previous = document.querySelector('.setting-row.focused')
  previous?.classList.remove('focused')
  const inspector = info.closest<HTMLElement>('.inspector')
  if (inspector && inspector.dataset.rowKey !== row?.dataset.rowKey) {
    inspector.scrollTop = 0
    if (row) inspector.dataset.rowKey = row.dataset.rowKey
    else delete inspector.dataset.rowKey
  }
  if (!row) {
    info.replaceChildren()
    announcement.textContent = ''
    return
  }
  row.classList.add('focused')
  const key = row.dataset.rowKey!
  const copy = settingCopy[key]
  const hint = getFieldDimState(key).offHint
  const original = row.querySelector<HTMLElement>('.setting-desc')?.textContent?.trim()
  const platformHint =
    (key === 'gameDir' && state.config.linux) || (key === 'dsInput' && state.config.launch.dsInput === 'sdl')
  const description =
    !platformHint && copy?.description
      ? t(copy.description)
      : state.definitions.get(key)?.advanced
        ? t(settingCopy.experimental.description!)
        : original || t(state.definitions.get(key)?.description ?? '')
  const reason =
    key === 'aimSensitivity' && !state.bindingsState?.nativeAim
      ? t('Turn on Raw mouse aim first.')
      : (hint ?? (row.classList.contains('is-dimmed') ? original || t('Unavailable') : ''))
  const costs = copy?.impact ? renderCosts(key, copy.impact) : ''
  const fallback = defaultText(row, key)
  const fact = key === 'upscaler_mode' ? row.querySelector('select')?.selectedOptions[0]?.textContent : ''
  const input = row.querySelector('input')
  const value = choices(row).find(checked)?.textContent?.trim()
    || row.querySelector('.choice > span:last-of-type')?.textContent?.trim()
    || (input?.type === 'checkbox' ? switchLabels(key)[Number(input.checked)] : '')
    || input?.getAttribute('aria-valuetext') || input?.value
    || [...row.querySelectorAll('.kb-pill-key')].map(button => button.textContent).join(' / ')
    || (Object.hasOwn(defaultKeys, key) ? t('Off') : '')
  const label = row.querySelector('.setting-label')?.textContent?.trim() ?? ''
  const fgNotes = key === 'frame_generator' || key === 'frame_generation' ? frameGeneratorNotes(key) : undefined
  const summary = value ? label + ' · ' + value : label
  if (announcement.textContent !== summary) announcement.textContent = summary
  info.innerHTML = `<h2>${esc(label)}</h2>
    ${description && description !== reason ? `<p>${esc(description)}</p>` : ''}
    ${fact ? `<p>${esc(fact)}</p>` : ''}
    ${fgNotes?.info.map(note => `<p class="context-note">${esc(note)}</p>`).join('') ?? ''}
    ${costs}
    ${reason ? `<p class="reason">${esc(reason)}</p>` : ''}
    ${fgNotes?.warn.filter(note => note !== reason).map(note => `<p class="reason">${esc(note)}</p>`).join('') ?? ''}
    <button type="button" class="btn sm" id="row-reset" data-row-reset${row.classList.contains('is-modified') ? '' : ' hidden'}>${
      fallback ? tx('Reset to {0}', fallback) : tx('Reset')}</button>`
  if (
    key === 'upscaler_mode' &&
    original === t('Series S DLAA requires DLSS and a resolution up to 2560×1440.')
  ) {
    const note = document.createElement('p')
    note.textContent = original
    info.append(note)
  }
  for (const extra of row.querySelectorAll('.quick-hint, .setting-desc ~ .setting-desc'))
    info.append(extra.cloneNode(true))
  const reset = el('row-reset')
  if (reset) info.append(reset)
}

export function rowShortcut(event: KeyboardEvent): boolean {
  if (event.ctrlKey || event.altKey || event.metaKey || event.shiftKey) return false
  const target = event.target as HTMLElement
  if (target.closest('input:not([type=range],[type=checkbox]), textarea, [contenteditable], :popover-open'))
    return false
  const key = event.key
  const rows = [...document.querySelectorAll<HTMLElement>('#settings-content .setting-row')].filter(
    (r) => r.getClientRects().length,
  )
  const focused = document.activeElement?.closest<HTMLElement>('#settings-content .setting-row')
  const index = focused ? rows.indexOf(focused) : rows.findIndex((r) => r.classList.contains('focused'))
  const row = target.closest('.looks') ? undefined : rows[index]
  if (!row) {
    // Presets keep left and right. Down enters the list.
    if (key !== 'ArrowDown' || !rows.length) return false
    rows[0].focus({ preventScroll: true })
    rows[0].scrollIntoView({ block: 'nearest' })
    event.preventDefault()
    return true
  }
  if (key === 'Enter' && event.repeat) {
    event.preventDefault()
    return true
  }
  if (focused && !row.classList.contains('focused') && /^(Arrow|Enter|r$)/i.test(key)) showRow(row)
  if (key === 'ArrowUp' || key === 'ArrowDown') {
    const preset = key === 'ArrowUp' && index === 0 && document.querySelector<HTMLElement>('.look[tabindex="0"]')
    const next = preset || rows[(index + (key === 'ArrowUp' ? -1 : 1) + rows.length) % rows.length]
    next.focus({ preventScroll: true })
    next.scrollIntoView({ block: 'nearest' })
  } else if (key.toLowerCase() === 'r') {
    row.querySelector<HTMLButtonElement>('.revert-btn, [data-clear-path]')?.click()
  } else if (key === 'ArrowLeft' || key === 'ArrowRight' || key === 'Enter') {
    if (target.closest('[role=tablist]') && target.matches(':focus-visible')) return false
    if (key !== 'Enter' && !row.querySelector('.picker, .switch, .segmented, .theme-presets-inline, input[type=range]')) return false
    if (key === 'Enter' && target.closest('button,select')) return false
    if (key === 'Enter') {
      const list = row.querySelector<HTMLSelectElement>('.picker select')
      const toggle = row.querySelector<HTMLInputElement>('.switch input')
      const action = row.querySelector<HTMLElement>('[data-kb-capture], .sub-link, [data-pick]')
        ?? row.querySelector<HTMLElement>('button:not(.revert-btn, [data-kb-remove], [data-clear-path]), input')
      if (list) {
        if (list.disabled) return false
        list.focus({ preventScroll: true })
        list.showPicker?.()
      } else if (toggle) toggle.click()
      else {
        const items = choices(row)
        if (items.length) {
          const enabled = items.filter(item => !item.disabled)
          const current = enabled.find(checked) ?? enabled[0]
          current?.focus({ preventScroll: true })
        } else if (action instanceof HTMLInputElement) action.focus()
        else action?.click()
      }
    } else
      stepRow(
        row,
        (key === 'ArrowLeft' ? -1 : 1) * (document.documentElement.dir === 'rtl' ? -1 : 1),
      )
  } else return false
  event.preventDefault()
  return true
}
