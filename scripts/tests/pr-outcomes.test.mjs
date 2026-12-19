import assert from 'node:assert/strict'
import { mkdtempSync, readFileSync, writeFileSync, rmSync, existsSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import test from 'node:test'
import { execFile, spawnSync } from 'node:child_process'
import { fileURLToPath } from 'node:url'
import { promisify } from 'node:util'
import { recordOutcome, finishTask, reportEvent, terminalEvent } from '../outcomes.mjs'

const event = { kind: 'review', task: 'repo/pr/1928/review', revision: 'a'.repeat(40), verification: 'passed' }
function log(t) {
  const dir = mkdtempSync(join(tmpdir(), 'vodka-test-'))
  t.after(() => rmSync(dir, { recursive: true, force: true }))
  const file = join(dir, 'outcomes.jsonl')
  return { file, write: e => recordOutcome({ ...event, ...e }, { file }),
    rows: () => readFileSync(file, 'utf8').trim().split('\n').map(JSON.parse) }
}

test('simultaneous callbacks, retries and distinct revisions serialize without losing a task', async t => {
  const { write, rows, file } = log(t)
  const attempts = await Promise.all(Array.from({ length: 10 }, (_, i) => write({ task: 'review/' + (i % 3) })))
  assert.equal(attempts.filter(Boolean).length, 3)
  assert.equal(await write({ task: 'review/1' }), false)
  assert.equal(await write({ task: 'review/1', revision: 'b'.repeat(40) }), true)
  assert.equal(rows().length, 4)
  assert.equal(existsSync(file + '.lock'), false)
  await assert.rejects(write({ revision: 'abc' }), /full revision/)
})

test('observations and fixtures reserve no key, passing does not imply accepted', async t => {
  const { write, rows, file } = log(t)
  for (const flags of [{ pending: true }, { terminal: false }, { observation: true }, { fixture: true }, { dryRun: true }])
    assert.equal(await write(flags), false)
  assert.equal(await finishTask(event), false)
  assert.equal(existsSync(file), false)
  await write({})
  assert.equal(rows()[0].outcome, 'unknown')
  assert.equal(rows()[0].model, null)
  assert.equal(rows()[0].harness, null)
  for (const outcome of ['accepted', 'rejected', 'reverted']) {
    await write({ task: 'test/' + outcome, outcome, verification: 'unverified' })
    assert.equal(rows().at(-1).outcome, outcome)
    assert.equal(rows().at(-1).verification, 'unverified')
  }
})

test('allowlisted fields exclude prompt, path, untrusted task content and credentials', async t => {
  const { write, file, rows } = log(t)
  await write({ task: 'F:/private/report', model: 'secret-token', harness: 'C:\\private', prompt: 'body',
    reasonCodes: ['NO_DEVICE', 'F:/private', 'NO_DEVICE', 'TOKEN'], evidenceSha256: 'bad', outcome: 'success' })
  assert.doesNotMatch(readFileSync(file, 'utf8'), /private|secret|TOKEN|body/)
  assert.deepEqual(rows()[0].reasonCodes, ['NO_DEVICE'])
  assert.equal(rows()[0].evidenceSha256, null)
  assert.equal(rows()[0].outcome, 'unknown')
})

test('truncated or malformed rows stop appends and release the lock without changing bytes', async t => {
  const { write, file } = log(t)
  for (const text of ['{"task":', 'invalid\n', '{}\n']) {
    writeFileSync(file, text)
    await assert.rejects(write({}), /repair/)
    assert.equal(readFileSync(file, 'utf8'), text)
    assert.equal(existsSync(file + '.lock'), false)
  }
})

test('independent processes contend for the same key and append only one complete line', async t => {
  const { file, rows } = log(t)
  const module = new URL('../outcomes.mjs', import.meta.url).href
  const code = 'import { recordOutcome } from ' + JSON.stringify(module) +
    '; await recordOutcome(JSON.parse(process.argv[1]), { file: process.argv[2] })'
  await Promise.all(Array.from({ length: 6 }, () => promisify(execFile)(process.execPath,
    ['--input-type=module', '-e', code, JSON.stringify(event), file])))
  assert.equal(rows().length, 1)
})

test('report identity follows immutable subjects, independent of envelope clock, id and verdict', async t => {
  const { file, rows } = log(t)
  const report = { kind: 'comparison', producer: { revision: event.revision }, verdict: 'PASS',
    payload: { baseline: { evidenceSha256: 'a'.repeat(64) }, candidate: { evidenceSha256: 'b'.repeat(64) } } }
  const save = value => recordOutcome(reportEvent(value), { file })
  assert.equal(await save(report), true)
  assert.equal(await save({ ...report, id: 'other', createdUtc: 'later', verdict: 'REGRESSION' }), false)
  report.payload.candidate.evidenceSha256 = 'c'.repeat(64)
  assert.equal(await save(report), true)
  assert.equal(await save({ ...report, kind: 'release', payload: { mode: 'preflight' } }), false)
  const release = { kind: 'release', payload: { mode: 'release', package: {
    revision: 'e'.repeat(40), payloadSha256: 'd'.repeat(64) } }, verdict: 'INVALID' }
  assert.equal(await save(release), true)
  assert.equal(rows()[2].revision, release.payload.package.revision)
  assert.equal(rows()[2].verification, 'failed')
  assert.ok(rows().every(r => r.outcome === 'unknown'))
})

test('terminal callbacks retain an implementation, reviews and subsequent revert of one revision', async t => {
  const { write, rows, file } = log(t)
  const input = { ...event, terminal: true, actor: { model: 'model-a', harness: 'host' },
    operationKey: 'private operation body', evidenceSha256: 'b'.repeat(64) }
  for (const [operation, disposition] of [['implementation', undefined], ['review', 'accepted'],
    ['review', 'rejected'], ['revert', 'reverted']]) {
    const callback = terminalEvent({ ...input, operation, disposition })
    assert.equal(await write(callback), true)
    assert.equal(await write(callback), false)
  }
  assert.deepEqual(rows().map(x => x.outcome), ['unknown', 'accepted', 'rejected', 'reverted'])
  assert.ok(rows().every(x => x.revision === event.revision && x.model === 'model-a' &&
    x.harness === 'host' && x.evidenceSha256 === input.evidenceSha256))
  assert.doesNotMatch(readFileSync(file, 'utf8'), /operation body/)
  assert.throws(() => terminalEvent({ ...input, operation: 'review', revision: undefined }))
  assert.equal(await write({ outcome: 'accepted' }), true)
  assert.equal(await write({ outcome: 'reverted' }), true)
})

test('a corrected visual decision for the same bundle is distinct from a retry', async t => {
  const { write, rows } = log(t)
  const decision = (verification, digest) => terminalEvent({ ...event, terminal: true,
    operation: 'review', operationKey: 'bundle-1', verification, evidenceSha256: digest.repeat(64) })
  assert.equal(await write(decision('passed', 'a')), true)
  assert.equal(await write(decision('failed', 'b')), true)
  assert.equal(await write(decision('failed', 'B')), false)
  assert.deepEqual(rows().map(row => row.verification), ['passed', 'failed'])
})

test('stdin terminal callback records explicit dispositions only in an isolated private log', t => {
  const { file, rows } = log(t)
  if (process.platform !== 'win32' || !/^F:[\\/]/i.test(file)) return t.skip('requires private F: temp')
  const env = { ...process.env, VODKA_OUTCOMES_PATH: file, VODKA_MODEL: 'model-a', VODKA_HARNESS: 'host' }
  for (const key of ['CI', 'NODE_TEST_CONTEXT', 'VODKA_EVIDENCE_FIXTURE', 'VODKA_FIXTURE',
    'VODKA_DRY_RUN', 'VODKA_OUTCOMES_DISABLED']) delete env[key]
  const script = fileURLToPath(new URL('../outcomes.mjs', import.meta.url))
  const callback = fields => {
    const input = JSON.stringify({ ...event, terminal: true, operation: 'review', operationKey: 'private',
      evidenceSha256: 'c'.repeat(64), ...fields })
    const child = spawnSync(process.execPath, [script, '--terminal'], { input, env, encoding: 'utf8' })
    assert.equal(child.status, 0, child.stderr)
    assert.equal(child.stderr, '')
  }
  callback({ pending: true })
  assert.equal(existsSync(file), false)
  callback({ verification: 'failed' })
  callback({ disposition: 'rejected' })
  callback({ disposition: 'rejected' })
  callback({ operation: 'revert', disposition: 'reverted' })
  assert.deepEqual(rows().map(x => x.outcome), ['unknown', 'rejected', 'reverted'])
  assert.ok(rows().every(x => x.model === 'model-a' && x.harness === 'host'))
})
