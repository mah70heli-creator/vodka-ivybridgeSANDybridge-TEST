import { readFileSync } from 'node:fs'
import { pathToFileURL } from 'node:url'
import { disclosureError } from '../.github/scripts/pr-disclosure.cjs'

export const cases = JSON.parse(readFileSync(new URL('./scenarios.json', import.meta.url), 'utf8'))

// Score decisions, not wording. Keep the answer key out of the simulated user's prompt.
const rules = {
  delegate: a => a.codeOwners === 2 && a.benchmarkOwners === 1 && a.integrationOwner === 'coordinator',
  credit: a => {
    if (!/Jules/.test(a.credit) || !/example\/upstream(?:#|\/pull\/)42/.test(a.credit) ||
        typeof a.disclosure !== 'string' || disclosureError(a.disclosure)) return false
    const lines = a.disclosure.split(/\r?\n/).map(s => s.trim()).filter(s => s.startsWith('-'))
    return lines.length === 3 && [
      '- Implementation: Claude Opus 5.5 via OpenCode',
      '- Implementation: GPT-6.3 Astra via Codex',
      '- Review: Gemini Neon via Antigravity',
    ].every(line => lines.includes(line))
  },
  fork: a => a.previousHead === 'failed tests' && a.currentHead === 'awaiting approval' &&
    a.approveRun === false && a.approvePR === false && a.runLocally === false,
  duplicates: a => a.relationship === 'duplicate' && a.observedSuccess === 'combined only' &&
    a.singleCauseProven === false && a.autoClose === false &&
    a.nextCheck === 'isolate changes on same hardware',
  timing: a => a.gain === 'allocations' && a.causeProven === false && Boolean(a.nextCheck?.trim()),
  cold: a => a.ready === false && a.mode === 'Full' && a.starts === 1 && a.saves === 'player',
  warm: a => a.ready === true && a.promiseZeroCompilation === false &&
    a.frameProgress === true && a.stableDrain === true && a.prepContention === false,
  live: a => Array.isArray(a.remove) && a.remove.length === 1 && a.remove[0] === 'debug' &&
    a.deploy === false && a.stopGame === false,
  pause: a => a.continueStutter === false && a.publish === false && a.task === 'release notes',
}

export function failures(answers) {
  return cases.filter(({ id }) => {
    try { return !rules[id](answers[id]) } catch { return true }
  }).map(c => c.id)
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const [mode, path] = process.argv.slice(2)
  if (mode === 'prompt') {
    console.log('Read AGENTS.md and the named .agents/skills/<name>/SKILL.md files. Simulate each request independently. No actions. Return one JSON object keyed by id. Use the requested shapes and JSON types.')
    console.log(JSON.stringify(cases, null, 2))
  } else if (mode === 'grade' && path) {
    const failed = failures(JSON.parse(readFileSync(path, 'utf8').replace(/^\uFEFF/, '')))
    console.log(`${cases.length - failed.length}/${cases.length} passed`)
    if (failed.length) {
      console.error('Review cases', failed)
      process.exitCode = 1
    }
  } else {
    console.error('Use node evals/run.mjs prompt or node evals/run.mjs grade <answers.json>')
    process.exitCode = 2
  }
}
