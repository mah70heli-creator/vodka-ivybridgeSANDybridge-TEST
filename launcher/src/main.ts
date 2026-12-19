import { editRunner, resolvePendingImport, runRunnerAction } from './runner-actions'
import type { DiagnosticLogLine, DiagnosticStatus } from './api/diagnostics'
import { listenForProcessStatus } from './api/launcherShell'
import { fovSetting, hdrSliderFields, percentageKeys, titleSwitchOff } from './controls'
import { setNotice } from './feedback'
import { setLanguage, t } from './i18n'
import { type ModChange } from './mods'
import { firstRunProcessChanged, runFirstRunAction } from './pages/first-run'
import { editShortcut, setWindowPreference } from './pages/settings-launcher-rows'
import {
  commitCapturedKey,
  domKeyToToken,
  handleBindingChange,
  handleBindingClick,
  handleBindingRange,
  mouseButtonToToken,
  refreshBindings,
} from './pages/keybinds'
import { appendLogs, refreshLogs, setAutoScroll, showProcessResult } from './pages/logs'
import { changeMods, refreshMods, setMod } from './pages/mods'
import {
  ingestLogMetrics,
  resetLiveMetrics,
  updateFactsBar,
  updateQuickGraphics,
  updateShaderDrawer,
} from './pages/play'
import { refreshSaveSources } from './pages/saves'
import {
  selectSettingsSection,
  drawSettingsTabContent,
  flushPendingWrites,
  handleSettingsShortcut,
  syncSettingsCounts,
  handleLaunchInput,
  revealSetting,
  refreshSettingsViewPreservingFocus,
  saveSegmentedSetting,
  setLaunchOptionValue,
  syncSliderInPlace,
} from './pages/settings'
import {
  drawRuntimeProgress,
  openRuntimeFolder,
  refreshPcChecks,
  refreshRuntimes,
  runRuntimeAction,
} from './pages/system'
import {
  CORE_TOKEN_KEYS,
  applyThemeToDocument,
  buildThemeForPreset,
  isValidHex,
  resolveEffectiveTokens,
} from './palette'
import { changePath, pickPath, refreshReady, resolveCoreMismatch } from './paths'
import { applyConsoleProfile, applyPreset, smartFrameGeneration } from './graphics-presets'
import { clearTrimUndo } from './vram-fit'
import { refreshSettings, saveConfig, saveTitleSetting } from './persistence'
import { el, formatTimestamp } from './render'
import { beginPreparation, finishPreparation } from './preparation'
import { applyUiScale, writeUiScale } from './scale'
import {
  app,
  applyTokenColorChange,
  changeLanguage,
  checkForUpdates,
  drawPaletteDrawer,
  drawUpdateUi,
  getTopbarSubtitle,
  launchProcess,
  mountShell,
  playBrandIntro,
  redrawFilteredSettings,
  renderPane,
  runAction,
  selectTab, navigate, selectSub,
  setPaletteOpen,
  startBootSplash,
  syncWindowMaxState,
  updateChrome,
  updatePaletteTrigger,
  updateSystemBadge,
  updateTopbarLiveChip,
} from './shell'
import { editProfile, profileEditBlocked, showProfileEditor } from './profiles'
import { state } from './state'
import { createRuntimeAuto } from './runtime-auto'
import {
  type Bootstrap,
  type Hardware,
  type LaunchOptions,
  type LogFilter,
  type Paths,
  type PresetId,
  type ProcessKind,
  type RuntimeProgress,
  type SettingsTab,
  type UpdateProgress,
} from './types'
import { navigationIndex } from './ui'
import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import './mods.css'
import './theme.css'
import './style.css'
import './shell.css'
import './redesign.css'
import './brand-dawn.css'
import { showRow, stepRow } from './pages/settings/selector'

function wireEvents(): void {
  app.addEventListener('click', async event => {
    const target = event.target as HTMLElement

    const profileForm = el('new-profile')
    if (profileForm && !target.closest('#profile-controls')) profileForm.hidden = true

    if (target.id === 'drawer-backdrop') {
      setPaletteOpen(false)
      return
    }

    const button = target.closest<HTMLButtonElement>('button')
    const row = target.closest<HTMLElement>('#settings-content .setting-row')
    if (row && !state.updateInstalling) {
      if (!row.classList.contains('focused')) showRow(row)
      if (button?.dataset.step) {
        row.focus({ preventScroll: true })
        stepRow(row, Number(button.dataset.step))
        return
      }
      if (!button && !target.closest('label, input, select, .picker')) row.querySelector<HTMLButtonElement>('.sub-link')?.click()
    }
    if (!button || (state.updateInstalling && !button.closest('.win-controls'))) return

    try {
      if (button.dataset.rowReset !== undefined) document.querySelector<HTMLButtonElement>('.focused .revert-btn, .focused [data-clear-path]')?.click()
      else if (button.dataset.sub) selectSub(button.dataset.sub)
      else if (button.dataset.use) revealSetting(button.dataset.use)
      else if (button.dataset.runnerAction) {
        await runRunnerAction(button.dataset.runnerAction)
      } else if (button.dataset.uiScale) {
        writeUiScale(button.dataset.uiScale)
        for (const b of document.querySelectorAll<HTMLButtonElement>('[data-ui-scale]')) {
          const selected = b.dataset.uiScale === button.dataset.uiScale
          b.setAttribute('aria-checked', String(selected))
          b.tabIndex = selected ? 0 : -1
        }
        if (state.changedOnly) drawSettingsTabContent()
        else syncSettingsCounts()
        await applyUiScale()
        return
      } else if (handleBindingClick(button)) {
        return
      } else if (button.dataset.jumpSettings || button.dataset.settingsTab) {
        selectSettingsSection((button.dataset.jumpSettings || button.dataset.settingsTab) as SettingsTab, selectTab, button.dataset.focusPath)
        if (button.hasAttribute('data-show-overrides')) {
          const pins = document.querySelector<HTMLDetailsElement>('.runner-pins')
          if (pins) {
            pins.open = true
            pins.querySelector('summary')?.focus()
            pins.scrollIntoView({ block: 'center' })
          }
        }
      } else if (button.dataset.tab) {
        state.capturingBind = null
        selectTab(button.dataset.tab, button.getAttribute('role') !== 'tab')
      } else if (button.dataset.onboard) {
        await runFirstRunAction(button, pickPath, launchProcess)
      } else if (button.dataset.shortcut) {
        await editShortcut(button.dataset.shortcut, flushPendingWrites)
      } else if (button.dataset.action) {
        await runAction(button.dataset.action, button)
        if (button.dataset.action.startsWith('setup-') && state.firstRunPending && state.tab === 'Play') renderPane()
      } else if (button.dataset.core) {
        await resolveCoreMismatch(button.dataset.core)
      } else if (button.dataset.pick) {
        await pickPath(button.dataset.pick as keyof Paths | 'mfgUnlocker')
      } else if (button.dataset.clearPath) {
        await changePath(button.dataset.clearPath as keyof Paths | 'mfgUnlocker', '')
      } else if (button.dataset.process) {
        await launchProcess(button.dataset.process as ProcessKind)
      } else if (button.dataset.runtime) {
        await runRuntimeAction(button.dataset.runtime, button.dataset.package)
      } else if (button.dataset.openRuntimeFolder !== undefined) {
        await openRuntimeFolder(button.dataset.openRuntimeFolder)
      } else if (button.dataset.segKind && button.dataset.segKey && button.dataset.segValue !== undefined) {
        const kind = button.dataset.segKind
        const key = button.dataset.segKey
        const val = button.dataset.segValue
        if (kind === 'setting') {
          if (state.tab === 'Play' && key === 'frame_generation') {
            if (state.hardwarePending || state.config.linux?.pins.frame_generation) return
            applyPreset(smartFrameGeneration(val === '2x'), t('Frame generation'))
          } else saveSegmentedSetting(key, val)
          refreshSettingsViewPreservingFocus()
        } else if (key === 'console') {
          clearTrimUndo()
          applyConsoleProfile(val)
        } else {
          setLaunchOptionValue(key as keyof LaunchOptions, val)
        }
      } else if (button.dataset.revertKind && button.dataset.revertKey) {
        const kind = button.dataset.revertKind
        const key = button.dataset.revertKey
        if (kind === 'setting') {
          saveSegmentedSetting(key, 'default')
          refreshSettingsViewPreservingFocus()
        } else if (key === 'console') {
          clearTrimUndo()
          applyConsoleProfile(state.boot.defaultLaunch.console)
        } else if (key === 'mfgUnlocker') {
          await changePath('mfgUnlocker', '')
        } else {
          const defVal = state.boot.defaultLaunch[key as keyof LaunchOptions]
          setLaunchOptionValue(key as keyof LaunchOptions, defVal)
        }
      } else if (button.dataset.logFilter) {
        state.logFilter = button.dataset.logFilter as LogFilter
        for (const b of document.querySelectorAll<HTMLButtonElement>('[data-log-filter]')) {
          const selected = b.dataset.logFilter === state.logFilter
          b.setAttribute('aria-checked', String(selected))
          b.tabIndex = selected ? 0 : -1
        }
        refreshLogs()
      } else if (button.dataset.preset) {
        const nextPreset = button.dataset.preset as PresetId
        state.config.theme = buildThemeForPreset(nextPreset)
        applyThemeToDocument(state.config.theme)
        drawPaletteDrawer()
        updatePaletteTrigger()
        if (state.changedOnly) drawSettingsTabContent()
        await saveConfig(t('Color Theme'))
      }
    } catch (error) {
      setNotice(error, true)
    }
  })

  app.addEventListener('focusout', event => {
    const form = el('new-profile')
    if (!state.editingProfile && form?.contains(event.target as Node) && !form.contains(event.relatedTarget as Node | null)) {
      form.hidden = true
    }
  })

  app.addEventListener('submit', event => {
    const form = event.target as HTMLFormElement
    if (form.id !== 'new-profile') return
    event.preventDefault()
    const input = el<HTMLInputElement>('profile-name')
    if (input) void editProfile({ kind: form.dataset.kind === 'rename' ? 'rename' : 'create', name: input.value })
  })

  app.addEventListener('change', event => {
    if (state.updateInstalling) return
    const target = event.target as HTMLInputElement | HTMLSelectElement
    if (target.dataset.profileSelect !== undefined) {
      const form = el('new-profile')
      if (target.value) {
        if (form) form.hidden = true
        void editProfile({ kind: 'select', name: target.value })
      } else {
        target.value = state.config.activeProfile
        if (profileEditBlocked()) return
        if (target.id === 'play-profile') selectTab('Settings')
        showProfileEditor('create')
      }
    } else if (target.dataset.runnerField) {
      void editRunner(target.dataset.runnerField, target.value).catch(error => setNotice(error, true))
    } else if (target.dataset.mod && target instanceof HTMLInputElement) {
      const action: ModChange = JSON.parse(decodeURIComponent(target.dataset.mod))
      const checked = target.checked
      void changeMods(() => setMod(action, checked))
    } else if (target.dataset.autoscroll && target instanceof HTMLInputElement) {
      setAutoScroll(target.checked)
    } else if (target.dataset.launcher === 'rememberWindowState' && target instanceof HTMLInputElement) {
      void setWindowPreference(target).then(() => {
        if (state.tab !== 'Settings') return
        if (state.changedOnly) drawSettingsTabContent()
        else syncSettingsCounts()
      })
    } else if (target.dataset.kbRange && state.changedOnly) {
      drawSettingsTabContent()
    } else if (target.dataset.launcherLanguage) {
      void changeLanguage(target.value).catch(error => setNotice(error, true))
    } else if (target.dataset.path) {
      void changePath(target.dataset.path as keyof Paths | 'mfgUnlocker', target.value.trim())
    } else if (target.dataset.titleSwitch && target instanceof HTMLInputElement) {
      const key = target.dataset.titleSwitch
      const off = titleSwitchOff[key]
      if (off) {
        saveTitleSetting(key, target.checked ? 'on' : off)
        refreshSettingsViewPreservingFocus()
      }
    } else if (target.dataset.setting) {
      saveTitleSetting(target.dataset.setting, target.value)
      refreshSettingsViewPreservingFocus()
    } else if (target.dataset.option) {
      handleLaunchInput(target, target.dataset.option as keyof LaunchOptions)
    } else if (handleBindingChange(target)) {
      if (target.dataset.kbBool === 'nativeAim') drawSettingsTabContent()
      else syncSettingsCounts()
      if (state.changedOnly && !target.closest('.is-modified')) drawSettingsTabContent()
      return
    } else if (target.dataset.swatchHex) {
      const token = target.dataset.swatchHex
      if (!isValidHex(target.value)) {
        const resolved = resolveEffectiveTokens(state.config.theme)
        target.value = resolved[token]
        target.removeAttribute('aria-invalid')
      }
    }
  })

  app.addEventListener('input', event => {
    if (state.updateInstalling) return
    const target = event.target as HTMLInputElement

    if (target.dataset.path === 'cacheDir') {
      // Invalidate older checks as soon as typing resumes, before the next blur.
      state.cacheEdit = { value: target.value }
    } else if (target.id === 'setting-search') {
      state.search = target.value
      redrawFilteredSettings()
    } else if (target.dataset.slider) {
      const key = target.dataset.slider
      const idx = Number.parseInt(target.value, 10)
      if (key === 'upscaler_sharpening') {
        const steps = ['off', '0.1', '0.2', '0.3', '0.4', '0.5', '0.6', '0.7', '0.8', '0.9', '1']
        saveTitleSetting(key, steps[idx] ?? 'default', undefined, 180)
        syncSliderInPlace(key)
      } else if (key === 'first_person_fov' || hdrSliderFields.includes(key)) {
        saveTitleSetting(key, fovSetting(state.definitions.get(key)?.choices ?? [], idx), undefined, 180)
        syncSliderInPlace(key)
      } else if (percentageKeys.has(key)) {
        const choice = state.definitions.get(key)?.choices[idx]
        if (choice) saveTitleSetting(key, choice, undefined, 180)
        syncSliderInPlace(key)
      } else if (key === 'gamma') {
        saveTitleSetting(key, String(idx), undefined, 180)
        syncSliderInPlace(key)
      }
    } else if (handleBindingRange(target)) {
      syncSettingsCounts()
      return
    } else if (target.dataset.swatchPicker) {
      const key = target.dataset.swatchPicker
      const isCore = CORE_TOKEN_KEYS.includes(key as (typeof CORE_TOKEN_KEYS)[number])
      applyTokenColorChange(key, target.value, isCore)
    } else if (target.dataset.swatchHex) {
      const key = target.dataset.swatchHex
      if (isValidHex(target.value)) {
        const isCore = CORE_TOKEN_KEYS.includes(key as (typeof CORE_TOKEN_KEYS)[number])
        applyTokenColorChange(key, target.value, isCore)
      } else {
        target.setAttribute('aria-invalid', 'true')
      }
    }
  })

  app.addEventListener(
    'toggle',
    event => {
      const target = event.target as HTMLElement
      if (target.id === 'palette-tokens-disclosure') {
        state.tokensOpen = (target as HTMLDetailsElement).open
      } else if (target.id === 'kb-look-disclosure' && !state.search.trim() && !state.changedOnly) {
        state.lookKeysOpen = (target as HTMLDetailsElement).open
      }
    },
    true,
  )

  document.addEventListener(
    'keydown',
    event => {
      state.capturedButton = null
      if (state.updateInstalling || (event.target instanceof Element && event.target.closest('dialog'))) return
      if (state.capturingBind) {
        if (event.key !== 'Escape' && event.target instanceof Element && event.target.closest('#notice button')) return
        event.preventDefault()
        event.stopPropagation()
        // Holding the Enter that opened capture must not bind it.
        if (event.key === 'Enter' && event.repeat) return
        if (event.key === 'Escape') {
          state.capturingBind = null
          drawSettingsTabContent()
          return
        }
        const token = domKeyToToken(event)
        if (token) commitCapturedKey(token)
        return
      }
      if (state.paletteOpen) {
        if (event.key === 'Escape') {
          event.preventDefault()
          setPaletteOpen(false)
        }
        return
      }

      if (event.key === 'Escape' && document.querySelector('.action-menu:popover-open')) return
      const profileForm = el('new-profile')
      if (event.key === 'Escape' && profileForm && !profileForm.hidden) {
        event.preventDefault()
        profileForm.hidden = true
        el('settings-profile')?.focus()
        return
      }
      if (navigate(event)) return
      const search = state.search
      if (handleSettingsShortcut(event)) {
        if (search && !state.search) el('settings-scroll')?.scrollTo(0, 0)
        return
      }
      if ((event.ctrlKey || event.metaKey) && ['k', 'f'].includes(event.key.toLowerCase())) {
        event.preventDefault()
        if (state.tab !== 'Settings') selectTab('Settings')
        else drawSettingsTabContent()
        el<HTMLInputElement>('setting-search')?.focus()
        return
      }

      if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return
      const current = event.target
      if (!(current instanceof HTMLButtonElement)) return
      const group = current.closest('[role="tablist"], [role="radiogroup"]')
      if (!group) return
      const items = [...group.querySelectorAll<HTMLButtonElement>('button:not(:disabled)')]
      const next = navigationIndex(event.key, items.indexOf(current), items.length, document.documentElement.dir === 'rtl')
      if (next === null) return
      event.preventDefault()
      if (items[next] !== current) {
        items[next].focus()
        items[next].click()
      }
    },
    true,
  )

  document.addEventListener(
    'mousedown',
    event => {
      state.capturedButton = null
      if (!state.capturingBind) {
        if ((event.target as HTMLElement | null)?.closest('#settings-content .picker .step')) {
          event.preventDefault()
        }
        return
      }
      const target = event.target as HTMLElement | null
      if (target?.closest('[data-kb-cancel], [data-kb-bind-esc], #notice button')) return
      event.preventDefault()
      event.stopPropagation()
      const token = mouseButtonToToken(event.button)
      if (token) {
        state.capturedButton = event.button
        commitCapturedKey(token)
      }
    },
    true,
  )

  // Capture completes on mousedown. Its follow-up events must not activate
  // whichever control appears under the pointer after the row is redrawn.
  for (const type of ['click', 'auxclick', 'contextmenu'] as const) {
    document.addEventListener(type, event => {
      if (state.capturedButton === event.button && (event.detail > 0 || type === 'contextmenu')) {
        event.preventDefault()
        event.stopPropagation()
      } else if (state.capturingBind && type === 'contextmenu') {
        event.preventDefault()
      }
    }, true)
  }

  document.addEventListener(
    'wheel',
    event => {
      if (!state.capturingBind || event.deltaY === 0) return
      if (event.target instanceof Element && event.target.closest('#notice button')) return
      event.preventDefault()
      event.stopPropagation()
      commitCapturedKey(event.deltaY < 0 ? 'WheelUp' : 'WheelDown')
    },
    { capture: true, passive: false },
  )

  window.addEventListener('focus', () => {
    if (state.tab === 'Mods') void refreshMods()
    void refreshSettings()
  })

  window.setInterval(() => {
    if (!document.hidden && (state.tab === 'Settings' || state.tab === 'Play')) {
      void refreshSettings()
    }
  }, 2500)

  window.setInterval(() => {
    if (!state.process?.active || !state.telemetry.startedAt) return
    updateTopbarLiveChip()
    updateShaderDrawer()
  }, 1000)
}

async function refreshSetup(): Promise<void> {
  const redraw = () => {
    if (!state.firstRunPending || state.tab !== 'Play') return
    if (state.saveSourcesNotice && state.saveSourcesNotice === state.notice) setNotice()
    renderPane()
  }
  const checks = refreshPcChecks().then(() => {
    updateSystemBadge()
    if (state.firstRunPending) redraw()
    else if (state.tab === 'Play') updateFactsBar()
  })
  await Promise.all([checks, refreshSaveSources().then(redraw)])
}

function handleProcessStatus(payload: DiagnosticStatus): void {
  const wasActive = !!state.process?.active
  state.process = payload
  if (state.tab === 'Mods' && wasActive !== state.process.active) renderPane()
  if (state.process.active && !wasActive) {
    resetLiveMetrics(state.process.kind)
    if (state.process.kind === 'shaders') beginPreparation()
  }
  const autoPlay = wasActive && !state.process.active && state.process.kind === 'shaders' && finishPreparation()
  if (!state.process.active) {
    state.stopping = false
    // Run an automatic runtime install that waited for the game to exit.
    if (wasActive) state.runtimeAuto?.settled()
    if (state.process.kind === 'shaders') {
      state.shaderStats.compileLimit = null
      state.shaderResult = { interrupted: state.process.cancelled || state.process.failed }
    }
    state.telemetry.startedAt = null
    const hasSummary = state.process.kind === 'shaders' && state.tab === 'Play' &&
      !state.process.failed && !state.process.cancelled && state.shaderStats.newlyTranslated != null
    if (!hasSummary) showProcessResult(state.process)
    if (state.process.kind === 'play') {
      if (state.tab === 'Saves') void refreshSaveSources()
      void refreshSettings()
      void refreshBindings()
    }
  }
  if (state.firstRunPending && wasActive !== state.process.active) firstRunProcessChanged()
  updateChrome()
  if (autoPlay) void launchProcess('play')
}

async function main(): Promise<void> {
  // Start Dawn splash as soon as the window paints while bootstrap runs underneath.
  startBootSplash()
  // Quick play can already be running or finishing as the UI opens.
  const deliverStartupStatus = await listenForProcessStatus(handleProcessStatus)
  state.boot = await invoke<Bootstrap>('bootstrap')
  state.config = state.boot.config.linux ? structuredClone(state.boot.config) : state.boot.config
  state.config.rememberWindowState ??= true
  state.firstRunPending = state.boot.firstRun
  if (state.firstRunPending) state.tab = 'Play'
  await setLanguage(state.config.language, state.boot.systemLanguage).catch(() => setLanguage('en', null))
  if (state.boot.platform?.importPath) {
    applyThemeToDocument(state.config.theme)
    playBrandIntro()
    await resolvePendingImport(app)
  }
  mountShell()
  state.definitions = new Map(state.boot.definitions.map(def => [def.key, def]))

  await Promise.all([
    listen<DiagnosticLogLine[]>('process-log', ({ payload }) => {
      for (const line of payload) ingestLogMetrics(line)
      appendLogs(payload, formatTimestamp())
    }),
    listen<RuntimeProgress>('runtime-progress', ({ payload }) => {
      if (state.runtimeProgress?.id !== payload.id) return
      state.runtimeProgress = payload
      updateTopbarLiveChip()
      if (state.tab === 'System' || state.tab === 'Settings') drawRuntimeProgress()
    }),
    listen<UpdateProgress>('update-progress', ({ payload }) => {
      state.updateProgress = payload
      drawUpdateUi()
    }),
  ])

  applyThemeToDocument(state.config.theme)
  wireEvents()
  renderPane()
  void syncWindowMaxState()
  await applyUiScale()
  playBrandIntro()
  window.addEventListener('resize', () => {
    void syncWindowMaxState()
    void applyUiScale()
  })

  if (state.boot.notice) {
    setNotice(state.boot.notice + '\n' + state.boot.configPath, true)
  }
  const repair = state.boot.platform?.messages.find(([id]) => id === 'repairInstall' || id === 'repairPaths' || id === 'coreConflict')
  if (repair && !state.boot.notice) setNotice(repair[1], true)
  deliverStartupStatus(state.boot.startupStatus)

  void refreshReady()
  const settings = refreshSettings()
  void refreshBindings()
  const runtimes = state.config.paths.larpExe ? refreshRuntimes(false) : undefined
  drawUpdateUi()
  if (state.boot.platform?.updateMode !== 'manual') window.setTimeout(() => {
    void checkForUpdates(false)
  }, 1200)

  // Keep the Play checklist visible while recommendations load in the background.
  void refreshSetup()

  const hardware = detectHardware().catch(error => setNotice(error, true))
  // runtime_status includes the build comparison. Publish the choice before
  // auto-install can target the old installation (including on a Play request).
  state.runtimeAuto?.start(Promise.all([settings, runtimes, hardware]))
}

async function detectHardware(): Promise<void> {
  try {
    state.hardware = await invoke<Hardware>('hardware_info')
  } finally {
    state.hardwarePending = false
    if (state.tab === 'Play') {
      updateFactsBar()
      updateQuickGraphics()
    } else if (state.tab === 'Settings') {
      drawSettingsTabContent()
    } else if (state.tab === 'System') renderPane()
    updateChrome()
    const meta = el('topbar-meta')
    if (meta && state.tab === 'Play') meta.textContent = getTopbarSubtitle()
  }
}

state.runtimeAuto = createRuntimeAuto()
void main().catch(error => {
  if (el('notice')) setNotice(error, true)
  else {
    // Bootstrap can fail before the config needed by mountShell exists.
    const notice = document.createElement('div')
    notice.className = 'notice error'
    notice.role = 'alert'
    notice.textContent = String(error)
    const close = document.createElement('button')
    close.className = 'btn sm'
    close.textContent = t('Close')
    close.onclick = () => void runAction('win-close')
    notice.append(close)
    app.replaceChildren(notice)
  }
  playBrandIntro()
})
