import { backendText } from './backend-text'
import { icons } from './controls'
import { t } from './i18n'
import { el, tx } from './render'
import { state, type NoticeAction } from './state'
import { esc } from './ui'

const copyFeedback = new WeakMap<HTMLButtonElement, { html: string; timer: number }>()

function setNotice(text?: unknown, error = false, actions?: NoticeAction[]): void {
  const primary = actions?.[0]?.action
  const recovery = primary === 'notice-open-runtimes' || primary === 'notice-pick-game' ||
    (primary === 'open-logs' && actions?.[0]?.primary)
  // Keep a repeated status from replacing a focused button or scrolling again.
  if (recovery && state.notice?.actions?.[0]?.action === primary && state.notice.text === text) return
  state.notice = text === undefined || text === '' ? undefined : { text: String(text), error, actions }
  renderNotice()
  if (recovery) el('notice')?.scrollIntoView({ block: 'nearest' })
}

function renderNoticeActions(actions?: NoticeAction[]): string {
  return actions?.length
    ? `<div class="notice-actions">${actions
        .map(a => `<button type="button" class="btn sm${a.primary ? ' primary' : ''}" data-action="${esc(a.action)}"><span>${tx(a.label)}</span></button>`)
        .join('')}</div>`
    : ''
}

function renderNotice(): void {
  const host = el('notice')
  if (!host) return
  if (!state.notice) {
    host.hidden = true
    return
  }
  host.hidden = false
  host.classList.toggle('error', state.notice.error)
  const actionsHtml = renderNoticeActions(state.notice.actions)
  host.innerHTML = `<div class="notice-body"><span>${esc(backendText(state.notice.text))}</span>${actionsHtml}</div>
    <button type="button" class="notice-close" data-action="dismiss-notice" aria-label="${tx('Dismiss notice')}">${icons.close}</button>`
}

function flashSaved(label: string): void {
  // A concurrent successful write must not mask a failed part of the same edit.
  if (state.saveError) return
  state.saveFlashText = label
  window.clearTimeout(state.saveFlashTimer)
  updateSyncPill()
  state.saveFlashTimer = window.setTimeout(() => {
    state.saveFlashText = ''
    updateSyncPill()
  }, 2400)
}

function updateSyncPill(): void {
  const pill = el('settings-sync-pill')
  if (!pill) return
  const failure = state.saveError
  if (failure && !state.savingCount) {
    // Keep the live region and a focused Retry button stable across chrome updates.
    if (pill.classList.contains('is-error') && pill.title === backendText(failure.message) &&
        !!pill.querySelector('button') === !!failure.retry) return
    pill.hidden = false
    pill.classList.remove('is-busy', 'is-flash')
    pill.classList.add('is-error')
    pill.title = backendText(failure.message)
    pill.role = 'alert'
    pill.innerHTML = `<span>${tx('Save failed')}</span>${failure.retry
      ? `<button type="button" class="link-btn">${tx('Retry')}</button>` : ''}`
    const retry = pill.querySelector('button')
    if (retry) retry.onclick = () => {
      if (!state.updateInstalling) void state.saveError?.retry?.()
    }
    return
  }
  pill.role = 'status'
  pill.classList.remove('is-error')
  pill.hidden = state.tab === 'Play' && !state.savingCount && !state.saveFlashText
  if (pill.hidden) return
  if (state.savingCount > 0) {
    pill.classList.add('is-busy')
    pill.innerHTML = `<span class="dot live"></span><span>${tx('Saving…')}</span>`
  } else if (state.saveFlashText) {
    pill.classList.remove('is-busy')
    pill.innerHTML = `<span class="dot ok"></span><span>${tx('Saved')}</span>`
  } else {
    pill.classList.remove('is-busy')
    pill.innerHTML = `<span class="dot ok"></span><span>${tx('Auto-saved')}</span>`
  }
  pill.classList.toggle('is-flash', state.savingCount === 0 && !!state.saveFlashText)
  pill.title = state.saveFlashText || t('Changes save automatically')
}

// A second click while "Copied" is showing must restore the original label, not "Copied".
function flashCopied(button: HTMLButtonElement, ms: number): void {
  const active = copyFeedback.get(button)
  if (active) window.clearTimeout(active.timer)
  const html = active?.html ?? button.innerHTML
  button.innerHTML = `${icons.check}<span>${tx('Copied')}</span>`
  const timer = window.setTimeout(() => {
    button.innerHTML = html
    copyFeedback.delete(button)
  }, ms)
  copyFeedback.set(button, { html, timer })
}

export { flashCopied, flashSaved, renderNotice, renderNoticeActions, setNotice, updateSyncPill }
