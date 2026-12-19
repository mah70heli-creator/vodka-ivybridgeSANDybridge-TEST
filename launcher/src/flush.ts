import { state } from './state'
import { persistBindings } from './pages/keybinds'
import { flushSettingWrites, saveConfig } from './persistence'

// A binding save can enqueue a config save when it creates bindings.ini.
// Include edits made while waiting, and stop launch/update if a write fails.
async function flushPendingWrites(): Promise<void> {
  const previousFailure = state.lastSaveFailure
  while (true) {
    if (state.colorSaveTimer !== undefined) {
      window.clearTimeout(state.colorSaveTimer)
      state.colorSaveTimer = undefined
      void saveConfig().catch(() => undefined)
    }
    if (state.bindingsSaveTimer !== undefined) void persistBindings()
    void flushSettingWrites()
    const pending = [state.configQueue, state.settingsQueue, state.bindingsQueue]
    await Promise.all(pending)
    if (pending[0] === state.configQueue && pending[1] === state.settingsQueue && pending[2] === state.bindingsQueue &&
        state.colorSaveTimer === undefined && state.bindingsSaveTimer === undefined && state.settingFlushTimer === undefined) break
  }
  if (state.lastSaveFailure && state.lastSaveFailure !== previousFailure) throw state.lastSaveFailure.error
}

export { flushPendingWrites }
