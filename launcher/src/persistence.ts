import { segmentedTitleControls, titleSwitchOff } from './controls'
import { flashSaved, setNotice, updateSyncPill } from './feedback'
import { t } from './i18n'
import { settingCopy } from './pages/settings/copy'
import { el, formatChoiceLabel, frameGenerationOptions, isLaunchModified, settingValue } from './render'
import { vendor } from './runtimePlan'
import { state } from './state'
import type { LaunchOptions, LinuxOptions, Values } from './types'
import { views } from './views'
import { invoke } from '@tauri-apps/api/core'

function reportSaveFailure(error: unknown, retry?: () => Promise<void>): void {
  // flushPendingWrites tracks failure identity independently of the visible feedback.
  state.lastSaveFailure = { error }
  if (state.saveFlashTimer !== undefined) window.clearTimeout(state.saveFlashTimer)
  state.saveFlashText = ''
  const hasStatus = !!el('settings-sync-pill')
  if (hasStatus) {
    state.saveError = { message: String(error), retry }
    updateSyncPill()
  }
  // Keep detailed instructions for failures that need a manual fix.
  if (!hasStatus || !retry) setNotice(error, true)
}

type ConfigEdit = { key: 'cacheDir' | 'larpExe' | 'gameDir', value: string, gameFile?: string } | { key: 'linux', value: LinuxOptions } | { key: 'rememberWindowState', value: boolean }

function forkDefaultProfile(): void {
  const names = Object.keys(state.config.profiles).map(name => name.toLowerCase())
  let index = 1
  while (names.includes(`profile ${index}`)) index++
  state.config.activeProfile = `Profile ${index}`
  views.refreshProfileControls()
}

function saveConfig(flashLabel?: string, edit?: ConfigEdit, retryEdit?: () => Promise<void>): Promise<void> {
  if (state.boot?.platform?.importPath) return Promise.reject(t('Review the previous settings before saving or playing.'))
  const localLaunchKeys = new Set<string>([
    'mfgUnlocker',
    'ultimateEdition',
    'viceCityPack',
    'gameLanguage',
    'disableNativeMods',
    'autoMinimize',
    'autoRuntimes',
    'gpuCrashDiagnostics',
  ])
  if (state.config.activeProfile === 'Default' && Object.keys(state.boot.defaultLaunch)
    .some(key => !localLaunchKeys.has(key) && isLaunchModified(key as keyof LaunchOptions))) forkDefaultProfile()
  const duringProfileEdit = !!state.editingProfile
  const snapshot = structuredClone(state.config)
  state.saveError = undefined
  state.savingCount++
  updateSyncPill()
  const write = state.configQueue.then(async () => {
    // Resolve staged fields when the queued write starts. A failed edit must
    // never redirect an update or leak into a later, unrelated save.
    if (duringProfileEdit) {
      snapshot.activeProfile = state.config.activeProfile
      snapshot.profiles = structuredClone(state.config.profiles)
      snapshot.launch = structuredClone(state.config.launch)
    }
    snapshot.paths.cacheDir = state.config.paths.cacheDir
    snapshot.paths.larpExe = state.config.paths.larpExe
    snapshot.paths.gameDir = state.config.paths.gameDir
    if (state.config.linux) snapshot.linux = structuredClone(state.config.linux)
    snapshot.rememberWindowState = state.config.rememberWindowState
    if (edit?.key === 'rememberWindowState') snapshot.rememberWindowState = edit.value
    else if (edit?.key === 'linux') snapshot.linux = edit.value
    else if (edit) {
      snapshot.paths[edit.key] = edit.value
      if (edit.key === 'gameDir' && snapshot.linux) {
        snapshot.linux.gameFile = edit.gameFile ?? ''
        if (snapshot.linux.automatic) delete snapshot.linux.automatic.gameDir
      }
    }
    await invoke<void>('save_config', { config: snapshot })
    if (edit?.key === 'rememberWindowState') state.config.rememberWindowState = edit.value
    else if (edit?.key === 'linux') state.config.linux = snapshot.linux
    else if (edit) {
      state.config.paths[edit.key] = edit.value
      if (edit.key === 'gameDir' && snapshot.linux) state.config.linux = snapshot.linux
    }
  })
  state.configQueue = write
    .then(() => {
      if (edit?.key !== 'larpExe') state.runtimeAuto?.changed()
      if (flashLabel) flashSaved(t('Saved · {0}', t(flashLabel)))
    })
    .catch(error => {
      // Paths and runners require their own validation and follow-up effects.
      // Retry ordinary changes against the latest config, never the old snapshot.
      const retry = edit ? retryEdit : () => saveConfig(flashLabel ?? t('Settings')).catch(() => undefined)
      reportSaveFailure(error, retry)
    })
    .finally(() => {
      state.savingCount = Math.max(0, state.savingCount - 1)
      updateSyncPill()
    })
  return write
}

function flushSettingWrites(flashLabel?: string): Promise<void> {
  window.clearTimeout(state.settingFlushTimer)
  state.settingFlushTimer = undefined
  const batch = { ...state.pendingSettingWrites }
  const keys = Object.keys(batch)
  if (!keys.length) return state.settingsQueue
  state.pendingSettingWrites = {}

  if (!state.config.paths.dataDir) {
    reportSaveFailure(t('Set the data folder in Settings → Launcher → Folders to save settings.ini.'))
    return Promise.resolve()
  }

  state.saveError = undefined
  state.savingCount++
  const request = ++state.settingsRequest
  updateSyncPill()
  const dataDir = state.config.paths.dataDir
  const write = state.settingsQueue.then(async () => {
    if (state.config.activeProfile === 'Default' && Object.values(batch).some(value => value !== 'default')) {
      forkDefaultProfile()
      await saveConfig()
    }
    return invoke<Values>('save_settings', { dataDir, changes: batch })
  })
  let failed = false
  state.settingsQueue = write
    .then(result => {
      if (request !== state.settingsRequest) return
      state.values = result
      state.runtimeAuto?.changed()
      if (flashLabel) flashSaved(t('Saved · {0}', t(flashLabel)))
    })
    .catch(error => {
      failed = true
      // Never offer an older batch over an edit that has already superseded it.
      const retry = request !== state.settingsRequest ? undefined : async () => {
        if (dataDir !== state.config.paths.dataDir || Object.keys(state.pendingSettingWrites).length) return
        state.pendingSettingWrites = { ...batch }
        await flushSettingWrites(flashLabel ?? t('Settings'))
        views.refreshSettingsViewPreservingFocus()
      }
      reportSaveFailure(error, retry)
    })
    .finally(() => {
      state.savingCount = Math.max(0, state.savingCount - 1)
      updateSyncPill()
      if (failed) void refreshSettings()
    })
  return state.settingsQueue
}

function saveTitleSetting(key: string, nextValue: string, label?: string, debounceMs = 0): void {
  if (state.config?.linux && Object.hasOwn(state.config.linux.pins, key)) return
  state.settingsRequest++ // Invalidate older reads and writes even while this edit is debounced.
  if (nextValue === 'default') delete state.values[key]
  else state.values[key] = nextValue
  state.pendingSettingWrites[key] = nextValue

  // An unidentified GPU may still support DLSS. Preserve its multiplier on Auto.
  if (key === 'frame_generator' && !state.config?.linux?.pins.frame_generation && (nextValue !== 'default' || vendor(state.hardware) !== 'unknown')) {
    const fg = settingValue('frame_generation')
    if (frameGenerationOptions().some(opt => opt.value === fg && opt.disabled)) {
      state.values.frame_generation = '2x'
      state.pendingSettingWrites.frame_generation = '2x'
    }
  }

  const readable = label ?? settingCopy[key]?.label ?? state.definitions.get(key)?.label ?? key
  // A default write can mean Off, Borderless or Full depending on the control.
  const option = segmentedTitleControls[key]?.find(opt => opt.matches?.includes(nextValue) ?? opt.value === nextValue)
  const valLabel = option ? t(option.label)
    : titleSwitchOff[key] === nextValue ? t('Off') : formatChoiceLabel(nextValue)
  const flashMsg = `${t(readable)}: ${valLabel}`

  if (debounceMs > 0) {
    window.clearTimeout(state.settingFlushTimer)
    state.settingFlushTimer = window.setTimeout(() => {
      void flushSettingWrites(flashMsg)
    }, debounceMs)
  } else {
    void flushSettingWrites(flashMsg)
  }
}

function scheduleColorSave(): void {
  window.clearTimeout(state.colorSaveTimer)
  state.colorSaveTimer = window.setTimeout(() => {
    state.colorSaveTimer = undefined
    void saveConfig().catch(() => undefined)
  }, 220)
}

async function refreshSettings(report = false): Promise<void> {
  if (state.savingCount > 0 || Object.keys(state.pendingSettingWrites).length > 0 || !state.config.paths.dataDir) return
  const request = ++state.settingsRequest
  try {
    const args = { dataDir: state.config.paths.dataDir }
    const [snapshot, observed] = await Promise.all([
      invoke<Values>('load_settings', args),
      state.process?.active && state.process.kind === 'play' ? state.vramObserved
        : invoke<import('./budget').VramObserved | null>('load_vram_observed', args).catch(() => null),
    ])
    if (request !== state.settingsRequest) return
    const changed = !state.settingsLoaded || JSON.stringify(snapshot) !== JSON.stringify(state.values)
      || JSON.stringify(observed ?? undefined) !== JSON.stringify(state.vramObserved)
    state.vramObserved = observed ?? undefined
    state.settingsLoaded = true
    state.values = snapshot
    if (changed) {
      state.runtimeAuto?.changed()
      if (state.tab === 'Play') views.updateQuickGraphics()
      else if (state.tab === 'Settings' && (state.search || state.changedOnly || state.settingsTab !== 'launcher')) views.refreshSettingsViewPreservingFocus()
    }
    if (report) setNotice(t('Reloaded settings.ini from disk.'))
  } catch (error) {
    if (report && request === state.settingsRequest) setNotice(error, true)
  }
}

export {
  flushSettingWrites,
  forkDefaultProfile,
  refreshSettings,
  reportSaveFailure,
  saveConfig,
  saveTitleSetting,
  scheduleColorSave,
}
