import assert from 'node:assert/strict'
import { existsSync, readFileSync } from 'node:fs'
import test from 'node:test'
import limits from '../../.github/scripts/pr-limits.cjs'

test('the repository trust list contains valid GitHub logins', () => {
  const text = readFileSync(new URL('../../.github/VOUCHED.td', import.meta.url), 'utf8')
  assert.doesNotThrow(() => limits.vouched(text))
})

const hour = 3600000
const at = n => new Date(n * hour).toISOString()
const author = { login: 'alice' }
const pr = (number, extra) => ({
  number, user: author, state: 'open', created_at: at(number - 10), updated_at: at(0),
  head: { sha: 'abc' }, base: { sha: 'def' }, mergeable: true, ...extra,
})
const dirty = pr(1, { mergeable: false, mergeable_state: 'dirty' })
const marker = (tag, n = 0, login = 'github-actions[bot]') => ({
  user: { login }, created_at: at(n), body: `<!-- vodka:${tag} -->\n`,
})
const warned = marker('limit warn')
const conflict = marker('conflict warn abc')
const reminder = marker('conflict reminder abc', 120)
const five = [pr(3), pr(1, { draft: true }), pr(5), pr(2), pr(4, { draft: true })]

async function simulate({ rows = five, current = rows, comments = [], roles = {}, payload = {},
  enforce, now = 72, trusted = '', fresh, events = {} } = {}) {
  const writes = []
  const list = Symbol(), listComments = Symbol(), listEvents = Symbol()
  const reads = new Set()
  let first = true
  const github = {
    paginate: async (method, args) => {
      assert.equal(args.per_page, 100)
      if (method === listEvents) return events[args.issue_number] || []
      if (method === listComments) {
        if (typeof comments === 'function') return comments()
        return Array.isArray(comments) ? comments : comments[args.issue_number] || []
      }
      assert.equal(method, list)
      assert.equal(args.state, 'open')
      if (!first) return current
      first = false
      return rows
    },
    rest: {
      repos: { getCollaboratorPermissionLevel: async ({ username }) => ({ data: { permission: roles[username] || 'read' } }) },
      pulls: {
        list,
        get: async ({ pull_number: n }) => {
          const data = reads.has(n) && fresh ? fresh : rows.find(row => row.number === n)
          reads.add(n)
          return { data }
        },
        update: async ({ pull_number, state }) => writes.push([pull_number, state]),
      },
      issues: {
        listComments, listEvents,
        createComment: async ({ issue_number, body }) => writes.push([issue_number, body.split('\n')[0]]),
      },
    },
  }
  await limits.run(github, { repo: {}, payload }, enforce, now * hour, limits.vouched(trusted))
  return writes
}

test('dry runs never comment or close even with expired bot warnings', async () => {
  for (const enforce of [undefined, '', 'false', 'True', true, '1']) {
    assert.deepEqual(await simulate({ enforce }), [])
    assert.deepEqual(await simulate({ enforce, comments: { 4: [warned], 5: [warned] } }), [])
  }
})

test('keep oldest three including drafts, warn newest first, close only after 72h', async () => {
  const enforce = 'true'
  const warning = '<!-- vodka:limit warn -->'
  assert.deepEqual(await simulate({ enforce }), [[5, warning], [4, warning]])
  const comments = { 4: [warned], 5: [warned] }
  assert.deepEqual(await simulate({ enforce, comments, now: 71.99 }), [])
  assert.deepEqual(await simulate({ enforce, comments, now: 72 }), [[5, 'closed'], [4, 'closed']])
  assert.deepEqual(limits.plan(pr(4), true, [warned, marker('limit clear', 40)], 96 * hour), ['limit'])
  assert.deepEqual(limits.plan(pr(4), true, [warned], 96 * hour, true), ['limit'])
  assert.deepEqual(limits.plan(pr(4), true, [marker('limit warn', 0, 'alice')], 96 * hour), ['limit'])
})

test('cannot close after another PR closes or a push lands during a sweep', async () => {
  const options = { enforce: 'true', comments: { 4: [warned] }, rows: [pr(1), pr(2), pr(3), pr(4)] }
  const closed = args => simulate({ ...options, ...args }).then(a => a.filter(([, act]) => act === 'closed'))
  assert.deepEqual(await closed({ current: [pr(2), pr(3), pr(4)] }), [])
  assert.deepEqual(await closed({ fresh: pr(4, { head: { sha: 'new' } }) }), [])
  assert.deepEqual(await closed({ fresh: pr(4, { updated_at: at(71) }) }), [])
})

test('trust list and write-level roles exempt authors, including conflicts', async () => {
  assert.equal(limits.vouched('').size, 0)
  assert.throws(() => limits.vouched('alice bob'), /Invalid login/)
  const enforce = 'true', rows = [...five, { ...dirty, number: 6 }]
  assert.deepEqual(await simulate({ enforce, rows, trusted: '# trusted\r\n ALICE \r\n' }), [])
  for (const alice of ['admin', 'maintain', 'write']) assert.deepEqual(await simulate({ enforce, rows, roles: { alice } }), [])
})

test('require a confirmed conflict and a real warning plus a reminder before closing', async () => {
  const check = (n, comments, extra) => limits.plan({ ...dirty, ...extra }, false, comments, n * hour)
  assert.deepEqual(check(500, []), ['conflict'])
  assert.deepEqual(check(119.99, [conflict]), [])
  assert.deepEqual(check(120, [conflict]), ['reminder'])
  assert.deepEqual(check(168, [conflict]), ['reminder'])
  assert.deepEqual(check(167.99, [conflict, reminder]), [])
  assert.deepEqual(check(168, [conflict, reminder]), ['closeConflict'])
  assert.deepEqual(check(168, [conflict, reminder], { updated_at: at(140) }), [])
  assert.deepEqual(check(260, [conflict, reminder], { updated_at: at(140) }), ['reminder'])
  assert.deepEqual(check(168, [conflict, reminder], { head: { sha: 'new' } }), ['conflict'])
  assert.deepEqual(check(168, [conflict, reminder], { mergeable: true }), ['clearConflict'])
  for (const extra of [{ mergeable: null }, { mergeable_state: 'unknown' }, { mergeable_state: 'blocked' }]) {
    assert.deepEqual(check(500, [conflict, reminder], extra), [])
    assert.deepEqual(await simulate({ rows: [dirty], fresh: { ...dirty, ...extra }, comments: [conflict, reminder], enforce: 'true', now: 500 }), [])
  }
})

test('conflict markers round-trip, late comments stop closure even if PR metadata lags', async () => {
  const options = { rows: [dirty], enforce: 'true' }
  const history = []
  for (const [now, tag] of [[0, 'warn'], [120, 'reminder']]) {
    const [[, body]] = await simulate({ ...options, now, comments: history })
    assert.equal(body, `<!-- vodka:conflict ${tag} abc -->`)
    history.push({ user: { login: 'github-actions[bot]' }, created_at: at(now), body })
  }
  const afterReply = [...history, { user: author, body: 'Working on this', created_at: at(167) }]
  const snapshots = [history, afterReply]
  assert.deepEqual(await simulate({ ...options, now: 168, comments: () => snapshots.shift() }), [])
  assert.deepEqual(await simulate({ ...options, now: 168, comments: history }), [[1, 'closed']])
})

test('only a maintainer command creates a manual notice and it is idempotent', async () => {
  const payload = { issue: pr(1), action: 'created', comment: { id: 42, user: { login: 'bob' }, body: '/vodka needs-update' } }
  const opts = { enforce: 'true', payload, rows: [pr(1)] }
  assert.deepEqual(await simulate(opts), [])
  opts.roles = { bob: 'write' }
  assert.deepEqual(await simulate(opts), [[1, '<!-- vodka:triage 42 -->']])
  assert.deepEqual(await simulate({ ...opts, comments: [marker('triage 42')], now: 500 }), [])
})

test('a scheduled sweep restarts both grace periods on reopening at the same SHA', async () => {
  const events = { 4: [{ event: 'reopened', created_at: at(200) }] }
  const opts = { enforce: 'true', events, now: 210 }
  assert.deepEqual(await simulate({ ...opts, rows: [pr(1), pr(2), pr(3), pr(4)], comments: { 4: [warned] } }),
    [[4, '<!-- vodka:limit warn -->']])
  assert.deepEqual(await simulate({ ...opts, rows: [{ ...dirty, number: 4 }], comments: [conflict, reminder] }),
    [[4, '<!-- vodka:conflict warn abc -->']])
})

test('distinguish a delayed PR timestamp from a genuine reply', () => {
  const lag = { ...dirty, updated_at: at(120 + 1 / 3600) }
  assert.deepEqual(limits.plan(lag, false, [conflict, reminder], 168 * hour), ['closeConflict'])
  const reply = { user: author, created_at: lag.updated_at, body: 'I am working on it' }
  assert.deepEqual(limits.plan(lag, false, [conflict, reminder, reply], 168 * hour), [])
})

test('policy helpers stay offline', () => {
  for (const policy of ['limits', 'size', 'disclosure']) {
    assert.equal(existsSync(new URL('../../.github/workflows/pr-' + policy + '.yml', import.meta.url)), false)
  }
})
