const { appendFileSync, readFileSync } = require('node:fs')

const heading = '## AI Disclosure'
const noAI = 'No AI assistance used.'
const human = '- Implementation: Human'
const credit = /^- (Implementation|Review): (.+)$/
const verification = '- Human verification: '

// Examples in the template and in Markdown code blocks aren't declarations.
function visibleLines(body) {
  const lines = []
  let fence
  for (const raw of (body ?? '').replace(/<!--[\s\S]*?(?:-->|$)/g, '').split(/\r?\n/)) {
    const line = raw.trimEnd().replace(/^ {0,3}/, '')
    const marker = line.match(/^`{3,}|^~{3,}/)?.[0]
    if (fence) {
      if (line === marker && marker.startsWith(fence)) fence = null
    } else if (marker) {
      fence = marker
    } else if (line) {
      lines.push(line)
    }
  }
  return lines
}

// Check for missing details, without maintaining a list of allowed models.
const placeholders = new Set([
  '', 'na', 'no', 'none', 'nil', 'null', 'tbd', 'todo', 'unknown', 'unknownmodel',
  'notapplicable', 'notreported', 'unspecified', 'placeholder', 'example', 'test',
  'ai', 'human', 'model', 'modelname', 'yourmodel', 'harness', 'harnessname',
  'yourharness', 'tool', 'toolname', 'name', 'yes', 'xxx', 'fillin', 'notprovided',
])

function provided(value) {
  const key = value.toLowerCase().replace(/[^\p{L}\p{N}]/gu, '')
  return key.length > 1 && !placeholders.has(key) && !/[<>\[\]{}]/.test(value)
}

function disclosureError(body) {
  const lines = visibleLines(body)
  const start = lines.indexOf(heading)
  if (start < 0 || start !== lines.lastIndexOf(heading)) {
    return 'End the PR description with one ## AI Disclosure section.'
  }
  const entries = lines.slice(start + 1)
  if (lines.slice(0, start).some(line => line === noAI || credit.test(line))) {
    return 'Keep all disclosure statements together under ## AI Disclosure.'
  }
  if (entries.length === 1 && entries[0] === noAI) return null
  if (entries.includes(noAI)) return 'Use the no-AI statement alone, without other entries.'

  const roles = new Set()
  const humanOnly = entries.includes(human)
  let verified = false
  for (const line of entries) {
    if (line === human) continue
    if (line.startsWith(verification)) {
      if (verified || !provided(line.slice(verification.length))) {
        return 'Give one observed human check or omit the Human verification line.'
      }
      verified = true
      continue
    }
    const match = line.match(credit)
    if (!match) return 'Use one Implementation or Review bullet per model and harness.'
    const [model, harness, extra] = match[2].split(/\s+via\s+/i)
    if (extra !== undefined || !harness || !provided(harness) ||
        (model !== 'Unknown model' && !provided(model))) {
      return 'Each AI credit needs a model and harness, for example GPT-6.3 Astra via Codex.'
    }
    roles.add(match[1])
  }
  if (humanOnly && roles.has('Implementation')) return 'Use Human only for entirely human implementation.'
  if (roles.has('Implementation') || (humanOnly && roles.has('Review'))) return null
  return 'State who implemented the change. For human implementation with AI review, credit the reviewer too.'
}

module.exports = { disclosureError }

if (require.main === module) {
  const event = JSON.parse(readFileSync(process.env.GITHUB_EVENT_PATH, 'utf8'))
  const pr = process.argv[2] ? JSON.parse(readFileSync(process.argv[2], 'utf8')) : event.pull_request
  if (pr.number !== event.pull_request.number || pr.head.sha !== event.pull_request.head.sha) {
    throw Error('The PR head changed. Use the run for its current commit.')
  }
  const error = disclosureError(pr.body)
  // Only fixed messages reach Actions logs and Markdown, never contributor text.
  if (error) {
    console.error(`::error title=AI disclosure::${error} Edit the PR description to rerun this check. See the job summary for examples.`)
    process.exitCode = 1
  }
  appendFileSync(process.env.GITHUB_STEP_SUMMARY, error ? `### AI disclosure needs an edit

${error}

Edit the PR description to rerun this check. End it with \`## AI Disclosure\` and either
the exact line \`No AI assistance used.\` or credits like these outside HTML comments.

    - Implementation: GPT-6.3 Astra via Codex
    - Review: Claude Opus 5.5 via OpenCode

Repeat credits for each implementing model, including code-writing subagents.
Omit unused reviews. For AI review of human work, use \`- Implementation: Human\` with a Review line.
If a harness gives no model name, use \`Unknown model via Codex\` with the actual harness.
` : 'AI disclosure format accepted. Attribution is self-reported.\n')
}
