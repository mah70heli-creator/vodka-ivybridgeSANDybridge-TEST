import { icons } from '../controls'
import { t } from '../i18n'
import { type PagefilePreview, type DxrPreview, type SetupCheck, type SetupOutcome, type SetupPreview } from '../types'
import { esc } from '../ui'

// Reviewed PC Setup changes: an exact preview first, then one Windows
// prompt, then a calm result. Nothing here builds the change itself; the
// backend computes it and accepts only the token of the preview shown.

const tx = (source: string, ...args: (string | number)[]): string => esc(t(source, ...args))

/** Before/after entries with removed and added lines marked. */
function renderEntries(lines: string[] | null, other: string[] | null, mark: 'removed' | 'added'): string {
  if (lines === null) return `<p class="review-empty">${tx('(no value)')}</p>`
  if (!lines.length) return `<p class="review-empty">${tx('(no pagefile)')}</p>`
  const sign = mark === 'added' ? '+' : '−'
  return `<ul class="review-lines">${lines.map(line => {
    const changed = !(other ?? []).some(entry => entry.toLowerCase() === line.toLowerCase())
    const label = changed ? (mark === 'added' ? t('Added') : t('Removed')) : ''
    return `<li${changed ? ` class="review-${mark}"` : ''}><span class="review-sign" aria-hidden="true">${changed ? sign : ''}</span><bdi dir="ltr">${esc(line)}</bdi>${changed ? `<span class="visually-hidden"> (${esc(label)})</span>` : ''}</li>`
  }).join('')}</ul>`
}

function renderFacts(points: string[]): string {
  return `<ul class="review-facts">${points.join('')}</ul>`
}

const fact = (icon: string, text: string): string => `<li>${icon}<span>${text}</span></li>`

function pagefileBody(preview: PagefilePreview): { heading: string, body: string, action: string } {
  const restore = preview.kind === 'restore'
  const heading = restore ? t('Restore your previous pagefile settings')
    : preview.kind === 'convert' ? t('Let Windows manage the pagefile on {0}', preview.target)
      : t('Add a pagefile on {0}', preview.target)
  const intro = restore ? tx('This puts back the exact pagefile settings VODKA saved before its change.')
    : preview.kind === 'convert' ? tx('Windows will manage the size of the pagefile on {0} instead of keeping it fixed. Your other pagefile settings stay exactly as they are.', preview.target)
      : tx('Windows will manage a new pagefile on {0} ({1} GB free) and grow it when the game needs more memory. Your other pagefile settings stay exactly as they are.', preview.target, preview.targetFreeGb ?? '?')
  const notes: string[] = []
  if (preview.notes.includes('stillGrows')) notes.push(`<p class="review-note">${tx('The existing pagefile can still grow where it is. This adds room on another drive.')}</p>`)
  if (preview.notes.includes('windowsDrive')) notes.push(`<p class="review-note">${tx('Windows saves crash reports only with a pagefile on the Windows drive. Add one there too if you need them.')}</p>`)
  const body = `
    <p>${intro}</p>
    <div class="review-diff">
      <section aria-label="${tx('Before')}"><h3>${tx('Before')}</h3>${renderEntries(preview.before, preview.after, 'removed')}</section>
      <section aria-label="${tx('After')}"><h3>${tx('After')}</h3>${renderEntries(preview.after, preview.before, 'added')}</section>
    </div>
    <p class="review-caption">${tx('Windows pagefile entries (drive, starting size and maximum in MB; 0 0 means Windows manages the size).')}</p>
    ${notes.join('')}
    ${renderFacts([
      fact(icons.setup, tx('Windows asks for administrator approval once.')),
      fact(icons.refresh, tx('Restart Windows afterwards so the change takes effect.')),
      restore ? '' : fact(icons.revert, tx('You can undo it here at any time with Restore previous.')),
    ])}`
  return { heading, body, action: restore ? t('Restore') : t('Apply change') }
}

function dxrBody(preview: DxrPreview): { heading: string, body: string, action: string } {
  const restore = preview.kind === 'restore'
  const off = preview.prior === 'localOff' ? t('Off (set on this profile)') : t('Off (inherited from the global profile)')
  const rows = [
    [t('App'), `<bdi dir="ltr">${esc(preview.app)}</bdi><small class="review-path"><bdi dir="ltr">${esc(preview.exe)}</bdi></small>`],
    [t('NVIDIA profile'), `<bdi dir="ltr">${esc(preview.profile)}</bdi>`],
    [t('DXR now'), esc(restore ? t('On (set by VODKA)') : off)],
    [t('DXR after'), esc(restore ? off : t('On, for this profile only'))],
  ]
  const body = `
    <p>${restore
      ? tx('This puts the NVIDIA DXR setting for {0} back to how it was. The game will run without ray-traced lighting again.', preview.app)
      : tx('VODKA changes one NVIDIA driver setting, for {0} only. Other games and your global NVIDIA settings stay as they are.', preview.app)}</p>
    <dl class="review-table">${rows.map(([label, value]) => `<div><dt>${esc(label)}</dt><dd>${value}</dd></div>`).join('')}</dl>
    ${renderFacts([
      fact(icons.setup, tx('Windows asks for administrator approval once.')),
      fact(icons.refresh, tx('Close the game if it is running. The change applies the next time it starts.')),
      restore ? '' : fact(icons.revert, tx('You can undo it here at any time with Restore previous.')),
    ])}`
  return {
    heading: restore ? t('Put DXR back as it was') : t('Turn DXR back on for {0}', preview.app),
    body,
    action: restore ? t('Restore') : t('Turn on DXR'),
  }
}

/** Shows the preview and resolves true only on an explicit Apply. */
export function confirmSetupPreview(id: string, preview: SetupPreview): Promise<boolean> {
  const { heading, body, action } = id === 'dxr' ? dxrBody(preview as DxrPreview) : pagefileBody(preview as PagefilePreview)
  const dialog = document.createElement('dialog')
  dialog.className = 'setup-review'
  dialog.setAttribute('aria-labelledby', 'setup-review-heading')
  dialog.setAttribute('aria-describedby', 'setup-review-body')
  dialog.innerHTML = `
    <h2 id="setup-review-heading">${esc(heading)}</h2>
    <div id="setup-review-body">${body}</div>
    <form method="dialog" class="version-actions">
      <button class="btn sm" value="cancel" autofocus>${tx('Cancel')}</button>
      <button class="btn sm primary" value="confirm">${esc(action)}</button>
    </form>`
  // Ignore a held Enter so one key press can never confirm twice.
  dialog.onkeydown = event => {
    if (event.repeat && (event.key === 'Enter' || event.key === ' ')) event.preventDefault()
  }
  document.body.append(dialog)
  return new Promise(resolve => {
    dialog.addEventListener('close', () => {
      dialog.remove()
      resolve(dialog.returnValue === 'confirm')
    }, { once: true })
    dialog.showModal()
  })
}

/** The message for an outcome, and whether it is an error. Cancel is neutral. */
export function setupOutcomeText(id: string, restore: boolean, result: SetupOutcome): { text: string, error: boolean } {
  const code = result.code == null ? '' : String(result.code)
  const pagefile = id === 'pagefile'
  switch (result.outcome) {
    case 'configured':
      return { text: pagefile ? t('Pagefile configured. Restart Windows to apply it.') : t('DXR turned on for this app. It applies the next time the game starts.'), error: false }
    case 'restored':
      return { text: pagefile ? t('Previous pagefile settings restored. Restart Windows to apply them.') : t('DXR setting restored. It applies the next time the game starts.'), error: false }
    case 'cancelled':
      return { text: t('Nothing was changed. The Windows prompt was canceled.'), error: false }
    case 'stale':
    // The helper found no valid single-use approval for this preview.
    case 'notApproved':
      return { text: t('Something changed since the preview, so nothing was changed. Review it again.'), error: true }
    // Another administrator step held the PC Setup lock for too long.
    case 'busy':
      return { text: t('Another launcher operation is in progress'), error: true }
    case 'conflict':
      return { text: t('The setting was changed outside VODKA, so nothing was changed. Check it by hand.'), error: true }
    case 'outstanding':
      return { text: t('An earlier VODKA change is still in place. Restore it first.'), error: true }
    case 'nothingToRestore':
      return { text: t('There is nothing to restore.'), error: false }
    case 'backupFailed':
      return { text: t('Could not save a restore point, so nothing was changed.'), error: true }
    case 'denied':
      return { text: t('Windows denied administrator access. Nothing was changed.'), error: true }
    case 'writeFailed':
      return { text: t('Windows refused the change. Nothing was changed.'), error: true }
    case 'readFailed':
      return { text: t('The current setting could not be read, so nothing was changed.'), error: true }
    case 'verifyFailed':
    case 'verifyUnknown':
      return { text: restore ? t('The restore could not be confirmed. Check the setting by hand before playing.')
        : t('The change was saved but could not be confirmed. Recheck, or use Restore previous.'), error: true }
    case 'timeout':
      return { text: t('The administrator step did not answer in time. Recheck before trying again.'), error: true }
    default:
      return { text: t('The change could not be started (error {0}). Nothing was changed.', code || '?'), error: true }
  }
}

/** Manual steps for rows VODKA does not change itself. */
const guides: Record<string, { intro?: string, steps: string[] }> = {
  'pagefile-manual': {
    steps: [
      'Press Windows + R, type SystemPropertiesPerformance and press Enter.',
      'Open the Advanced tab and click Change under Virtual memory.',
      'Choose a drive with plenty of free space, select System managed size, then click Set and OK.',
      'Restart Windows, then press Recheck all.',
    ],
  },
  'pagefile-no-drive': {
    intro: 'No drive has enough free space for VODKA to add a pagefile safely (about 30 GB). Free up space and press Recheck all, or set it by hand:',
    steps: [
      'Press Windows + R, type SystemPropertiesPerformance and press Enter.',
      'Open the Advanced tab and click Change under Virtual memory.',
      'Choose a drive with plenty of free space, select System managed size, then click Set and OK.',
      'Restart Windows, then press Recheck all.',
    ],
  },
  'dxr-recheck': {
    steps: [
      'Install the latest graphics driver and restart Windows.',
      'Press Recheck all.',
      'If it still cannot be checked, include launcher.log when you report the problem.',
    ],
  },
  'dxr-driver': {
    steps: [
      'Install the latest graphics driver.',
      'In Windows Settings, open System, Display, Graphics and set vodka.exe to High performance.',
      'Restart VODKA and press Recheck all.',
    ],
  },
  'dxr-nvidia-manual': {
    intro: 'VODKA only changes this itself when vodka.exe has an NVIDIA profile of its own. To change it by hand:',
    steps: [
      'Open NVIDIA Profile Inspector and select the profile that contains vodka.exe.',
      'Find the setting DXR (ID 0x00DE429A) and note its current value so you can put it back later.',
      'Set it to enabled (1) for that profile only and click Apply changes.',
      'Close VODKA completely, start it again and press Recheck all.',
    ],
  },
}

export function renderSetupGuide(check: SetupCheck): string {
  const guide = check.guide ? guides[check.guide] : undefined
  if (!guide) return ''
  return `<details class="setup-guide">
    <summary>${icons.info}<span>${tx('How to fix it yourself')}</span></summary>
    ${guide.intro ? `<p>${tx(guide.intro)}</p>` : ''}
    <ol>${guide.steps.map(step => `<li>${tx(step)}</li>`).join('')}</ol>
  </details>`
}

export const SETUP_GUIDE_KEYS = Object.keys(guides)
export const SETUP_GUIDE_STRINGS = Object.values(guides).flatMap(guide => [...(guide.intro ? [guide.intro] : []), ...guide.steps])
