import { spawnSync } from 'node:child_process'
import { parseArgs } from 'node:util'
import { finishTask } from './outcomes.mjs'
import { posix, resolve } from 'node:path'
import { pathToFileURL } from 'node:url'

// Keep the exact libtest name beside its source. Each test file also matches a lookup.
const smoke = {
  paths: ['crates/larp-shader/src/emit/lower.rs', 'crates/larp-shader/src/emit/mod.rs'],
  testFile: 'crates/larp-shader/src/emit/buffer_tests.rs',
  hardware: 'supported', dxil: true,
  remaining: 'Inspect moving smoke and particle textures on supported hardware.',
}
const profileProof = 'Verify a covered output key and forced source fallback in Full and Play, then warm reuse on RTX and RX 6000+ with 8 GB or more.'

function group(prefix, testFile, paths, module, names, checks, remaining = profileProof) {
  return names.map(name => ({
    id: prefix + '-' + name, hardware: 'supported', failure: prefix + ' / ' + name,
    paths, testFile, test: module + name, checks, remaining,
  }))
}

export const regressions = [
  {
    ...smoke, id: 'smoke-lane-pairs', failure: 'Blinking or wrongly textured particle smoke',
    test: 'emit::buffer_tests::multiple_returning_lds_counter_atomics_take_lane_pairs',
    checks: 'Two returning LDS counter atomics must preserve lane ordering.',
  },
  {
    ...smoke, id: 'smoke-single', failure: 'Single-counter smoke control',
    test: 'emit::buffer_tests::single_returning_lds_counter_atomic_keeps_two_host_waves',
    checks: 'One returning counter must keep two host waves.',
  },
  {
    id: 'smoke-222', hardware: 'supported',
    failure: 'Red smoke and explosions at night or indoors (#222)',
    paths: ['crates/larp-shader/src/emit/bitcode.rs'],
    testFile: 'crates/larp-shader/src/emit/bitcode/opt.rs',
    test: 'emit::bitcode::opt::pr3145_tests::narrow_guarded_selects_skips_dead_select_sharing_operand_with_live_arm',
    checks: 'A dead select must preserve the shared operand used by the live arm during optimization.',
    remaining: 'Compare smoke in motion at night and indoors on hardware with shader 6a17862db2c70793.',
  },
  {
    id: 'tile-barrier', hardware: 'RTX 5090',
    failure: 'Split LDS barriers dropped tiles in CS_SortRayTiles (a1bf269d5b19f025)',
    paths: [
      'crates/larp-shader/src/emit/lower.rs',
      'crates/larp-shader/src/emit/by_hash/stripped_gone.rs',
    ],
    testFile: 'crates/larp-shader/src/emit/widen_tests.rs',
    test: 'emit::widen_tests::an_scc_join_around_a_group_barrier_in_several_waves_is_refused_not_widened',
    checks: 'Related only. Translation rejects a skip that could leave some waves outside a group barrier.',
    remaining: 'This does not exercise split_lds or uneven loop counts. Verify tile output on an RTX 5090 when waves take different iteration counts.',
  },
  {
    id: 'reflections-902', hardware: 'supported',
    failure: 'Striped reflections with Ultra Global Illumination (#902)',
    paths: [
      'crates/larp-shader/src/emit/lower.rs',
      'crates/larp-shader/src/emit/by_hash.rs',
      'crates/larp-shader/src/emit/by_hash/code.rs',
      'crates/larp-shader/src/emit/by_hash/lds_bytes.rs',
      'crates/larp-gpu/src/shader_cache.rs',
    ],
    testFile: 'crates/larp-shader/src/emit/by_hash/reflection_tests.rs',
    test: 'emit::by_hash::reflection_tests::reflection_rules_match_only_the_stored_code_and_key_their_lds',
    checks: 'Reflection code rules and local data share (LDS) sizes contribute to the intended shader cache keys.',
    remaining: 'Check offline preparation, warm reuse and moving reflections with Ultra GI on hardware.',
  },
  {
    id: 'path-policy', hardware: null,
    failure: 'Cache paths with missing directories followed by .. were misclassified',
    paths: ['crates/larp-pipeline/src/cache.rs'],
    testFile: 'crates/larp-core/src/policy.rs',
    test: 'policy::tests::parent_steps_after_a_missing_directory_are_followed',
    checks: 'Parent steps can leave or enter a marked source tree even when a directory is missing.',
    remaining: 'The fixture checks path policy only. Check actual cache creation and platform-specific links separately.',
  },
  {
    id: 'driving-920', hardware: 'supported',
    failure: 'Driving prompts confused Right + X with the handbrake (#920)',
    paths: ['crates/larp-game/src/prompts.rs'],
    testFile: 'crates/larp-hle/src/modules/gameinput/mnk.rs',
    test: 'modules::gameinput::mnk::tests::driving_partner_prompts_send_distinct_dpad_right_chords',
    checks: 'Default E + X and E + Space labels produce distinct Right + X and Right + A button combinations.',
    remaining: 'Inspect rendered prompts and try both actions while driving, including a remapped handbrake.',
  },
  {
    id: 'reflection-931', hardware: 'supported',
    failure: 'A crash was reported after changing Reflection Quality live in F10 (#931)',
    paths: ['crates/larp-game/src/settings.rs', 'crates/larp-hle/src/settings.rs'],
    testFile: 'crates/larp-hle/src/settings/menu.rs',
    test: 'settings::menu::tests::reflection_quality_waits_for_restart_in_both_directions',
    checks: 'F10 persists changes without a live reset and applies them after reload in both directions.',
    remaining: 'Check the running renderer and restart the game. The fixture cannot establish crash freedom.',
  },
  ...group('cache-compat', 'crates/larp-gpu/tests/v072_cache_compat.rs',
    ['crates/larp-gpu/src/shader_cache.rs', 'crates/larp-gpu/src/pipeline/manifest.rs',
      'crates/larp-gpu/src/pipeline/blobs.rs', 'apps/larp/build.rs'], '',
    ['disk_formats', 'translation_inputs', 'pipeline_keys', 'replacement_inputs', 'shipped_replacements'],
    'Check format and input pins. Set VODKA_SHADER_REPLACE_DIR for the staged package.',
    'Verify exact package inventory and a warm restart on the shipping driver.'),
  ...group('vendor', 'crates/larp-gpu/src/vendor.rs', ['crates/larp-gpu/src/shader_cache.rs'],
    'vendor::tests::', ['policy_lint_rejects_direct_vendor_checks', 'only_vendor_module_selects_host_policy',
      'tool_and_runtime_publish_same_settings'], 'Keep host policy centralized and settings consistent.'),
  ...group('manifest', 'crates/larp-shader/tests/key.rs',
    ['crates/larp-shader/src/emit/key.rs', 'crates/larp-shader/build.rs'], '',
    ['manifest_in_tree_parses', 'manifest_damage_holds_for_nothing'],
    'Check manifest parsing and damage handling. An absent table can pass.'),
  ...group('profile-key', 'crates/larp-gpu/src/shader_cache.rs',
    ['crates/larp-shader/src/emit/key.rs', 'crates/larp-shader/build.rs'], 'shader_cache::tests::',
    ['source_basis_when_sources_differ', 'source_basis_when_no_profile_matches',
      'source_basis_for_unlisted_and_error_programs', 'source_basis_with_any_postfx_strip',
      'source_basis_for_unpromoted_variants', 'output_and_source_key_spaces_are_disjoint',
      'output_key_moves_iff_digest_moves'], 'Test key separation, digest sensitivity and fallback.'),
  ...group('warm', 'crates/larp-gpu/src/pipeline/blobs.rs', ['crates/larp-gpu/src/pipeline/manifest.rs'],
    'pipeline::blobs::tests::', ['queued_loads_are_not_disk_loads'],
    'Separate queued loads from accepted disk hits.', 'Verify disk reuse on a distinct lazy restart.'),
].map(entry => {
  const [, crate, dir, file] = entry.testFile.split('/')
  const target = dir === 'tests' ? { kind: 'test', name: file.slice(0, -3) } : { kind: 'lib', name: crate }
  return { ...entry, package: crate, target }
})

function select(paths) {
  const changed = new Set(paths.map(path => posix.normalize(path.replaceAll('\\', '/'))))
  return regressions.filter(r => !changed.size || [r.testFile, ...r.paths].some(path => changed.has(path)))
}

function command(r) {
  return ['test', '--locked', '-p', r.package,
    ...(r.target.kind === 'lib' ? ['--lib'] : ['--test', r.target.name]), '--']
}

export function lookup(paths = []) {
  return select(paths).map(r => [
    r.failure, '  ' + [r.testFile, ...r.paths].join(', '), '  ' + r.checks,
    '  cargo ' + command(r).join(' ') + ' ' + r.test + ' --exact --format pretty',
    '  ' + r.remaining,
  ].join('\n')).join('\n\n') || 'No indexed regression matches these paths. Check docs/development/testing.md.'
}

function cargo(args) {
  const result = spawnSync('cargo', args, { cwd: new URL('../', import.meta.url), encoding: 'utf8',
    maxBuffer: 16 * 1024 * 1024, timeout: 1200000 })
  if (result.error || result.status !== 0) {
    console.error('cargo', ...args, result.error?.message ?? result.stderr, result.stdout ?? '')
  }
  return result
}

function lines(invoke, args) {
  try {
    const result = invoke(args)
    if (result.status === 0 && !result.error) return result.stdout.split(/\r?\n/)
  } catch { /* An unavailable tool is an execution failure. */ }
  return []
}

function passed(output, name) {
  const tests = output.filter(line => line.startsWith('test ') && !line.startsWith('test result:'))
  const summaries = output.filter(line => line.startsWith('test result:'))
  return tests.length === 1 && tests[0] === 'test ' + name + ' ... ok' && summaries.length === 1 &&
    /^test result: ok\. 1 passed; 0 failed; 0 ignored; 0 measured; \d+ filtered out(?:; finished in [\d.]+s)?$/.test(summaries[0])
}

// Hardware evidence must be per check. Neither device presence nor unit tests verify gameplay.
export function runChecks(entries, { invoke = cargo, verified = new Set(), dxil = !!process.env.LARP_DXIL } = {}) {
  const discovered = new Map()
  const results = entries.map(r => {
    const args = command(r)
    const key = JSON.stringify(args)
    if (!discovered.has(key)) discovered.set(key, lines(invoke, [...args, '--list', '--format', 'terse']))
    const found = discovered.get(key).filter(line => line === r.test + ': test').length === 1
    const ok = found && passed(lines(invoke, [...args, r.test, '--exact', '--format', 'pretty']), r.test)
    const device = !r.hardware ? 'not-required' : verified.has(r.id) ? 'verified' : 'unverified'
    const validation = !r.dxil ? 'not-required' : dxil && ok ? 'verified' : 'unverified'
    return { id: r.id, test: r.test, execution: ok ? 'passed' : 'failed', device, validation,
      reason: !found ? 'DISCOVERY_FAILED' : !ok ? 'EXECUTION_FAILED' : null, remaining: r.remaining }
  })
  const failed = !results.length || results.some(r => r.execution === 'failed')
  const unverified = results.some(r => r.device === 'unverified' || r.validation === 'unverified')
  return { status: failed ? 'failed' : unverified ? 'unverified' : 'passed',
    reason: results.length ? null : 'NO_MATCH', results }
}

export async function main(argv, options = {}) {
  const { values, positionals } = parseArgs({ args: argv, allowPositionals: true, options: {
    run: { type: 'boolean' }, list: { type: 'boolean' }, json: { type: 'boolean' },
  } })
  if (values.run && values.list) throw Error('Choose --list or --run')
  const entries = select(positionals)
  const print = options.print ?? console.log
  if (!values.run) {
    print(values.json ? JSON.stringify(entries) : lookup(positionals))
    return 0
  }
  const subject = entries.length ? entries.map(r => r.id) : positionals.map(p => posix.normalize(p.replaceAll('\\', '/')))
  const task = { kind: 'regressions', subject: [...new Set(subject)].sort(), verification: 'failed' }
  try {
    const report = runChecks(entries, options)
    task.verification = report.status
    task.reasonCodes = [report.reason, ...report.results.map(r => r.reason)].filter(Boolean)
    if (report.results.some(r => r.device === 'unverified')) task.reasonCodes.push('NO_DEVICE_PROOF')
    if (report.results.some(r => r.validation === 'unverified')) task.reasonCodes.push('DXIL_UNVERIFIED')
    print(values.json ? JSON.stringify(report) : [report.status, report.reason, ...report.results.map(r =>
      [r.id, r.execution, r.reason, 'device=' + r.device, 'dxil=' + r.validation].filter(Boolean).join(' '))].filter(Boolean).join('\n'))
    return { passed: 0, failed: 1, unverified: 2 }[report.status]
  } finally {
    if (!options.invoke || options.finish) await (options.finish ?? finishTask)(task)
  }
}

const isMain = import.meta.main ?? (Boolean(process.argv[1]) && import.meta.url === pathToFileURL(resolve(process.argv[1])).href)
if (isMain) process.exitCode = await main(process.argv.slice(2))
