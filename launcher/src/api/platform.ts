import { invoke } from '@tauri-apps/api/core'
import type { Config } from '../types'

export const checkSetup = (config: Config) => invoke<string>('check_setup', { config })
export const importLauncherSettings = (accept: boolean) =>
  invoke<Config>('import_launcher_settings', { import: accept })
export const installCompiler = (consent: boolean, config?: Config) =>
  invoke<{ installed: string, recheck: { Ok: string } | { Err: string } | null }>(
    'install_compiler_ipc', { consent, config },
  )
