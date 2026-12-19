// Local terminal events only. Never append raw reports, exceptions, paths or prompts.
import { createHash } from 'node:crypto'
import { execFileSync } from 'node:child_process'
import { closeSync, fsyncSync, mkdirSync, openSync, readFileSync, unlinkSync, writeFileSync } from 'node:fs'
import { dirname, resolve } from 'node:path'
import { fileURLToPath, pathToFileURL } from 'node:url'
import { setTimeout as delay } from 'node:timers/promises'

const root = fileURLToPath(new URL('../', import.meta.url))
const revisionPattern = /^(?:[a-f0-9]{40}|[a-f0-9]{64})$/i
const hash = value => createHash('sha256').update(value).digest('hex')
const slug = value => typeof value === 'string' && /^[a-z0-9][a-z0-9_.+-]{0,47}$/i.test(value) &&
  !/token|secret|password|^(?:gh[pousr]_|sk-|github_pat_)/i.test(value) ? value : null

function privateFile() {
  const file = process.env.VODKA_OUTCOMES_PATH
  if (!file) return resolve(root, 'evals/runs/outcomes.jsonl')
  if (process.platform !== 'win32' || !/^F:[\\/]/i.test(file) || !/\.jsonl$/i.test(file))
    throw Error('VODKA_OUTCOMES_PATH must be a private absolute F: JSONL file')
  return resolve(file)
}

function cleanHeadRevision() {
  if (execFileSync('git', ['status', '--porcelain'], { cwd: root, encoding: 'utf8' }).trim()) return null
  return execFileSync('git', ['rev-parse', 'HEAD'], { cwd: root, encoding: 'utf8' }).trim()
}

function normalize(event) {
  if (event.operationId != null && !/^[a-f0-9]{64}$/.test(event.operationId)) throw Error('Invalid operation')
  const kind = slug(event.kind) ?? 'task'
  const revision = event.revision ?? cleanHeadRevision()
  if (revision === null) return null
  if (typeof revision !== 'string' || !revisionPattern.test(revision) || /^0+$/.test(revision)) throw Error('Need a full revision to log this task')
  const context = event.task ?? (process.env.VODKA_TASK_ID && process.env.VODKA_TASK_ID + '/' + kind)
  const task = typeof context === 'string' && context.split('/').every(slug) && context.length <= 160
    ? context : kind + '/' + hash(JSON.stringify(context ?? event.subject ?? kind))
  const requested = String(event.outcome).toLowerCase()
  const outcome = ['accepted', 'rejected', 'reverted'].includes(requested) ? requested : 'unknown'
  const verification = String(event.verification).toLowerCase()
  return {
    schemaVersion: 1, task, revision: revision.toLowerCase(), kind, timestampUtc: new Date().toISOString(),
    model: slug(event.model ?? process.env.VODKA_MODEL), harness: slug(event.harness ?? process.env.VODKA_HARNESS),
    operationId: event.operationId ?? kind + '/' + outcome, outcome,
    verification: ['passed', 'failed'].includes(verification) ? verification : 'unverified',
    evidenceSha256: /^[a-f0-9]{64}$/i.test(event.evidenceSha256) ? event.evidenceSha256 : null,
    reasonCodes: [...new Set((event.reasonCodes ?? []).filter(c =>
      slug(c) && /^[A-Z][A-Z0-9_]{0,47}$/.test(c)))].sort(),
  }
}

async function withLock(file, append) {
  mkdirSync(dirname(file), { recursive: true, mode: 0o700 })
  const lock = file + '.lock'
  let fd
  for (let attempt = 0; fd === undefined; attempt++) {
    try { fd = openSync(lock, 'wx', 0o600) }
    catch (error) {
      if (error.code !== 'EEXIST') throw error
      if (attempt >= 200) throw Error('Outcome log busy. Check for an abandoned lock before retrying')
      await delay(25)
    }
  }
  try { return append() }
  finally { closeSync(fd); unlinkSync(lock) }
}

export async function recordOutcome(event, { file } = {}) {
  if (event.pending || event.terminal === false || event.fixture || event.dryRun || event.observation ||
      [event.status, event.outcome].some(value => String(value).toLowerCase() === 'pending')) return false
  const row = normalize(event)
  if (!row) return false
  file ??= privateFile()
  return withLock(file, () => {
    let text = ''
    try { text = readFileSync(file, 'utf8') } catch (error) { if (error.code !== 'ENOENT') throw error }
    const lines = text.split('\n')
    if (lines.pop() !== '') throw Error('Incomplete outcome tail. Preserve the log and repair it before retrying')
    let duplicate = false
    for (const line of lines) {
      let prior
      try { prior = JSON.parse(line) } catch { /* reject below without printing raw contents */ }
      if (typeof prior?.task !== 'string' || !prior.task || typeof prior.revision !== 'string' || !revisionPattern.test(prior.revision))
        throw Error('Malformed outcome history. Preserve the log and repair it before retrying')
      if (prior.task === row.task && prior.revision.toLowerCase() === row.revision &&
          (prior.operationId ?? prior.kind + '/' + prior.outcome) === row.operationId) duplicate = true
    }
    if (duplicate) return false
    const fd = openSync(file, 'a', 0o600)
    try {
      writeFileSync(fd, JSON.stringify(row) + '\n', 'utf8')
      fsyncSync(fd)
    } finally { closeSync(fd) }
    return true
  })
}

// Best effort: a local logging problem must never change the verification verdict.
export async function finishTask(event) {
  if (process.env.VODKA_EVIDENCE_FIXTURE === '1' || process.env.CI || process.env.NODE_TEST_CONTEXT || process.env.VODKA_FIXTURE ||
      process.env.VODKA_DRY_RUN || process.env.VODKA_OUTCOMES_DISABLED === '1') return false
  try { return await recordOutcome(event) }
  catch (error) {
    console.error('Outcome was not recorded:', error.code ?? error.message)
    return false
  }
}

// The host supplies the subject revision, never the revert commit or current checkout.
export function terminalEvent(event) {
  const { operation, task, revision, disposition, operationKey, evidenceSha256, actor } = event
  if (!['implementation', 'review', 'revert'].includes(operation) || !task ||
      typeof revision !== 'string' || !revisionPattern.test(revision) || event.terminal !== true ||
      typeof operationKey !== 'string' || !operationKey.trim() ||
      typeof evidenceSha256 !== 'string' || !/^[a-f0-9]{64}$/i.test(evidenceSha256))
    throw Error('Incomplete terminal callback')
  const outcome = operation === 'revert' ? (disposition === 'reverted' ? disposition : 'unknown')
    : ['accepted', 'rejected'].includes(disposition) ? disposition : 'unknown'
  return { ...event, kind: operation, outcome, pending: event.pending || disposition === 'pending',
    model: actor?.model, harness: actor?.harness,
    operationId: hash(JSON.stringify([operation, operationKey, outcome, evidenceSha256.toLowerCase()])) }
}

export async function finishOperation(event) {
  try { return await finishTask(terminalEvent(event)) }
  catch { console.error('Invalid terminal callback'); return false }
}

// Ignore the envelope UUID and clock when identifying retries of a report.
export function reportEvent(report, bytes = JSON.stringify(report)) {
  const { kind, payload = {}, verdict, checks = [] } = report
  const stage = payload.operation ?? (payload.mode === 'preflight' ? 'preflight' : undefined)
  const subject = kind === 'comparison'
    ? [payload.baseline?.evidenceSha256, payload.candidate?.evidenceSha256, payload.policySha256]
    : [payload.package?.payloadSha256, payload.inputSha256, payload.configSha256]
  const verification = verdict === 'PASS' ? 'passed'
    : verdict === 'REGRESSION' || (verdict === 'INVALID' && !checks.some(c => c.status === 'unverified'))
      ? 'failed' : 'unverified'
  return {
    kind: stage ? kind + '-' + stage : kind, subject, revision: payload.package?.revision ??
      report.producer?.revision ?? report.revision,
    fixture: report.fixture, dryRun: report.dryRun || stage === 'preflight', verification,
    evidenceSha256: hash(bytes), reasonCodes: checks.filter(c => c.status !== 'pass').map(c => c.id),
  }
}

const isMain = import.meta.main ?? (Boolean(process.argv[1]) && import.meta.url === pathToFileURL(resolve(process.argv[1])).href)
if (isMain) {
  const [mode, file] = process.argv.slice(2)
  const bytes = readFileSync(mode === '--report' ? file : 0)
  const event = JSON.parse(bytes.toString('utf8').replace(/^\uFEFF/, ''))
  if (mode === '--terminal') await finishOperation(event)
  else await finishTask(mode === '--report' ? reportEvent(event, bytes) : event)
}
