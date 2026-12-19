import { gameTabPathKeys, pathFields, pathsReady } from './controls'
import { setNotice } from './feedback'
import { t } from './i18n'
import { refreshBindings } from './pages/keybinds'
import { updateFactsBar } from './pages/play'
import { refreshSaveSources } from './pages/saves'
import { drawSettingsTabContent, flushPendingWrites } from './pages/settings'
import { refreshPcChecks, refreshRuntimes } from './pages/system'
import { refreshSettings, saveConfig } from './persistence'
import { el, pathIndicator } from './render'
import { state, type CacheEdit } from './state'
import { type Paths, type RuntimeStatus } from './types'
import { drawCoreMismatch, keepSelectedCore, sameCoreMismatch, updateCoreMismatch } from './core-pairing'
import { views } from './views'
import { invoke } from '@tauri-apps/api/core'
import { open } from '@tauri-apps/plugin-dialog'

async function refreshReady(): Promise<void> {
  const allKeys: (keyof Paths)[] = ['gameDir', 'larpExe', 'dataDir', 'cacheDir', 'bindings', 'shaderReplace']
  const snapshot = allKeys.map(k => state.config.paths[k])

  const game = state.config.linux?.gameFile || state.config.paths.gameDir
  const results = await Promise.allSettled(
    allKeys.map((key, i) => key === 'gameDir' && snapshot[i] && (!state.ready || state.firstRunPending)
      ? invoke<string | null>('inspect_game_dir', { path: game })
      : invoke<void>('check_path', { key, path: key === 'gameDir' ? game : snapshot[i] })),
  )

  if (game !== (state.config.linux?.gameFile || state.config.paths.gameDir)) return
  if (allKeys.some((k, i) => state.config.paths[k] !== snapshot[i])) return

  const wasReady = state.ready
  allKeys.forEach((key, i) => {
    const field = pathFields.find(f => f.key === key)!
    const raw = snapshot[i]
    const res = results[i]
    if (res.status === 'fulfilled') {
      if (field.optional && !raw) {
        state.pathStates[key] = { state: 'optional', detail: key === 'shaderReplace' ? 'Auto' : 'Optional' }
      } else {
        state.pathStates[key] = { state: 'ok', detail: field.optional ? 'Active' : 'Ready' }
        if (key === 'gameDir' && res.value) state.pathStates[key].version = res.value
      }
    } else {
      const reason = String(res.reason ?? 'Invalid path')
      state.pathStates[key] = {
        state: raw ? 'error' : 'missing',
        detail: raw ? reason : 'Not set',
      }
    }
  })

  state.ready = pathsReady('play', state.pathStates)
  if (!state.ready) {
    state.firstRunPending = true
    if (!wasReady && state.tab === 'Settings' && state.settingsTab === 'graphics' && !state.search) state.tab = 'Play'
  }
  if (state.tab === 'Play' && (wasReady !== state.ready || state.firstRunPending)) {
    views.renderPane()
  } else if (state.tab === 'Play') {
    updateFactsBar()
    views.updateChrome()
  } else {
    if (state.tab === 'Settings' && state.settingsTab === 'advanced') drawSettingsTabContent()
    if (state.tab === 'Settings' && (state.settingsTab === 'launcher' || state.search || state.changedOnly)) {
      // A blur can finish validation between mousedown and click. Leave the
      // controls mounted and refresh only the path indicators.
      for (const key of gameTabPathKeys) {
        const status = pathIndicator(key)
        const dot = el('path-dot-' + key)
        const label = el('path-state-' + key)
        if (dot) dot.className = status.dot
        if (label) {
          label.className = status.label
          label.textContent = status.detail
        }
        el('path-' + key)?.setAttribute('aria-invalid', String(status.invalid))
      }
    }
    views.updateChrome()
  }
}

function changePath(key: keyof Paths | 'mfgUnlocker', value: string): Promise<boolean> {
  if (state.updateInstalling || state.editingProfile) return Promise.resolve(false)
  // Blur starts validation before Open or the profile selector gets the click.
  // A profile swap must wait even for paths that have not reached saveConfig.
  const edit: CacheEdit | undefined = key === 'cacheDir' ? { value } : undefined
  if (edit) state.cacheEdit = edit
  const saved = savePath(key, value, edit)
  if (edit) edit.saved = saved
  const pending = state.pendingPaths ??= new Set()
  pending.add(saved)
  return saved.finally(() => pending.delete(saved))
}

async function savePath(key: keyof Paths | 'mfgUnlocker', value: string, edit?: CacheEdit): Promise<boolean> {
  const revision = state.updateRevision
  const previous = key === 'mfgUnlocker' ? state.config.launch.mfgUnlocker : state.config.paths[key]
  const original = el<HTMLInputElement>('path-' + key)
  const syncInput = (next: string) => {
    const input = edit ? el<HTMLInputElement>('path-cacheDir') : original
    if (input) input.value = input.title = next
  }
  const pending = edit && state.cacheWrite
  if (edit && pending) {
    try {
      await pending.done
    } catch {
      if (edit !== state.cacheEdit || revision !== state.updateRevision) return false
      if (value === pending.value) {
        syncInput(edit.value = state.config.paths.cacheDir)
        return false
      }
    }
    if (edit !== state.cacheEdit || revision !== state.updateRevision) return false
  }
  if (!(key === 'gameDir' && state.config.linux?.gameFile) && value === (edit ? state.config.paths.cacheDir : previous)) {
    if (edit) {
      syncInput(value)
      await refreshReady()
      return edit === state.cacheEdit && revision === state.updateRevision && state.pathStates.cacheDir.state === 'ok'
    }
    return true
  }
  let saved = false
  try {
    let gameFile: string | undefined
    if (key === 'gameDir' && state.config.linux) {
      const resolved = await invoke<[string, string]>('resolve_game_path', { path: value })
      value = resolved[0]
      gameFile = resolved[1]
    } else await invoke<void>('check_path', { key, path: value })
    if (revision === state.updateRevision && (key === 'dataDir' || key === 'bindings' || key === 'gameDir')) {
      await flushPendingWrites()
    }
    if (edit && edit !== state.cacheEdit) return false
    if (revision !== state.updateRevision) {
      syncInput(key === 'mfgUnlocker' ? state.config.launch.mfgUnlocker : state.config.paths[key])
      return false
    }
    // Without a chosen file, the bindings file follows the game and data folders.
    const reloadBindings = key === 'bindings' || key === 'gameDir' ||
      (key === 'dataDir' && state.config.paths.bindings !== state.bindingsSource?.path)
    const invalidateBindings = () => {
      state.bindingsRevision++
      state.bindingsState = undefined
      state.bindingsSource = undefined
      state.bindingsLoading = false
      state.capturingBind = null
    }
    if (reloadBindings && key !== 'gameDir') invalidateBindings()
    if (key === 'mfgUnlocker') state.config.launch.mfgUnlocker = value
    else if (!edit && key !== 'larpExe' && key !== 'gameDir') state.config.paths[key] = value
    if (key === 'dataDir') {
      state.saveSourcesRequest++
      state.saveSources = null
      if (state.tab === 'Saves') {
        views.renderPane()
        void refreshSaveSources()
      } else if (state.firstRunPending) {
        void refreshSaveSources().then(() => {
          if (state.tab === 'Play' && state.firstRunPending) views.renderPane()
        })
      }
    }
    syncInput(value)
    setNotice()
    const label = key === 'mfgUnlocker' ? t('Custom MFG DLL') : pathFields.find(f => f.key === key)?.label
    if (edit) {
      const done = saveConfig(label, { key: 'cacheDir', value })
      state.cacheWrite = { value, done }
      try {
        await done
      } finally {
        state.cacheWrite = undefined
        if (!state.cacheEdit) syncInput(state.config.paths.cacheDir)
      }
    } else if (key === 'larpExe' || key === 'gameDir') {
      await saveConfig(label, { key, value, gameFile })
      if (key === 'gameDir') invalidateBindings()
    } else await saveConfig(label)
    saved = true
    if (edit && (edit !== state.cacheEdit || revision !== state.updateRevision)) return false

    if (key === 'dataDir') {
      state.settingsRequest++
      state.settingsLoaded = false
      state.vramObserved = undefined
      state.values = {}
      await refreshSettings()
      if (previous) {
        setNotice(t('Data folder changed. Your saves remain in "{0}". Open Saves to import them here.', previous))
      }
    }
    if (reloadBindings) await refreshBindings()
    if (key === 'larpExe') {
      if (state.runtimeAuto?.active) void state.runtimeAuto.stop()
      if (state.coreMismatch) updateCoreMismatch(null)
      state.packages = []
      state.runtimeAuto?.changed()
      state.runtimesChecked = false
      state.runtimeRequest++
      void refreshRuntimes(state.tab === 'System')
      void refreshPcChecks(true)
    }
    if (state.tab === 'Settings' && !edit) drawSettingsTabContent()
    await refreshReady()
    return !edit || state.pathStates.cacheDir.state === 'ok'
  } catch (error) {
    if (edit && (edit !== state.cacheEdit || revision !== state.updateRevision)) return false
    if (edit && !saved) syncInput(edit.value = state.config.paths.cacheDir)
    else if (!edit && (key === 'mfgUnlocker' ? state.config.launch.mfgUnlocker : state.config.paths[key]) === previous) syncInput(previous)
    setNotice(error, true)
    return false
  }
}

async function pickPath(key: keyof Paths | 'mfgUnlocker'): Promise<boolean | undefined> {
  if (state.updateInstalling || (key === 'larpExe' && state.boot?.platform && !state.boot.platform.pickers.some(([id]) => id === key))) return
  const revision = state.updateRevision
  const before = key === 'cacheDir' ? state.cacheEdit : undefined
  const field = pathFields.find(f => f.key === key)
  const ext = key === 'mfgUnlocker' ? 'dll' : field?.ext
  const locatingCore = key === 'larpExe' && state.firstRunPending
  const current = key === 'mfgUnlocker' ? state.config.launch.mfgUnlocker : state.config.paths[key]
  const chosen = await open({
    title: locatingCore ? t('Locate core') : t('Select {0}', t(field?.label ?? 'MFG-Unlocker DLL')),
    directory: !ext,
    multiple: false,
    defaultPath: current || undefined,
    filters: ext && !locatingCore ? [{ name: t('{0} files', ext.toUpperCase()), extensions: [ext] }] : undefined,
  })
  if (key === 'cacheDir' && state.cacheEdit !== before) return
  if (revision !== state.updateRevision || typeof chosen !== 'string') return
  if (chosen === current && !state.config.linux?.gameFile && (key === 'gameDir' || key === 'larpExe')) {
    await refreshReady()
    return state.pathStates[key].state === 'ok'
  }
  return changePath(key, chosen)
}

export async function resolveCoreMismatch(action: string): Promise<void> {
  const pair = state.coreMismatch
  if (!pair || state.pairingBusy || state.updateInstalling || state.editingProfile || state.pendingPaths?.size) return
  if (action === 'keep') return keepSelectedCore(pair)
  state.pairingBusy = true
  drawCoreMismatch()
  try {
    if (action === 'pick') {
      await pickPath('larpExe')
    } else if (action === 'switch' && pair.bundled) {
      // The ZIP may have been moved or replaced while the notice was open.
      const { mismatch } = await invoke<RuntimeStatus>('runtime_status', { larpExe: pair.selected })
      if (!sameCoreMismatch(state.coreMismatch, pair) || state.config.paths.larpExe !== pair.selected) return
      if (mismatch?.bundled !== pair.bundled || mismatch.selectedBuild !== pair.selectedBuild ||
          mismatch.launcherBuild !== pair.launcherBuild) {
        await refreshRuntimes()
        return
      }
      await changePath('larpExe', pair.bundled)
    }
  } finally {
    state.pairingBusy = false
    drawCoreMismatch()
  }
}

export { changePath, pickPath, refreshReady }
