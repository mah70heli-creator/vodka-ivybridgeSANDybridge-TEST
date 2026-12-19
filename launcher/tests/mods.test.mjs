import assert from 'node:assert/strict'
import { registerHooks } from 'node:module'
import test from 'node:test'
import { LAUNCHER_LANGUAGES, setLanguage, t } from '../src/i18n.ts'
import { frameGenProvider, launchHook, runtimePlan, vendor, warnNeuralRendering } from '../src/runtimePlan.ts'

registerHooks({
  resolve(specifier, context, next) {
    return next(/^(\.\/locales\/|\.\/(controls|ui|i18n)$)/.test(specifier) ? specifier + '.ts' : specifier, context)
  },
})
const { renderMods } = await import('../src/mods.ts')

function fixture() {
  return {
    folders: [{ path: 'mods', default: true }, { path: 'other', fromEnv: true }],
    mods: [
      { name: '<x>&.asi', enabled: true, path: 'mods/<x>&.asi', folder: 'mods', shadowed: true },
      { name: 'a.dll', enabled: true, path: 'other/a.dll', folder: 'other', conflict: true },
    ],
    warnings: ['<script>bad()</script>'],
    noMods: true,
    vise: { enabled: true, canToggle: false, pluginsDir: 'plugins', scriptsDir: 'scripts', watch: false,
      plugins: [{ name: 'vise-luau.asi', enabled: false }], scripts: [{ name: 'one.luau', enabled: true }] },
  }
}
const inputs = html => html.match(/<input[^>]*>/g) ?? []

test('Mods safely renders every language and keeps file actions tied to their original paths', async () => {
  globalThis.document = { documentElement: {} }
  for (const [language] of LAUNCHER_LANGUAGES.slice(1)) {
    await setLanguage(language)
    const html = renderMods(fixture(), 'other', false, false)
    assert.ok(html.includes(t('Native mods')))
    assert.ok(html.includes(t('Inactive')))
    assert.ok(html.includes(t('Live reload is off.')))
    assert.ok(html.includes('LARP_NO_MODS=1'))
    assert.doesNotMatch(html, /<x>|<script>/)
    assert.match(html, /&lt;x&gt;&amp;\.asi/)
    const switches = inputs(html)
    assert.equal(switches.length, 6)
    assert.deepEqual(switches.map(s => s.includes(' disabled')), [true, false, true, true, false, false])
    const key = switches[1].match(/data-mod="([^"]+)"/)[1]
    assert.deepEqual(JSON.parse(decodeURIComponent(key)), { kind: 'file', path: 'mods/<x>&.asi' })
  }
  await setLanguage('en')
})

test('the active headline excludes shadowed duplicates and conflicting native mods', () => {
  const list = fixture()
  list.noMods = false
  list.mods.push({ name: '<x>&.asi', enabled: true, path: 'other/<x>&.asi', folder: 'other' })
  const html = renderMods(list, 'other', false, false)
  assert.match(html, /<h1>1 of 3 mods are on<\/h1>/)
  assert.match(html, /Duplicate name/)
})

test('busy state prevents changes but leaves browsing and refresh available', () => {
  const list = fixture()
  const html = renderMods(list, 'other', false, true)
  assert.ok(inputs(html).every(input => input.includes(' disabled')))
  for (const kind of ['default', 'extra', 'plugins', 'scripts']) assert.ok(html.includes('id="mods-open-' + kind + '"'))
  assert.match(html, /data-action="mods-clear" disabled/)
  assert.match(html, /data-action="mods-browse" disabled/)
  assert.match(html, /data-action="mods-refresh">/)
  assert.match(renderMods({ ...list, vise: null, mods: [] }, '', false, false), /No native mods found/)
})

const packages = ['agility', 'sdl', 'dlss', 'dlss-int8', 'dlss-rr', 'dlss-latewarp', 'streamline', 'mfg', 'fsr', 'xess']
  .map(id => ({ id, status: 'Verified' }))
const settings = { upscaler: 'default', generator: 'default', generation: 'off', int8: false, rr: 'off', unlocker: false, frameWarp: 'off' }
test('only recommend packages needed by the selected GPU and features', () => {
  const plan = (vendorId, overrides, arch) => runtimePlan(packages, { vendorId, arch }, { ...settings, ...overrides }).recommended.map(p => p.id)
  assert.deepEqual(plan(0x1002), ['agility', 'sdl', 'fsr'])
  assert.deepEqual(plan(0x1002, { upscaler: 'dlss', generator: 'dlss', generation: '2x', unlocker: true, frameWarp: 'on' }), ['agility', 'sdl', 'fsr'])
  assert.deepEqual(plan(0x8086, { upscaler: 'xess' }), ['agility', 'sdl', 'xess'])
  assert.deepEqual(plan(0x10de, { upscaler: 'off' }), ['agility', 'sdl'])
  assert.deepEqual(plan(0x10de, { rr: 'on', int8: true, frameWarp: 'on', generation: '3x', unlocker: true }, 'ada'),
    ['agility', 'sdl', 'dlss', 'dlss-int8', 'dlss-rr', 'dlss-latewarp', 'streamline', 'mfg'])
  assert.equal(vendor({ vendorId: 0x1002, gpu: 'NVIDIA' }), 'amd')
  assert.equal(vendor({ gpu: 'Intel Arc' }), 'intel')
  assert.equal(vendor(), 'unknown')
})
test('DLSS providers and openNR warnings track the selected generation path, including Auto', () => {
  for (const [arch, int8, two, multi] of [
    ['ada', false, 'native', 'unlocker'], ['rtx40', true, 'native', 'unlocker'],
    ['blackwell', false, 'native', 'native'], ['rtx50', true, 'native', 'native'],
    ['turing', false, 'unlocker', 'unlocker'], ['rtx20', true, 'int8', 'int8'],
    ['ampere', true, 'int8', 'int8'], ['rtx30', false, 'unlocker', 'unlocker'],
    ['rdna3', true, 'none', 'none'], ['unknown', false, 'none', 'none'], [undefined, true, 'none', 'none'],
  ]) {
    for (const generator of ['default', 'dlss', 'fsr', 'xess']) {
      for (const multiplier of ['off', 'default', '2x', '3x', '4x']) {
        const dlss = ['default', 'dlss'].includes(generator)
        const expected = !dlss || ['off', 'default'].includes(multiplier) ? 'none' : multiplier === '2x' ? two : multi
        const provider = frameGenProvider(arch, int8, multiplier, generator)
        const label = [arch, int8, multiplier, generator].join('/')
        assert.equal(provider, expected, label)
        for (const unlocker of [true, false]) {
          assert.equal(warnNeuralRendering(false, provider, multiplier, unlocker), false, label)
          const warning = expected === 'unlocker' && (unlocker || multiplier === '3x' || multiplier === '4x')
          assert.equal(warnNeuralRendering(true, provider, multiplier, unlocker), warning, label)
        }
      }
    }
  }
})

// The same table as dlss_fg_runtime in the launcher backend.
test('a launch loads the RTX 20/30 hook while frame generation is off or FSR generates', () => {
  const hooks = (arch, cases) => {
    for (const [multiplier, generator, neural, expected] of cases) {
      const label = [arch, multiplier, generator, neural].join('/')
      assert.equal(launchHook(arch, false, multiplier, generator, neural), expected, label)
    }
  }
  for (const arch of ['turing', 'rtx20', 'ampere', 'rtx30']) {
    hooks(arch, [
      ['off', 'default', false, 'unlocker'], ['default', 'dlss', false, 'unlocker'], ['2x', 'dlss', false, 'unlocker'],
      ['2x', 'fsr', false, 'unlocker'], ['off', 'xess', false, 'unlocker'], ['2x', 'xess', false, 'none'],
      // openNR keeps it out until DLSS frame generation is saved. Auto is DLSS here.
      ['off', 'default', true, 'none'], ['off', 'dlss', true, 'none'], ['2x', 'fsr', true, 'none'],
      ['2x', 'dlss', true, 'unlocker'], ['3x', 'default', true, 'unlocker'],
    ])
    for (const neural of [true, false]) {
      for (const multiplier of ['off', '2x']) {
        for (const generator of ['default', 'dlss', 'fsr']) {
          assert.equal(launchHook(arch, true, multiplier, generator, neural), 'int8', 'openNR does not pause with INT8')
        }
      }
      assert.equal(launchHook(arch, true, '2x', 'xess', neural), 'none')
    }
  }
  for (const arch of ['ada', 'rtx40']) {
    hooks(arch, [
      ['off', 'dlss', false, 'none'], ['2x', 'dlss', false, 'none'], ['3x', 'dlss', false, 'unlocker'],
      ['4x', 'default', true, 'unlocker'], ['4x', 'fsr', false, 'none'],
    ])
  }
  for (const arch of ['blackwell', 'rtx50', 'rdna3', undefined]) {
    for (const multiplier of ['off', '2x', '4x']) assert.equal(launchHook(arch, false, multiplier), 'none')
  }
})

test('the plan installs what a standby hook needs for the live switch in F10', () => {
  const fg = ['streamline', 'mfg', 'dlss-int8', 'xess']
  const plan = (arch, overrides, vendorId = 0x10de) => runtimePlan(packages, { vendorId, arch },
    { ...settings, upscaler: 'fsr', unlocker: true, ...overrides }).recommended.map(pkg => pkg.id).filter(id => fg.includes(id))
  for (const arch of ['turing', 'ampere']) {
    for (const generation of ['off', 'default']) {
      assert.deepEqual(plan(arch, { generation }), ['streamline', 'mfg'], generation)
      assert.deepEqual(plan(arch, { generation, unlocker: false }), [])
      assert.deepEqual(plan(arch, { generation, customUnlocker: true }), ['streamline'])
      assert.deepEqual(plan(arch, { generation, neuralRendering: true }), [])
      for (const unlocker of [true, false]) {
        assert.deepEqual(plan(arch, { generation, int8: true, neuralRendering: true, unlocker }), ['dlss-int8', 'streamline'])
      }
    }
    assert.deepEqual(plan(arch, { generation: '2x', generator: 'fsr' }), ['streamline', 'mfg'])
    assert.deepEqual(plan(arch, { generation: '2x', neuralRendering: true }), ['streamline', 'mfg'])
    // Streamline stays out of an XeSS run.
    assert.deepEqual(plan(arch, { generation: '2x', generator: 'xess' }), ['xess'])
  }
  for (const arch of ['ada', 'blackwell', 'unknown', undefined]) {
    assert.deepEqual(plan(arch, {}), [], arch)
    assert.deepEqual(plan(arch, { int8: true }), [], arch)
  }
  assert.deepEqual(plan('ampere', { int8: true }, 0x1002), [])
})

test('FG package recommendations ignore stale unlocker flags and include INT8 even with FSR upscaling', () => {
  for (const [arch, generation, int8, extra] of [
    ['ada', '2x', false, []], ['ada', '3x', false, ['mfg']], ['blackwell', '4x', false, []],
    ['ampere', '2x', true, ['dlss-int8']], ['turing', '2x', false, ['mfg']],
  ]) {
    const gpu = { arch, vendorId: 0x10de }
    const plan = runtimePlan(packages, gpu, { ...settings, upscaler: 'fsr', generation, int8, unlocker: true })
    assert.deepEqual(plan.recommended.map(pkg => pkg.id).filter(id => ['mfg', 'dlss-int8'].includes(id)), extra, arch)
  }
})

test('an installed package with a mismatched hash still needs repair', () => {
  const altered = packages.map(p => ({ ...p, status: p.id === 'fsr' ? 'Installed' : p.id === 'mfg' ? 'Missing' : p.status }))
  const plan = runtimePlan(altered, { vendorId: 0x1002 }, settings)
  assert.deepEqual(plan.pending.map(p => p.id), ['fsr'])
  assert.equal(plan.verified, 2)
})

test('DLSS frame generation alone does not install the DLSS upscaling package', () => {
  for (const upscaler of ['fsr', 'off', 'dlss', 'default']) {
    const plan = runtimePlan(packages, { arch: 'ada', vendorId: 0x10de },
      { ...settings, upscaler, generator: 'dlss', generation: '2x' })
    const ids = plan.recommended.map(pkg => pkg.id)
    assert.equal(ids.includes('streamline'), true)
    assert.equal(ids.includes('dlss'), ['dlss', 'default'].includes(upscaler))
  }
})
