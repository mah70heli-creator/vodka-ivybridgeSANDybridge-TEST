import { icons, launchFields } from '../../controls'
import { activeConsoleProfile, needsMoreVram, graphicsPresets, matchesPreset, presetHistory } from '../../graphics-presets'
import { t } from '../../i18n'
import { getFieldDimState, isBusyProcess, isNvidiaGpu, renderSegmentedHtml, runtimeInstallStatus, selectedFrameGenProvider, settingValue, tx } from '../../render'
import { state } from '../../state'
import { esc } from '../../ui'

export const consoleField = launchFields.find(field => field.key === 'console')!

export function renderConsoleProfileControl(): string {
  const current = activeConsoleProfile()
  const lowVram = needsMoreVram('ps5-pro')
  const options = consoleField.choices!.map(([value, label]) =>
    lowVram && value === 'ps5-pro' ? { value, label, title: 'Needs 12 GB VRAM' } : { value, label })
  const control = renderSegmentedHtml('option', 'console', current, options, state.hardwarePending || !state.settingsLoaded)
  const undo = state.tab === 'Settings' && current === 'ps5-pro' && presetHistory()?.undo?.launch.console
  return `<div class="console-choice">${control}
    ${lowVram && current === 'ps5-pro' ? `<div class="quick-hint reason">${tx('Needs 12 GB VRAM')}</div>` : ''}
    ${undo ? `<button type="button" class="link-btn" data-action="undo-preset">${tx('Undo')}</button>` : ''}
  </div>`
}

function renderDlssRuntimeCallouts(): string {
  if (!state.runtimesChecked) return ''
  const dlssAvailable = !getFieldDimState('ray_reconstruction').disabled
  const fg = settingValue('frame_generation')
  const fgActive = fg !== 'default' && fg !== 'off'
  const wantsXess = settingValue('upscaler') === 'xess' || (fgActive && settingValue('frame_generator') === 'xess')
  const features = [
    { enabled: isNvidiaGpu() && ['default', 'dlss'].includes(settingValue('upscaler')), id: 'dlss', label: 'DLSS' },
    { enabled: isNvidiaGpu() && !state.config.linux && settingValue('neural_rendering') === 'on',
      id: state.hardware?.arch === 'blackwell' ? 'dlss-nr' : 'dlss-nr-compat', label: t('Neural Rendering') },
    { enabled: isNvidiaGpu() && settingValue('frame_warp') === 'on', id: 'dlss-latewarp', label: t('Reflex 2 Frame Warp') },
    { enabled: wantsXess, id: 'xess', label: 'Intel XeSS 3.0.2' },
    { enabled: dlssAvailable && settingValue('ray_reconstruction') === 'on', id: 'dlss-rr', label: t('DLSS Ray Reconstruction') },
    // The frame generator row already offers a single install for its entire stack.
    { enabled: dlssAvailable && state.config.launch.dlssInt8 !== 'off' && selectedFrameGenProvider() !== 'int8',
      id: 'dlss-int8', label: t('DLSS INT8 Accelerator') },
  ]
  const unavailable = !state.config.paths.larpExe
  const disabled = unavailable || state.runtimeBusy || !!state.runtimeAuto?.active || isBusyProcess() || state.updateInstalling
  return features
    .filter(({ enabled, id }) => enabled && state.packages.some(pkg => pkg.id === id && pkg.status === 'Missing'))
    .map(({ id, label }) => {
      const status = runtimeInstallStatus(id, label)
      if (status === '') return ''
      const action = status ? '' : `
        <div class="callout-actions">
          <button type="button" class="btn sm primary" data-runtime="${esc(id)}" data-unavailable="${unavailable}"${disabled ? ' disabled' : ''}>
            ${icons.download}<span>${tx('Install {0}', label)}</span>
          </button>
        </div>`
      return `
        <div class="callout" role="note">
          <div class="callout-body">
            <span class="callout-icon">${icons.info}</span>
            <p class="callout-text">${status ?? tx('Install {0} to use this option.', label)}</p>
          </div>
          ${action}
        </div>`
    })
    .join('')
}

export { renderDlssRuntimeCallouts }

export function renderPresetRow(): string {
  const presets = graphicsPresets()
  const current = presets.find(matchesPreset)
  const history = presetHistory(current?.id)
  const reset = presets.find(item => item.id === history?.id) ?? presets.find(item => item.id === 'balanced')!
  const pending = state.hardwarePending || !state.settingsLoaded
  const buttons = presets.map(item => `<button type="button" class="seg-btn" role="radio" id="graphics-${item.id}"
    data-action="graphics-preset" data-profile="${item.id}" title="${tx(item.hint)}" aria-checked="${item === current}"
    tabindex="${item === (current ?? reset) ? 0 : -1}"${pending ? ' disabled' : ''}>${tx(item.label)}</button>`).join('')
  return `<div class="setting-row" data-row-key="preset">
    <div class="setting-info"><span class="setting-label">${tx('Quality preset')}</span></div>
    <div class="setting-control-cell">
      ${history?.undo && !history.undo.launch.console ? `<button type="button" class="link-btn" data-action="undo-preset">${tx('Undo')}</button>` : ''}
      <button class="revert-btn" data-action="graphics-preset" data-profile="balanced"${pending ? ' disabled' : ''}>${tx('Default')}</button>
      <div class="segmented" role="radiogroup" aria-label="${tx('Quality preset')}">${buttons}</div>
    </div></div>`
}
