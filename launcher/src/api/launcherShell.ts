import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import type { DiagnosticStatus } from './diagnostics'

// Subscribe before bootstrap can consume the hidden owner's snapshot. Keep
// live events in order until the shell is ready, then switch to direct delivery.
export async function listenForProcessStatus(onStatus: (status: DiagnosticStatus) => void) {
  let pending: DiagnosticStatus[] | undefined = []
  await listen<DiagnosticStatus>('process-status', ({ payload }) => {
    if (pending) pending.push(payload)
    else onStatus(payload)
  })
  return (snapshot: DiagnosticStatus | null) => {
    if (!pending) return
    const events = pending
    pending = undefined
    // The snapshot can overlap events received during bootstrap. In particular,
    // never replay an older "running" snapshot over an exit.
    if (!events.length && snapshot) onStatus(snapshot)
    for (const event of events) onStatus(event)
  }
}

// Mix into Config. Persist changes through the usual save_config queue.
export interface WindowPreference {
  rememberWindowState: boolean
}

export type CreateShortcutResult = 'created' | 'updated'
export type RemoveShortcutResult = 'removed' | 'absent'

export function createDesktopShortcut(): Promise<CreateShortcutResult> {
  return invoke<CreateShortcutResult>('create_desktop_shortcut')
}

export function removeDesktopShortcut(): Promise<RemoveShortcutResult> {
  return invoke<RemoveShortcutResult>('remove_desktop_shortcut')
}
