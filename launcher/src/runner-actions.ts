import { invoke } from '@tauri-apps/api/core'
import { open } from '@tauri-apps/plugin-dialog'
import { checkSetup, importLauncherSettings, installCompiler } from './api/platform'
import { backendText } from './backend-text'
import { confirmAction } from './confirm'
import { setLanguage, t } from './i18n'
import { setNotice } from './feedback'
import { flushPendingWrites, syncSettingsCounts } from './pages/settings'
import { getCurrentWindow } from '@tauri-apps/api/window'
import { changePath } from './paths'
import { saveConfig } from './persistence'
import { state } from './state'
import type { Bootstrap, LinuxOptions } from './types'
import { esc } from './ui'
import { views } from './views'
import { runnerLabels, runnerBlocked, setupReport, pinKeys, type Pin, type RunnerPath } from './runner-settings'
import { tx } from './render'

// Path changes fire on blur, before the destination button receives its
// click. Keep the button mounted and join that edit even if it just failed.
let pendingEdit: Promise<void> | undefined
let invalidPath: { key: string; message: string } | undefined

function restoreRunnerField(key: string): void {
  const field = document.getElementById('runner-' + key) as HTMLSelectElement | HTMLInputElement | null
  const options = state.config.linux
  if (!field || !options) return
  field.value = pinKeys.includes(key as Pin) ? options.pins[key as Pin] ?? ''
    : key === 'runner' ? options.runner : options[key as RunnerPath]
}

export function editRunner(key: string, value: string): Promise<void> {
  // A second arrow key can arrive before the first save resolves. Serialize
  // edits to the focused field, and let Check setup await the entire sequence.
  const commit = () => {
    if (runnerBlocked() || !state.config.linux) {
      restoreRunnerField(key)
      return Promise.resolve()
    }
    return commitRunner(key, value)
  }
  const edit = pendingEdit
    ? pendingEdit.then(commit, commit) : commit()
  pendingEdit = edit
  const clear = () => { if (pendingEdit === edit) pendingEdit = undefined }
  void edit.then(clear, clear)
  return edit
}

async function commitRunner(key: string, value: string): Promise<void> {
  const path = Object.hasOwn(runnerLabels, key)
  const pin = pinKeys.includes(key as Pin)
  const field = document.getElementById('runner-' + key)
  state.setupBusy = 'runner-edit'
  setupReport.editing = key
  views.updateChrome()
  let saved = false
  try {
    await flushPendingWrites()
    const next = structuredClone(state.config.linux!)
    if (key === 'runner' && state.boot.platform.runnerChoices.includes(value as LinuxOptions['runner'])) {
      next.runner = value as LinuxOptions['runner']
    } else if (path) {
      await invoke('check_path', { key, path: value })
      next[key as RunnerPath] = value
    } else if (pin) {
      if (value) next.pins[key as Pin] = value
      else delete next.pins[key as Pin]
    } else return
    await saveConfig(pin ? 'Launch overrides' : 'Runner', { key: 'linux', value: next })
    saved = true
    if (!pin) {
      if (invalidPath && (key === 'runner' || invalidPath.key === key)) {
        if (state.notice?.error && state.notice.text === invalidPath.message) setNotice()
        invalidPath = undefined
      }
      field?.removeAttribute('aria-invalid')
      state.setupRevision++
      setupReport.current = undefined
      // A failed prerequisite remains blocking until the replacement passes.
      state.setupChecks = state.setupChecks.flatMap(check => check.id !== 'setup' ? [check]
        : check.status === 'bad' ? [{ ...check, detail: 'Check setup again after changing the runner or paths.' }] : [])
    }
  } catch (error) {
    if (path) {
      // The event handler displays the validation error in the shell notice.
      // Do not repeat it as a second failed dry run.
      invalidPath = { key, message: String(error) }
      field?.setAttribute('aria-invalid', 'true')
      setupReport.current = undefined
      field?.focus()
    }
    throw error
  } finally {
    state.setupBusy = null
    setupReport.editing = undefined
    if (!path) restoreRunnerField(key)
    if (saved && path && field) field.title = value || field.getAttribute('placeholder') || ''
    if (saved && key === 'runner' && (state.tab === 'Play' || state.tab === 'System')) {
      const focused = document.activeElement === field
      views.renderPane()
      if (focused && document.activeElement === document.body) document.getElementById('runner-runner')?.focus({ preventScroll: true })
    } else if (state.tab === 'Settings' && pin) {
      if (state.search || state.changedOnly) views.refreshSettingsViewPreservingFocus()
      else syncSettingsCounts()
    }
    views.updateChrome()
  }
}

export async function runRunnerAction(action: string): Promise<void> {
  if (pendingEdit) {
    try { await pendingEdit } catch { return }
  }
  if (runnerBlocked() || !state.config.linux) return
  if (invalidPath && (action === 'check' || action === 'compiler')) {
    const field = document.getElementById('runner-' + invalidPath.key)
    if (field?.getAttribute('aria-invalid') === 'true') {
      field.focus()
      if (!state.notice) setNotice(invalidPath.message, true)
      return
    }
    invalidPath = undefined
  }
  const facts = state.boot.platform
  if (action === 'repair' && facts.runtimeDir) {
    await changePath('larpExe', facts.core)
    return
  }
  const picker = facts.pickers.find(([key]) => key === (action === 'gameFile' ? 'gameDir' : action))
  if (picker) {
    const game = action === 'gameFile'
    const current = game ? state.config.paths.gameDir : state.config.linux[action as RunnerPath]
    const choice = await open({ directory: picker[1] === 'directory', multiple: false, defaultPath: current || undefined,
      filters: game ? [{ name: t('Game executable'), extensions: ['exe', 'EXE'] }] : undefined })
    if (typeof choice !== 'string' || runnerBlocked()) return
    if (game) await changePath('gameDir', choice)
    else await editRunner(action, choice)
    return
  }
  const compiler = action === 'compiler'
  const trigger = document.getElementById('runner-' + action)
  const restore = !!trigger && document.activeElement === trigger
  if (compiler && facts.actions.includes('installCompiler')) {
    if (!await confirmAction(t('Microsoft shader compiler'), `<p>${tx('Review the Microsoft Windows SDK license before continuing.')}</p>
      <button type="button" class="link-btn" data-link="sdk-license">${tx('Read the Windows SDK license')}</button>
      <p role="alert"></p>
      <p>${tx('Download the compiler from Microsoft, verify both checksums and install it beside the VODKA core?')}</p>`, t('Download and install'))) return
  } else if (action !== 'check' || !facts.actions.includes('checkSetup')) return
  if (runnerBlocked()) return
  state.setupBusy = compiler ? 'runner-compiler' : 'runner-check'
  const revision = ++state.setupRevision
  setupReport.current = undefined
  views.updateChrome()
  let config = JSON.stringify(state.config)
  let checked = false
  let installed = ''
  let failure: string | undefined
  try {
    await flushPendingWrites()
    config = JSON.stringify(state.config)
    if (compiler) {
      // Split installation and recheck so the UI can announce each phase.
      if (state.runtimeAuto?.active) await state.runtimeAuto.stop()
      await installCompiler(true)
      installed = t('Shader compiler installed.') + ' '
      state.setupBusy = 'runner-check'
      views.updateChrome()
    }
    checked = true
    await checkSetup(state.config)
  } catch (error) {
    failure = backendText(String(error))
  } finally {
    state.setupBusy = null
    if (revision === state.setupRevision && config === JSON.stringify(state.config)) {
      const details = installed + (failure || t('Files and runner found. Vulkan and gameplay are unverified.'))
      setupReport.current = { config, error: !!failure, details }
      if (checked) {
        // A background scan started while the manual check was pending is older too.
        state.setupRevision++
        state.setupChecks = state.setupChecks.filter(check => check.id !== 'setup')
        state.setupChecks.push({ id: 'setup', title: 'Linux setup', status: failure ? 'bad' : 'ok',
          detail: details, admin: false, reboot: false })
        if (failure) {
          const paths = document.querySelector<HTMLDetailsElement>('#runner-paths')
          if (paths) paths.open = true
        }
      }
    }
    views.updateChrome()
    state.runtimeAuto?.settled()
    if (restore && document.activeElement === document.body) document.getElementById('runner-' + action)?.focus({ preventScroll: true })
  }
}

export async function reviewLauncherImport(): Promise<void> {
  const facts = state.boot.platform
  const path = facts?.importPath
  if (!path) return
  const problem = facts.messages.find(([id]) => id === 'repairConfig')?.[1]
  const text = problem || t('Import your previous settings? The original file stays unchanged.')
  const accept = !problem && await confirmAction(t('Previous launcher settings'), `<p>${esc(text)}</p><bdi dir="ltr">${esc(path)}</bdi>`, t('Import settings'), t('More options'))
  if (!accept && !await confirmAction(t('Use new settings?'), `<p>${esc(problem || path)}</p><p>${tx('This skips the import and keeps the original file. Cancel to decide later.')}</p>`, t('Use defaults'))) {
    state.boot.notice = t('Review the previous settings before saving or playing.')
    return
  }
  await importLauncherSettings(accept)
  const startupStatus = state.boot.startupStatus
  state.boot = await invoke<Bootstrap>('bootstrap')
  state.boot.startupStatus ??= startupStatus
  state.firstRunPending = true
  state.config = structuredClone(state.boot.config)
  state.config.rememberWindowState ??= true
  await setLanguage(state.config.language, state.boot.systemLanguage)
}

// Hold startup before registering the normal launch, settings and shortcut
// handlers. Deferral keeps the choice reversible without a restart or write.
export async function resolvePendingImport(app: HTMLElement): Promise<void> {
  while (state.boot.platform.importPath) {
    try {
      await reviewLauncherImport()
    } catch (error) {
      state.boot.notice = String(error)
    }
    if (!state.boot.platform.importPath) break
    app.innerHTML = `<main class="import-review" data-tauri-drag-region>
      <h1 class="page-title">${tx('Previous launcher settings')}</h1>
      <p role="status">${esc(state.boot.notice ?? '')}</p>
      <p><bdi dir="ltr">${esc(state.boot.platform.importPath)}</bdi></p>
      <button class="btn primary" id="review-import">${tx('Review previous settings')}</button>
      <button class="btn" id="close-import">${tx('Close')}</button>
    </main>`
    const review = document.getElementById('review-import')!
    review.focus()
    document.getElementById('close-import')!.onclick = () => void getCurrentWindow().close()
    await new Promise<void>(resolve => { review.onclick = () => resolve() })
  }
}
