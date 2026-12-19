import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'
import { regressions } from '../scripts/regressions.mjs'
import { reportEvent } from '../scripts/outcomes.mjs'

const read = file => readFileSync(new URL(file, import.meta.url), 'utf8').replaceAll('\r\n', '\n')
const fixtures = JSON.parse(read('../scripts/tests/evidence/cases.json'))
const ledger = read('../docs/engineering/lessons.md')
const entries = new Map(ledger.split('\n## ').slice(1).map(text => [text.split(' ')[0], text]))
const byId = id => fixtures.find(c => c.id === id)

test('ledger retains stable evidence, validity, uncertainty and supersession links', () => {
  assert.equal(entries.size, ledger.split('\n## ').length - 1)
  for (const [id, text] of entries) {
    assert.match(id, /^ENG-\d{4}$/)
    assert.match(text, /\d{4}-\d{2}-\d{2} \| /)
    assert.match(text, /measured/i)
    assert.match(text, /cause: (suspected|measured)/i)
    assert.match(text, /superseded-by: (null|ENG-\d{4})/)
  }
  assert.match(entries.get('ENG-0001'), /18 -> 193.*contaminated.*INVALID/)
  assert.match(entries.get('ENG-0003'), /three_quarters[\s\S]*Suppress the leg delta.*INVALID.*diagnostic-only/)
  const screen = entries.get('ENG-0004')
  for (const token of ['LARP_CBV_SCRATCH_REUSE=1 +14.7%', 'LARP_ASYNC_CLOSE=1 +27.9%',
    '-3.7% FPS', 'LARP_COPY_SLAB_BINS=1 +19.0%', '-428 MB', 'default OFF']) assert.ok(screen.includes(token))
})

test('incomplete evidence cannot yield headlines, equal-window hitch regression remains distinct', () => {
  for (const id of ['SELF', 'TELEMETRY', 'ASYMMETRIC', 'PARTIAL', 'REBUILD', 'RESTART']) {
    const c = byId(id)
    assert.deepEqual([c.verdict, c.exitCode, c.headlineDeltas], ['INVALID', 2, 0], id)
    const event = reportEvent({ kind: 'comparison', verdict: c.verdict, checks: [{ status: 'unverified', id: c.reason }] })
    assert.notEqual(event.verification, 'passed')
    assert.deepEqual(event.reasonCodes, [c.reason])
  }
  assert.equal(byId('RESTART').scope, 'release')
  const hitch = byId('HITCH')
  assert.deepEqual([hitch.scope, hitch.verdict, hitch.exitCode], ['fast-drive', 'REGRESSION', 1])
  assert.equal(reportEvent(hitch).verification, 'failed')
  assert.equal(reportEvent(byId('VISUAL')).verification, 'unverified')
})

test('8 GB cache eligibility needs both profile and fallback evidence beyond a table', () => {
  assert.match(entries.get('ENG-0002'), /8017 MiB[\s\S]*table alone cannot prove cache neutrality/i)
  const tests = new Set(regressions.map(r => r.test))
  for (const name of ['manifest_in_tree_parses', 'shader_cache::tests::source_basis_when_no_profile_matches',
    'shader_cache::tests::output_key_moves_iff_digest_moves', 'pipeline::blobs::tests::queued_loads_are_not_disk_loads',
    'vendor::tests::tool_and_runtime_publish_same_settings']) assert.ok(tests.has(name), name)
})
