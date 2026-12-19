import { invoke } from '@tauri-apps/api/core'
import { backendText } from './backend-text'
import { runtimeHighlights } from './controls'
import { setNotice } from './feedback'
import { t } from './i18n'
import { finishRuntimeInstall, installRuntimeIds, refreshRuntimes } from './pages/system'
import { selectedRuntimes } from './render'
import { state } from './state'
import type { Package } from './types'

export type RuntimeTrigger = 'startup' | 'change' | 'play'

// Packages this setup may install automatically, whatever their status.
function eligible(snapshot: typeof state, packages: Package[]) {
  const { config, boot } = snapshot
  if (snapshot.coreMismatch || !config.launch.autoRuntimes || !config.paths.larpExe) return []
  if (config.linux && (!boot.platform.runtimeDir || boot.platform.core !== config.paths.larpExe)) return []
  // The runner uses the custom FSR directory instead of the bundled copy.
  return packages.filter(pkg => !(pkg.id === 'fsr' && config.linux?.fsr))
}

// Only fill in missing packages. An installed but unverified package may hold a
// DLL the player replaced on purpose, so repairing it stays a choice in System.
function candidates(snapshot: typeof state, pending: Package[]) {
  return eligible(snapshot, pending).filter(pkg => pkg.status === 'Missing')
}

// Play reserves state.starting before it flushes edits. Only that launch may
// install under the reservation. A live process always takes precedence.
export function automaticRuntimeIds(trigger: RuntimeTrigger, snapshot: typeof state, pending: Package[]): string[] {
  if (!snapshot.runtimesChecked || snapshot.hardwarePending || !snapshot.hardware ||
      snapshot.runtimeLoading || snapshot.runtimeBusy || snapshot.setupBusy || snapshot.updateInstalling ||
      snapshot.modsBusy || snapshot.editingProfile || snapshot.process?.active || snapshot.stopping ||
      (snapshot.starting && trigger !== 'play')) return []
  return candidates(snapshot, pending).map(pkg => pkg.id)
}

export function createRuntimeAuto() {
  let startup: Promise<void>
  let ready = false
  let timer: number | undefined
  let deferred = false
  let busyTimer: number | undefined
  let retryDelay = 1000
  let queuedIds: readonly string[] = []
  let previous = ''
  let warning: typeof state.notice
  let active: Promise<string[]> | undefined
  let batch: number | undefined
  let canceled = false
  let skipForPlay = false
  const failed = new Set<string>()

  async function stop(playNow = false) {
    const running = active
    if (!running) return
    if (playNow) skipForPlay = true
    else deferred = true
    if (canceled) {
      await running
      return
    }
    canceled = true
    if (batch !== undefined) {
      try {
        await invoke('cancel_runtime_batch', { batch })
      } catch (error) {
        setNotice(error, true)
      }
    }
    await running
  }

  // Follows what the selection needs, not what is verified, so a verification
  // result can never hide a settings change that has not run yet.
  function signature() {
    const ids = eligible(state, selectedRuntimes().recommended).map(pkg => pkg.id)
    const gpu = state.hardware
    return ids.length ? JSON.stringify([state.config.paths.larpExe, gpu?.gpu, gpu?.arch, gpu?.vendorId, ids.sort()]) : ''
  }

  // A live game or a Play request in progress owns the runtime files.
  const blocked = () => state.runtimeBusy || state.runtimeLoading || !!active || state.starting ||
    state.stopping || !!state.process?.active || !!state.setupBusy || state.modsBusy ||
    state.editingProfile || state.updateInstalling

  function cancel() {
    window.clearTimeout(timer)
    timer = undefined
    deferred = false
  }

  function changed() {
    if (!ready) return
    const next = signature()
    if (next === previous) return
    previous = next
    failed.clear()
    window.clearTimeout(busyTimer)
    busyTimer = undefined
    retryDelay = 1000
    if (active && !state.config.launch.autoRuntimes) void stop()
    cancel()
    if (next) timer = window.setTimeout(() => {
      timer = undefined
      if (blocked()) deferred = true
      else void run('change')
    }, 1000)
  }

  // Called after verification, an install or a process exit. Runs a change that
  // had to wait; verification results alone never start a new install.
  function settled() {
    if (!ready || !deferred || busyTimer !== undefined || blocked()) return
    deferred = false
    void run('change')
  }

  // Another launcher may hold the lock without producing a process-exit
  // event here. Back off between probes. Once a local game is running its
  // exit event takes over, so we do not poll for the duration of a game.
  function retryWhenIdle() {
    busyTimer = window.setTimeout(() => {
      busyTimer = undefined
      if (!state.process?.active && (state.starting || state.setupBusy || state.modsBusy ||
          state.editingProfile || state.updateInstalling)) {
        retryWhenIdle()
        return
      }
      deferred = true
      settled()
    }, retryDelay)
    retryDelay = Math.min(30000, retryDelay * 2)
  }

  function run(trigger: RuntimeTrigger, attempted: string[] = []) {
    if (active || (trigger === 'play' && skipForPlay)) return
    const ids = automaticRuntimeIds(trigger, state, selectedRuntimes().pending)
      .filter(id => !attempted.includes(id) && !failed.has(id))
    if (!ids.length) return
    window.clearTimeout(busyTimer)
    busyTimer = undefined
    canceled = false
    queuedIds = ids
    active = install(ids, trigger).then(() => ids).finally(() => {
      batch = undefined
      active = undefined
      queuedIds = []
      finishRuntimeInstall()
    })
    return active
  }

  async function install(ids: string[], trigger: RuntimeTrigger) {
    const exe = state.config.paths.larpExe
    const selection = signature()
    try {
      batch = await invoke<number>('begin_runtime_batch', { automatic: true })
      if (canceled || state.config.paths.larpExe !== exe) return
      await installRuntimeIds(ids, trigger, batch)
      retryDelay = 1000
      if (warning && state.notice === warning && !candidates(state, selectedRuntimes().pending).length) setNotice()
    } catch (error) {
      if (canceled || selection !== signature()) return
      if (typeof error === 'object' && error && 'kind' in error &&
          (error.kind === 'busy' || error.kind === 'cancelled')) {
        if (state.process?.active) deferred = true
        else retryWhenIdle()
        return
      }
      await refreshRuntimes(false)
      if (canceled || selection !== signature()) return
      const id = state.runtimeProgress?.id
      const missing = candidates(state, selectedRuntimes().pending).filter(pkg => id ? pkg.id === id : ids.includes(pkg.id))
      for (const pkg of missing) failed.add(pkg.id)
      if (!missing.length) return
      const features = missing.map(pkg => {
        const feature = runtimeHighlights[pkg.id]
        return feature ? t(pkg.title) + ' (' + t(feature) + ')' : t(pkg.title)
      }).join(', ')
      const message = t('Could not install {0}. These features may be unavailable. Retry in System.', features) + ' ' + backendText(String(error))
      if (state.notice?.text !== message) {
        setNotice(message, true)
        warning = state.notice
      }
    }
  }

  function start(checks: Promise<unknown>) {
    startup = checks.then(() => {
      ready = true
      previous = signature()
      void run('startup')
    })
  }

  async function beforePlay(join?: Promise<string[]>) {
    // Join a background download even if the player just disabled auto-install.
    // Never retry a failed package in the same Play request.
    const attempted = await (join ?? active)
    if (skipForPlay || !state.config.launch.autoRuntimes) return
    await startup
    if (!state.runtimesChecked || state.runtimeLoading) await refreshRuntimes(false)
    cancel()
    const installed = await run('play', attempted)
    if (installed) {
      // A setting may have changed while the Play batch was downloading.
      cancel()
      await run('play', [...(attempted ?? []), ...installed])
    }
  }

  return {
    start, changed, settled, beforePlay, stop,
    beginPlay() { skipForPlay = false },
    retry(ids: string[]) { for (const id of ids) failed.delete(id) },
    get active() { return active },
    get queuedIds() { return queuedIds },
    manages(id: string) {
      return !failed.has(id) && candidates(state, selectedRuntimes().pending).some(pkg => pkg.id === id)
    },
    get canceling() { return !!active && canceled },
  }
}
