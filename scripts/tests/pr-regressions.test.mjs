import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { readFileSync, statSync } from 'node:fs'
import test from 'node:test'
import { lookup, regressions, main, runChecks } from '../regressions.mjs'

const root = new URL('../../', import.meta.url)
const read = p => readFileSync(new URL(p, root), 'utf8')
const cli = args => execFileSync(process.execPath, ['scripts/regressions.mjs', ...args], { cwd: root, encoding: 'utf8' })

test('stable entries point at source, crate and exact target', () => {
  assert.equal(new Set(regressions.map(r => r.id)).size, regressions.length)
  for (const r of regressions) {
    for (const path of [...r.paths, r.testFile]) {
      assert.ok(statSync(new URL(path, root)).isFile(), path)
      assert.ok(lookup([path]).includes(r.failure), path)
    }
    assert.match(read('crates/' + r.package + '/Cargo.toml'), new RegExp('^name = "' + r.package + '"$', 'm'))
    assert.ok(read(r.testFile).includes('fn ' + r.test.split('::').at(-1) + '()'), r.test)
    if (r.target.kind === 'test') assert.ok(r.testFile.endsWith('/tests/' + r.target.name + '.rs'))
  }
  assert.ok(regressions.find(r => r.id === 'smoke-lane-pairs').testFile.endsWith('/emit/buffer_tests.rs'))
  assert.ok(regressions.find(r => r.id === 'smoke-222').testFile.endsWith('/bitcode/opt.rs'))
})

test('CLI exact slash-normalized path lookup stays read-only', () => {
  const path = 'crates/larp-shader/src/emit/lower.rs'
  const args = [path, '.\\' + path.replaceAll('/', '\\'), 'crates/larp-game/src/settings.rs']
  const output = cli(args)
  const list = JSON.parse(cli(['--list', '--json', ...args]))
  assert.equal(output.match(/cargo test/g).length, list.length)
  assert.equal(list.filter(r => r.id === 'smoke-single').length, 1)
  for (const text of ['CS_SortRayTiles', 'Related only', '#902', '#931']) assert.ok(output.includes(text))
  assert.deepEqual(JSON.parse(cli(['--list', '--json'])), regressions)
  assert.equal(lookup().match(/cargo test/g).length, regressions.length)
  assert.match(lookup(['crates/larp-core/src/policy.rs.bak', '$(echo unexpected)']), /No indexed regression/)
})

const entry = regressions.find(r => r.test === 'disk_formats')
const other = regressions.find(r => r.test === 'pipeline_keys')
const ok = name => 'running 1 test\r\ntest ' + name + ' ... ok\r\n\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 4 filtered out; finished in 0.01s\n'
const list = 'pipeline_keys: test\r\ndisk_formats: test\r\n'
const result = stdout => ({ status: 0, stdout })

test('discovery is shared only by package and target, execution is exact and hardware is separate', () => {
  const calls = []
  const invoke = args => {
    calls.push(args)
    return result(args.includes('--list') ? list : ok(args.at(-4)))
  }
  const report = runChecks([entry, other], { invoke, verified: new Set([entry.id]) })
  const prefix = ['test', '--locked', '-p', 'larp-gpu', '--test', 'v072_cache_compat', '--']
  assert.deepEqual(calls, [[...prefix, '--list', '--format', 'terse'],
    ...[entry, other].map(r => [...prefix, r.test, '--exact', '--format', 'pretty'])])
  assert.equal(report.status, 'unverified')
  assert.deepEqual(report.results.map(r => r.device), ['verified', 'unverified'])
  assert.ok(report.results.every(r => r.execution === 'passed'))
})

test('zero, wrong, duplicate, ignored, malformed, unavailable and nonzero transcripts fail', () => {
  for (const discovery of ['', '0 tests', 'mod::disk_formats: test', list + list, 'disk_formats: benchmark']) {
    assert.equal(runChecks([entry], { invoke: () => result(discovery) }).results[0].reason, 'DISCOVERY_FAILED')
  }
  for (const execution of ['', 'test result: ok. 0 passed; 0 failed; 0 ignored; 1 filtered out',
    ok('wrong'), ok(entry.test).replace('0 ignored', '1 ignored'), ok(entry.test).replace('... ok', '... ignored'),
    ok(entry.test).replace('0 failed', '1 failed'), ok(entry.test).repeat(2), 'test disk_formats ... ok']) {
    const invoke = args => result(args.includes('--list') ? list : execution)
    assert.equal(runChecks([entry], { invoke }).results[0].reason, 'EXECUTION_FAILED')
  }
  for (const invoke of [() => { throw Error('no cargo') }, () => ({ status: 1, stdout: list }),
    args => args.includes('--list') ? result(list) : { status: 1, stdout: ok(entry.test) }]) {
    assert.equal(runChecks([entry], { invoke }).status, 'failed')
  }
})

test('lib target and optional DXIL validation never manufacture hardware proof', () => {
  const r = regressions[0]
  const invoke = args => {
    assert.deepEqual(args.slice(0, 6), ['test', '--locked', '-p', 'larp-shader', '--lib', '--'])
    return result(args.includes('--list') ? r.test + ': test' : ok(r.test))
  }
  const verified = new Set([r.id])
  assert.equal(runChecks([r], { invoke, verified, dxil: false }).status, 'unverified')
  assert.equal(runChecks([r], { invoke, dxil: true }).status, 'unverified')
  assert.equal(runChecks([r], { invoke, verified, dxil: true }).status, 'passed')
})

test('only execution completes tasks, including zero indexed matches and successful checks', async () => {
  const events = []
  const opts = { print() {}, finish: e => events.push(e), invoke: () => result('') }
  for (const args of [[], ['--list'], ['--json']]) assert.equal(await main(args, opts), 0)
  assert.equal(events.length, 0)
  assert.equal(await main(['--run', '--json', 'unknown.file'], opts), 1)
  const r = regressions.find(r => r.id === 'path-policy')
  opts.invoke = args => result(args.includes('--list') ? r.test + ': test' : ok(r.test))
  assert.equal(await main(['--run', r.testFile], opts), 0)
  assert.deepEqual(events.map(e => e.verification), ['failed', 'passed'])
})
