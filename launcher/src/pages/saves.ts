import {
  backupSaves, currentSaves, findSaves, importSaves, listSaveBackups,
  openSavesFolder, previewSaveImport, restoreSaves, type ImportResult, type SaveBackup,
} from '../api/saves'
import { backendText } from '../backend-text'
import { icons } from '../controls'
import { setNotice } from '../feedback'
import { listSeparator, t } from '../i18n'
import { el, isBusyProcess, tx } from '../render'
import { state } from '../state'
import type { SaveSource } from '../types'
import { esc } from '../ui'
import { type Page, views } from '../views'
import { open } from '@tauri-apps/plugin-dialog'
import { confirmSaveImport, confirmSaveRestore, saveDate, slotCount } from './saves/confirm'
import './saves.css'

export { confirmSaveImport } from './saves/confirm'

function redrawSaves(): void {
  if (state.tab === 'Saves') views.renderPane()
}

function clearSaveSourcesNotice(): void {
  if (state.saveSourcesNotice && state.notice === state.saveSourcesNotice) setNotice()
  state.saveSourcesNotice = undefined
}

// Each section settles independently. A slow discovery must not block recovery.
async function refreshSaveSources(): Promise<void> {
  const request = ++state.saveSourcesRequest
  const dataDir = state.config.paths.dataDir
  if (!dataDir) return
  const active = () => request === state.saveSourcesRequest && dataDir === state.config.paths.dataDir
  const extra = state.savesExtra
  const overview: NonNullable<typeof state.saveOverview> = { dataDir }
  const reads: Promise<void>[] = []
  if (state.tab === 'Saves') {
    state.saveOverview = overview
    reads.push(
      currentSaves(dataDir).then(value => { overview.current = value }, error => { overview.currentError = String(error) }),
      listSaveBackups(dataDir).then(value => { overview.backups = value }, error => { overview.backupsError = String(error) }),
    )
    for (const read of reads) void read.then(() => { if (active()) redrawSaves() })
  }
  state.saveSources = null
  redrawSaves()
  try {
    const sources = await findSaves(dataDir, extra)
    if (!active()) return
    // The backend also checks filesystem identity, including aliases and nested paths.
    const others = sources.filter(src => src.dataDir !== dataDir)
    state.saveSources = others
    if (extra && !others.some(src => src.chosen)) {
      setNotice(t('No saves found in that folder. Choose another install or a backup folder.'), true)
      state.saveSourcesNotice = state.notice
    } else {
      clearSaveSourcesNotice()
    }
  } catch (error) {
    if (!active()) return
    state.saveSources = []
    overview.sourcesError = String(error)
    if (state.tab === 'Saves') {
      clearSaveSourcesNotice()
    } else {
      setNotice(error, true)
      state.saveSourcesNotice = state.notice
    }
  }
  redrawSaves()
  await Promise.all(reads)
}

function saveError(message: string): string {
  return `<div class="runtime-actions save-error"><p class="runtime-files-note" role="alert">${esc(backendText(message))}</p>
    <button type="button" class="btn sm" data-action="saves-refresh">${tx('Try again')}</button></div>`
}

function saveReason(reason: string): string {
  if (reason === 'Manual backup') return t('Manual backup')
  if (reason === 'Before restore') return t('Before restore')
  if (reason === 'Before import') return t('Before import')
  const from = /^Before import from (.+)$/.exec(reason)
  if (from) return t('Before import from {0}', from[1])
  const version = /^Before update to (.+)$/.exec(reason)
  return version ? t('Before update to {0}', version[1]) : reason
}

function backupRow(backup: SaveBackup, destination: string, disabled: string): string {
  const date = saveDate(backup.created)
  const attrs = `data-backup="${esc(backup.id)}" data-destination="${esc(destination)}"`
  return `<article class="runtime-row" data-backup-row="${esc(backup.id)}">
    <div class="runtime-info">
      <h3 class="runtime-title">${esc(saveReason(backup.reason))}</h3>
      <p class="runtime-detail">${esc([date, slotCount(backup.slots)].join(listSeparator()))}</p>
    </div>
    <div class="runtime-actions" role="group" aria-label="${esc(date)}">
      <button type="button" class="btn ghost" data-action="saves-restore" ${attrs}${disabled}>${tx('Restore backup')}</button>
      <button type="button" class="btn icon-only ghost" data-action="saves-open" ${attrs} title="${tx('Open folder')}" aria-label="${tx('Open folder')}">${icons.folder}</button>
    </div>
  </article>`
}

function saveChangesBlocked(): boolean {
  return !!state.setupBusy || state.updateInstalling || state.runtimeBusy || isBusyProcess()
}

function renderSaves(): string {
  const dataDir = state.config.paths.dataDir
  if (!dataDir) return `<button type="button" class="btn sm" data-jump-settings="launcher" data-focus-path="dataDir">${tx('Choose data folder')}</button>`
  const overview = state.saveOverview?.dataDir === dataDir ? state.saveOverview : undefined
  if (overview?.currentError && overview.currentError === overview.sourcesError && overview.currentError === overview.backupsError) {
    return `<section class="card save-current" id="saves-heading" tabindex="-1">
      <bdi dir="ltr" class="runtime-detail save-path">${esc(dataDir)}</bdi>
      ${saveError(overview.currentError)}
      <button type="button" class="btn sm" data-jump-settings="launcher" data-focus-path="dataDir">${tx('Choose data folder')}</button>
    </section>`
  }
  const current = overview?.current
  const backups = overview?.backups
  const undo = state.saveUndo?.dataDir === dataDir ? state.saveUndo.backupId : null
  const disabled = saveChangesBlocked() ? ' disabled' : ''
  const destination = `data-destination="${esc(dataDir)}"`
  const sources = (state.saveSources ?? []).filter(src => src.dataDir !== dataDir)
  const rows = sources.map((src, index) => {
    const older = !!(current?.newest && src.newest && src.newest < current.newest)
    const result = state.setupResults['saves:' + JSON.stringify([dataDir, src.dataDir])]
    return `<article class="runtime-row">
      <div class="runtime-info">
        <div class="runtime-title-line">
          <h3 class="runtime-title">${tx(src.label)}</h3>
        </div>
        <p class="runtime-detail">${esc(slotCount(src.slots))}</p>
        <bdi dir="ltr" class="runtime-detail save-path">${esc(src.dataDir)}</bdi>
        <p class="runtime-detail">${tx('Newest save {0}', saveDate(src.newest))}</p>
        ${older ? `<p class="runtime-detail save-warning">${tx('Older than your current saves')}</p>` : ''}
        ${result ? `<p class="runtime-files-note">${esc(backendText(result))}</p>` : ''}
      </div>
      <div class="runtime-actions" role="group" aria-label="${esc(src.dataDir)}">
        <button type="button" class="btn sm primary" id="save-source-${index}" data-action="saves-import" data-source="${esc(src.dataDir)}" ${destination}${disabled}>
          ${icons.download}<span>${tx('Import…')}</span>
        </button>
      </div>
    </article>`
  }).join('')
  const busy = state.setupBusy === 'saves-preview' ? tx('Checking…')
    : state.setupBusy === 'saves-import' ? tx('Importing saves…')
    : state.setupBusy === 'saves-backup' ? tx('Backing up saves…')
    : state.setupBusy === 'saves-restore' ? tx('Restoring saves…') : ''
  return `
    <section class="save-current" aria-labelledby="saves-heading">
      <div class="page-head">
        <div>
          <h1 id="saves-heading" tabindex="-1">${overview?.currentError ? tx('Current saves') : !current ? tx('Loading saves…')
            : !current.slots ? tx('No story saves yet.') : current.slots === 1 ? tx('1 save slot') : tx('{0} save slots', current.slots)}</h1>
          ${overview?.currentError ? saveError(overview.currentError)
            : current?.slots ? `<p>${tx('Newest save {0}', saveDate(current.newest))}${current.label ? ` · <bdi>${esc(current.label)}</bdi>` : ''}</p>` : ''}
        </div>
        <div class="runtime-actions">
          <button type="button" class="btn ghost" data-action="saves-open" ${destination} title="${esc(current?.path || dataDir)}">${icons.folder}<span>${tx('Open folder')}</span></button>
          <button type="button" class="btn" id="saves-backup" data-action="saves-backup" ${destination}${current?.slots ? disabled : ' disabled'}>${tx('Back up now')}</button>
        </div>
      </div>
      ${busy ? `<p class="runtime-detail" role="status">${busy}</p>` : ''}
      ${undo ? `<div class="runtime-actions save-undo" role="status">
        <span class="runtime-detail">${tx('Previous saves backed up as {0}', undo)}</span>
        ${backups?.some(b => b.id === undo) ? `<button type="button" class="btn sm" data-action="saves-restore" data-backup="${esc(undo)}" ${destination}${disabled}>${tx('Restore backup')}</button>` : ''}
      </div>` : ''}
    </section>
    <div class="page-cols">
    <section class="page-main" aria-labelledby="save-backups-heading">
      <div class="card-head"><h2 class="card-title" id="save-backups-heading">${tx('Backups')}</h2></div>
      ${backups?.length ? backups.map(b => backupRow(b, dataDir, disabled)).join('')
        : overview?.backupsError ? saveError(overview.backupsError)
        : `<p class="save-empty">${backups ? tx('No backups yet.') : tx('Loading backups…')}</p>`}
    </section>
    <section class="side-card" aria-labelledby="save-source-heading">
      <h2 id="save-source-heading">${tx('Import from another install')}</h2>
      <p>${tx('Your current saves are backed up first.')}</p>
      ${rows || (overview?.sourcesError ? saveError(overview.sourcesError)
        : `<p>${state.saveSources === null ? tx('Looking for saves…') : tx('No other saves found. Pick a folder to search another location.')}</p>`)}
      <button type="button" class="btn" id="saves-browse" data-action="saves-browse"${state.setupBusy ? ' disabled' : ''}>${icons.folder}<span>${tx('Pick folder')}</span></button>
    </section>
    </div>`
}

const savesPage: Page = {
  render: () => `<div class="runtimes-stack saves-page">${renderSaves()}</div>`,
  restoreFocus: true,
  mounted() {
    if (document.activeElement?.id === 'saves-heading') document.activeElement.scrollIntoView({ block: 'start' })
  },
  update() {
    for (const button of document.querySelectorAll<HTMLButtonElement>('.saves-page [data-action="saves-import"], .saves-page [data-action="saves-restore"]')) {
      button.disabled = saveChangesBlocked()
    }
    const backup = el<HTMLButtonElement>('saves-backup')
    if (backup) backup.disabled = saveChangesBlocked() || !state.saveOverview?.current?.slots
  },
}

async function changeSaves<T>(action: string, work: () => Promise<T>): Promise<T> {
  const focus = state.tab === 'Saves' ? document.activeElement?.id : undefined
  state.setupBusy = action
  views.renderPane()
  try {
    return await work()
  } finally {
    state.setupBusy = null
    if (state.tab === 'Saves' || state.tab === 'System' || state.tab === 'Play') views.renderPane()
    else views.updateChrome()
    if (focus && state.tab === 'Saves' && document.activeElement === document.body) el(focus)?.focus({ preventScroll: true })
  }
}

function rememberBackup(dataDir: string, backupId: string | null): void {
  if (dataDir !== state.config.paths.dataDir) return
  state.saveUndo = backupId ? { dataDir, backupId } : undefined
  void refreshSaveSources()
}

// Also used by first run. Never commit a preview after a path change or a cancelled dialog.
async function importSaveSource(src: SaveSource): Promise<ImportResult | null> {
  const dataDir = state.config.paths.dataDir
  const tab = state.tab
  if (!dataDir || src.dataDir === dataDir || saveChangesBlocked()) return null
  const key = 'saves:' + JSON.stringify([dataDir, src.dataDir])
  const active = () => state.config.paths.dataDir === dataDir && state.tab === tab
  try {
    return await changeSaves('saves-preview', async () => {
      const preview = await previewSaveImport(dataDir, src.dataDir)
      if (!active() || !await confirmSaveImport(preview)) return null
      if (!active() || isBusyProcess() || state.updateInstalling || state.runtimeBusy) return null
      state.setupBusy = 'saves-import'
      // Update the existing live region after the confirmation dialog closes.
      const status = el('setup-import-status')
      if (status) status.textContent = t('Importing saves…')
      redrawSaves()
      const result = await importSaves(preview, src.label)
      state.setupResults[key] = result.message
      rememberBackup(dataDir, result.backupId)
      return result
    })
  } catch (error) {
    state.setupResults[key] = String(error)
    if (active()) {
      setNotice(error, true)
      redrawSaves()
    }
    return null
  }
}

async function runSaveAction(name: string, triggerBtn?: HTMLButtonElement): Promise<void> {
  const dataDir = state.config.paths.dataDir
  if (!dataDir || state.updateInstalling) return
  const { destination, source, backup } = triggerBtn?.dataset ?? {}
  if (state.setupBusy && name !== 'saves-open') return
  try {
    if (name === 'saves-refresh') return await refreshSaveSources()
    if (name === 'saves-browse') {
      const chosen = await open({ title: t('Select a save folder'), directory: true, multiple: false, defaultPath: state.savesExtra || dataDir || state.boot?.platform?.dataDir })
      if (typeof chosen === 'string' && dataDir === state.config.paths.dataDir && !state.setupBusy) {
        state.savesExtra = chosen
        await refreshSaveSources()
      }
      return
    }
    if (destination !== dataDir) return
    const snapshot = state.saveOverview
    const entry = snapshot?.dataDir === dataDir ? snapshot.backups?.find(b => b.id === backup) : undefined
    if (backup && !entry) return
    if (name === 'saves-open') return await openSavesFolder(dataDir, backup ?? null)
    if (saveChangesBlocked()) return
    if (name === 'saves-import') {
      const src = state.saveSources?.find(s => s.dataDir === source)
      if (src) await importSaveSource(src)
    } else if (name === 'saves-backup') {
      await changeSaves(name, async () => {
        await backupSaves(dataDir)
        if (dataDir !== state.config.paths.dataDir) return
        setNotice(t('Saves backed up.'))
        void refreshSaveSources()
      })
    } else if (name === 'saves-restore' && entry) {
      if (!await confirmSaveRestore(entry) || saveChangesBlocked() || dataDir !== state.config.paths.dataDir) return
      await changeSaves(name, async () => {
        const undo = await restoreSaves(dataDir, entry.id)
        if (dataDir !== state.config.paths.dataDir) return
        for (const src of state.saveSources ?? []) delete state.setupResults['saves:' + JSON.stringify([dataDir, src.dataDir])]
        setNotice(t('Saves restored.'))
        rememberBackup(dataDir, undo)
      })
    }
  } catch (error) {
    if (dataDir === state.config.paths.dataDir) setNotice(error, true)
  }
}

export { importSaveSource, refreshSaveSources, runSaveAction, savesPage }
