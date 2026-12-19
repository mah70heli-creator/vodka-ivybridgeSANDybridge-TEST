import { renderRunnerSetup, requiredSetupFailure, runnerBlocked } from '../runner-settings'
import type { ImportResult } from '../api/saves'
import { backendText } from '../backend-text'
import { icons } from '../controls'
import { renderNoticeActions, setNotice } from '../feedback'
import { t } from '../i18n'
import { saveConfig } from '../persistence'
import { shadersReady } from '../preparation'
import { el, isBusyProcess, tx } from '../render'
import { state } from '../state'
import { esc } from '../ui'
import { views } from '../views'
import { refineFailureNotice } from './logs'
import { importSaveSource, refreshSaveSources } from './saves'
import { saveDate, slotCount } from './saves/confirm'
import './first-run.css'

type SetupPath = 'gameDir' | 'larpExe'
type Step = 'done' | 'now' | 'later'
type PickPath = (key: SetupPath) => Promise<boolean | undefined>
type Prepare = (kind: 'shaders') => Promise<void>

let saves: { destination: string; result: ImportResult | null } | undefined
let pathError: { key: SetupPath; message: string } | undefined
let importError: { destination: string; message: string } | undefined
let prepareError: string | undefined
let selectedSource: string | undefined
let finishing = false

// The two optional steps remain visible after path validation enables Play.
export function showFirstRun(): boolean {
  return !state.ready || state.firstRunPending
}

export function firstRunReady(): boolean {
  return state.ready && !state.boot?.platform?.importPath && !requiredSetupFailure()
}

export function firstRunSubtitle(): string {
  return t('VODKA finds most things on its own.')
}

export function firstRunPlayHint(): string {
  if (requiredSetupFailure()) return t('Check the runner in System before playing.')
  return t('Finish setup to play')
}

function redrawSetup(focus?: string): void {
  if (state.tab !== 'Play') return views.updateChrome()
  views.renderPane()
  if (focus && document.activeElement === document.body) el(focus)?.focus()
}

function step(number: number, status: Step, title: string, detail: string, actions = ''): string {
  return `<li class="setup-step ${status}"${status === 'now' ? ' aria-current="step"' : ''}>
    <span class="step-num" aria-hidden="true">${status === 'done' ? icons.check : number}</span>
    <div class="step-copy">
      <strong>${esc(title)}</strong>
      ${detail}
    </div>
    ${actions ? `<div class="setup-actions">${actions}</div>` : ''}
  </li>`
}

function errorLine(message: string): string {
  return `<small class="bad" role="alert">${esc(backendText(message))}</small>`
}

// Keep recovery actions and unrelated notices in the shell. Show a plain error once.
function takeStepError(before: typeof state.notice): string | undefined {
  const notice = state.notice
  if (state.tab !== 'Play' || !notice?.error || notice === before || notice.actions?.length) return
  setNotice()
  return notice.text
}

function setupBlocked(action: string): boolean {
  if (!state.firstRunPending || state.updateInstalling || state.setupBusy || finishing) return true
  if (action === 'finish' || action === 'skip') return false
  if ((action === 'gameDir' || action === 'larpExe') && state.pathStates[action].detail === 'Checking…') return true
  return isBusyProcess() || state.runtimeBusy || (action === 'prepare' && (state.modsBusy || !!state.runtimeAuto?.active))
}

// Starting a process or opening a picker can lock the controls without remounting Play.
export function updateFirstRunActions(): void {
  // A failure received on another page already has a shell notice. Only retire
  // that exact notice once the recovery actions are mounted here.
  if (state.shaderResult?.notice && state.shaderResult.notice === state.notice && el('setup-shader-recovery')) setNotice()
  for (const button of document.querySelectorAll<HTMLButtonElement>('.setup-step [data-onboard]')) {
    button.disabled = setupBlocked(button.dataset.onboard!)
  }
  for (const button of document.querySelectorAll<HTMLButtonElement>('.setup-step [data-runner-action]')) {
    button.disabled = runnerBlocked()
  }
  const source = el<HTMLSelectElement>('setup-source')
  if (source) source.disabled = setupBlocked('import')
}

function pathStep(key: SetupPath, current: boolean): string {
  const game = key === 'gameDir'
  const check = state.pathStates[key]
  const done = check.state === 'ok'
  const checking = check.detail === 'Checking…'
  const facts = state.boot?.platform
  const fixed = !game && facts && !facts.pickers.some(([id]) => id === key)
  const file = game && facts?.pickers.some(([id, type]) => id === key && type === 'fileOrDirectory')
  const path = (game && state.config.linux?.gameFile) || state.config.paths[key]
  const title = file ? t('Choose your game folder or file') : game ? t('Choose your game folder') : done ? t('VODKA core found') : t('VODKA core')
  const error = pathError?.key === key ? pathError.message : check.state === 'error' ? check.detail : ''
  const detail = done
    ? `<small><bdi dir="ltr" class="save-path">${esc(path)}</bdi>${check.version ? ' · ' + tx('Version {0}', check.version) : ''}</small>`
    : checking ? `<small>${tx('Checking…')}</small>`
    : error ? '' : `<small>${file ? tx('Choose the game executable or its folder') : game ? tx('Select the folder where the game is installed.') : tx('Choose the VODKA core from your installation.')}</small>`
  if (fixed && !done) {
    return step(2, current ? 'now' : 'later', title, checking ? detail : errorLine(error || t('Check the bundled core and extract the complete archive.')),
      facts.runtimeDir && !checking ? `<button type="button" class="btn sm" data-runner-action="repair"${runnerBlocked() ? ' disabled' : ''}>${tx('Use bundled core')}</button>` : '')
  }
  const button = !game && (done || !current || checking) ? '' : `
    <button type="button" class="btn sm${done ? ' ghost' : ' primary'}" id="${game ? 'choose-game' : 'choose-core'}"
      data-onboard="${key}"${setupBlocked(key) ? ' disabled' : ''}>
      ${done ? tx('Change') : icons.folder + (game ? tx('Choose folder') : tx('Locate core'))}
    </button>${file ? `<button type="button" class="btn sm" data-runner-action="gameFile"${runnerBlocked() ? ' disabled' : ''}>${tx('Choose file')}</button>` : ''}`
  return step(game ? 1 : 2, done ? 'done' : current ? 'now' : 'later', title, detail + (error ? errorLine(error) : ''), button)
}

function pathIssue(key: 'dataDir' | 'cacheDir'): string {
  const check = state.pathStates[key]
  if (check.state === 'ok' || check.detail === 'Checking…') return ''
  const description = key === 'dataDir' ? t('Data directory: {0}', backendText(check.detail)) : t('Cache directory: {0}', backendText(check.detail))
  return `<div class="setup-extra-issue">${errorLine(description)}
    <button type="button" class="link-btn" data-jump-settings="launcher" data-focus-path="${key}">${tx('Fix in Settings')}</button>
  </div>`
}

function savesStep(): string {
  const dataDir = state.config.paths.dataDir
  const title = t('Bring your saves')
  if (!state.ready) {
    const issue = pathIssue('dataDir')
    const current = state.pathStates.gameDir.state === 'ok' && state.pathStates.larpExe.state === 'ok'
    return step(3, current && issue ? 'now' : 'later', title, issue || `<small>${tx('Optional')}</small>`)
  }
  if (saves?.destination === dataDir) {
    const result = saves.result
    const summary = result
      ? tx('Imported {0}.', slotCount(result.slots)) + (result.backupId ? ' ' + tx('A backup was kept.') : '')
      : tx('Skipped. Import later from Saves.')
    return step(3, 'done', title, `<small role="status">${summary}</small>`)
  }
  const sources = state.saveSources?.filter(src => src.dataDir !== dataDir) ?? []
  const disabled = setupBlocked('import') ? ' disabled' : ''
  const skip = `<button type="button" class="btn sm ghost" id="setup-skip" data-onboard="skip"${setupBlocked('skip') ? ' disabled' : ''}>${tx('Skip')}</button>`
  const importing = state.setupBusy === 'saves-preview' || state.setupBusy === 'saves-import'
  const later = importing ? '' : `<small>${tx('Import later from Saves')}</small>`
  const error = importError?.destination === dataDir ? importError.message : state.saveSourcesNotice?.text
  let detail = ''
  let actions = skip
  if (importing) {
    detail = `<small role="status" id="setup-import-status">${state.setupBusy === 'saves-preview' ? tx('Checking…') : tx('Importing saves…')}</small>`
  } else if (sources.length) {
    const description = (src: typeof sources[number]) => tx('{0} · {1} · newest {2}', t(src.label), slotCount(src.slots), saveDate(src.newest))
    detail = sources.length === 1 ? `<small>${description(sources[0])}</small>` : `
      <div class="select-wrap">
        <select class="select-native" id="setup-source" aria-label="${tx('Save source')}"${disabled}>
          ${sources.map(src => `<option value="${esc(src.dataDir)}"${src.dataDir === selectedSource ? ' selected' : ''}>${description(src)} · ${esc(src.dataDir)}</option>`).join('')}
        </select>
        <span class="select-chevron">${icons.chevron}</span>
      </div>`
    actions += `<button type="button" class="btn sm primary" id="setup-import" data-onboard="import" data-destination="${esc(dataDir)}"
      data-source="${esc(sources[0].dataDir)}"${disabled}>${tx('Import…')}</button>`
  } else if (state.saveSources === null) {
    detail = `<small role="status">${tx('Looking for saves…')}</small>`
  } else if (error) {
    actions += `<button type="button" class="btn sm" data-onboard="retry"${disabled}>${tx('Try again')}</button>`
  } else {
    detail = `<small>${tx('No other saves found.')}</small>`
  }
  return step(3, 'now', title, detail + later + (error ? errorLine(error) : ''), actions)
}

function shaderStep(): string {
  const current = state.ready && saves?.destination === state.config.paths.dataDir
  const issue = pathIssue('cacheDir')
  const needsCache = !!issue && state.pathStates.gameDir.state === 'ok' &&
    state.pathStates.larpExe.state === 'ok' && state.pathStates.dataDir.state === 'ok'
  const process = state.process?.kind === 'shaders' ? state.process : undefined
  const prepared = shadersReady()
  let detail = `<small>${tx('Recommended to reduce stutter in new areas.')}</small>`
  if (process?.active) {
    const message = current ? tx('Preparation continues after setup.')
      : tx('Wait for shader preparation to finish before changing paths or importing saves.')
    detail = `<small role="status">${message}</small>`
  } else if (prepareError) detail = errorLine(prepareError)
  else if (process?.cancelled) detail = `<small role="status">${esc(backendText(process.message))}</small>`
  else if (process?.failed) {
    const failure = refineFailureNotice(process)
    detail = `<div id="setup-shader-recovery">${errorLine(failure.text)}${renderNoticeActions(failure.actions)}</div>`
  } else if (prepared) detail = ''
  const later = !prepared && !process?.active
  const actions = current ? `
    <button type="button" class="btn sm${later ? ' ghost' : ' primary'}" id="setup-finish" data-onboard="finish"${setupBlocked('finish') ? ' disabled' : ''}>
      ${later ? tx('Later') : tx('Finish setup')}
    </button>
    ${later ? `<button type="button" class="btn sm primary" id="setup-prepare" data-onboard="prepare" data-process="shaders"${setupBlocked('prepare') ? ' disabled' : ''}>
      ${icons.shaders}${tx('Prepare')}
    </button>` : ''}` : ''
  const status = current || needsCache ? 'now' : 'later'
  return step(4, prepared && !issue ? 'done' : status, t('Prepare shaders'), issue || detail, actions)
}

function pcNote(): string {
  const optional = state.setupChecks.filter(check => !state.boot?.platform?.requiredChecks?.includes(check.id))
  const issue = optional.find(check => check.status === 'bad') ?? optional.find(check => check.status === 'warn')
  return `<div class="setup-pc-note" role="note">
    ${icons.setup}
    <span>${issue ? tx('{0} · Review later in System.', t(issue.title)) : tx('PC recommendations are optional.')}</span>
    <button type="button" class="btn sm" id="review-pc" data-tab="System">${tx('Review')}</button>
  </div>`
}

export function renderFirstRunSetup(): string {
  return `<section class="onboarding-card guided-setup" aria-labelledby="setup-title">
    <div class="page-head"><div><h1 id="setup-title">${tx('Set up VODKA')}</h1><p>${esc(firstRunSubtitle())}</p></div></div>
    <ol class="setup-steps">
      ${pathStep('gameDir', true)}
      ${pathStep('larpExe', state.pathStates.gameDir.state === 'ok')}
      ${savesStep()}
      ${shaderStep()}
    </ol>
    ${state.boot?.platform?.runnerChoices.length ? renderRunnerSetup() : ''}
    ${pcNote()}
  </section>`
}

async function finishSetup(): Promise<void> {
  if (!state.firstRunPending || finishing || !firstRunReady()) return
  finishing = true
  views.updateChrome()
  try {
    // A fully auto-detected installation may never have needed a config write.
    if (state.boot.firstRun) await saveConfig()
    state.firstRunPending = false
    saves = undefined
    redrawSetup('topbar-launch')
  } catch {
    // The save queue shows the error. Leave Finish available to retry.
  } finally {
    finishing = false
    views.updateChrome()
  }
}

export function firstRunProcessChanged(): void {
  prepareError = undefined
  if (state.tab === 'Play' && state.process?.kind === 'shaders' && state.process.cancelled &&
      state.notice?.text === state.process.message && !state.notice.actions?.length) setNotice()
  if (state.process?.kind === 'play' && state.process.active) void finishSetup()
  else redrawSetup()
}

export async function runFirstRunAction(button: HTMLButtonElement, pick: PickPath, prepare: Prepare): Promise<void> {
  const action = button.dataset.onboard
  if (!action || state.tab !== 'Play' || setupBlocked(action)) return
  if (action === 'gameDir' || action === 'larpExe') {
    pathError = undefined
    state.setupBusy = 'setup-path'
    views.updateChrome()
    try {
      const before = state.notice
      if (await pick(action) === false) {
        const message = takeStepError(before)
        if (message) pathError = { key: action, message }
      }
    } catch (error) {
      pathError = { key: action, message: String(error) }
    } finally {
      state.setupBusy = null
      const next = state.ready
        ? state.saveSources?.length ? 'setup-import' : 'setup-skip'
        : state.pathStates.gameDir.state === 'ok' ? 'choose-core' : 'choose-game'
      redrawSetup(next)
    }
    return
  }
  if (!state.ready) return
  const destination = state.config.paths.dataDir
  if (action === 'skip') {
    saves = { destination, result: null }
    redrawSetup('setup-prepare')
  } else if (action === 'retry') {
    importError = undefined
    await refreshSaveSources()
    redrawSetup('setup-import')
  } else if (action === 'import' && button.dataset.destination === destination) {
    const source = el<HTMLSelectElement>('setup-source')?.value ?? button.dataset.source
    const src = state.saveSources?.find(item => item.dataDir === source)
    if (!src) return
    selectedSource = source
    importError = undefined
    const before = state.notice
    const result = await importSaveSource(src)
    if (destination !== state.config.paths.dataDir) return
    if (result) saves = { destination, result }
    else {
      const key = 'saves:' + JSON.stringify([destination, src.dataDir])
      const message = state.setupResults[key] === state.notice?.text ? takeStepError(before) : undefined
      if (message) importError = { destination, message }
    }
    redrawSetup(result ? 'setup-prepare' : 'setup-import')
  } else if (saves?.destination === destination) {
    if (action === 'finish') await finishSetup()
    if (action === 'prepare') {
      prepareError = undefined
      const before = state.notice
      await prepare('shaders')
      prepareError = takeStepError(before)
      redrawSetup('setup-finish')
    }
  }
}
