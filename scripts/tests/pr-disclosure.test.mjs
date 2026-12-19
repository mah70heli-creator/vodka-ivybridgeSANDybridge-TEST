import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import test from 'node:test'
import { fileURLToPath } from 'node:url'
import { disclosureError } from '../../.github/scripts/pr-disclosure.cjs'

const template = readFileSync(new URL('../../.github/pull_request_template.md', import.meta.url), 'utf8')
const script = fileURLToPath(new URL('../../.github/scripts/pr-disclosure.cjs', import.meta.url))
const heading = '## AI Disclosure'
const noAI = 'No AI assistance used.'
const implementation = '- Implementation: GPT-6.3 Astra via Codex'
const human = '- Implementation: Human'
const review = '- Review: Claude Opus 5.5 via OpenCode'
const verified = '- Human verification: Reproduced the flicker on an RTX 3070 and confirmed the fix.'
const section = (...entries) => [heading, '', ...entries].join('\n')

test('the actual template needs a visible answer outside its guidance', () => {
  for (const body of [null, '', 'Fixes #42', template, section(), section('   '),
    '<!-- ' + section(noAI) + ' -->', section('<!--', implementation, '-->'),
    section('<!-- incomplete', noAI), section('- Implementation: <!-- hidden -->'),
    '```md\n' + section(noAI) + '\n```', section('~~~', implementation, '~~~'),
    section('    ' + noAI), section('> ' + noAI)]) {
    assert.ok(disclosureError(body), body)
  }
  for (const answer of [noAI, implementation]) {
    assert.equal(disclosureError(template + '\n' + answer), null)
    assert.equal(disclosureError(template.replace(/<!--[\s\S]*?-->/, answer)), null)
  }
})

test('accepts repeated credits, review of human work, reported unknowns and optional observed checks', () => {
  for (const body of [
    section(implementation, '- Implementation: Qwen3-Coder-30B-A3B via llama.cpp', review, verified),
    section(human, review, '- Review: Unknown model via GitHub Copilot'),
    section('- Implementation: Unknown model via Codex'),
    section('- Implementation: Local experimental model via Custom CLI', verified),
    '## Evidence\n\n```md\n' + section(noAI) + '\n```\n\n' + section(implementation),
    section(implementation, review).replaceAll('\n', '\r\n'),
  ]) assert.equal(disclosureError(body), null, body)
})

test('rejects incomplete credits and placeholders even with another valid entry', () => {
  for (const value of ['', 'GPT-6.3 Astra', 'via Codex', 'GPT via ', '... via ...',
    'model via harness', '<model> via Codex', 'GPT via [tool]', 'GPT via TBD',
    'n/a via Codex', 'Unknown via Codex', 'GPT via unknown', 'x via y',
    'Human via Codex', 'GPT via Codex via CLI', 'GPT via <!-- hidden -->']) {
    assert.ok(disclosureError(section('- Implementation: ' + value)), value)
    assert.ok(disclosureError(section(implementation, '- Review: ' + value)), value)
  }
})

test('rejects conflicting or misplaced statements and verification without attribution', () => {
  for (const body of [
    section(human), section(review), section(verified), section(human, verified),
    section(noAI.slice(0, -1)), section('No AI'), section(noAI, review),
    section(implementation, noAI), section(human, implementation, review),
    section(implementation, human), section(implementation, '- Human verification: ...'),
    section(implementation, '## More details'), section(noAI, heading, implementation),
    noAI + '\n' + section(implementation), implementation + '\n' + section(noAI),
  ]) assert.ok(disclosureError(body), body)
})

test('the CLI checks an edited fork draft offline and gives safe, actionable feedback', t => {
  const dir = mkdtempSync(join(tmpdir(), 'pr-disclosure-'))
  t.after(() => rmSync(dir, { recursive: true, force: true }))
  const event = join(dir, 'event.json')
  const summary = join(dir, 'summary.md')
  function run(body, current) {
    const pr = { number: 19, draft: true, head: { sha: 'abc', repo: { fork: true } }, body }
    writeFileSync(event, JSON.stringify({ action: 'edited', pull_request: pr }))
    writeFileSync(summary, '')
    const args = [script]
    if (current) {
      args.push(join(dir, 'fresh.json'))
      writeFileSync(args[1], JSON.stringify({ ...pr, ...current }))
    }
    const result = spawnSync(process.execPath, args, {
      encoding: 'utf8',
      env: { ...process.env, GITHUB_EVENT_PATH: event, GITHUB_STEP_SUMMARY: summary },
    })
    return { ...result, summary: readFileSync(summary, 'utf8') }
  }
  const fail = run(template + '\n::warning::untrusted')
  assert.equal(fail.status, 1)
  assert.match(fail.stderr, /::error.*Edit the PR description/)
  assert.match(fail.summary, /## AI Disclosure/)
  assert.ok(fail.summary.includes(noAI) && fail.summary.includes(implementation))
  assert.doesNotMatch(fail.stdout + fail.stderr + fail.summary, /untrusted/)
  const pass = run(template + '\n' + noAI)
  assert.equal(pass.status, 0, pass.stderr)
  assert.match(pass.summary, /accepted/)
  assert.equal(run(template, { body: section(noAI) }).status, 0)
  assert.equal(run(section(noAI), { body: template }).status, 1)
  assert.equal(run(template, { body: section(noAI), head: { sha: 'new' } }).status, 1)
})
