import { el, tx } from './render'
import { state } from './state'
import type { CoreMismatch } from './types'
import { esc } from './ui'

export function sameCoreMismatch(a?: CoreMismatch, b?: CoreMismatch): boolean {
  if (a === b) return true
  if (!a || !b) return false
  return a.selected === b.selected && a.selectedBuild === b.selectedBuild
    && a.launcherBuild === b.launcherBuild && a.bundled === b.bundled
}

function pairKey(pair: CoreMismatch): string {
  return `vodka.keep-core.${pair.launcherBuild}.${pair.selectedBuild}`
}

export function updateCoreMismatch(pair: CoreMismatch | null): void {
  let show = pair ?? undefined
  if (pair) {
    const key = pairKey(pair)
    try {
      if (localStorage.getItem(key) === '1') state.keptCorePair = key
    } catch { /* The in-memory choice still applies when storage is disabled. */ }
    if (state.keptCorePair === key) show = undefined
  }
  state.coreMismatch = show
  drawCoreMismatch()
}

export function keepSelectedCore(pair: CoreMismatch): void {
  if (!sameCoreMismatch(pair, state.coreMismatch)) return
  state.keptCorePair = pairKey(pair)
  try { localStorage.setItem(state.keptCorePair, '1') } catch { /* session only */ }
  updateCoreMismatch(null)
  state.runtimeAuto?.changed()
}

export function drawCoreMismatch(): void {
  const host = el('core-mismatch')
  if (!host) return
  const pair = state.coreMismatch
  host.hidden = !pair
  if (!pair) {
    if (host.dataset) delete host.dataset.rendered
    host.replaceChildren()
    return
  }
  const disabled = state.pairingBusy ? ' disabled' : ''
  const signature = `${state.config.language ?? ''}\0${pair.launcherBuild}\0${pair.selectedBuild}\0${pair.selected}\0${pair.bundled ?? ''}\0${disabled}`
  if (host.dataset?.rendered === signature) return
  if (host.dataset) host.dataset.rendered = signature
  host.innerHTML = `
    <div>
      <strong>${tx('Launcher and core builds differ. Shader preparation may fail.')}</strong>
      <div>${tx('VODKA core')} (${esc(pair.selectedBuild)}) · <bdi>${esc(pair.selected)}</bdi></div>
      <div>${tx('Launcher')} (${esc(pair.launcherBuild)}) · ${pair.bundled
        ? `<bdi>${esc(pair.bundled)}</bdi>`
        : tx('No matching bundled vodka.exe found.')}</div>
    </div>
    <div class="notice-actions">
      <button class="btn sm primary" data-core="${pair.bundled ? 'switch' : 'pick'}"${disabled}>${pair.bundled ? tx('Use bundled vodka.exe') : tx('Locate core')}</button>
      <button class="btn sm" data-core="keep"${disabled}>${tx('Keep selected core')}</button>
    </div>`
}
