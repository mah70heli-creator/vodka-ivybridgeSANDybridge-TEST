import type { Hardware, Package } from './types'

export function vendor(gpu?: Hardware): 'nvidia' | 'amd' | 'intel' | 'unknown' {
  switch (gpu?.vendorId) {
    case 0x10de: return 'nvidia'
    case 0x1002: return 'amd'
    case 0x8086: return 'intel'
  }
  const name = gpu?.gpu ?? ''
  if (/nvidia|geforce|rtx|gtx/i.test(name)) return 'nvidia'
  if (/amd|radeon/i.test(name)) return 'amd'
  if (/intel|\barc\b/i.test(name)) return 'intel'
  return 'unknown'
}

// The provider describes which DLSS stack the selection needs, even before installation.
export function frameGenProvider(arch: string | undefined, int8: boolean, multiplier: string,
  generator = 'dlss'): 'native' | 'unlocker' | 'int8' | 'none' {
  if (!['default', 'dlss'].includes(generator) || !['2x', '3x', '4x'].includes(multiplier)) return 'none'
  switch (arch) {
    case 'blackwell': case 'rtx50': return 'native'
    case 'ada': case 'rtx40': return multiplier === '2x' ? 'native' : 'unlocker'
    case 'ampere': case 'rtx30':
    case 'turing': case 'rtx20': return int8 ? 'int8' : 'unlocker'
    default: return 'none'
  }
}

// The DLSS frame generation hook a launch loads. RTX 20/30 get it even while frame generation is
// off or FSR generates, so F10 can switch DLSS on live. XeSS keeps it out. openNR pauses with the
// unlocker, so with openNR on the unlocker loads only for a saved DLSS frame generation choice.
// 'unlocker' still needs the player's opt-in. Keep in step with dlss_fg_runtime in the launcher backend.
export function launchHook(arch: string | undefined, int8: boolean, multiplier: string, generator = 'dlss',
  neuralRendering = false): 'unlocker' | 'int8' | 'none' {
  const provider = frameGenProvider(arch, int8, multiplier, generator)
  if (provider === 'unlocker' || provider === 'int8') return provider
  const xess = generator === 'xess' && ['2x', '3x', '4x'].includes(multiplier)
  if (xess || !['ampere', 'rtx30', 'turing', 'rtx20'].includes(arch ?? '')) return 'none'
  if (int8) return 'int8'
  return neuralRendering ? 'none' : 'unlocker'
}

export function warnNeuralRendering(neuralRendering: boolean, provider: ReturnType<typeof frameGenProvider>,
  multiplier: string, unlocker: boolean): boolean {
  if (!neuralRendering || provider !== 'unlocker') return false
  return unlocker || multiplier === '3x' || multiplier === '4x'
}

interface Selection {
  upscaler: string
  generator: string
  generation: string
  rr: string
  int8: boolean
  unlocker: boolean
  /** The player points to an unlocker DLL of their own. */
  customUnlocker?: boolean
  neuralRendering?: boolean
  frameWarp?: string
}

export function runtimePlan(packages: Package[], gpu: Hardware | undefined, selected: Selection, agility = true) {
  if (!agility) packages = packages.filter(pkg => pkg.id !== 'agility')
  const target = vendor(gpu)
  const rtx = target === 'nvidia'
  const automatic = rtx ? 'dlss' : 'fsr'
  const provider = (value: string) =>
    value === 'default' || (!rtx && value === 'dlss') ? automatic : value
  const up = provider(selected.upscaler)
  const fg = provider(selected.generator)
  const wanted = new Set(agility ? ['agility', 'sdl'] : ['sdl'])
  if (up !== 'off') wanted.add(up)
  if (up === 'dlss') {
    if (selected.rr === 'on') wanted.add('dlss-rr')
    if (selected.int8) wanted.add('dlss-int8')
  }
  if (rtx && selected.frameWarp === 'on') wanted.add('dlss-latewarp')
  if (!['default', 'off'].includes(selected.generation)) {
    // Streamline includes the DLSS frame generator independently of the upscaler.
    wanted.add(fg === 'dlss' ? 'streamline' : fg)
  }
  // Whatever the launch loads must be installed, also when it only stands by for F10.
  const hook = rtx
    ? launchHook(gpu?.arch, selected.int8, selected.generation, fg, selected.neuralRendering) : 'none'
  if (hook === 'int8') wanted.add('streamline').add('dlss-int8')
  if (hook === 'unlocker' && selected.unlocker) {
    wanted.add('streamline')
    if (!selected.customUnlocker) wanted.add('mfg')
  }
  const recommended = packages.filter(pkg => wanted.has(pkg.id))
  const optional = packages.filter(pkg => !wanted.has(pkg.id))
  const pending = recommended.filter(pkg => pkg.status !== 'Verified')
  return { recommended, optional, pending, verified: recommended.length - pending.length }
}
