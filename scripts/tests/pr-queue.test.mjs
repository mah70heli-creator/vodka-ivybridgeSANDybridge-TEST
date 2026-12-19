import test from 'node:test'
import assert from 'node:assert/strict'
import { classify, collect, report } from '../pr-queue.mjs'

const repo = 'example/project'
const suite = (conclusion, databaseId = 5, workflow = 1, event = 'pull_request') => ({
  status: 'COMPLETED', conclusion, workflowRun: { event, databaseId, workflow: { databaseId: workflow } },
})
function pr(number, ...nodes) {
  return {
    number, headRefOid: 'abc', changedFiles: 1, isDraft: false,
    files: { pageInfo: { hasNextPage: false }, nodes: [{ path: 'crates/larp-game/src/prompts.rs' }] },
    closingIssuesReferences: { pageInfo: {}, nodes: [
      { number: 42, repository: { nameWithOwner: repo }, state: 'OPEN' },
      { number: 17, repository: { nameWithOwner: 'other/repo' }, state: 'OPEN' },
    ] },
    commits: { nodes: [{ commit: { oid: 'abc', checkSuites: {
      totalCount: nodes.length, nodes, pageInfo: { hasNextPage: false },
    } } }] },
  }
}
const state = (...suites) => classify(pr(1, ...suites), repo).state

test('a workflow awaiting action is distinct from failure, even after a previous failure', () => {
  assert.equal(state(suite('ACTION_REQUIRED'), suite('FAILURE', 4)), 'action')
  assert.equal(state(suite('FAILURE'), suite('ACTION_REQUIRED', 6, 2)), 'failed')
  assert.equal(state(suite('SUCCESS'), { ...suite(null, 6, 2), status: 'IN_PROGRESS' }), 'pending')
  assert.equal(state(suite('SUCCESS'), suite('FAILURE', 6, 2, 'push')), 'observedSuccess')
  assert.equal(state(suite('ACTION_REQUIRED'), suite('SUCCESS', 6)), 'observedSuccess')
})

test('no success inferred from missing, truncated, stale, or cancelled checks', () => {
  assert.equal(state(), 'unknown')
  assert.equal(state(suite('CANCELLED')), 'unknown')
  assert.equal(state(suite('SUCCESS', 7, 1, 'pull_request_target')), 'unknown')
  const p = pr(2, suite('SUCCESS'))
  p.commits.nodes[0].commit.checkSuites.pageInfo.hasNextPage = true
  assert.equal(classify(p, repo).state, 'incomplete')
  assert.equal(classify({ ...pr(1, suite('SUCCESS')), headRefOid: 'new' }, repo).state, 'incomplete')
})

const page = (nodes, endCursor = null) => ({ data: { repository: { pullRequests: {
  totalCount: 3, nodes, pageInfo: { hasNextPage: !!endCursor, endCursor },
} } } })

test('the query includes up to 100 Actions suites and a later run can change the result', () => {
  const runs = Array.from({ length: 100 }, (_, i) => suite('SUCCESS', i + 1))
  const failed = pr(1, ...runs.slice(0, 10), suite('FAILURE', 11))
  const complete = pr(2, ...runs)
  const truncated = pr(3, ...runs)
  truncated.commits.nodes[0].commit.checkSuites.pageInfo.hasNextPage = true
  const snap = collect(repo, ({ query }) => {
    assert.match(query.replace(/\s/g, ''), /checkSuites\(first:100,filterBy:\{appId:15368\}\)/)
    return page([failed, complete, truncated])
  })
  assert.deepEqual(snap.rows.map(p => p.state), ['failed', 'incomplete', 'observedSuccess'])
  assert.equal(snap.rows[2].runs[0].id, 100)
  const suites = complete.commits.nodes[0].commit.checkSuites
  suites.totalCount++
  assert.equal(classify(complete, repo).state, 'incomplete')
  suites.totalCount--
  delete suites.pageInfo
  assert.equal(classify(complete, repo).state, 'incomplete')
})

test('workflow inspection is independent of success and keeps changed paths out of Markdown', () => {
  const touched = pr(1, suite('SUCCESS'))
  touched.files.nodes[0].path = '.github/scripts/![untrusted](https://example.com/)'
  const partial = pr(2, suite('SUCCESS'))
  partial.changedFiles = 31
  const clean = pr(3, suite('SUCCESS'))
  clean.files.nodes[0].path = 'docs/.github/workflows/example.yml'
  const snap = collect(repo, () => page([touched, partial, clean]))
  const json = JSON.stringify(snap)
  assert.deepEqual(JSON.parse(json).rows.map(p =>
    [p.state, p.touchesGithub, p.partialPaths, p.needsWorkflowInspection]), [
    ['observedSuccess', true, false, true],
    ['observedSuccess', false, true, true],
    ['observedSuccess', false, false, false],
  ])
  const text = report(snap)
  assert.match(text, /Observed runs succeeded - 3/)
  assert.match(text, /Workflow inspection needed - 2/)
  assert.match(text, /\.github\/.*1.*incomplete file lists.*1/)
  assert.match(text, /pull\/1\/files/)
  assert.match(text, /pull\/2\/files/)
  assert.doesNotMatch(text, /untrusted|pull\/3\/files/)
})

test('inspection examples are bounded, count each non-draft once and flag missing paths', () => {
  const rows = Array.from({ length: 12 }, (_, i) => {
    const p = pr(i + 1, suite('SUCCESS'))
    p.files.nodes[0].path = '.github/workflows/test.yml'
    p.files.pageInfo.hasNextPage = true
    p.isDraft = i === 0
    return classify(p, repo)
  })
  const text = report({ repository: repo, rows })
  assert.match(text, /Workflow inspection needed - 11/)
  assert.match(text, /\.github\/.*11.*incomplete file lists.*11/)
  assert.equal(text.match(/\/files\)/g).length, 10)
  assert.match(text, /pull\/1\/checks\) \(draft\)/)
  for (const files of [null, { pageInfo: { hasNextPage: false }, nodes: [null] }]) {
    const row = classify({ ...pr(1), files }, repo)
    assert.equal(row.partialPaths, true)
    assert.equal(row.needsWorkflowInspection, true)
  }
})

test('pagination, local issue overlaps, and drafts separated without rendering contributor text', () => {
  const a = pr(1, suite('ACTION_REQUIRED'))
  a.title = '![untrusted](https://example.com/)'
  a.changedFiles = 31
  const b = pr(2, suite('FAILURE'))
  const draft = { ...pr(3, suite('FAILURE')), isDraft: true }
  const snap = collect(repo, ({ variables }) => variables.cursor === 'next'
    ? page([b, draft]) : page([a], 'next'))
  const text = report(snap)
  assert.match(text, /Issue 42.*#1.*#2/)
  assert.match(text, /Failed - 1/)
  assert.match(text, /Action required - 1/)
  assert.doesNotMatch(text, /Issue 17|untrusted/)
  assert.match(text, /pull\/3\/checks\) \(draft\)/)
  assert.match(text, /actions\/runs\/5/)
  assert.match(text, /Suggested test .*driving_partner/)
  assert.match(text, /Partial path coverage/)
})

test('partial and inconsistent snapshots fail closed', () => {
  assert.throws(() => collect(repo, () => ({ errors: [{}] })), /partial/)
  assert.throws(() => collect(repo, () => page([pr(1)])), /Incomplete/)
  assert.throws(() => collect(repo, () => page([pr(1), pr(1)])), /Duplicate/)
})

const tip = 'a'.repeat(40)
const head = 'b'.repeat(40)
const blob = 'c'.repeat(40)
const other = 'd'.repeat(40)
const clock = () => new Date('2026-12-16T00:00:00Z')
const complete = nodes => ({ totalCount: nodes.length, nodes, pageInfo: { hasNextPage: false } })
function fixture(number, title) {
  const p = pr(number, suite('SUCCESS'))
  p.commits.nodes[0].commit.oid = head
  return { ...p, title, headRefOid: head, tip, state: 'OPEN', baseRefName: 'main', baseRefOid: tip,
    targetBranch: 'main', labels: complete([]), closingIssuesReferences: complete(p.closingIssuesReferences.nodes),
    files: complete([{ path: 'shaders/1234567890abcdef.dxil', sha: blob }]),
    comparison: { status: 'ahead', merge_base_commit: { sha: tip }, behind_by: 0 } }
}
function inventory(nodes) {
  return collect(repo, () => ({ data: { repository: { pullRequests: complete(nodes) } } }), { clock })
}

test('different coverage in #1928 and #1161 survives pairwise overlap, without transitive duplicates', () => {
  const a = fixture(1928, 'RTX 3070 and Intel Arc')
  const b = fixture(1161, 'RX 6800 and RTX')
  b.files.nodes.push({ path: 'extra.rs', sha: other })
  b.changedFiles++
  const c = fixture(7, 'shared cleanup')
  c.files.nodes = [{ path: 'elsewhere/extra.rs', sha: head, previous_filename: 'extra.rs' }]
  c.closingIssuesReferences = complete([])
  const snap = inventory([a, b, c])
  b.files.nodes.reverse()
  assert.deepEqual(inventory([c, b, a]), snap)
  const [first, second, third] = snap.rows
  assert.deepEqual(snap.rows.map(p => p.number), [1161, 1928, 7])
  assert.deepEqual(snap.rows.map(p => p.scope), ['mixed', 'mixed', 'generic'])
  assert.deepEqual(second.possibleOverlap, [{ number: 1161, reasons: ['sharedBlob', 'sharedIssue', 'sharedPath', 'sharedShader'] }])
  assert.deepEqual(third.possibleOverlap, [{ number: 1161, reasons: ['sharedPath'] }])
  assert.equal(first.possibleOverlap.length, 2)
  assert.deepEqual(second.scopeEvidence[0], { source: 'title', tag: 'rtx' })
  assert.doesNotMatch(JSON.stringify(snap), /duplicate|autoClose/i)
})

test('missing hashes or truncated pages expose gaps, case and basenames do not match', () => {
  const a = fixture(1, 'RTX')
  const b = fixture(2, 'RX 6000+')
  const c = fixture(3, 'GTX')
  assert.deepEqual([a,b,c].map(p => classify(p, repo).scope), ['rtx', 'rx6000+', 'out-of-scope'])
  a.files.nodes = [{ path: 'a/File.rs' }]
  b.files.nodes = [{ path: 'b/File.rs', sha: blob }]
  c.files.nodes = [{ path: 'a/file.rs', sha: other }]
  b.labels.pageInfo.hasNextPage = true
  for (const p of [a,b,c]) p.closingIssuesReferences = complete([])
  const { rows } = inventory([a,b,c])
  assert.ok(rows.every(r => r.possibleOverlap.length === 0))
  assert.deepEqual(rows.slice(0, 2).map(p => [p.scope,p.overlap,p.gaps]),
    [['unknown','unknown',['blobs']], ['unknown','unknown',['labels']]])
})

test('ancestry needs comparison metadata even when baseRefOid equals tip', () => {
  const p = fixture(1, 'RTX')
  assert.equal(classify(p, repo).ancestry, 'current')
  for (const status of ['behind', 'diverged']) {
    p.comparison = { status, merge_base_commit: { sha: other }, behind_by: 4 }
    assert.equal(classify(p, repo).ancestry, status)
  }
  delete p.comparison
  assert.equal(classify(p, repo).ancestry, 'unknown')
  p.baseRefName = 'feature'
  assert.equal(classify(p, repo).ancestry, 'wrong-target')
  assert.equal(state(suite('SUCCESS', 8), suite('SUCCESS', 4), suite('FAILURE', 4)), 'incomplete')
})

test('collect pages files, labels, issues and suites, repins moved heads and bounds retries', () => {
  const p = fixture(1, 'renderer')
  p.changedFiles = 101
  const base = { defaultBranchRef: { name: 'main', target: { oid: tip } } }
  let queries = 0
  const request = ({ variables }) => {
    const pr = structuredClone(p)
    if (!variables.number) {
      queries++
      for (const [key, c] of [['issues', pr.closingIssuesReferences], ['labels', pr.labels],
        ['checks', pr.commits.nodes[0].commit.checkSuites]]) {
        c.totalCount++
        c.pageInfo = { hasNextPage: true, endCursor: key }
      }
      return { data: { repository: { ...base, pullRequests: complete([pr]) } } }
    }
    if (queries === 1) pr.headRefOid = other
    if (variables.cursor === 'labels') pr.labels = complete([{ name: 'RTX' }])
    if (variables.cursor === 'issues') pr.closingIssuesReferences = { totalCount: 3,
      nodes: [{ number: 9, state: 'OPEN', repository: { nameWithOwner: repo } }], pageInfo: { hasNextPage: false } }
    if (variables.cursor === 'checks') pr.commits.nodes[0].commit.checkSuites =
      { ...complete([suite('FAILURE', 9)]), totalCount: 2 }
    return { data: { repository: { ...base, pullRequest: pr } } }
  }
  const rest = path => {
    if (path.includes('/compare/')) {
      assert.ok(path.includes(tip + '...' + head))
      return p.comparison
    }
    if (path.endsWith('page=2')) return [{ filename: 'new.rs', previous_filename: '.github/old.rs', sha: other }]
    return Array.from({ length: 100 }, (_, i) => ({ filename: i + '.rs', sha: blob }))
  }
  const [row] = collect(repo, request, { rest, clock }).rows
  assert.equal(queries, 2)
  assert.deepEqual(row.gaps, [])
  assert.equal(row.scope, 'rtx')
  assert.deepEqual(row.issues, [9, 42])
  assert.equal(row.needsWorkflowInspection, true)
  assert.equal(row.state, 'failed')
  assert.equal(row.paths.length, 102)
  assert.throws(() => collect(repo, payload => {
    queries = 1
    return request(payload)
  }, { rest, clock }), /Revision moved/)
})

test('missing peer paths, hashes or linked issues prevent negative conclusions only', () => {
  for (const gap of ['paths', 'blobs', 'issues']) {
    const a = fixture(1, 'RTX')
    const b = fixture(2, 'peer')
    b.files = complete([{ path: 'other.rs', sha: other }])
    b.closingIssuesReferences = complete([])
    assert.equal(inventory([a, b]).rows[0].overlap, 'checked')
    if (gap === 'paths') delete b.files
    if (gap === 'blobs') delete b.files.nodes[0].sha
    if (gap === 'issues') delete b.closingIssuesReferences
    const snap = inventory([a, b])
    const row = snap.rows.find(r => r.number === 1)
    assert.deepEqual([row.state, row.scope, row.overlap, row.incompletePeers, row.possibleOverlap],
      ['observedSuccess', 'rtx', 'unknown', [2], []])
    assert.match(report(snap), /#1 .*overlap unknown with 1 incomplete peer.*#2/)
  }
})

test('partial coverage reports the number of rows beyond the Markdown limit', () => {
  const peers = Array.from({ length: 103 }, (_, i) => fixture(i + 1, 'other'))
  peers[0].changedFiles++
  const summary = report(inventory(peers)).split('### Partial overlap coverage')[1]
  assert.equal(summary.match(/^- #/gm).length, 100)
  assert.match(summary, /3 additional peer coverage row/)
})

test('known positives survive a partial peer and Markdown counts omitted matches', () => {
  const peers = Array.from({ length: 10 }, (_, i) => fixture(i + 1, 'other'))
  peers[1].changedFiles++
  const snap = inventory(peers)
  assert.equal(snap.rows[0].possibleOverlap.length, 9)
  assert.deepEqual(snap.rows[0].incompletePeers, [2])
  assert.match(report(snap), /#1 .*1 additional match/)
})
