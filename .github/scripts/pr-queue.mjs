// Only base-repository metadata. No checkouts, contributor commands or writes.
import { execFileSync } from 'node:child_process'
import { appendFileSync } from 'node:fs'
import { posix, resolve } from 'node:path'
import { pathToFileURL } from 'node:url'
import { regressions } from '../../scripts/regressions.mjs'
import { finishTask } from '../../scripts/outcomes.mjs'

const identity = 'number state headRefOid baseRefName baseRefOid changedFiles'
const target = 'defaultBranchRef { name target { oid } }'
const selections = {
  closingIssuesReferences: 'number state repository { nameWithOwner }',
  labels: 'name',
  checkSuites: 'status conclusion workflowRun { event databaseId workflow { databaseId } }',
}
function field(key, after = '') {
  const suites = key === 'checkSuites'
  const connection = key + '(first:100' + (suites ? ', filterBy:{appId:15368}' : '') + after +
    ') { totalCount pageInfo { hasNextPage endCursor } nodes { ' + selections[key] + ' } }'
  return suites ? 'commits(last:1) { nodes { commit { oid ' + connection + ' } } }' : connection
}
const details = identity + ' isDraft title ' + Object.keys(selections).map(k => field(k)).join(' ')
const query = 'query Queue($owner:String!, $repo:String!, $cursor:String) { repository(owner:$owner, name:$repo) { ' +
  target + ' pullRequests(states:OPEN, first:50, after:$cursor, orderBy:{field:CREATED_AT,direction:ASC}) {' +
  ' totalCount pageInfo { hasNextPage endCursor } nodes { ' + details + ' } } } }'

const unique = values => [...new Set(values)].sort()
const numeric = (a, b) => a - b
const oid = value => typeof value === 'string' && /^[a-f0-9]{40}$/i.test(value)
const states = ['failed', 'action', 'pending', 'incomplete', 'unknown', 'observedSuccess']
const staleOrder = ['wrong-target', 'diverged', 'behind', 'unknown', 'current']
const sortRows = (a, b) => states.indexOf(a.state) - states.indexOf(b.state) ||
  staleOrder.indexOf(a.ancestry) - staleOrder.indexOf(b.ancestry) ||
  Number(!a.issues.length) - Number(!b.issues.length) || a.number - b.number

function ancestry(pr) {
  const { tip, comparison, baseRefName, baseRefOid, targetBranch, headRefOid } = pr
  if (baseRefName && targetBranch && baseRefName !== targetBranch) return 'wrong-target'
  if (!targetBranch || !baseRefName || ![tip, baseRefOid, headRefOid, comparison?.merge_base_commit?.sha].every(oid) ||
      !Number.isSafeInteger(comparison.behind_by) || comparison.behind_by < 0) return 'unknown'
  if (comparison.behind_by > 0 && comparison.merge_base_commit.sha !== tip) {
    if (comparison.status === 'diverged') return 'diverged'
    if (comparison.status === 'behind') return 'behind'
  }
  return comparison.behind_by === 0 && comparison.merge_base_commit.sha === tip &&
    ['ahead', 'identical'].includes(comparison.status) ? 'current' : 'unknown'
}

function hardware(pr, labels, paths) {
  const rules = {
    rtx: /\brtx(?:\s*\d+)?\b/i,
    'rx6000+': /\b(?:rx[\s-]*[6-9]\d{3}|rdna[\s-]*[2-9])\b/i,
    'out-of-scope': /\b(?:gtx\d*|intel[\s-]+arc|arc[\s-]+[ab]\d+|rx[\s-]*[1-5]\d{3}|rdna[\s-]*1|[1-7]\s*(?:gib|gb))\b/i,
  }
  const evidence = []
  const matches = new Set()
  for (const [source, values] of Object.entries({ title: [pr.title ?? ''], label: labels, path: paths })) {
    for (const [tag, pattern] of Object.entries(rules)) {
      if (values.some(value => pattern.test(value.replaceAll('_', ' ')))) {
        evidence.push({ source, tag })
        matches.add(tag)
      }
    }
  }
  const scope = matches.size > 1 ? 'mixed' : [...matches][0] ?? 'generic'
  return { scope, scopeEvidence: evidence }
}

export function classify(pr, repository) {
  const commit = pr.commits?.nodes?.[0]?.commit
  const suites = commit?.checkSuites
  const latest = new Map()
  const seen = new Set()
  let incomplete = !suites || commit.oid !== pr.headRefOid || suites.pageInfo?.hasNextPage !== false ||
    !Array.isArray(suites.nodes) || suites.nodes.length !== suites.totalCount
  for (const suite of suites?.nodes ?? []) {
    if (!suite) {
      incomplete = true
      continue
    }
    const run = suite.workflowRun
    if (!run?.event || !suite.status || (suite.status === 'COMPLETED' && !suite.conclusion)) incomplete = true
    if (run?.event !== 'pull_request') continue
    const id = run.workflow?.databaseId
    if (!id || !Number.isSafeInteger(run.databaseId) || (suite.conclusion && !/^[A-Z_]+$/.test(suite.conclusion))) {
      incomplete = true
      continue
    }
    // Reruns use the same run ID. Ambiguous results need manual inspection.
    const prior = latest.get(id)
    if (seen.has(run.databaseId)) {
      incomplete = true
      if (prior?.id === run.databaseId) prior.result = 'AMBIGUOUS'
    }
    seen.add(run.databaseId)
    if (!prior || prior.id < run.databaseId) {
      latest.set(id, { id: run.databaseId,
        result: suite.status === 'COMPLETED' ? suite.conclusion : 'PENDING' })
    }
  }
  const runs = [...latest.values()]
  const has = (...states) => runs.some(r => states.includes(r.result))
  let state = 'unknown'
  if (incomplete) state = 'incomplete'
  else if (has('FAILURE', 'TIMED_OUT', 'STARTUP_FAILURE')) state = 'failed'
  else if (has('ACTION_REQUIRED')) state = 'action'
  else if (has('PENDING')) state = 'pending'
  else if (runs.length && runs.every(r => r.result === 'SUCCESS')) state = 'observedSuccess'
  const issueList = pr.closingIssuesReferences
  const issues = unique((issueList?.nodes ?? []).filter(i => i?.state === 'OPEN' &&
    i.repository?.nameWithOwner?.toLowerCase() === repository.toLowerCase() && Number.isSafeInteger(i.number))
    .map(i => i.number)).sort(numeric)
  const files = pr.files?.nodes ?? []
  const normalize = p => posix.normalize(p.replaceAll('\\', '/'))
  const current = unique(files.map(f => f?.path).filter(Boolean).map(normalize))
  const renameSources = unique(files.map(f => f?.previous_filename).filter(Boolean).map(normalize))
  const paths = unique([...current, ...renameSources])
  const partialPaths = pr.files?.pageInfo?.hasNextPage !== false ||
    current.length !== files.length || current.length !== pr.changedFiles
  const touchesGithub = paths.some(path => path.startsWith('.github/'))
  const tests = regressions.filter(r => [r.testFile, ...r.paths].some(path => paths.includes(path))).map(r => r.test).sort()
  const blobs = unique(files.filter(f => oid(f?.sha)).map(f => f.sha.toLowerCase()))
  // Shader identifiers are explicit 64-bit keys, never basenames or Git object IDs.
  const shaders = unique(paths.flatMap(path => path.match(/(?<![a-f0-9])[a-f0-9]{16}(?![a-f0-9])/gi) ?? [])
    .map(id => id.toLowerCase()))
  const labels = unique((pr.labels?.nodes ?? []).map(l => l?.name).filter(Boolean))
  const gaps = [...(pr.gaps ?? [])]
  if (partialPaths) gaps.push('paths')
  if (files.some(f => !oid(f?.sha))) gaps.push('blobs')
  if (incomplete) gaps.push('checkSuites')
  for (const key of ['closingIssuesReferences', 'labels']) {
    const c = pr[key]
    if (c?.pageInfo?.hasNextPage !== false || !Array.isArray(c.nodes) || c.nodes.length !== c.totalCount ||
        c.nodes.some(n => key === 'labels' ? !n?.name : !n?.repository?.nameWithOwner || !n.state || !n.number)) gaps.push(key)
  }
  const status = ancestry(pr)
  if (status === 'unknown') gaps.push('ancestry')
  if (gaps.includes('revision')) state = 'incomplete'
  const tags = hardware(pr, labels, paths)
  return { number: pr.number, head: pr.headRefOid, baseRef: pr.baseRefName, base: pr.baseRefOid,
    targetBranch: pr.targetBranch, tip: pr.tip, mergeBase: pr.comparison?.merge_base_commit?.sha ?? null,
    behind: pr.comparison?.behind_by ?? null, ancestry: status, files: pr.changedFiles, draft: pr.isDraft,
    tests, partialPaths, touchesGithub, needsWorkflowInspection: touchesGithub || partialPaths,
    state, runs: runs.sort((a, b) => a.id - b.id), issues, moreIssues: gaps.includes('closingIssuesReferences'),
    paths, renameSources, labels, blobs, shaders, gaps: unique(gaps), ...tags,
    scope: gaps.length ? 'unknown' : tags.scope, overlap: gaps.length ? 'unknown' : 'checked', possibleOverlap: [] }
}

function indexPairs(rows) {
  const related = new Map(rows.map(r => [r.number, new Map()]))
  for (const [key, reason] of Object.entries({
    paths: 'sharedPath', blobs: 'sharedBlob', shaders: 'sharedShader', issues: 'sharedIssue',
  })) {
    const index = new Map()
    for (const row of rows) for (const value of row[key]) {
      if (!index.has(value)) index.set(value, [])
      const previous = index.get(value)
      for (const peer of previous) {
        for (const [a, b] of [[row.number, peer], [peer, row.number]]) {
          const pairs = related.get(a)
          if (!pairs.has(b)) pairs.set(b, new Set())
          pairs.get(b).add(reason)
        }
      }
      previous.push(row.number)
    }
  }
  for (const row of rows) row.possibleOverlap = [...related.get(row.number)]
    .sort(([a], [b]) => a - b).map(([number, reasons]) => ({ number, reasons: [...reasons].sort() }))
}

const connection = (pr, key) => key === 'checkSuites' ? pr.commits?.nodes?.[0]?.commit?.checkSuites : pr[key]
const moved = new Error('Revision moved during pagination')
function hydrate(pr, vars, repo, request, rest) {
  pr = structuredClone(pr)
  const pinned = { ...pr, tip: repo.defaultBranchRef?.target?.oid, targetBranch: repo.defaultBranchRef?.name }
  function fetch(fields, cursor) {
    const query = 'query Detail($owner:String!,$repo:String!,$number:Int!' + (cursor ? ',$cursor:String!' : '') +
      ') { repository(owner:$owner,name:$repo) { ' + target + ' pullRequest(number:$number) { ' + fields + ' } } }'
    const response = request({ query, variables: { ...vars, number: pr.number, ...(cursor ? { cursor } : {}) } })
    if (response.errors?.length || !response.data?.repository?.pullRequest) throw Error('Partial PR metadata')
    return response.data.repository
  }
  function check(fields, cursor) {
    const data = fetch(identity + ' ' + fields, cursor)
    if (identity.split(' ').some(k => data.pullRequest[k] !== pr[k]) ||
        data.defaultBranchRef?.target?.oid !== pinned.tip || data.defaultBranchRef?.name !== pinned.targetBranch) throw moved
    return data.pullRequest
  }
  const gaps = []
  for (const key of Object.keys(selections)) {
    const c = connection(pr, key)
    try {
      for (let page = 1; c?.pageInfo?.hasNextPage && page < 30; page++) {
        const cursor = c.pageInfo.endCursor
        if (!cursor) break
        const detail = check(field(key, ', after:$cursor'), cursor)
        if (key === 'checkSuites' && detail.commits?.nodes?.[0]?.commit?.oid !== pr.headRefOid) throw moved
        const next = connection(detail, key)
        if (next.totalCount !== c.totalCount || !next.nodes.length || cursor === next.pageInfo.endCursor) break
        c.nodes.push(...next.nodes)
        c.pageInfo = next.pageInfo
      }
    } catch (error) {
      if (error === moved) throw error
      gaps.push(key)
    }
  }
  const nodes = []
  const base = 'repos/' + vars.owner + '/' + vars.repo
  try {
    for (let page = 1; page <= 30 && nodes.length < pr.changedFiles; page++) {
      const files = rest(base + '/pulls/' + pr.number + '/files?per_page=100&page=' + page)
      for (const f of files) nodes.push({ path: f.filename, previous_filename: f.previous_filename, sha: f.sha })
      if (files.length < 100) break
    }
  } catch { gaps.push('paths') }
  const files = { nodes, pageInfo: { hasNextPage: nodes.length !== pr.changedFiles } }
  let comparison
  if (oid(pinned.tip) && oid(pr.headRefOid)) {
    try { comparison = rest(base + '/compare/' + pinned.tip + '...' + pr.headRefOid + '?per_page=1') }
    catch { gaps.push('ancestry') }
  }
  try { check('') } catch (error) {
    if (error === moved) throw error
    gaps.push('revision')
  }
  return { ...pinned, files, comparison, gaps }
}

function snapshot(repository, request, { rest, clock = () => new Date() }) {
  const [owner, repo] = repository.split('/')
  let cursor = null
  const rows = new Map()
  let expected, tip
  do {
    const response = request({ query, variables: { owner, repo, cursor } })
    if (response.errors?.length) throw Error('GitHub returned partial data. Retry the report.')
    const data = response.data.repository
    const page = data.pullRequests
    expected ??= page.totalCount
    tip ??= data.defaultBranchRef?.target?.oid
    if (data.defaultBranchRef?.target?.oid !== tip || expected !== page.totalCount) throw moved
    for (const pr of page.nodes) {
      if (!Number.isSafeInteger(pr?.number) || pr.number <= 0) throw Error('Invalid PR number')
      if (rows.has(pr.number)) throw Error('Duplicate PR during pagination. Retry the report.')
      const complete = rest ? hydrate(pr, { owner, repo }, data, request, rest) : pr
      rows.set(pr.number, classify(complete, repository))
    }
    if (page.pageInfo.hasNextPage === false) break
    if (!page.pageInfo.endCursor || !page.nodes.length || rows.size >= expected) throw Error('Missing pagination data')
    cursor = page.pageInfo.endCursor
  } while (true)
  if (rows.size !== expected) throw Error('Incomplete PR list')
  const sorted = [...rows.values()].sort(sortRows)
  indexPairs(sorted)
  return { repository, generated: clock().toISOString(), rows: sorted }
}

export function collect(repository, request, options = {}) {
  if (!/^[\w.-]+\/[\w.-]+$/.test(repository)) throw Error('Invalid repository')
  try { return snapshot(repository, request, options) }
  catch (error) {
    if (error !== moved) throw error
    return snapshot(repository, request, options)
  }
}

export function report({ repository, generated, rows }) {
  const base = 'https://github.com/' + repository
  const link = p => '[#' + p.number + '](' + base + '/pull/' + p.number + '/checks)'
  const active = rows.filter(p => !p.draft)
  const lines = ['## PR checks at ' + generated, '',
    active.length + ' non-drafts, ' + (rows.length - active.length) + ' drafts listed separately.',
    'Observed head runs only. Recheck the diff, current SHA and workflow before approval.',
    'Review incomplete metadata manually. Suggested tests have not run.', '']
  const labels = { failed: 'Failed', action: 'Action required', pending: 'Pending',
    incomplete: 'Incomplete metadata', unknown: 'No conclusive run', observedSuccess: 'Observed runs succeeded' }
  for (const [state, label] of Object.entries(labels)) {
    const group = active.filter(p => p.state === state)
    lines.push('- ' + label + ' - ' + group.length)
  }
  const inspection = active.filter(p => p.needsWorkflowInspection)
  const touched = inspection.filter(p => p.touchesGithub)
  const partial = inspection.filter(p => p.partialPaths)
  lines.push('', '### Workflow inspection needed - ' + inspection.length, '',
    'Changes under `.github/` - ' + touched.length + ' · incomplete file lists - ' + partial.length +
    '. Counts can overlap. Inspect the full diff even if observed runs succeeded.', '')
  // Show confirmed changes first, then PRs where the path sample cannot rule them out.
  const examples = [...touched, ...partial.filter(p => !p.touchesGithub)]
  for (const p of examples.slice(0, 10)) {
    const reasons = []
    if (p.touchesGithub) reasons.push('changes under `.github/`')
    if (p.partialPaths) reasons.push('incomplete file list')
    lines.push('- [#' + p.number + '](' + base + '/pull/' + p.number + '/files) · ' + reasons.join(', '))
  }
  const shared = new Map()
  for (const p of active) for (const issue of p.issues) {
    if (!shared.has(issue)) shared.set(issue, [])
    shared.get(issue).push(p)
  }
  lines.push('', '### Shared open issues', '')
  const overlaps = [...shared].filter(([, prs]) => prs.length > 1)
  if (!overlaps.length) lines.push('No shared issues observed.')
  for (const [issue, prs] of overlaps.sort(([a], [b]) => a - b).slice(0, 20)) {
    lines.push('- [Issue ' + issue + '](' + base + '/issues/' + issue + ') - ' + prs.sort((a, b) => a.number - b.number).map(link).join(', '))
  }
  if (active.some(p => p.moreIssues)) lines.push('Some issue lists were truncated.')
  for (const state of ['failed', 'action']) {
    const group = active.filter(p => p.state === state)
    if (!group.length) continue
    lines.push('', '### ' + labels[state] + ' · first 10, linked issues first', '')
    for (const p of group.slice(0, 10)) {
      const runs = p.runs.map(r => '[' + r.result + '](' + base + '/actions/runs/' + r.id + ')')
      lines.push('- ' + link(p) + ' · ' + (oid(p.head) ? p.head.slice(0, 10) : 'unknown') + ' · ' + p.files + ' files · ' + runs.join(', '))
      for (const name of p.tests) lines.push('  - Suggested test `' + name + '`')
      if (p.partialPaths) lines.push('  - Partial path coverage. Inspect the complete diff.')
    }
  }
  lines.push('', '### Scope and possible overlap', '',
    'Shared metadata is a review hint only. No equivalence or acceptance is inferred.')
  for (const p of rows.slice(0, 100)) {
    lines.push('- ' + link(p) + (p.draft ? ' (draft)' : '') + ' | ' + p.ancestry + ' | ' + p.scope +
      (p.gaps.length ? ' | gaps: ' + p.gaps.join(', ') : '') +
      (p.possibleOverlap.length ? ' | possibleOverlap: ' + p.possibleOverlap.slice(0, 8)
        .map(pair => '#' + pair.number + ' (' + pair.reasons.join(', ') + ')').join(', ') : ''))
  }
  if (rows.length > 100) lines.push('Showing first 100. Use --json for the full inventory.')
  return lines.join('\n') + '\n'
}

const isMain = import.meta.main ?? (Boolean(process.argv[1]) && import.meta.url === pathToFileURL(resolve(process.argv[1])).href)
if (isMain) {
  const repository = process.env.GITHUB_REPOSITORY || 'skuza-oss/vodka'
  const api = (args, input) => JSON.parse(execFileSync('gh', ['api', ...args],
    { input, encoding: 'utf8', timeout: 45000, maxBuffer: 16 * 1024 * 1024 }))
  try {
    const snapshot = collect(repository, payload => api(['graphql', '--input', '-'], JSON.stringify(payload)),
      { rest: path => api([path]) })
    const summary = report(snapshot)
    if (process.env.GITHUB_STEP_SUMMARY) appendFileSync(process.env.GITHUB_STEP_SUMMARY, summary)
    process.stdout.write(process.argv.includes('--json') ? JSON.stringify(snapshot) + '\n' : summary)
  } finally {
    // A digest is an observation, never a terminal review outcome.
    await finishTask({ kind: 'queue', observation: true })
  }
}
