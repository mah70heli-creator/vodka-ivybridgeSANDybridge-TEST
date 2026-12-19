import { prepareRow, rowShortcut, showRow, syncPicker } from './settings/selector'
import { parents, settingsSections } from './settings/sections'
import { profileLabel, renderProfileControls } from '../profiles'
import { settingCopy } from './settings/copy'
import { pinKeys } from '../runner-settings'
import { presetAdvice } from '../budget'
import { fitBadges, icons, launchFields, settingsTabs } from '../controls'
import { currentFit, renderFitBar } from '../vram-fit'
import { setNotice, updateSyncPill } from '../feedback'
import { t } from '../i18n'
import { saveConfig, saveTitleSetting } from '../persistence'
import {
  el, focusPath, formatChoiceLabel, formatSliderReadout, launchChoiceLabel, neuralRenderingWarning,
  replaceContent, runtimeNote, selectedFrameGenProvider, settingValue, tx,
} from '../render'
import { state } from '../state'
import type { LaunchOptions, SettingsTab } from '../types'
import { esc } from '../ui'
import { type Page, views } from '../views'
import { drawGraphicsTop, showPreset } from './settings/graphics-top'
import { renderDlssRuntimeCallouts } from './settings/presets'
import { renderSection } from './settings/rows'
import { filterRow, highlighted, searchTerms } from './settings/search'
import { changedSettings } from './settings/defaults'
import './settings/settings.css'

export { resetActiveSettingsTab, resetSetting } from './settings/defaults'

export { flushPendingWrites } from '../flush'

function syncSliderInPlace(key: string): void {
  const current = settingValue(key)
  const slider = document.querySelector<HTMLInputElement>(`input[data-slider="${CSS.escape(key)}"]`)
  if (!slider) return
  // Keep pointer capture during input. On commit rebuild dependent controls and
  // filters, restoring the range by its stable ID through replaceContent.
  slider.onchange = refreshSettingsViewPreservingFocus
  const sl = formatSliderReadout(key, current)
  slider.value = String(sl.index)
  slider.setAttribute('aria-valuetext', sl.text)
  slider.style.setProperty('--fill', `${sl.pct}%`)
  slider.classList.toggle('is-default', sl.isDefault)
  const readout = el('slider-readout-' + key)
  if (readout) {
    readout.textContent = sl.text
    readout.classList.toggle('is-default', sl.isDefault)
  }
  syncSettingsCounts()
  const row = slider.closest<HTMLElement>('.setting-row.focused')
  if (row) showRow(row)
}

function refreshSettingsViewPreservingFocus(): void {
  if (state.tab === 'Play') {
    views.updateQuickGraphics()
    return
  }
  if (state.tab !== 'Settings') return
  drawSettingsTabContent()
}

// A manual multiplier/generator change selects its provider. Leave an explicit
// unlocker opt-out alone when the player changes unrelated settings. Off, FSR
// and XeSS need no provider and keep the choice for the next switch to DLSS.
function saveSegmentedSetting(key: string, value: string): void {
  saveTitleSetting(key, value)
  if (key !== 'frame_generation' && key !== 'frame_generator') return
  if (state.hardwarePending || !state.hardware || state.hardware.arch === 'unknown') return
  const provider = selectedFrameGenProvider()
  if (provider === 'none') return
  const unlock = provider === 'unlocker'
  if (state.config.launch.useMfgUnlocker === unlock) return
  state.config.launch.useMfgUnlocker = unlock
  void saveConfig().catch(() => undefined)
}

function setLaunchOptionValue(key: keyof LaunchOptions, value: string | boolean | number | null): void {
  const before = key === 'dlssInt8' ? selectedFrameGenProvider() : undefined
  Object.assign(state.config.launch, { [key]: value })
  if (before) {
    const after = selectedFrameGenProvider()
    if (before !== after && after !== 'none') state.config.launch.useMfgUnlocker = after === 'unlocker'
  }
  const field = launchFields.find(f => f.key === key)
  const label = key === 'resolution' ? t('Resolution') : t(field?.label ?? key)
  const choice = field?.choices?.find(([id]) => id === String(value))
  const valStr = choice ? launchChoiceLabel(choice[1])
    : typeof value === 'boolean' ? (value ? t('On') : t('Off'))
    : value == null ? t('Default') : formatChoiceLabel(String(value))
  void saveConfig(`${label}: ${valStr}`).catch(() => undefined)
  refreshSettingsViewPreservingFocus()
}

function handleLaunchInput(target: HTMLInputElement | HTMLSelectElement, key: keyof LaunchOptions): void {
  if (!target.reportValidity()) return
  const field = launchFields.find(f => f.key === key)
  let value: string | boolean | number | null = target.value
  if (target instanceof HTMLInputElement) {
    if (target.type === 'checkbox') value = target.checked
    else if (target.type === 'number') value = target.value === '' ? null : target.valueAsNumber
  } else if (key === 'subrenderWorkers') {
    value = Number(target.value)
  }
  if (
    typeof value === 'number' &&
    (!Number.isFinite(value) || (field?.control === 'integer' && !Number.isSafeInteger(value)))
  ) {
    setNotice(t('Enter a valid number for {0}.', t(field?.label ?? key)), true)
    return
  }
  setLaunchOptionValue(key, value)
}

function renderSettings(): string {
  return `<div class="settings-shell">
    <div class="tabs">
      <div class="tab-track" role="tablist" aria-label="${tx('Settings categories')}">
        <span class="ul"></span>
        ${settingsTabs.map(({ id, label }) => `<button type="button" role="tab" class="tab" id="category-${id}"
          aria-controls="settings-content" data-settings-tab="${id}">${tx(label)}</button>`).join('')}
      </div>
      <div class="grow"></div>
      <div class="search-wrap">
        <span class="search-icon">${icons.search}</span>
        <input type="text" class="input" id="setting-search" value="${esc(state.search)}"
          placeholder="${tx('Find a setting')}" autocomplete="off" spellcheck="false"
          aria-label="${tx('Search settings')}" aria-keyshortcuts="/ Control+k Control+f">
        <button type="button" class="search-clear" id="search-clear" data-action="clear-search" aria-label="${tx('Clear search')}">${icons.close}</button>
      </div>
      <button class="pf" popovertarget="settings-profile-bar" aria-label="${tx('Manage profiles')}" title="${tx('Settings profile')}">
        <bdi id="profile-caption">${esc(profileLabel(state.config.activeProfile))}</bdi>${icons.chevron}
      </button>
      <div popover id="settings-profile-bar">${renderProfileControls()}</div>
    </div>
    <div class="settings-scroll" id="settings-scroll">
    <div id="breadcrumb"></div>
    <div id="topbar-meta" class="settings-note"></div>
    <div id="graphics-top" hidden></div>
    <div class="settings-layout">
      <div class="settings-content" id="settings-content"></div>
      <aside class="inspector">
        <div id="vram-card" hidden></div>
        <div id="row-info"></div>
        <div id="inspector-notes"></div>
        <span id="row-announcement" class="spoken-value" aria-live="polite" aria-atomic="true"></span>
        <p id="next-launch" hidden>${tx('Applies on next launch')}</p>
        <div class="settings-tools">
          <button type="button" class="btn sm" id="changed-filter" data-action="changed-filter" aria-pressed="${state.changedOnly}">
            ${tx('Show changed')} <b id="changed-count"></b>
          </button>
          <button type="button" class="btn sm ghost" id="reset-tab-btn" data-action="reset-tab">${tx('Reset section')}</button>
          <button type="button" class="btn sm ghost" id="reload-ini" data-action="reload-settings" hidden>${tx('Reload INI')}</button>
          <span class="sync-pill" id="settings-sync-pill" role="status"></span>
        </div>
      </aside>
    </div>
    </div>
  </div>`
}

export function syncSettingsCounts(): void {
  if (!el('settings-content')) return
  const sections = settingsSections(state.definitions.values(), state.config?.linux ? pinKeys : [])
  const changed = changedSettings(sections)
  const filtering = !!state.search.trim() || state.changedOnly
  el('changed-count')!.textContent = `(${changed.size})`
  el('changed-filter')!.setAttribute('aria-pressed', String(state.changedOnly))
  el('search-clear')!.hidden = !state.search
  const reset = el<HTMLButtonElement>('reset-tab-btn')!
  reset.hidden = filtering
  const parent = parents[state.settingsTab]
  for (const { id, keys } of sections) {
    const count = keys.filter(key => changed.has(key)).length
    const btn = el('category-' + id)
    if (btn) {
      const active = id === (parent ?? state.settingsTab)
      btn.tabIndex = active ? 0 : -1
      btn.setAttribute('aria-selected', String(active && !filtering))
    }
    const summary = el('summary-' + id)
    if (summary && id !== 'version') {
      summary.textContent = (id === 'experimental' ? keys.length + ' · ' : '') + t('{0} changed', count)
      summary.parentElement?.classList.toggle('has-changes', count > 0)
    }
    if (id === state.settingsTab) {
      const repair = id === 'keybinds' && !state.bindingsState && !!state.bindingsError
      reset.disabled = (!count && !repair) || (id === 'keybinds' && state.bindingsLoading)
    }
  }
  for (const row of document.querySelectorAll<HTMLElement>('#settings-content [data-row-key]')) {
    row.classList.toggle('is-modified', changed.has(row.dataset.rowKey!))
    syncPicker(row)
  }
  const rowReset = el('row-reset')
  if (rowReset) rowReset.hidden = !document.querySelector('#settings-content .setting-row.focused.is-modified')
}

let vramOpen = false

function drawVramCard(): void {
  const host = el('vram-card')
  if (!host) return
  const filtering = !!state.search.trim() || state.changedOnly
  const tab = parents[state.settingsTab] ?? state.settingsTab
  const html = filtering || ['graphics', 'display', 'advanced'].includes(tab) ? renderFitBar(currentFit(), vramOpen) : ''
  host.hidden = !html
  replaceContent(host, html)
  host.closest('.inspector')?.classList.toggle('vram-open', !!html && vramOpen)
}

export function toggleVramDetails(): void {
  vramOpen = !vramOpen
  drawVramCard()
}

/** Open the setting behind a VRAM contributor, even from another tab or a filtered list. */
export function revealSetting(key: string): void {
  if (!el('row-' + key)) {
    const section = settingsSections(state.definitions.values(), state.config?.linux ? pinKeys : []).find(item => item.keys.includes(key))
    if (!section) return
    state.search = ''
    state.changedOnly = false
    state.settingsTab = section.id
    drawSettingsTabContent()
  }
  const row = el('row-' + key)
  if (!row) return
  showRow(row)
  row.scrollIntoView({ block: 'center' })
  row.focus({ preventScroll: true })
}

function decorateRow(row: HTMLElement, key: string): void {
  const label = row.querySelector<HTMLElement>('.setting-label')!
  const cell = row.querySelector<HTMLElement>('.setting-control-cell')
  if (!cell || ['palette', 'version', 'desktopShortcut', 'keybinds', 'experimental', 'driverProfile', 'preset'].includes(key)) return
  const existing = cell.querySelector<HTMLButtonElement>('.revert-btn')
  if (existing) {
    // A disabled dependency can still have an explicit preference to clear.
    if (key !== 'frame_generator' || !state.hardwarePending) existing.disabled = false
    return
  }
  const title = tx('Reset {0}', label.textContent ?? key)
  cell.insertAdjacentHTML('afterbegin', `<button type="button" class="btn sm icon-only ghost revert-btn"
    data-action="reset-setting" data-revert-key="${esc(key)}" title="${title}" aria-label="${title}">${icons.revert}</button>`)
}

function focusRow(event: Event): void {
  const target = event.target as Element
  const use = target.closest<HTMLElement>('[data-use]')?.dataset.use
  for (const part of document.querySelectorAll<HTMLElement>('.fit-track [data-segment]')) {
    part.classList.toggle('hot', part.dataset.segment === use)
  }
  const look = target.closest<HTMLElement>('.look')?.dataset.profile
  if (look && el('row-info')?.dataset.preset !== look) showPreset(look)
  const row = target.closest<HTMLElement>('.setting-row')
  if (row && !row.classList.contains('focused')) showRow(row)
}

function replaceSettingsRows(host: HTMLElement, fragment: DocumentFragment, fallback: string) {
  const previous = host.querySelector<HTMLElement>('.focused')?.dataset.rowKey
  const wasEditing = host.contains(document.activeElement)
  const onOverride = document.activeElement?.closest('#row-rain_fix')
  replaceContent(host, fragment)
  if (onOverride && !el('row-rain_fix')) {
    const rainFix = el('row-rainFix')
    if (rainFix) {
      rainFix.focus({ preventScroll: true })
      return rainFix
    }
  }
  if (wasEditing && document.activeElement === document.body) el(fallback)?.focus({ preventScroll: true })
  return (previous && el('row-' + previous)) || host.querySelector<HTMLElement>('.setting-row') || undefined
}

function renderInspectorNotes(filtering: boolean, host: HTMLElement): string {
  if (!filtering) {
    if (state.settingsTab === 'graphics') {
      return neuralRenderingWarning() + runtimeNote('dlss') + renderDlssRuntimeCallouts()
    }
    if (state.settingsTab === 'advanced') {
      return neuralRenderingWarning()
    }
    return ''
  }
  if (host.querySelector('#row-frame_generation, #row-frame_generator, #row-useMfgUnlocker, #row-neural_rendering, #row-dlssInt8')) {
    return neuralRenderingWarning() + runtimeNote('dlss')
  }
  return ''
}

function drawSettingsTabContent(): void {
  const host = el('settings-content')
  if (!host) return
  const scroller = host.closest?.<HTMLElement>('.settings-scroll') ?? host
  const viewKey = `${state.settingsTab}|${state.changedOnly ? '1' : '0'}|${state.search.trim()}`
  const sameView = host.dataset.viewKey === viewKey
  const prevScrollTop = scroller.scrollTop
  const prevRow = sameView ? host.querySelector<HTMLElement>('.setting-row.focused') : null
  const prevRowKey = prevRow?.dataset.rowKey
  const prevHostRect = sameView && typeof scroller.getBoundingClientRect === 'function' ? scroller.getBoundingClientRect() : null
  const prevRowRect = prevRow && prevHostRect && prevHostRect.height > 0 && typeof prevRow.getBoundingClientRect === 'function'
    ? prevRow.getBoundingClientRect()
    : null
  const prevRowOffset = prevRowRect && prevHostRect ? prevRowRect.top - prevHostRect.top : null
  host.dataset.viewKey = viewKey
  const input = el<HTMLInputElement>('setting-search')
  if (input && input.value !== state.search) input.value = state.search
  const terms = searchTerms(state.search)
  const filtering = terms.length > 0 || state.changedOnly
  const sections = settingsSections(state.definitions.values(), state.config?.linux ? pinKeys : [])
  const changed = state.changedOnly ? changedSettings(sections) : undefined
  const parent = parents[state.settingsTab]
  const breadcrumb = el('breadcrumb')!
  breadcrumb.innerHTML = parent && !filtering
    ? `<button class="back" data-settings-tab="${parent}">‹ ${tx(settingsTabs.find(tab => tab.id === parent)!.label)}</button>
       <strong>${tx(settingCopy[state.settingsTab].label)}</strong>` : ''
  el('reload-ini')!.hidden = filtering || !['advanced', 'experimental'].includes(state.settingsTab)
  const fragment = document.createDocumentFragment()
  const fit = currentFit()
  for (const section of sections) {
    if (!filtering && section.id !== state.settingsTab) continue
    if (changed && !section.keys.some(key => changed.has(key))) continue
    const block = document.createElement('section')
    block.className = 'settings-group'
    block.innerHTML = renderSection(section, filtering)
    for (const row of block.querySelectorAll<HTMLElement>('.setting-row')) {
      const key = row.dataset.rowKey ?? row.dataset.pathRow!
      row.dataset.rowKey = key
      prepareRow(row, key)
      // A capture replaces its key pill with the prompt. Keep the row
      // mounted even if the player found it by searching for that pill.
      const capturing = state.capturingBind?.action === key
      if (!capturing && ((changed && !changed.has(key)) ||
          (terms.length && !filterRow(row, key, state.definitions.get(key), terms, section.label)))) {
        row.remove()
        continue
      }
      const flagged = fit.flagged_controls.includes(key)
      // Name the settings to lower first, and only while the total is too high.
      const badges = flagged ? fitBadges(key, state.config.launch, state.hardware) : []
      for (const badge of badges.includes('Heavy VRAM') ? ['Heavy VRAM'] : badges) {
        row.querySelector('.setting-label-row')?.insertAdjacentHTML('beforeend', `<span class="fit-badge">${tx(badge)}</span>`)
      }
      if ((key === 'dlssPreset' || key === 'dlssInt8') && flagged) {
        const advice = fit.reasons.find(reason => reason.key === presetAdvice)
        if (advice) row.querySelector('.setting-info')?.insertAdjacentHTML('beforeend',
          `<p class="setting-desc">${tx(advice.key, ...advice.params)}</p>`)
      }
      decorateRow(row, key)
    }
    if (filtering) {
      if (!block.querySelector('.setting-row')) continue
      block.querySelector('.kb-toolbar')?.remove()
      for (const group of block.querySelectorAll('.adv-section, details, .flat-rows')) {
        if (!group.querySelector('.setting-row')) group.remove()
      }
      for (const details of block.querySelectorAll('details')) details.open = true
      block.insertAdjacentHTML('afterbegin', `<h2>${highlighted(t(section.label), terms)}</h2>`)
    }
    fragment.append(block)
  }
  if (!fragment.childElementCount) {
    const empty = document.createElement('div')
    empty.className = 'empty-state'
    empty.setAttribute('role', 'status')
    empty.textContent = terms.length ? t('No settings match “{0}”.', state.search.trim()) : t('All settings are at default.')
    fragment.append(empty)
  }
  host.setAttribute('role', filtering ? 'region' : 'tabpanel')
  host.setAttribute('aria-labelledby', filtering ? 'setting-search' : parent ? 'breadcrumb' : 'category-' + state.settingsTab)
  // Reopen disclosures before replaceContent restores the focused select.
  if (host.querySelector('.runner-pins[open]')) {
    const pins = fragment.querySelector<HTMLDetailsElement>('.runner-pins')
    if (pins) pins.open = true
  }
  const fallback = terms.length ? 'setting-search' : filtering ? 'changed-filter' : 'category-' + state.settingsTab
  const top = !filtering && state.settingsTab === 'graphics'
  // Graphics opens on the current preset. Keep it, or the selected row, through redraws.
  const preset = top && !prevRow ? (sameView && el('row-info')?.dataset.preset) || 'current' : undefined
  drawGraphicsTop(fit, top)
  const selected = replaceSettingsRows(host, fragment, fallback)
  syncSettingsCounts()
  if (preset) showPreset(preset === 'custom' ? undefined : preset)
  else showRow(selected)
  drawVramCard()
  const notes = el('inspector-notes')
  if (notes) notes.innerHTML = renderInspectorNotes(filtering, host)
  if (sameView) {
    if (prevScrollTop > 0 && selected && prevRowKey && selected.dataset.rowKey === prevRowKey && prevRowOffset !== null
        && typeof selected.getBoundingClientRect === 'function' && typeof scroller.getBoundingClientRect === 'function'
        && scroller.getBoundingClientRect().height > 0) {
      const delta = selected.getBoundingClientRect().top - scroller.getBoundingClientRect().top - prevRowOffset
      const targetScroll = Math.max(0, scroller.scrollTop + delta)
      if (Math.abs(scroller.scrollTop - targetScroll) > 0.5) scroller.scrollTop = targetScroll
    } else if (scroller.scrollTop !== prevScrollTop) {
      scroller.scrollTop = prevScrollTop
    }
  }
  scroller.onpointermove = focusRow
  scroller.addEventListener('focusin', focusRow)
  updateSyncPill()
  views.updateChrome()
}

export function selectSettingsSection(section: SettingsTab, selectTab: (tab: 'Settings') => void, path?: string): void {
  state.capturingBind = null
  state.search = ''
  state.changedOnly = false
  state.settingsTab = path ? 'launcher' : section
  el('settings-content')?.querySelector('.focused')?.classList.remove('focused')
  if (state.tab === 'Settings') drawSettingsTabContent()
  else selectTab('Settings')
  const canvas = el('canvas')
  if (canvas) canvas.scrollTop = 0
  el('settings-scroll')?.scrollTo(0, 0)
  if (path) focusPath(path)
  else document.querySelector<HTMLElement>('.setting-row.focused, .version-view button, .look[tabindex="0"]')?.focus({ preventScroll: true })
}

export function handleSettingsShortcut(event: KeyboardEvent): boolean {
  if (state.tab !== 'Settings' || event.isComposing || event.shiftKey || event.ctrlKey || event.metaKey || event.altKey) return false
  if (event.key === 'Escape' && state.search) {
    state.search = ''
    const input = el<HTMLInputElement>('setting-search')!
    input.value = ''
    input.focus()
    el('canvas')?.scrollTo(0, 0)
    drawSettingsTabContent()
  } else if (event.key === 'Escape' && parents[state.settingsTab]) {
    selectSettingsSection(parents[state.settingsTab]!, () => {})
  } else if (event.key === '/' && !(event.target instanceof Element && event.target.closest('input, textarea, select, [contenteditable]'))) {
    el<HTMLInputElement>('setting-search')?.focus()
  } else return rowShortcut(event)
  event.preventDefault()
  return true
}

const settingsPage: Page = {
  render: renderSettings, mounted: drawSettingsTabContent,
}

export {
  drawSettingsTabContent,
  handleLaunchInput,
  refreshSettingsViewPreservingFocus,
  saveSegmentedSetting,
  setLaunchOptionValue,
  settingsPage,
  syncSliderInPlace,
}
