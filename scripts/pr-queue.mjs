// Keep pagination, classification and positive pair indexing in the scheduled reader.
import { execFileSync } from 'node:child_process'
import { appendFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { fileURLToPath, pathToFileURL } from 'node:url'
import * as queue from '../.github/scripts/pr-queue.mjs'

export const classify = queue.classify
const missing = new Set(['revision', 'paths', 'blobs', 'closingIssuesReferences'])

export function coverage(snapshot) {
  const incomplete = snapshot.rows.filter(row => row.gaps.some(key => missing.has(key)))
    .map(row => row.number).sort((a, b) => a - b)
  for (const row of snapshot.rows) {
    row.incompletePeers = incomplete.filter(number => number !== row.number)
    if (row.incompletePeers.length) row.overlap = 'unknown'
  }
  return snapshot
}

export function collect(...args) {
  return coverage(queue.collect(...args))
}

export function report(snapshot) {
  coverage(snapshot)
  const lines = [queue.report(snapshot)]
  const details = []
  let omitted = 0
  for (const row of snapshot.rows) {
    const peers = row.incompletePeers
    const extra = row.possibleOverlap.length - 8
    if (peers.length || extra > 0) {
      if (details.length === 100) {
        omitted++
        continue
      }
      const parts = ['- #' + row.number]
      if (peers.length) parts.push('overlap unknown with ' + peers.length + ' incomplete peer(s) ' +
        peers.slice(0, 8).map(n => '#' + n).join(', ') + (peers.length > 8 ? ' and ' + (peers.length - 8) + ' more' : ''))
      if (extra > 0) parts.push(extra + ' additional match(es) omitted above')
      details.push(parts.join(' | '))
    }
  }
  if (details.length) lines.push('### Partial overlap coverage', '',
    'Known matches remain useful. Missing metadata cannot rule out other matches. Use --json for all peers.', ...details)
  if (omitted) lines.push('', omitted + ' additional peer coverage row(s) omitted. Use --json for all rows.')
  return lines.join('\n') + '\n'
}

const isMain = import.meta.main ?? (Boolean(process.argv[1]) && import.meta.url === pathToFileURL(resolve(process.argv[1])).href)
if (isMain) {
  const reader = fileURLToPath(new URL('../.github/scripts/pr-queue.mjs', import.meta.url))
  const { GITHUB_STEP_SUMMARY, ...env } = process.env
  const snapshot = coverage(JSON.parse(execFileSync(process.execPath, [reader, '--json'],
    { env, encoding: 'utf8', maxBuffer: 64 * 1024 * 1024 })))
  const summary = report(snapshot)
  if (GITHUB_STEP_SUMMARY) appendFileSync(GITHUB_STEP_SUMMARY, summary)
  process.stdout.write(process.argv.includes('--json') ? JSON.stringify(snapshot) + '\n' : summary)
}
