import { friendlyDescriptions, keybindGroups, launchFields, pathFields, segmentedTitleControls } from '../../controls'
import { settingCopy } from './copy'
import { t } from '../../i18n'
import type { Definition } from '../../types'
import { esc } from '../../ui'

export function searchTerms(query: string): string[] {
  return [...new Set(query.trim().toLowerCase().split(/\s+/).filter(Boolean))].sort((a, b) => b.length - a.length)
}

export function matchesTerms(parts: string[], terms: string[]): boolean {
  const text = parts.join(' ').toLowerCase()
  return terms.every(term => text.includes(term))
}

export function highlighted(text: string, terms: string[]): string {
  if (!terms.length) return esc(text)
  const pattern = terms.map(term => term.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')).join('|')
  return text.split(new RegExp('(' + pattern + ')', 'giu'))
    .map((part, i) => i % 2 ? `<mark>${esc(part)}</mark>` : esc(part)).join('')
}

const actions = keybindGroups.flatMap(group => group.actions)

// Include both source and translated text. Rendered hints can change when
// dependencies, GPU capabilities or runtime availability change.
export function searchAliases(key: string, def?: Definition): string[] {
  const launch = launchFields.find(f => f.key === key)
  const path = pathFields.find(f => f.key === key)
  const action = actions.find(a => a.key === key)
  const parts = [
    settingCopy[key]?.label, settingCopy[key]?.description, def?.label, friendlyDescriptions[key], def?.description, launch?.label, launch?.description,
    action?.label, action?.description, path?.label, path?.help,
    ...(def?.choices ?? []), ...(launch?.choices?.flat() ?? []),
    ...(segmentedTitleControls[key] ?? []).map(o => o.label),
  ]
  if (key.startsWith('runner-')) parts.push('Launch overrides', 'Inherit')
  if (key === 'neural_rendering' || key === 'neural_rendering_scale') parts.push('DLSS5', 'DLSS 5')
  if (key === 'importSaves') parts.push('Import saves')
  if (key === 'version') parts.push('Other versions', 'Previous versions')
  if (key === 'desktopShortcut') parts.push('Desktop shortcut', 'Create shortcut', 'Remove shortcut')
  if (key === 'rememberWindowState') parts.push('Remember window size and maximized state')
  return [key, ...parts.flatMap(part => part ? [part, t(part)] : [])]
}

// Highlight only text nodes we own. Never substitute inside control markup,
// attributes, paths, or strings already escaped by the row renderers.
export function filterRow(row: HTMLElement, key: string, def: Definition | undefined, terms: string[], section: string): boolean {
  const info = row.querySelector<HTMLElement>('.setting-info')!
  const visible = [...info.querySelectorAll<HTMLElement>('.setting-label, .setting-desc, .kb-pad-tag')]
  const group = row.closest('.adv-section, details')?.querySelector('.adv-section-title, .card-title, summary')
  const heading = [section, t(section), group?.textContent ?? '']
  const aliases = searchAliases(key, def)
  const text = visible.map(item => item.textContent ?? '')
  const keys = [...row.querySelectorAll<HTMLElement>('.kb-pill-key')].map(item => item.textContent ?? '')
  if (!matchesTerms([...text, ...keys, ...heading, ...aliases], terms)) return false
  const buttons = [...row.querySelectorAll('button')].map(button => button.textContent ?? '')
  const hidden = terms.filter(term => !matchesTerms([...text, ...keys, ...buttons, t(section), group?.textContent ?? ''], [term]))
  if (hidden.length) {
    const match = [...aliases, ...heading].find(part => hidden.some(term => part.toLowerCase().includes(term)))
    if (match) {
      const hint = document.createElement('span')
      hint.className = 'setting-match'
      hint.textContent = match
      info.append(hint)
      visible.push(hint)
    }
  }
  for (const item of [...visible, ...row.querySelectorAll<HTMLElement>('.kb-pill-key')]) {
    if (!item.childElementCount) item.innerHTML = highlighted(item.textContent ?? '', terms)
  }
  return true
}
