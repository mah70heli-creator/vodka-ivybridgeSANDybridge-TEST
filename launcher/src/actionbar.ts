import { graphicsPresets, matchesPreset } from './graphics-presets'
import { graphicsSummary } from './pages/play'
import { icons, pathsReady } from './controls'
import { firstRunPlayHint, firstRunReady } from './pages/first-run'
import { listSeparator, t } from './i18n'
import { updateShaderDrawer } from './pages/play'
import { playWhenDone, shadersReady } from './preparation'
import { el, formatDuration, tx } from './render'
import { state } from './state'
import { esc } from './ui'
import { updateMenu } from './updates'

function actionbar(): string {
  return `<footer class="actionbar">
    ${updateMenu()}
    <button type="button" class="foot-status" id="foot-status" data-action="rail-status" title="${tx('Show details')}" hidden>
      <strong id="rail-status-text"></strong>
      <span id="rail-status-detail"></span>
    </button>
    <div class="shader-progress" id="shader-progress" hidden>
      <div><span id="shader-pct" class="shader-pct">…</span><span id="shader-eta"></span></div>
      <div class="progress-track indeterminate" id="shader-track" role="progressbar" aria-label="${tx('Shader preparation progress')}">
        <div class="progress-fill" id="shader-fill"></div>
      </div>
    </div>
    <label id="play-after-label" hidden>
      <input type="checkbox" id="play-after">${tx('Play when done')}
    </label>
    <div class="key-hints" id="key-hints"></div>
    <div class="launch-group">
      <button type="button" class="btn primary btn-launch" id="topbar-launch" data-action="topbar-launch" disabled>
        ${icons.play}<span>${tx('Play')}</span>
      </button>
      <button type="button" class="btn primary" id="launch-more" popovertarget="launch-menu" aria-label="${tx('More launch options')}" title="${tx('More launch options')}">${icons.chevron}</button>
      <div class="action-menu" popover id="launch-menu" role="group" aria-label="${tx('More launch options')}">
        <button type="button" data-process="play">${icons.play}<span id="launch-now">${tx('Play now (may stutter)')}</span></button>
        <button type="button" data-action="prepare-play" id="prepare-play">${icons.shaders}${tx('Prepare & play')}</button>
        <button type="button" data-process="shaders">${icons.shaders}${tx('Prepare shaders only')}</button>
        <button type="button" data-jump-settings="game">${icons.settings}${tx('Launch options')}</button>
        <button type="button" data-tab="Mods">${icons.mods}${tx('Mods')}</button>
      </div>
    </div>
  </footer>`
}

/** What the launcher is doing, then the setup a Play click would use. */
function statusText(): [string, string] {
  const activity = activityText()
  if (activity) return [activity, '']
  if (!firstRunReady()) return [firstRunPlayHint(), '']
  const preset = graphicsPresets().find(matchesPreset)
  return [t('Ready to play'), [preset ? t(preset.label) : t('Custom'), graphicsSummary()].join(listSeparator())]
}

function activityText(): string {
  if (state.stopping) return t('Stopping…')
  if (state.process?.active) {
    if (state.process.kind === 'profile') return t('NV Profile…')
    if (state.process.kind === 'shaders') return t('Preparing shaders')
    const start = state.telemetry.startedAt
    return t('Running · {0}', start ? formatDuration(Date.now() - start) : '00:00')
  }
  if (state.runtimeAuto?.canceling) return t('Canceling…')
  if (state.runtimeBusy || state.runtimeAuto?.active) {
    const progress = state.runtimeProgress
    if (!progress) return t('Installing runtimes…')
    const pkg = state.packages.find(item => item.id === progress.id)
    const label = state.starting && state.runtimeAuto?.active
      ? t('Installing… then starting')
      : t('Installing {0}…', pkg ? t(pkg.title) : progress.id)
    return progress.total && progress.total > 0
      ? label + ' · ' + Math.min(100, Math.round(progress.bytes * 100 / progress.total)) + '%'
      : label
  }
  return state.starting ? t('Starting…') : ''
}

function updateTopbarLiveChip(): void {
  const status = el('foot-status')
  if (!status) return
  const [title, detail] = statusText()
  status.hidden = false
  status.title = detail || title
  el('rail-status-text')!.textContent = title
  el('rail-status-detail')!.textContent = detail.replace(/\d+×\d+/g, size => '⁦' + size + '⁩')
}

let focusAfterStart = false

function requestPlayAfterFocus(): void {
  focusAfterStart = true
}

function updateActionbar(): void {
  const main = el<HTMLButtonElement>('topbar-launch')
  if (!main) return
  const active = !!state.process?.active
  const playing = active && state.process?.kind === 'play'
  const preparing = active && state.process?.kind === 'shaders'
  // The Play handler joins an automatic download. Manual installs own the files exclusively.
  const joining = state.starting && !!state.runtimeAuto?.active && !state.runtimeAuto.canceling
  const blocked = state.editingProfile || state.stopping || (!joining && (state.starting || state.runtimeBusy)) ||
    state.updateInstalling || !!state.setupBusy
  const label = active
    ? state.stopping ? (playing ? t('Stopping…') : t('Canceling…')) : playing ? t('Stop game') : t('Cancel')
    : joining ? t('Play now') : state.starting ? t('Starting…') : t('Play')
  main.innerHTML = `${active ? icons.stop : icons.play}<span>${esc(label)}</span>`
  main.classList.toggle('is-running', active)
  main.disabled = !!state.stopping || (active ? !!state.starting : !!blocked || !firstRunReady())
  main.title = !active && !firstRunReady() ? firstRunPlayHint() : ''

  const more = el<HTMLButtonElement>('launch-more')!
  more.hidden = active
  more.disabled = blocked
  more.classList.toggle('primary', !main.disabled)
  if (active) el('launch-menu')?.hidePopover()
  const now = el('launch-now')
  if (now) now.textContent = joining ? t('Play now') : shadersReady() ? t('Play') : t('Play now (may stutter)')
  el<HTMLButtonElement>('prepare-play')!.disabled = !!state.runtimeBusy || !!state.runtimeAuto?.active || blocked || active || !firstRunReady() || !pathsReady('shaders', state.pathStates)
  el('shader-progress')!.hidden = !preparing
  el('play-after-label')!.hidden = !preparing
  const after = el<HTMLInputElement>('play-after')!
  after.checked = playWhenDone()
  after.disabled = !firstRunReady() || state.stopping
  // The launcher can receive the first process event before or after start returns.
  if (focusAfterStart && preparing && !after.disabled) {
    focusAfterStart = false
    if (document.activeElement === document.body || document.activeElement === more) after.focus()
  } else if (!state.starting && !playWhenDone()) {
    focusAfterStart = false
  }
  updateTopbarLiveChip()
  if (preparing) updateShaderDrawer()
}

export { actionbar, requestPlayAfterFocus, updateActionbar, updateTopbarLiveChip }
