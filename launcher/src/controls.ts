import type { Definition, Hardware, LaunchOptions, PathCheckState, Paths, ProcessKind, SettingsTab } from './types'

const requiredPaths: Record<ProcessKind, (keyof Paths)[]> = {
  play: ['gameDir', 'larpExe', 'dataDir', 'cacheDir'],
  shaders: ['gameDir', 'larpExe', 'cacheDir'],
  profile: ['larpExe'],
}

export function pathsReady(kind: ProcessKind, states: Record<keyof Paths, PathCheckState>): boolean {
  return requiredPaths[kind].every(key => states[key].state === 'ok')
}

export interface PathFieldMeta {
  key: keyof Paths
  label: string
  shortLabel: string
  optional?: boolean
  advanced?: boolean
  ext?: string
  help: string
}

export const pathFields: PathFieldMeta[] = [
  {
    key: 'gameDir',
    label: 'Game Folder',
    shortLabel: 'Game',
    help: 'Folder containing game_scarlett_master.exe',
  },
  {
    key: 'larpExe',
    label: 'VODKA core',
    shortLabel: 'VODKA core',
    ext: 'exe',
    help: 'Path to the VODKA core',
  },
  {
    key: 'dataDir',
    label: 'Data Directory',
    shortLabel: 'Data',
    help: 'Saves and settings.ini',
  },
  {
    key: 'cacheDir',
    label: 'Shader Cache Directory',
    shortLabel: 'Cache',
    help: 'Compiled shaders and pipeline cache',
  },
  {
    key: 'bindings',
    label: 'Mouse & Keyboard Bindings',
    shortLabel: 'Bindings',
    optional: true,
    ext: 'ini',
    help: 'Optional custom bindings.ini file',
  },
  {
    key: 'shaderReplace',
    label: 'Shader Replacements Folder',
    shortLabel: 'Shaders',
    optional: true,
    advanced: true,
    help: 'Leave blank to use bundled shader-replace/',
  },
]

export type LaunchControlType = 'segmented' | 'select' | 'toggle' | 'integer' | 'decimal' | 'dll'

export interface LaunchFieldMeta {
  key: keyof LaunchOptions
  label: string
  description: string
  control: LaunchControlType
  choices?: [string, string][]
  placeholder?: string
  unit?: string
  min?: number
  max?: number
}

const pairChoices = (...values: string[]): [string, string][] => values.map(v => [v, v])

export const launchFields: LaunchFieldMeta[] = [
  {
    key: 'console',
    label: 'Console profile',
    description: 'Series S saves VRAM. Series X adds detail. PS5 Pro maxes visuals (12 GB+ VRAM).',
    control: 'segmented',
    choices: [
      ['series-s', 'Series S'],
      ['series-x', 'Series X'],
      ['ps5-pro', 'PS5 Pro'],
    ],
  },
  {
    key: 'useMfgUnlocker',
    label: 'Frame generation unlocker',
    description: 'Enables DLSS Frame Generation on RTX 20/30 when DLSS INT8 is off and unlocks 3×/4× Multi Frame Generation on RTX 40. RTX 40 at 2× and all RTX 50 modes work without it.',
    control: 'toggle',
  },
  {
    key: 'perfOverlay',
    label: 'Performance overlay',
    description: 'Press F9 to cycle through the compact overlay, the full overlay with a frame time graph, and Off.',
    control: 'toggle',
  },
  {
    key: 'hidePipelineBanner',
    label: 'Hide shader progress',
    description: 'Hides the on-screen shader loading bar.',
    control: 'toggle',
  },
  {
    key: 'dsInput',
    label: 'PlayStation input',
    description: 'Auto works for most pads. Try SDL if yours is not detected.',
    control: 'select',
    choices: [
      ['auto', 'Auto'],
      ['native', 'Native input'],
      ['sdl', 'SDL'],
    ],
  },
  {
    key: 'dsTriggers',
    label: 'DualSense Adaptive Triggers',
    description: '',
    control: 'toggle',
  },
  {
    key: 'dsTriggerStrength',
    label: 'Trigger Strength',
    description: '',
    control: 'select',
    choices: [
      ['strong', 'Strong (PS5)'],
      ['medium', 'Medium'],
      ['weak', 'Weak'],
      ['off', 'Off'],
    ],
  },
  {
    key: 'dsLightbar',
    label: 'Light Bar',
    description: '',
    control: 'select',
    choices: [
      ['dynamic', 'Dynamic (game)'],
      ['off', 'Off'],
      ['blue', 'Blue'],
      ['red', 'Red'],
      ['amber', 'Amber'],
      ['magenta', 'Magenta'],
      ['white', 'White'],
    ],
  },
  {
    key: 'dsHaptics',
    label: 'DualSense Haptics (USB)',
    description: 'Connect by USB for detailed vibration effects.',
    control: 'toggle',
  },
  {
    key: 'ultrawide',
    label: 'Ultrawide',
    description: '',
    control: 'toggle',
  },
  {
    key: 'allowTearing',
    label: 'Allow tearing',
    description: 'Lower input lag. Turn off if the screen tears.',
    control: 'toggle',
  },
  {
    key: 'vsync',
    label: 'VSync',
    description: 'Prevents screen tearing but can add input delay.',
    control: 'toggle',
  },
  {
    key: 'gameLanguage',
    label: 'Game Language',
    description: '',
    control: 'select',
    choices: [
      ['auto', 'System Default'],
      ['en-US', 'English'],
      ['fr-FR', 'Français'],
      ['de-DE', 'Deutsch'],
      ['it-IT', 'Italiano'],
      ['es-ES', 'Español (España)'],
      ['es-MX', 'Español (Latinoamérica)'],
      ['pt-BR', 'Português (Brasil)'],
      ['pt-PT', 'Português (Portugal)'],
      ['ru-RU', 'Русский'],
      ['pl-PL', 'Polski'],
      ['ko-KR', '한국어'],
      ['zh-CN', '简体中文'],
      ['zh-TW', '繁體中文'],
    ],
  },
  {
    key: 'autoRuntimes',
    label: 'Install runtimes automatically',
    description: 'Downloads the components your GPU and settings need, such as DLSS or FSR Frame Generation, before you play.',
    control: 'toggle',
  },
  {
    key: 'autoMinimize',
    label: 'Minimize Launcher While Playing',
    description: 'Restores the launcher when you quit the game.',
    control: 'toggle',
  },
  {
    key: 'skipIntro',
    label: 'Skip Intro Movies',
    description: '',
    control: 'toggle',
  },
  {
    key: 'weatherFix',
    label: 'Dynamic Weather Fix (Experimental)',
    description: 'Try this if the weather stops changing.',
    control: 'toggle',
  },
  {
    key: 'rainFix',
    label: 'Rain Fix (Experimental)',
    description: 'Restores missing rain in free roam without changing mission weather.',
    control: 'toggle',
  },
  {
    key: 'asyncCompute',
    label: 'Async Compute Queue',
    description: 'Boosts GPU performance. Turn off if your driver crashes.',
    control: 'toggle',
  },
  {
    key: 'prepareMode',
    label: 'Shader preparation',
    description: 'Full prevents stutter best. Balanced is quicker. Fast skips ahead with more stutter.',
    control: 'select',
    choices: [['full', 'Full'], ['balanced', 'Balanced'], ['fast', 'Fast']],
  },
  {
    key: 'gpuCrashDiagnostics',
    label: 'GPU crash details',
    description: 'Logs extra crash info for bug reports. Slightly lowers FPS.',
    control: 'toggle',
  },
  {
    key: 'lazyPipelines',
    label: 'Lazy Pipeline Compilation',
    description: 'Starts faster, but new areas stutter the first time.',
    control: 'toggle',
  },
  {
    key: 'subrenderWorkers',
    label: 'Rendering threads',
    description: 'CPU threads for rendering. Leave on Auto unless testing.',
    control: 'select',
    choices: [['0', 'Auto'], ...pairChoices('5', '6', '7', '8')],
  },
  {
    key: 'dlssPreset',
    label: 'DLSS model preset',
    description: 'Changes how DLSS rebuilds the image. Leave on Auto if unsure.',
    control: 'select',
    choices: [['default', 'Default (K)'], ...pairChoices('M', 'L', 'K', 'J', 'E', 'D', 'C', 'B', 'A')],
  },
  {
    key: 'dlssInt8',
    label: 'DLSS INT8 Acceleration (RTX 20/30)',
    description: 'Speeds up DLSS on RTX 20/30 and provides DLSS Frame Generation directly without MFG Unlocker.',
    control: 'select',
    choices: [
      ['off', 'Off (Stock FP16)'],
      ['auto-precision', 'Auto · Precision (INT8)'],
      ['auto-performance', 'Auto · Performance (INT8 2:4)'],
      ['m-int8', 'Preset M · Precision (INT8)'],
      ['m-perf', 'Preset M · Performance (INT8 2:4)'],
      ['l-int8', 'Preset L · Precision (INT8)'],
      ['l-perf', 'Preset L · Performance (INT8 2:4)'],
    ],
  },
  {
    key: 'mipBias',
    label: 'Texture Mip Bias',
    description: "Negative values (-0.5 to -1.0) sharpen textures. Too low causes shimmer.",
    control: 'decimal',
    placeholder: 'Default (off)',
  },
  {
    key: 'streamBudget',
    label: 'Stream Budget',
    description: "Caps texture streaming memory in MB. Leave blank for best quality.",
    control: 'integer',
    min: 1,
    placeholder: 'Default',
    unit: 'MB',
  },
  {
    key: 'cardBudget',
    label: 'VRAM limit',
    description: '',
    control: 'integer',
    min: 1,
    placeholder: 'Default',
    unit: 'MB',
  },
  {
    key: 'keptMipsMb',
    label: 'Texture cache',
    description: 'Extra VRAM reserved for textures. Leave blank for Auto.',
    control: 'integer',
    min: 1,
    placeholder: 'Auto',
    unit: 'MiB',
  },
  {
    key: 'dstorageCacheGb',
    label: 'DirectStorage Cache Cap',
    description: '',
    control: 'integer',
    min: 0,
    placeholder: '256',
    unit: 'GB',
  },
  {
    key: 'mfgUnlocker',
    label: 'Custom MFG-Unlocker DLL',
    description: 'Leave blank to use the built-in file.',
    control: 'dll',
  },
  {
    key: 'ultimateEdition',
    label: 'Ultimate Edition',
    description: 'Enable if you own this edition.',
    control: 'toggle',
  },
  {
    key: 'viceCityPack',
    label: 'Vice City Pack',
    description: 'Enable if you own this pack.',
    control: 'toggle',
  },
]

export const settingsTabs: { id: SettingsTab; label: string }[] = [
  { id: 'graphics', label: 'Graphics' },
  { id: 'display', label: 'Display' },
  { id: 'controls', label: 'Controls' },
  { id: 'game', label: 'Game' },
  { id: 'launcher', label: 'Launcher' },
  { id: 'advanced', label: 'Advanced' },
]

export interface KeybindActionMeta {
  key: string
  label: string
  pad: string
  description: string
}

export interface KeybindGroupMeta {
  title: string
  collapsible?: boolean
  actions: KeybindActionMeta[]
}

export const sprintModeOptions: SegmentedOption[] = [
  { value: 'tap', label: 'Tap A' },
  { value: 'holda', label: 'Hold A' },
  { value: 'click', label: 'Click LS' },
  { value: 'hold', label: 'Hold LS' },
]

export const promptStyleOptions: SegmentedOption[] = [
  { value: 'auto', label: 'Auto (PC)' },
  { value: 'keys', label: 'PC Keys' },
  { value: 'xbox', label: 'Xbox' },
  { value: 'playstation', label: 'PlayStation' },
]

export const autoCenterOptions: SegmentedOption[] = [
  { value: 'auto', label: 'Auto (1.5s)' },
  { value: 'off', label: 'Off' },
  { value: 'on', label: 'Stock' },
]

// This changes how on-foot bindings are interpreted. It has no key capture.
export const autoPadLayoutControl = {
  key: 'autoPadLayout',
  label: 'Match controller layout',
  description: 'Matches keyboard keys to your in-game controller layout.',
} as const

export const keybindGroups: KeybindGroupMeta[] = [
  {
    title: 'Extra PC keys',
    actions: [
      { key: 'Headlights', label: 'Headlights', pad: 'PC key', description: 'Toggles vehicle headlights without ducking (H by default).' },
      { key: 'QuickThrow', label: 'Quick throw / Detonate', pad: 'PC key', description: 'Throws equipped throwable while aiming and detonates explosives (G by default).' },
      { key: 'SwitchShoulder', label: 'Switch shoulder', pad: 'PC key', description: 'Swaps left/right aiming shoulder without jumping (X by default).' },
      { key: 'Dive', label: 'Dive underwater', pad: 'PC key', description: 'Dives underwater while swimming (Ctrl by default).' },
      { key: 'VehicleAim', label: 'Aim from vehicle', pad: 'PC key', description: 'Aims from cars and boats without braking or opening the Weapon Wheel (RMB by default).' },
      { key: 'Focus', label: 'Focus / Special ability', pad: 'LS+RS', description: 'Single-button Focus / Special trigger (CapsLock or Mouse4 by default).' },
    ],
  },
  {
    title: 'Vehicles and aircraft',
    actions: [
      { key: 'Horn', label: 'Horn', pad: 'LS', description: '' },
      { key: 'Handbrake', label: 'Handbrake', pad: 'Car A', description: 'Car handbrake while driving; Space stays Jump on foot and boats.' },
      { key: 'AircraftYawLeft', label: 'Aircraft yaw left', pad: 'Air X', description: 'Rudder yaw left while flying planes, helicopters, or blimps (Q by default).' },
      { key: 'AircraftYawRight', label: 'Aircraft yaw right', pad: 'Air B', description: 'Rudder yaw right while flying planes, helicopters, or blimps (E by default).' },
      { key: 'AircraftPitchForward', label: 'Aircraft pitch forward', pad: 'LS Up', description: 'Lower the nose. Bind both pitch directions to use forward/back for throttle.' },
      { key: 'AircraftPitchBack', label: 'Aircraft pitch back', pad: 'LS Down', description: 'Raise the nose. Clear either pitch direction to restore forward/back for pitch.' },
      { key: 'AircraftGear', label: 'Landing gear', pad: 'LS', description: 'Toggle landing gear while piloting. This key takes priority over Quick Throw.' },
    ],
  },
  {
    title: 'Movement and sprint',
    actions: [
      { key: 'MoveUp', label: 'Move forward / Accelerate', pad: 'LS Up', description: '' },
      { key: 'MoveDown', label: 'Move backward / Brake', pad: 'LS Down', description: '' },
      { key: 'MoveLeft', label: 'Move left / Steer left', pad: 'LS Left', description: '' },
      { key: 'MoveRight', label: 'Move right / Steer right', pad: 'LS Right', description: '' },
      { key: 'Sprint', label: 'Auto-sprint (optional)', pad: 'Sprint', description: '' },
    ],
  },
  {
    title: 'Combat and actions',
    actions: [
      { key: 'RT', label: 'Fire / Attack', pad: 'RT', description: 'Fire or accelerate. Hold O (+ 9/0) for partial trigger pressure.' },
      { key: 'LT', label: 'Aim / Brake', pad: 'LT', description: 'Aim or brake. Hold U (+ 7/8) for partial trigger pressure.' },
      { key: 'A', label: 'Run / Sprint / Confirm', pad: 'A', description: 'Shift sprints. Enter confirms menus.' },
      { key: 'B', label: 'Reload / Cancel / Melee', pad: 'B', description: '' },
      { key: 'X', label: 'Jump / Climb / Boat jump', pad: 'X', description: '' },
      { key: 'Y', label: 'Enter / Exit vehicle', pad: 'Y', description: '' },
      { key: 'LB', label: 'Weapon wheel', pad: 'LB', description: 'Hold Tab for Weapon Wheel (mouse selects; scroll cycles items).' },
      { key: 'RB', label: 'Take cover / Fire from vehicle', pad: 'RB', description: '' },
      { key: 'LS', label: 'Crouch / Gear', pad: 'LS', description: 'Ctrl and Shift only lean while driving.' },
      { key: 'RS', label: 'Look behind', pad: 'RS', description: 'Look behind on foot and in vehicles (C or Middle Click).' },
    ],
  },
  {
    title: 'Phone and menus',
    actions: [
      { key: 'Menu', label: 'Pause menu', pad: 'Menu', description: '' },
      { key: 'View', label: 'Map / View', pad: 'View', description: 'Opens the map. Hold D-Pad Down + Space to cycle cameras.' },
      { key: 'DpadUp', label: 'D-Pad Up / Phone', pad: 'D-Up', description: 'Opens phone / navigates up.' },
      { key: 'DpadDown', label: 'D-Pad Down', pad: 'D-Down', description: 'Hold for Quick Navigation. Press Space while holding to cycle cameras.' },
      { key: 'DpadLeft', label: 'D-Pad Left', pad: 'D-Left', description: 'Left contextual action / radio.' },
      { key: 'DpadRight', label: 'Interact / D-Pad Right', pad: 'D-Right', description: 'Context interact, partner menu, and headlights fallback (E or Right).' },
    ],
  },
  {
    title: 'Minigame right stick controls',
    collapsible: true,
    actions: [
      { key: 'RightStickMouse', label: 'Hold for Mouse Right-Stick', pad: '360\u00b0 RS', description: 'Hold to steer the right stick with mouse during minigames.' },
      { key: 'LookUp', label: 'Right stick up', pad: 'RS Up', description: 'Keyboard Right Stick up fallback (I by default).' },
      { key: 'LookDown', label: 'Right stick down', pad: 'RS Down', description: 'Keyboard Right Stick down fallback (K by default).' },
      { key: 'LookLeft', label: 'Right stick left', pad: 'RS Left', description: 'Keyboard Right Stick left fallback (J by default).' },
      { key: 'LookRight', label: 'Right stick right', pad: 'RS Right', description: 'Keyboard Right Stick right fallback (L by default).' },
    ],
  },
]

/** Display settings, including the in-game overlay. */
export const graphicsTabFields: string[] = [
  'console',
  'display_mode',
  'hdr',
  'hdr_peak_brightness',
  'hdr_black_level',
  'hdr_brightness',
  'hdr_paper_white',
  'resolution',
  'ultrawide',
  'allowTearing',
  'vsync',
  'frame_rate',
  'gamma',
  'perfOverlay',
  'panel_scale',
  'perf_alerts',
  'hidePipelineBanner',
]

/** HDR picture sliders, used only while HDR10 is on. The first and last are in nits. */
export const hdrSliderFields: string[] = ['hdr_peak_brightness', 'hdr_black_level', 'hdr_brightness', 'hdr_paper_white']

/** Controller settings. */
export const dualsenseFields: string[] = ['dsInput', 'dsTriggers', 'dsTriggerStrength', 'dsLightbar', 'dsHaptics']

/** Response of each controller stick (applied live). */
export const stickFields: string[] = [
  'left_stick_sensitivity',
  'left_stick_curve',
  'right_stick_sensitivity',
  'right_stick_curve',
]

/** Screen effects and camera settings. */
export const postfxFields: string[] = [
  'motion_blur',
  'depth_of_field',
  'vignette',
  'aim_vignette',
  'dark_edges',
  'heat_haze',
  'first_person',
  'first_person_fov',
]

/** World detail & population: lower to cut CPU load in the city (applied live). */
export const worldFields: string[] = ['texture_detail', 'draw_scale', 'crowd_density', 'traffic_density']

/** Dedicated Upscaling & Frame Gen tab fields. */
export const upscalingTabFields: string[] = [
  'upscaler',
  'upscaler_mode',
  'ray_reconstruction',
  'neural_rendering',
  'neural_rendering_scale',
  'upscaler_sharpening',
  'frame_generation',
  'frame_generator',
  'useMfgUnlocker',
  'reflex',
  'frame_warp',
  'frame_warp_reach',
]

/** Game & everyday paths tab (launch preference + core user directories). */
export const gameTabLaunchFields: string[] = ['gameLanguage', 'autoMinimize', 'skipIntro', 'weatherFix', 'rainFix']
export const gameTabPathKeys: (keyof Paths)[] = ['gameDir', 'larpExe', 'dataDir', 'cacheDir', 'bindings']

/** Advanced tuning fields moved cleanly out of everyday tabs. */
export const advancedEngineFields: string[] = [
  'rain_fix',
  'dlssPreset',
  'dlssInt8',
  'upscaler_sharpener',
  'asyncCompute',
  'prepareMode',
  'lazyPipelines',
  'gpuCrashDiagnostics',
  'subrenderWorkers',
  'mipBias',
  'streamBudget',
  'cardBudget',
  'keptMipsMb',
  'dstorageCacheGb',
  'scaling_mode',
  'taa',
  'motion_blur_limit',
  'motion_blur_scale',
  'sync_interval',
]

export const advancedOverrideFields: string[] = ['mfgUnlocker', 'ultimateEdition', 'viceCityPack']

/** Friendly player-facing description overrides for common settings.ini fields. */
export const friendlyDescriptions: Record<string, string> = {
  perf_alerts: 'Auto warns when memory or shader compilation slows the game. Always shows what limits FPS. F11 dismisses a warning.',
  first_person: 'First-person camera on foot and in vehicles. Press F7 to toggle.',
  first_person_fov: 'Wider or narrower camera view in first person.',
  rain_fix: 'Overrides Rain Fix live in game (Auto follows launcher).',
  display_mode: 'Press Alt+Enter to switch between windowed and borderless.',
  hdr: 'Turn on HDR in your display settings first.',
  hdr_peak_brightness: 'Set this to the peak brightness of your display.',
  hdr_black_level: 'Lower for deeper blacks, raise if shadows look crushed.',
  hdr_brightness: 'Overall brightness of the picture in HDR.',
  hdr_paper_white: 'Brightness of the HUD, menus and overlays in HDR.',
  resolution: '',
  frame_rate: '',
  upscaler: '',
  upscaler_mode: 'Higher quality looks sharper. Performance gives more FPS.',
  ray_reconstruction: 'Uses AI to make ray-traced reflections and shadows cleaner.',
  neural_rendering: 'Experimental AI lighting boost for RTX GPUs. Heavy on FPS and VRAM.',
  neural_rendering_scale: 'Lower values boost FPS with softer AI lighting.',
  upscaler_sharpening: '',
  upscaler_sharpener: 'RCAS looks natural, CAS (DLSS) boosts detail, NIS sharpens edges.',
  frame_generation: 'Adds extra frames for smoother motion.',
  frame_generator: 'DLSS needs an RTX card. FSR works on most GPUs.',
  reflex: 'Lowers input lag. Boost keeps GPU clocks high.',
  frame_warp: 'Experimental RTX camera warp for snappier aim. Needs an upscaler.',
  frame_warp_reach: 'Max camera shift per frame. Above 1.9 deg may blur screen edges.',
  texture_detail: 'Lower this if you run out of VRAM.',
  decoration_resolution_shift: 'Controls tattoo and decal sharpness (0 = full, 3 = 1/8). Restart required.',
  motion_blur: '',
  depth_of_field: 'Blurs objects outside the focus area.',
  vignette: 'Darkens the corners of the screen.',
  aim_vignette: 'Darkens corners when aiming or driving fast.',
  dark_edges: 'Removes dark screen borders. Turn back on if edges look blocky.',
  heat_haze: 'Adds a shimmer above hot surfaces.',
  draw_scale: 'Lower this to show fewer distant objects and improve FPS.',
  crowd_density: 'Fewer pedestrians can improve FPS in busy areas.',
  traffic_density: 'Fewer vehicles can improve FPS in busy areas.',
  panel_scale: 'Scales the F9 FPS overlay.',
  left_stick_sensitivity: 'Adjusts left stick speed. Below 100% caps movement speed.',
  left_stick_curve: 'Quadratic gives finer precision on small stick movements.',
  right_stick_sensitivity: 'Adjusts right stick speed. Below 100% caps turn speed.',
  right_stick_curve: 'Quadratic gives finer precision on small stick movements.',
  gamma: '',
  scaling_mode: 'Sets the render resolution when upscaling is off.',
  taa: 'Smooths jagged edges over several frames.',
  motion_blur_limit: '',
  motion_blur_scale: '',
  sync_interval: 'VSync frame divider (1 = full refresh rate, 2 = half).',
}

export const decorationResolution = {
  label: 'Decoration texture resolution',
  choices: {
    '0': '0 (Full resolution)',
    '1': '1 (Half)',
    '2': '2 (Quarter)',
    '3': '3 (One eighth)',
  } as Record<string, string>,
}

export interface SegmentedOption {
  value: string
  label: string
  matches?: string[]
  disabled?: boolean
  title?: string
}

// These settings present "default" and "off" as one position.
// Keep their distinct write values. Other off/on definitions also expose Auto.
export const titleSwitchOff: Partial<Record<string, string>> = {
  hdr: 'default',
  first_person: 'off',
  ray_reconstruction: 'off',
  neural_rendering: 'off',
  frame_warp: 'off',
}

export const automaticSwitchOptions: SegmentedOption[] = [
  { value: 'default', label: 'Auto' },
  { value: 'off', label: 'Off' },
  { value: 'on', label: 'On' },
]

const stickCurveOptions: SegmentedOption[] = [
  { value: 'default', label: 'Linear', matches: ['default', 'linear'] },
  { value: 'quadratic', label: 'Quadratic' },
]

export const segmentedTitleControls: Record<string, SegmentedOption[]> = {
  left_stick_curve: stickCurveOptions,
  right_stick_curve: stickCurveOptions,
  display_mode: [
    { value: 'default', label: 'Borderless', matches: ['default', 'borderless'] },
    { value: 'windowed', label: 'Windowed' },
  ],
  frame_rate: [
    { value: 'default', label: 'Auto' },
    { value: '20', label: '20' },
    { value: '30', label: '30' },
    { value: '40', label: '40' },
    { value: '60', label: '60' },
    { value: '120', label: '120' },
  ],
  perf_alerts: [
    { value: 'auto', label: 'Auto', matches: ['default', 'auto'] },
    { value: 'always', label: 'Always' },
    { value: 'off', label: 'Off' },
  ],
  upscaler: [
    { value: 'default', label: 'Auto' },
    { value: 'off', label: 'Game Default (TAAU)' },
    { value: 'dlss', label: 'DLSS' },
    { value: 'fsr', label: 'FSR' },
    { value: 'xess', label: 'XeSS' },
  ],
  neural_rendering_scale: [
    { value: 'default', label: '100%', matches: ['default', '100%'] },
    { value: '75%', label: '75%' },
    { value: '50%', label: '50%' },
    { value: '25%', label: '25%' },
  ],
  upscaler_sharpener: [
    { value: 'default', label: 'RCAS', matches: ['default', 'rcas'] },
    { value: 'cas', label: 'CAS' },
    { value: 'nis', label: 'NIS' },
  ],
  frame_generation: [
    { value: 'default', label: 'Off', matches: ['default', 'off'] },
    { value: '2x', label: '2×' },
    { value: '3x', label: '3×' },
    { value: '4x', label: '4×' },
  ],
  frame_generator: [
    { value: 'default', label: 'Auto' },
    { value: 'dlss', label: 'DLSS' },
    { value: 'fsr', label: 'FSR' },
    { value: 'xess', label: 'XeSS' },
  ],
  reflex: [
    { value: 'default', label: 'Auto' },
    { value: 'off', label: 'Off' },
    { value: 'on', label: 'On' },
    { value: 'boost', label: 'Boost' },
  ],
  texture_detail: [
    { value: 'default', label: 'Full', matches: ['default', 'full'] },
    { value: '1 level down', label: 'Half' },
    { value: '2 levels down', label: 'Quarter' },
  ],
  taa: [
    { value: 'default', label: 'Auto' },
    { value: '0', label: 'Off' },
    { value: '1', label: 'On' },
    { value: '2', label: 'On (alternate)' },
  ],
  motion_blur: automaticSwitchOptions,
}

export function isBinarySwitchDef(def: Definition): boolean {
  return def.choices.length === 2 && def.choices[0] === 'off' && def.choices[1] === 'on'
}

export function advancedGroup({ key }: Definition): string {
  if (key.includes('shadow') || key.startsWith('rt_') || key === 'bvh_quality') return 'Shadows and ray tracing'
  if (
    /(lighting|illumination|transmission|subsurface|volumetrics|lens_flares|timecycle)/.test(key) &&
    !key.startsWith('water_')
  ) {
    return 'Lighting and fog'
  }
  if (/(water|mirror|reflection|ssro)/.test(key)) return 'Water and reflections'
  if (key.startsWith('vehicle_') || key.startsWith('ped_')) return 'World, vehicles and people'
  if (/(lod|texture|tex_|mip|cull|imposter)/.test(key) && !key.startsWith('weapon_')) return 'Textures and distance'
  return 'World, vehicles and people'
}

export const advancedGroups = [
  'Shadows and ray tracing',
  'Lighting and fog',
  'Water and reflections',
  'Textures and distance',
  'World, vehicles and people',
]

export const runtimeHighlights: Record<string, string> = {
  agility: 'Core D3D12',
  sdl: 'Window & Input',
  dlss: 'RTX Upscaling',
  'dlss-rr': 'RTX Ray Reconstruction',
  'dlss-latewarp': 'RTX Reflex 2 Frame Warp',
  'dlss-int8': 'RTX 20/30 INT8 Acceleration',
  fsr: 'Universal FSR',
  xess: 'Intel XeSS SR + FG',
  streamline: 'DLSS Frame Gen + Reflex',
  mfg: 'RTX 20/30/40 DLSS FG Unlocker',
}

/* Crisp 1.5px stroke monochrome SVG icons (100% inline, CSP 'self' compliant) */
export const icons = {
  mods: `<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M3 5.5h2.2a1.4 1.4 0 1 1 2.6 0H10v2.3a1.4 1.4 0 1 1 0 2.6V13H3V5.5Z"/></svg>`,
  setup: `<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M8 1.8 13.2 4v3.6c0 3.1-2.2 5.6-5.2 6.6-3-1-5.2-3.5-5.2-6.6V4L8 1.8Z"/><path d="m5.6 8 1.7 1.7 3.2-3.4"/></svg>`,
  brand: `<svg viewBox="588 545 360 363" aria-hidden="true"><g fill="var(--accent, #ff7412)"><mask id="h5mini" maskUnits="userSpaceOnUse" x="588" y="545" width="360" height="363"><rect x="588" y="545" width="360" height="363" fill="white"/><path fill="black" d="M622 644Q615 621 636 621H690Q708 621 715 640L766 780L825 655Q852 585 916 612Q929 619 922 632Q858 618 835 671Q882 637 907 666Q868 655 814 716Q865 681 893 696Q853 696 798 766Q830 734 875 732L818 841Q807 861 790 861H749Q721 861 708 831Z"/></mask><path mask="url(#h5mini)" d="M588 630Q588 545 673 545H863Q948 545 948 630V823Q948 908 863 908H673Q588 908 588 823Z"/></g></svg>`,
  play: `<svg viewBox="0 0 16 16" fill="currentColor" aria-hidden="true"><path d="M4.2 2.8a.6.6 0 0 1 .9-.52l8.1 4.8a.6.6 0 0 1 0 1.04l-8.1 4.8a.6.6 0 0 1-.9-.52V2.8Z"/></svg>`,
  stop: `<svg viewBox="0 0 16 16" fill="currentColor" aria-hidden="true"><rect x="3.5" y="3.5" width="9" height="9" rx="1.2"/></svg>`,
  shaders: `<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M8 2.2 13.5 5.4v5.2L8 13.8 2.5 10.6V5.4L8 2.2Z"/><path d="M2.5 5.4 8 8.6l5.5-3.2M8 8.6v5.2"/></svg>`,
  settings: `<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" aria-hidden="true"><path d="M2.5 4.2h11M2.5 8h11M2.5 11.8h11"/><circle cx="5.5" cy="4.2" r="1.5" fill="var(--bg-elevated)"/><circle cx="10.5" cy="8" r="1.5" fill="var(--bg-elevated)"/><circle cx="6.8" cy="11.8" r="1.5" fill="var(--bg-elevated)"/></svg>`,
  runtimes: `<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M8 2 13.5 5 8 8 2.5 5 8 2Z"/><path d="M2.5 8 8 11l5.5-3"/><path d="M2.5 11 8 14l5.5-3"/></svg>`,
  console: `<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect x="2" y="2.5" width="12" height="11" rx="1.8"/><path d="M4.8 6.4 7 8.4l-2.2 2M8.4 10.4h2.8"/></svg>`,
  palette: `<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" aria-hidden="true"><circle cx="8" cy="8" r="5.8"/><path d="M8 2.2a5.8 5.8 0 0 1 0 11.6V2.2Z" fill="currentColor"/></svg>`,
  search: `<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" aria-hidden="true"><circle cx="7.2" cy="7.2" r="4.5"/><path d="m10.8 10.8 2.8 2.8"/></svg>`,
  revert: `<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M4 5.5H10a3.5 3.5 0 1 1 0 7H6.5"/><path d="M6.2 3.2 3.8 5.5l2.4 2.3"/></svg>`,
  folder: `<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M2 4.2A1.2 1.2 0 0 1 3.2 3h3l1.3 1.5h5.3A1.2 1.2 0 0 1 14 5.7v6.1a1.2 1.2 0 0 1-1.2 1.2H3.2A1.2 1.2 0 0 1 2 11.8V4.2Z"/></svg>`,
  copy: `<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect x="5.5" y="5.5" width="8" height="8" rx="1.2"/><path d="M10.5 5.5V3.7A1.2 1.2 0 0 0 9.3 2.5H3.7a1.2 1.2 0 0 0-1.2 1.2v5.6a1.2 1.2 0 0 0 1.2 1.2h1.8"/></svg>`,
  check: `<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="m3.5 8.4 3 3 6-6.4"/></svg>`,
  shieldCheck: `<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M8 2 13 4v4c0 3.1-2.1 5.1-5 6-2.9-.9-5-2.9-5-6V4l5-2Z"/><path d="m5.8 8.1 1.5 1.5 3.1-3.3"/></svg>`,
  warn: `<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"><path d="M8 3v5.6"/><circle cx="8" cy="12.4" r=".5" fill="currentColor"/></svg>`,
  clock: `<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" aria-hidden="true"><circle cx="8" cy="8" r="5.7"/><path d="M8 5v3.2l2 1.3"/></svg>`,
  chevron: `<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="m4.5 6.2 3.5 3.6 3.5-3.6"/></svg>`,
  close: `<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" aria-hidden="true"><path d="m4.2 4.2 7.6 7.6M11.8 4.2l-7.6 7.6"/></svg>`,
  edit: `<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="m3 10.5-.5 3 3-.5 7.5-7.5-2.5-2.5L3 10.5Zm6-6 2.5 2.5"/></svg>`,
  trash: `<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M2.5 4.5h11M6 4.5V2.8h4v1.7m2 0-.6 8.5H4.6L4 4.5m2.5 2.5v3.5m3-3.5v3.5"/></svg>`,
  spark: `<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M8 2.2v11.6M2.2 8h11.6M4.2 4.2l7.6 7.6M11.8 4.2l-7.6 7.6"/></svg>`,
  refresh: `<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M13 8a5 5 0 1 1-1.3-3.4L13 6"/><path d="M13 2.8V6H9.8"/></svg>`,
  download: `<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M8 2.5v7.8M5 7.5 8 10.6l3-3.1M3 13h10"/></svg>`,
  upload: `<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M8 10.5V2.7M5 5.6 8 2.5l3 3.1M3 13h10"/></svg>`,
  info: `<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" aria-hidden="true"><circle cx="8" cy="8" r="5.8"/><path d="M8 7.3v3.5"/><circle cx="8" cy="5.1" r=".6" fill="currentColor" stroke="none"/></svg>`,
  arrowRight: `<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M3.5 8h9M8.8 4.2 12.5 8l-3.7 3.8"/></svg>`,
  chat: `<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M1.8 3.6A1.4 1.4 0 0 1 3.2 2.2h6.2a1.4 1.4 0 0 1 1.4 1.4v3.8a1.4 1.4 0 0 1-1.4 1.4H5.6L3.2 10.6V8.8A1.4 1.4 0 0 1 1.8 7.4V3.6Z"/><path d="M12.6 5.6h.2a1.4 1.4 0 0 1 1.4 1.4v3.6a1.4 1.4 0 0 1-1.4 1.4v1.8l-2.4-1.8H7.8a1.4 1.4 0 0 1-1.3-.9"/></svg>`,
  fluxer: `<svg viewBox="0 0 512 512" fill="none" aria-hidden="true"><path d="M256 0C397.385 0 512 114.615 512 256C512 397.385 397.385 512 256 512C114.615 512 0 397.385 0 256C0 114.615 114.615 0 256 0ZM187.53 266.057C171.987 266.057 157.206 269.562 143.187 276.571C129.321 283.581 118.044 294.781 109.359 310.171C103.743 320.3 100.041 332.574 98.2529 346.993C96.5986 360.334 107.829 371.2 121.271 371.2C135.049 371.2 145.336 359.626 148.673 346.259C150.564 338.68 153.612 332.67 157.815 328.229C165.891 319.695 176.101 315.429 188.444 315.429C196.673 315.429 204.216 317.486 211.073 321.6C217.93 325.562 226.844 332.343 237.815 341.943C254.577 356.724 269.359 367.467 282.159 374.171C294.959 380.724 309.13 384 324.673 384C340.216 384 354.997 380.495 369.016 373.486C383.035 366.476 394.387 355.276 403.073 339.886C408.811 329.718 412.521 317.389 414.202 302.899C415.745 289.597 404.498 278.857 391.106 278.857C377.243 278.858 366.904 290.561 363.218 303.927C361.421 310.442 358.706 315.952 355.073 320.457C347.454 329.905 337.016 334.629 323.759 334.629C315.53 334.629 308.063 332.647 301.359 328.686C294.806 324.571 285.816 317.714 274.387 308.114C257.473 293.943 242.615 283.429 229.815 276.571C217.168 269.562 203.073 266.057 187.53 266.057ZM187.53 128C171.987 128 157.206 131.505 143.187 138.514C129.321 145.524 118.044 156.724 109.359 172.114C103.743 182.243 100.041 194.517 98.2529 208.935C96.5985 222.276 107.829 233.142 121.271 233.143C135.049 233.143 145.336 221.569 148.673 208.202C150.564 200.623 153.612 194.613 157.815 190.171C165.891 181.638 176.101 177.371 188.444 177.371C196.673 177.371 204.216 179.429 211.073 183.543C217.93 187.505 226.844 194.286 237.815 203.886C254.577 218.667 269.359 229.41 282.159 236.114C294.959 242.667 309.13 245.943 324.673 245.943C340.216 245.943 354.997 242.438 369.016 235.429C383.035 228.419 394.387 217.219 403.073 201.829C408.811 191.661 412.521 179.332 414.202 164.842C415.745 151.539 404.498 140.8 391.106 140.8C377.243 140.8 366.904 152.504 363.218 165.87C361.421 172.385 358.706 177.895 355.073 182.4C347.454 191.848 337.016 196.571 323.759 196.571C315.53 196.571 308.063 194.59 301.359 190.629C294.806 186.514 285.816 179.657 274.387 170.057C257.473 155.886 242.615 145.371 229.815 138.514C217.168 131.505 203.073 128 187.53 128Z" fill="#FFFFFF"/></svg>`,
  kofi: `<svg viewBox="0 0 241 194" fill="none" aria-hidden="true"><path d="M96.1344 193.911C61.1312 193.911 32.6597 178.256 15.9721 149.829C1.19788 124.912 -0.00585938 97.9229 -0.00585938 67.7662C-0.00585938 49.8876 5.37293 34.3215 15.5413 22.7466C24.8861 12.1157 38.1271 5.22907 52.8317 3.35378C70.2858 1.14271 91.9848 0.958984 114.545 0.958984C151.259 0.958984 161.63 1.4088 176.075 2.85328C195.29 4.76026 211.458 11.932 222.824 23.5955C234.368 35.4428 240.469 51.2624 240.469 69.3627V72.9994C240.469 103.885 219.821 129.733 191.046 136.759C188.898 141.827 186.237 146.871 183.089 151.837L183.006 151.964C172.869 167.632 149.042 193.918 103.401 193.918H96.1281L96.1344 193.911Z" fill="#FFFFFF"/><path d="M15.1975 67.7674C15.1975 37.5285 33.3866 21.164 54.7559 18.4334C70.8987 16.387 90.906 16.1589 114.544 16.1589C151.372 16.1589 160.919 16.6151 174.559 17.9772C206.617 21.1576 225.255 40.937 225.255 69.3577V72.9941C225.255 99.3687 205.932 120.966 179.786 123.234C177.74 130.058 174.559 136.874 170.238 143.698C160.235 159.156 140.228 178.707 103.4 178.707H96.1264C66.1155 178.707 42.9277 165.751 29.0595 142.107C16.7814 121.422 15.1912 98.4563 15.1912 67.7674" fill="#202020"/><path d="M32.2469 67.9899C32.2469 97.3168 34.0654 116.184 43.6127 133.689C54.5225 153.924 74.3018 161.653 96.8117 161.653H103.857C133.411 161.653 147.736 147.329 155.693 134.829C159.558 128.462 162.966 121.417 164.784 112.547L166.147 106.864H174.332C192.521 106.864 208.208 92.09 208.208 73.2166V69.8082C208.208 48.6669 195.024 37.5228 172.058 34.7987C159.102 33.6646 151.372 33.2084 114.538 33.2084C89.7602 33.2084 72.0272 33.4364 58.6152 35.4828C39.7483 38.2134 32.2407 48.8951 32.2407 67.9899" fill="#FFFFFF"/><path d="M166.158 83.6801C166.158 86.4107 168.204 88.4572 171.841 88.4572C183.435 88.4572 189.802 81.8619 189.802 70.9523C189.802 60.0427 183.435 53.2195 171.841 53.2195C168.204 53.2195 166.158 55.2657 166.158 57.9963V83.6866V83.6801Z" fill="#202020"/><path d="M54.5321 82.3198C54.5321 95.732 62.0332 107.326 71.5807 116.424C77.9478 122.562 87.9515 128.93 94.7685 133.022C96.8147 134.157 98.8611 134.841 101.136 134.841C103.866 134.841 106.134 134.157 107.959 133.022C114.782 128.93 124.779 122.562 130.919 116.424C140.694 107.332 148.195 95.7383 148.195 82.3198C148.195 67.7673 137.286 54.8115 121.599 54.8115C112.28 54.8115 105.912 59.5882 101.136 66.1772C96.8147 59.582 90.2259 54.8115 80.9001 54.8115C64.9855 54.8115 54.5256 67.7673 54.5256 82.3198" fill="#FF5A16"/></svg>`,
  winMin: `<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" aria-hidden="true"><path d="M3.5 8.5h9"/></svg>`,
  winMax: `<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.35" aria-hidden="true"><rect x="3.5" y="3.5" width="9" height="9" rx="1"/></svg>`,
  winRestore: `<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.35" aria-hidden="true"><rect x="3.2" y="5" width="7.8" height="7.8" rx="1"/><path d="M5.5 5V3.8a1 1 0 0 1 1-1h5.8a1 1 0 0 1 1 1v5.8a1 1 0 0 1-1 1H11"/></svg>`,
  winClose: `<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.45" stroke-linecap="round" aria-hidden="true"><path d="m4 4 8 8M12 4l-8 8"/></svg>`,
}

// Mirror the title presets. Runtime eligibility also requires working DLSS and
// verified memory budgets for the output that the game actually creates.
const seriesSNative = new Set(['1280x720', '1280x800', '1664x936', '1680x1050', '1920x1080', '1920x1200', '2560x1440'])

type Display = Pick<Hardware, 'displayWidth' | 'displayHeight'>

export const resolutionChoices = [
  '3840x2400', '3840x2160', '3440x1440', '2560x1600', '2560x1440', '1920x1200',
  '1920x1080', '1680x1050', '1664x936', '1280x800', '1280x720',
]

// Same result as hardware::auto_output: Ultrawide fills the display at its own
// size, otherwise choices are ranked in descending pixel count.
export function outputSize(profile: string, resolution: string, display?: Display, ultrawide = false): string {
  if (resolution !== 'default') return resolution
  const { displayWidth: width, displayHeight: height } = display ?? {}
  const x = profile === 'series-x'
  if (width == null || height == null) return x ? '3840x2160' : '1920x1080'
  if (ultrawide && width >= 640 && width <= 7680 && height >= 360 && height <= 4320) return `${width}x${height}`
  const cap = x ? 3840 * 2400 : 2560 * 1440
  let largest: string | undefined
  for (const size of resolutionChoices) {
    const [w, h] = size.split('x').map(Number)
    if (w > width || h > height || w * h > cap) continue
    if (w * height === h * width) return size
    largest ??= size
  }
  return largest ?? '1280x720'
}

export function fitBadges(key: string, launch: LaunchOptions, display?: Display): string[] {
  switch (key) {
    case 'ray_reconstruction':
    case 'neural_rendering': return ['Experimental', 'Heavy VRAM']
    case 'frame_warp': return ['Experimental']
    case 'dlssPreset': return ['M', 'L'].includes(launch.dlssPreset) ? ['Experimental'] : []
    case 'frame_generation': return ['Heavy VRAM']
    case 'console': return launch.console === 'series-x' ? ['Heavy VRAM'] : []
    case 'resolution': {
      const [w, h] = outputSize(launch.console, launch.resolution, display, launch.ultrawide).split('x').map(Number)
      return h >= 1440 || w * h >= 2560 * 1440 ? ['Heavy VRAM'] : []
    }
    default: return []
  }
}

export function allowsNative(profile: string, resolution: string, upscaler: string, nvidia: boolean, display?: Display, ultrawide = false): boolean {
  if (profile !== 'series-s') return true
  return nvidia && (upscaler === 'dlss' || upscaler === 'default')
    && seriesSNative.has(outputSize(profile, resolution, display, ultrawide))
}

const renderScales = new Map([
  ['native', 1], ['ultra quality', 0.77], ['quality', 2 / 3],
  ['balanced', 0.58], ['performance', 0.5], ['ultra performance', 1 / 3],
])

export function defaultUpscalerMode(profile: string): string {
  return profile === 'series-s' ? 'quality' : 'performance'
}

// Preview the requested size. F9 reports the actual dispatch after any backend fallback.
export function renderDimensions(profile: string, resolution: string, mode: string, upscaler: string, nvidia: boolean, display?: Display, ultrawide = false): string {
  const output = outputSize(profile, resolution, display, ultrawide)
  const backend = upscaler === 'default' ? (nvidia ? 'dlss' : 'fsr') : upscaler
  const effective = mode === 'default' || mode === 'auto' ? defaultUpscalerMode(profile)
    : mode === 'native' && !allowsNative(profile, output, upscaler, nvidia) ? 'quality' : mode
  const scale = renderScales.get(effective)
  if (!scale || !/^\d+x\d+$/.test(output) || !['dlss', 'fsr', 'xess'].includes(backend)) return ''
  const unit = backend === 'dlss' && scale === 1 ? 1 : 16
  return output.split('x').map(Number).map(side =>
    Math.max(1, Math.min(Math.floor(side / unit), Math.round(side * Math.fround(scale) / unit))) * unit
  ).join('×')
}

// Use the backend's discrete choices. Population steps are intentionally uneven.
export const percentageKeys = new Set([
  'draw_scale', 'crowd_density', 'traffic_density', 'panel_scale', 'left_stick_sensitivity', 'right_stick_sensitivity',
])

export function percentageSlider(choices: string[], value: string, fallback = '100%') {
  const isDefault = value === 'default'
  const index = Math.max(0, choices.indexOf(isDefault ? fallback : value))
  const max = Math.max(0, choices.length - 1)
  return { index, min: 0, max, isDefault, text: choices[index] ?? fallback, pct: max ? 100 * index / max : 0 }
}

// Position zero restores the game camera (or the game's own HDR value). Every
// other position selects one choice from the runtime's settings table,
// including the lowest.
export function fovSlider(
  choices: string[],
  value: string,
  defaultLabel: string,
  format = (choice: string) => `${choice}°`,
) {
  const index = choices.indexOf(value) + 1
  const max = choices.length
  return {
    index, min: 0, max, isDefault: index === 0,
    text: index ? format(choices[index - 1]) : defaultLabel,
    pct: max ? 100 * index / max : 0,
  }
}

export function fovSetting(choices: string[], position: number): string {
  return choices[position - 1] ?? 'default'
}
