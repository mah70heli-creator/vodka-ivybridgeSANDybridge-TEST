import { renderChoices } from './ui'
import { getCurrentWebview } from '@tauri-apps/api/webview'
import { getCurrentWindow } from '@tauri-apps/api/window'

const UI_SCALE_KEY = 'vodka.uiScale'

const UI_SCALE_CHOICES: [string, string][] = [
  ['auto', 'Auto'],
  ['0.9', '90%'],
  ['1', '100%'],
  ['1.15', '115%'],
  ['1.3', '130%'],
  ['1.5', '150%'],
]

let appliedZoom = 0

function readUiScale(): string {
  try {
    const value = localStorage.getItem(UI_SCALE_KEY)
    return value && UI_SCALE_CHOICES.some(([v]) => v === value) ? value : 'auto'
  } catch {
    return 'auto'
  }
}

function writeUiScale(value: string): void {
  try {
    localStorage.setItem(UI_SCALE_KEY, value)
  } catch {
    // storage unavailable: the choice lasts for this session only
  }
}

// Compute automatic zoom from physical inner window size and OS scale factor.
// Below the 1040x700 baseline (720p/768p laptops, handhelds, narrow splits),
// shrink proportionally down to 0.85 so controls never clip. Above 1040x700
// (maximized 1080p/1440p/4K), use a damped 0.25 slope capped at 1.35 so
// enlarging the window reveals more settings rows with a gentle readability
// bump instead of blowing up to 150% on 1080p.
function computeAutoUiZoom(physicalWidth: number, physicalHeight: number, scaleFactor: number): number {
  const factor = Number.isFinite(scaleFactor) && scaleFactor > 0 ? scaleFactor : 1
  const logicalW = physicalWidth / factor
  const logicalH = physicalHeight / factor
  if (!Number.isFinite(logicalW) || !Number.isFinite(logicalH) || logicalW <= 0 || logicalH <= 0) return 1
  const fit = Math.min(logicalW / 1040, logicalH / 700)
  const target = fit < 1 ? fit : 1 + (fit - 1) * 0.25
  const clamped = Math.min(1.35, Math.max(0.85, target))
  return Math.round(clamped * 20) / 20
}

async function autoUiZoom(): Promise<number> {
  try {
    const win = getCurrentWindow()
    const [size, factor] = await Promise.all([win.innerSize(), win.scaleFactor()])
    return computeAutoUiZoom(size.width, size.height, factor)
  } catch {
    return 1
  }
}

async function applyUiScale(): Promise<void> {
  const pref = readUiScale()
  const zoom = pref === 'auto' ? await autoUiZoom() : Number(pref)
  if (!Number.isFinite(zoom) || Math.abs(zoom - appliedZoom) < 0.001) return
  appliedZoom = zoom
  try {
    await getCurrentWebview().setZoom(zoom)
  } catch {
    // outside Tauri (vite dev in a browser): CSS zoom is close enough
    document.documentElement.style.zoom = String(zoom)
  }
}

function renderUiScaleControl(): string {
  const current = readUiScale()
  return renderChoices('ui-scale', 'size', 'Interface size', current, UI_SCALE_CHOICES.map(([value, label]) => ({ value, label })))
}

export { applyUiScale, computeAutoUiZoom, readUiScale, renderUiScaleControl, writeUiScale }
