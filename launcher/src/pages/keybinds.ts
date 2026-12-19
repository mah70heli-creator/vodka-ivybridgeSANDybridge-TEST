import { renderSubviewLink } from './settings/links'
import { bindingConflicts } from './settings/bindings'
import { backendText } from '../backend-text'
import {
  autoCenterOptions,
  autoPadLayoutControl,
  icons,
  keybindGroups,
  promptStyleOptions,
  sprintModeOptions,
} from '../controls'
import { flashSaved, setNotice, updateSyncPill } from '../feedback'
import { t } from '../i18n'
import { reportSaveFailure, saveConfig } from '../persistence'
import { el, tx } from '../render'
import { state } from '../state'
import {
  type AutoCenterMode,
  type Bindings,
  type BindingsPayload,
  type PromptStyle,
  type SprintMode,
} from '../types'
import { esc, renderChoices, renderSwitch } from '../ui'
import { views } from '../views'
import { invoke } from '@tauri-apps/api/core'

function formatKeyLabel(token: string): string {
  const map: Record<string, string> = {
    Mouse1: t('LMB'),
    Mouse2: t('RMB'),
    Mouse3: t('MMB'),
    Mouse4: t('MB4'),
    Mouse5: t('MB5'),
    WheelUp: t('Wheel ↑'),
    WheelDown: t('Wheel ↓'),
    CapsLock: 'Caps',
    Backspace: 'Bksp',
    Left: '←',
    Up: '↑',
    Right: '→',
    Down: '↓',
  }
  if (map[token]) return map[token]
  if (/^0x[0-9a-f]{2}$/i.test(token)) {
    const code = Number.parseInt(token.slice(2), 16)
    if (code >= 0x70 && code <= 0x7b) return `F${code - 0x6f}`
    if (code >= 0x60 && code <= 0x69) return `Num${code - 0x60}`
    const vkNames: Record<number, string> = {
      0x14: 'Caps',
      0x21: 'PgUp',
      0x22: 'PgDn',
      0x23: 'End',
      0x24: 'Home',
      0x2d: 'Ins',
      0x2e: 'Del',
      0xa0: 'LShift',
      0xa1: 'RShift',
      0xa2: 'LCtrl',
      0xa3: 'RCtrl',
      0xa4: 'LAlt',
      0xa5: 'RAlt',
      0xba: ';',
      0xbb: '=',
      0xbc: ',',
      0xbd: '-',
      0xbe: '.',
      0xbf: '/',
      0xc0: '`',
      0xdb: '[',
      0xdc: '\\',
      0xdd: ']',
      0xde: "'",
    }
    if (vkNames[code]) return vkNames[code]
  }
  return token
}

function domKeyToToken(event: KeyboardEvent): string | null {
  const { code, key } = event
  // Numpad and top-row digits have distinct Windows virtual keys. For
  // letters prefer the keyboard layout, with a fallback for non-Latin input.
  if (/^Numpad[0-9]$/.test(code)) return 'Num' + code.slice(6)
  if (/^Digit[0-9]$/.test(code)) return code.slice(5)
  if (/^[a-z0-9]$/i.test(key)) return key.toUpperCase()
  if (/^Key[A-Z]$/.test(code)) return code.slice(3)
  const named: Record<string, string> = {
    Backspace: 'Backspace',
    Tab: 'Tab',
    Enter: 'Enter',
    NumpadEnter: 'Enter',
    ShiftLeft: 'Shift',
    ShiftRight: 'Shift',
    ControlLeft: 'Ctrl',
    ControlRight: 'Ctrl',
    AltLeft: 'Alt',
    AltRight: 'Alt',
    CapsLock: 'CapsLock',
    Space: 'Space',
    ArrowLeft: 'Left',
    ArrowUp: 'Up',
    ArrowRight: 'Right',
    ArrowDown: 'Down',
  }
  if (named[code]) return named[code]
  if (/^F([1-9]|1[0-2])$/.test(code)) {
    return code
  }
  const extraVk: Record<string, number> = {
    CapsLock: 0x14,
    PageUp: 0x21,
    PageDown: 0x22,
    End: 0x23,
    Home: 0x24,
    Insert: 0x2d,
    Delete: 0x2e,
    Semicolon: 0xba,
    Equal: 0xbb,
    Comma: 0xbc,
    Minus: 0xbd,
    Period: 0xbe,
    Slash: 0xbf,
    Backquote: 0xc0,
    BracketLeft: 0xdb,
    Backslash: 0xdc,
    BracketRight: 0xdd,
    Quote: 0xde,
  }
  if (extraVk[code] != null) {
    return '0x' + extraVk[code].toString(16).toUpperCase().padStart(2, '0')
  }
  return null
}

function mouseButtonToToken(button: number): string | null {
  switch (button) {
    case 0:
      return 'Mouse1'
    case 2:
      return 'Mouse2'
    case 1:
      return 'Mouse3'
    case 3:
      return 'Mouse4'
    case 4:
      return 'Mouse5'
    default:
      return null
  }
}

function bindingPaths() {
  const { bindings, gameDir, dataDir } = state.config.paths
  return { bindingsPath: bindings, gameDir, dataDir }
}

function applyBindings(payload: BindingsPayload): void {
  state.bindingsState = payload.bindings ?? undefined
  state.bindingsSource = payload.source
  state.bindingsError = payload.error ?? undefined
}

async function refreshBindings(notify = false): Promise<void> {
  if (state.bindingsSaveTimer !== undefined) void persistBindings()
  const pending = state.bindingsRevision
  await state.bindingsQueue
  if (pending !== state.bindingsRevision) return
  const revision = ++state.bindingsRevision
  state.bindingsLoading = true
  state.bindingsError = undefined
  try {
    const payload = await invoke<BindingsPayload>('load_bindings', bindingPaths())
    if (revision !== state.bindingsRevision) return
    applyBindings(payload)
    if (notify) {
      if (payload.error) setNotice(payload.error, true)
      else setNotice(t('Reloaded bindings.ini from disk.'))
    }
  } catch (error) {
    if (revision !== state.bindingsRevision) return
    state.bindingsState = undefined
    state.bindingsSource = undefined
    state.bindingsError = error instanceof Error ? error.message : String(error)
    if (notify) setNotice(error, true)
  } finally {
    if (revision === state.bindingsRevision) {
      state.bindingsLoading = false
      if (state.tab === 'Settings' && (state.settingsTab === 'controls' || state.settingsTab === 'keybinds' || state.search || state.changedOnly)) {
        views.drawSettingsTabContent()
      } else if (state.tab === 'Settings') views.syncSettingsCounts()
    }
  }
}

// Both saves and resets replace the whole file. Serialize immutable snapshots
// and ignore stale responses so older edits cannot win on disk or on screen.
function persistBindings(label = t('Saved'), reset = false): Promise<void> {
  window.clearTimeout(state.bindingsSaveTimer)
  state.bindingsSaveTimer = undefined
  if (!state.bindingsSource || (!state.bindingsState && !reset)) return state.bindingsQueue
  // Queued edits from the same load share the last successfully written
  // revision. A reload starts a new chain and cannot retarget an older edit.
  const expected = state.bindingsSource
  const revision = ++state.bindingsRevision
  const paths = bindingPaths()
  const snapshot = reset ? undefined : structuredClone(state.bindingsState)
  state.bindingsLoading = reset
  if (reset) {
    // A second edit must start with the restored defaults, never the old map.
    state.bindingsState = undefined
    views.drawSettingsTabContent()
  }
  state.saveError = undefined
  state.savingCount++
  updateSyncPill()
  state.bindingsQueue = state.bindingsQueue.then(async () => {
    const payload = reset
      ? await invoke<BindingsPayload>('reset_bindings', { ...paths, expected })
      : await invoke<BindingsPayload>('save_bindings', { ...paths, expected, bindings: snapshot })
    Object.assign(expected, payload.source)
    if (revision !== state.bindingsRevision) return
    applyBindings(payload)
    // A first save may have fallen back to the data folder. Update the label
    // without redrawing the active controls while the player is editing.
    const path = el('kb-toolbar-path')
    if (path) path.title = path.textContent = payload.source.path
    if (state.config.paths.bindings !== payload.source.path) {
      state.config.paths.bindings = payload.source.path
      await saveConfig()
      if (state.tab === 'Settings' && state.changedOnly) views.drawSettingsTabContent()
      else if (state.tab === 'Settings') views.syncSettingsCounts()
    }
    if (revision === state.bindingsRevision) flashSaved(label)
  }).catch(error => {
    if (revision !== state.bindingsRevision) return
    if (error === 'bindings-changed') {
      state.bindingsState = undefined
      state.bindingsSource = undefined
      state.capturingBind = null
      state.bindingsError = t('Bindings changed on disk. Your edit was not saved. Reload and try again.')
      reportSaveFailure(state.bindingsError)
      if (!reset && state.tab === 'Settings') views.drawSettingsTabContent()
      return
    }
    state.bindingsError = error instanceof Error ? error.message : String(error)
    reportSaveFailure(error)
  }).finally(() => {
    state.savingCount = Math.max(0, state.savingCount - 1)
    updateSyncPill()
    if (reset && revision === state.bindingsRevision) {
      state.bindingsLoading = false
      if (state.tab === 'Settings') views.drawSettingsTabContent()
    }
  })
  return state.bindingsQueue
}

function scheduleBindingsSave(label = t('Saved'), delay = 180): void {
  state.bindingsRevision++
  state.bindingsLoading = false
  window.clearTimeout(state.bindingsSaveTimer)
  state.bindingsSaveTimer = window.setTimeout(() => {
    void persistBindings(label)
  }, delay)
}

function commitCapturedKey(token: string): void {
  if (!state.capturingBind || !state.bindingsState) return
  const { action, index } = state.capturingBind
  state.capturingBind = null
  const current = [...(state.bindingsState.keys[action] ?? [])]
  const existingIdx = current.findIndex(k => k.toLowerCase() === token.toLowerCase())
  // Replacing a slot with a key that already belongs to the same action
  // removes only the old slot. Never overwrite an unrelated third key.
  if (index === null && current.length && state.boot.singleKeyActions.includes(action)) {
    views.drawSettingsTabContent()
    return
  }
  if (index === null) {
    if (existingIdx === -1) current.push(token)
  } else if (existingIdx !== -1 && existingIdx !== index) {
    current.splice(index, 1)
  } else {
    current[index] = token
  }
  state.bindingsState.keys[action] = current
  views.drawSettingsTabContent()
  const selected = current.findIndex(k => k.toLowerCase() === token.toLowerCase())
  el(`bind-${action}-${selected}`)?.focus({ preventScroll: true })
  void persistBindings(t('Keybind saved'))
}

function renderBindingSwitch(key: keyof Bindings, label: string, description = ''): string {
  return `
    <div class="setting-row" data-row-key="${key}">
      <div class="setting-info">
        <div class="setting-label-row"><label class="setting-label" for="kb-bool-${key}">${tx(label)}</label></div>
        ${description ? `<p class="setting-desc">${tx(description)}</p>` : ''}
      </div>
      <div class="setting-control-cell">${renderSwitch('kb-bool', key, label, Boolean(state.bindingsState?.[key]))}</div>
    </div>`
}

function renderKeybindsTab(bindingsOnly = true): string {
  if (state.bindingsLoading && !state.bindingsState) {
    return `<div class="empty-state">${tx('Loading bindings.ini…')}</div>`
  }
  if (!state.bindingsState) {
    return `${bindingsOnly ? '' : renderSubviewLink('keybinds')}
      <div class="empty-state">${esc(state.bindingsError ? backendText(state.bindingsError) : t('Could not load bindings.ini.'))}
      <div style="margin-top:10px"><button type="button" class="btn sm" data-action="reload-bindings">${icons.refresh}<span>${tx('Retry')}</span></button></div>
    </div>`
  }
  const b = state.bindingsState
  const aimSliderPct = Math.max(0, Math.min(100, ((b.aimSensitivity - 0.0001) / (0.01 - 0.0001)) * 100))
  const stickSliderPct = Math.max(0, Math.min(100, ((b.sensitivity - 0.01) / (0.5 - 0.01)) * 100))

  const conflicts = bindingConflicts(b.keys, state.boot.singleKeyActions)
  const labels = new Map(keybindGroups.flatMap(g => g.actions.map(a => [a.key, t(a.label)] as const)))
  const groupsHtml = keybindGroups
    .map(group => {
      const rowsHtml = group.actions
        .map(action => {
          const bound = b.keys[action.key] ?? []
          const single = state.boot.singleKeyActions.includes(action.key)
          const isCapturingHere = state.capturingBind?.action === action.key
          const warnings = (conflicts.get(action.key) ?? []).map(({ index, others }) => {
            const names = others.map(key => labels.get(key) ?? key).join(', ')
            const token = bound[index]
            const clear = tx('Clear {0}', t(action.label))
            const keyLabel = bound.length > 1 ? esc(formatKeyLabel(token)) : ''
            return `<div class="kb-conflict">
              ${keyLabel ? `<bdi>${keyLabel}</bdi> · ` : ''}${tx('Also bound to {0}', names)} ·
              <button type="button" class="link-btn" data-kb-remove="${esc(action.key)}" data-kb-index="${index}"
                ${keyLabel ? `aria-label="${clear} · ${keyLabel}"` : ''}>${clear}</button>
            </div>`
          }).join('')
          const pillsHtml = bound
            .map((token, idx) => {
              if (isCapturingHere && state.capturingBind?.index === idx) {
                return `<span class="kb-capture-box">
                  <span class="kb-capture-prompt" role="status">${tx('Press key / mouse…')}</span>
                  <button type="button" class="btn sm ghost" data-kb-bind-esc="1" title="${tx('Bind Escape key')}">Esc</button>
                  <button type="button" class="btn sm ghost" id="bind-${esc(action.key)}-${state.capturingBind?.index ?? 'add'}" data-kb-cancel="1">${tx('Cancel')}</button>
                </span>`
              }
              return `<span class="kb-pill">
                <button type="button" class="kb-pill-key" id="bind-${esc(action.key)}-${idx}" data-kb-capture="${esc(action.key)}" data-kb-index="${idx}" title="${tx('Click to rebind ({0})', token)}">${esc(formatKeyLabel(token))}</button>
                <button type="button" class="kb-pill-remove" data-kb-remove="${esc(action.key)}" data-kb-index="${idx}" aria-label="${tx('Remove {0} from {1}', token, t(action.label))}">${icons.close}</button>
              </span>`
            })
            .join('')

          const addCaptureHtml =
            isCapturingHere && state.capturingBind?.index === null
              ? `<span class="kb-capture-box">
                  <span class="kb-capture-prompt" role="status">${tx('Press key / mouse…')}</span>
                  <button type="button" class="btn sm ghost" data-kb-bind-esc="1" title="${tx('Bind Escape key')}">Esc</button>
                  <button type="button" class="btn sm ghost" id="bind-${esc(action.key)}-${state.capturingBind?.index ?? 'add'}" data-kb-cancel="1">${tx('Cancel')}</button>
                </span>`
              : `<button type="button" class="kb-add-btn" id="bind-${esc(action.key)}-add" data-kb-capture="${esc(action.key)}">${bound.length ? t('+ Add') : t('+ Bind')}</button>`

          return `
            <div class="setting-row" data-row-key="${esc(action.key)}">
              <div class="setting-info">
                <div class="setting-label-row">
                  <span class="setting-label">${tx(action.label)}</span>
                  <span class="kb-pad-tag">${tx(action.pad)}</span>
                </div>
                ${action.description ? `<p class="setting-desc">${tx(action.description)}</p>` : ''}
                ${warnings}
              </div>
              <div class="setting-control-cell">
                <div class="kb-pills" role="group" aria-label="${tx(action.label)}">${pillsHtml}${single && bound.length ? '' : addCaptureHtml}</div>
                ${single && bound.length > 1 ? `<strong role="alert">${tx('Keep only one key for this action.')}</strong>` : ''}
              </div>
            </div>`
        })
        .join('')

      if (group.collapsible) {
        return `
          <details class="card adv-disclosure" id="kb-look-disclosure"${state.lookKeysOpen ? ' open' : ''}>
            <summary>
              <span class="card-head-left">
                <span class="card-title">${tx(group.title)}</span>
                <span class="card-subtitle">${tx('Hold Alt + mouse or use I/J/K/L for 360° minigames (hotwiring, lockpicking, fishing)')}</span>
              </span>
              <span class="chevron">${icons.chevron}</span>
            </summary>
            <div class="flat-rows inset">${rowsHtml}</div>
          </details>`
      }

      return `
        <div class="adv-section">
          <h3 class="adv-section-title">${tx(group.title)}</h3>
          <div class="flat-rows">${rowsHtml}</div>
        </div>`
    })
    .join('')

  const disabledNotice = b.enabled === false
    ? `<div class="experimental-warning" role="note">
        <strong>${tx('Keyboard and mouse')}</strong>
        ${tx('Native input')} · ${tx('Off')} (<bdi dir="ltr">bindings.ini · Enabled = 0</bdi>)
      </div>`
    : ''
  if (bindingsOnly) return `${disabledNotice}
    <div class="kb-toolbar">
      <div class="kb-toolbar-meta">
        <span id="kb-toolbar-path" class="kb-toolbar-path" title="${esc(state.bindingsSource?.path ?? '')}">${esc(state.bindingsSource?.path || 'bindings.ini')}${state.bindingsSource?.digest ? '' : tx(' (will be created on edit)')}</span>
        <span class="kb-toolbar-hint">${tx('Click any key to rebind with keyboard or mouse. Press Esc to cancel.')}</span>
      </div>
      <button type="button" class="btn sm ghost" data-action="reload-bindings" title="${tx('Reload bindings.ini from disk')}">
        ${icons.refresh}<span>${tx('Reload')}</span>
      </button>
    </div>

    ${groupsHtml}`

  return `${disabledNotice}<div class="adv-section">
      <h3 class="adv-section-title">${tx('Mouse')}</h3>
      <div class="flat-rows">
        ${renderBindingSwitch('nativeAim', 'Raw mouse aim',
          'Raw PC mouse aiming without controller acceleration.')}

        <div class="setting-row" data-row-key="aimSensitivity">
          <div class="setting-info">
            <div class="setting-label-row"><label class="setting-label" id="kb-label-aimSensitivity" for="kb-range-aimSensitivity">${tx('Aim sensitivity')}</label></div>
            <p class="setting-desc">${tx('Mouse aim speed when Native 1:1 Aim is on.')}</p>
          </div>
          <div class="setting-control-cell">
            <div class="kb-sens-control">
              <input type="range" class="slider-input" id="kb-range-aimSensitivity" data-kb-range="aimSensitivity" min="0.0001" max="0.01" step="0.0001"
                value="${Math.min(0.01, Math.max(0.0001, b.aimSensitivity))}" style="--fill:${aimSliderPct}%">
              <input type="number" class="input num" id="kb-num-aimSensitivity" aria-labelledby="kb-label-aimSensitivity" data-kb-num="aimSensitivity" min="0.00005" max="0.05" step="0.00005"
                value="${b.aimSensitivity}">
            </div>
          </div>
        </div>

        <div class="setting-row" data-row-key="sensitivity">
          <div class="setting-info">
            <div class="setting-label-row"><label class="setting-label" id="kb-label-sensitivity" for="kb-range-sensitivity">${tx('Weapon wheel sensitivity')}</label></div>
            <p class="setting-desc">${tx('Mouse look speed in menus, weapon wheel, or when Native Aim is off.')}</p>
          </div>
          <div class="setting-control-cell">
            <div class="kb-sens-control">
              <input type="range" class="slider-input" id="kb-range-sensitivity" data-kb-range="sensitivity" min="0.01" max="0.5" step="0.005"
                value="${Math.min(0.5, Math.max(0.01, b.sensitivity))}" style="--fill:${stickSliderPct}%">
              <input type="number" class="input num" id="kb-num-sensitivity" aria-labelledby="kb-label-sensitivity" data-kb-num="sensitivity" min="0.005" max="5" step="0.005"
                value="${b.sensitivity}">
            </div>
          </div>
        </div>

        ${renderBindingSwitch('invertY', 'Invert Y axis')}

        ${renderBindingSwitch('menuMouse', 'Mouse cursor in menus',
          'Use your mouse to click menus and drag the map.')}

        ${renderBindingSwitch('wheelWeaponSwitch', 'Scroll wheel switches weapons',
          'Scroll wheel cycles weapons on foot and in the Weapon Wheel.')}

      </div>
    </div>
    <div class="adv-section">
      <h3 class="adv-section-title">${tx('Keyboard')}</h3>
      <div class="flat-rows">
        ${renderSubviewLink('keybinds')}
        <div class="setting-row" data-row-key="prompts">
          <div class="setting-info">
            <div class="setting-label-row"><span class="setting-label">${tx('Button icons')}</span></div>
          </div>
          <div class="setting-control-cell">
            ${renderChoices('kb-prompts', 'prompts', 'Button icons', b.prompts, promptStyleOptions)}
          </div>
        </div>

        ${renderBindingSwitch('nativeActions', 'Extra PC keys',
          'Adds dedicated keys for actions a controller shares on one button, such as headlights and diving.')}

        ${renderBindingSwitch(autoPadLayoutControl.key, autoPadLayoutControl.label, autoPadLayoutControl.description)}

        ${renderBindingSwitch('keyboardDriving', 'Keyboard vehicle controls',
          'Enables PC driving and flight controls. Press F5 in game to toggle.')}

        <div class="setting-row" data-row-key="vehicleAutoCenter">
          <div class="setting-info">
            <div class="setting-label-row"><span class="setting-label">${tx('Vehicle camera auto-center')}</span></div>
            <p class="setting-desc">${tx('Recenters the car camera after moving the mouse. F8 toggles.')}</p>
          </div>
          <div class="setting-control-cell">
            ${renderChoices('kb-autocenter', 'vehicleAutoCenter', 'Vehicle camera auto-center', b.vehicleAutoCenter, autoCenterOptions)}
          </div>
        </div>

        <div class="setting-row" data-row-key="sprintMode">
          <div class="setting-info">
            <div class="setting-label-row"><span class="setting-label">${tx('Sprint input')}</span></div>
          </div>
          <div class="setting-control-cell">
            ${renderChoices('kb-sprint', 'sprintMode', 'Sprint input', b.sprintMode, sprintModeOptions)}
          </div>
        </div>
      </div>
    </div>`
}

function handleBindingClick(button: HTMLButtonElement): boolean {
  if (button.dataset.kbCancel) {
    state.capturingBind = null
    views.drawSettingsTabContent()
  } else if (button.dataset.kbBindEsc) {
    commitCapturedKey('Esc')
  } else if (button.dataset.kbCapture) {
    const action = button.dataset.kbCapture
    const index = button.dataset.kbIndex !== undefined ? Number.parseInt(button.dataset.kbIndex, 10) : null
    state.capturingBind = { action, index: Number.isNaN(index as number) ? null : index }
    views.drawSettingsTabContent()
  } else if (button.dataset.kbRemove && button.dataset.kbIndex !== undefined && state.bindingsState) {
    const action = button.dataset.kbRemove
    const idx = Number.parseInt(button.dataset.kbIndex, 10)
    const list = [...(state.bindingsState.keys[action] ?? [])]
    if (idx >= 0 && idx < list.length) {
      list.splice(idx, 1)
      state.bindingsState.keys[action] = list
      views.drawSettingsTabContent()
      const next = el(`bind-${action}-add`) ?? el('setting-search')
      next?.focus({ preventScroll: true })
      void persistBindings(t('Keybind removed'))
    }
  } else if (button.dataset.kbSprint && state.bindingsState) {
    state.bindingsState.sprintMode = button.dataset.kbSprint as SprintMode
    views.drawSettingsTabContent()
    void persistBindings(t('Sprint input saved'))
  } else if (button.dataset.kbPrompts && state.bindingsState) {
    state.bindingsState.prompts = button.dataset.kbPrompts as PromptStyle
    views.drawSettingsTabContent()
    void persistBindings(t('Button icons saved'))
  } else if (button.dataset.kbAutocenter && state.bindingsState) {
    state.bindingsState.vehicleAutoCenter = button.dataset.kbAutocenter as AutoCenterMode
    views.drawSettingsTabContent()
    void persistBindings(t('Vehicle auto-center saved'))
  } else {
    return false
  }
  return true
}

function handleBindingChange(target: HTMLInputElement | HTMLSelectElement): boolean {
  if (target.dataset.kbBool && state.bindingsState) {
    const key = target.dataset.kbBool as
      | 'nativeAim'
      | 'invertY'
      | 'menuMouse'
      | 'keyboardDriving'
      | 'nativeActions'
      | 'autoPadLayout'
      | 'wheelWeaponSwitch'
    state.bindingsState[key] = (target as HTMLInputElement).checked
    void persistBindings(t('Saved'))
  } else if (target.dataset.kbNum && state.bindingsState) {
    const key = target.dataset.kbNum as 'aimSensitivity' | 'sensitivity'
    const parsed = Number.parseFloat(target.value)
    if (Number.isFinite(parsed) && parsed > 0) {
      state.bindingsState[key] =
        key === 'aimSensitivity'
          ? Math.min(0.05, Math.max(0.00005, parsed))
          : Math.min(5, Math.max(0.005, parsed))
      // Update in place: rebuilding the tab here drops the focus Tab is about to move.
      target.value = String(state.bindingsState[key])
      const range = document.querySelector<HTMLInputElement>(`input[data-kb-range="${key}"]`)
      if (range) {
        const min = Number.parseFloat(range.min)
        const max = Number.parseFloat(range.max)
        const shown = Math.min(max, Math.max(min, state.bindingsState[key]))
        range.value = String(shown)
        range.style.setProperty('--fill', `${((shown - min) / (max - min)) * 100}%`)
      }
      void persistBindings(t('Sensitivity saved'))
    } else {
      target.value = String(state.bindingsState[key])
    }
  } else {
    return false
  }
  return true
}

function handleBindingRange(target: HTMLInputElement): boolean {
  if (target.dataset.kbRange && state.bindingsState) {
    const key = target.dataset.kbRange as 'aimSensitivity' | 'sensitivity'
    const parsed = Number.parseFloat(target.value)
    if (Number.isFinite(parsed) && parsed > 0) {
      state.bindingsState[key] = parsed
      const min = Number.parseFloat(target.min)
      const max = Number.parseFloat(target.max)
      const pct = Math.max(0, Math.min(100, ((parsed - min) / (max - min)) * 100))
      target.style.setProperty('--fill', `${pct}%`)
      const numInput = document.querySelector<HTMLInputElement>(`input[data-kb-num="${key}"]`)
      if (numInput) numInput.value = String(parsed)
      scheduleBindingsSave(t('Sensitivity saved'))
    }
  } else {
    return false
  }
  return true
}

export {
  commitCapturedKey,
  domKeyToToken,
  handleBindingChange,
  handleBindingClick,
  handleBindingRange,
  mouseButtonToToken,
  persistBindings,
  refreshBindings,
  renderKeybindsTab,
}
