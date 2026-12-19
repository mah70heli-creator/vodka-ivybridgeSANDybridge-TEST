import { icons } from '../../controls'
import { tx } from '../../render'
import { state } from '../../state'
import { esc } from '../../ui'
import { settingCopy } from './copy'

export function renderSubviewLink(key: 'keybinds' | 'experimental' | 'version'): string {
  return `<div class="setting-row" data-row-key="${key}">
    <div class="setting-info"><span class="setting-label">${tx(settingCopy[key].label)}</span></div>
    <div class="setting-control-cell">
      <button class="sub-link" data-settings-tab="${key}" aria-label="${tx(settingCopy[key].label)}">
        <span id="summary-${key}">${key === 'version' ? esc(state.boot.appVersion) : ''}</span>${icons.chevron}
      </button>
    </div></div>`
}
