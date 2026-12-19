import assert from 'node:assert/strict'
import test from 'node:test'
import size from '../../.github/scripts/pr-size.cjs'

test('size counts additions and deletions at every boundary', () => {
  for (const [lines, label] of [[0, 'XS'], [9, 'XS'], [10, 'S'], [29, 'S'], [30, 'M'], [99, 'M'],
    [100, 'L'], [499, 'L'], [500, 'XL'], [10000, 'XL']]) {
    const additions = Math.floor(lines / 2)
    assert.equal(size.sizeOf({ additions, deletions: lines - additions }), 'size/' + label)
  }
  for (const additions of [null, undefined, -1, '1']) assert.equal(size.sizeOf({ additions, deletions: 0 }), undefined)
})

async function apply(enforce, labels, state = 'open', missing = false) {
  const calls = []
  const context = { repo: {}, payload: { pull_request: { number: 42, additions: 3000 } } }
  const pr = { state, labels: labels.map(name => ({ name })), additions: 25, deletions: 10 }
  const pulls = { get: async () => ({ data: pr }) }
  const issues = {
    getLabel: async () => { if (missing) throw Object.assign(Error(), { status: 404 }) },
    createLabel: async ({ name }) => calls.push(['create', name]),
    addLabels: async ({ labels }) => calls.push(['add', ...labels]),
    removeLabel: async ({ name }) => calls.push(['remove', name]),
  }
  await size.run({ rest: { pulls, issues } }, context, enforce)
  return calls
}

test('dry by default, exact opt-in only, skip closed or already correct PRs', async () => {
  for (const value of [undefined, '', 'false', 'TRUE', '1', true]) assert.deepEqual(await apply(value, ['size/S']), [])
  assert.deepEqual(await apply('true', [], 'closed'), [])
  assert.deepEqual(await apply('true', ['size/M', 'documentation']), [])
})

test('use fresh counts, create missing label, preserve unrelated labels', async () => {
  assert.deepEqual(await apply('true', ['bug', 'size/L', 'size/XXL', 'size/S'], 'open', true), [
    ['create', 'size/M'], ['add', 'size/M'], ['remove', 'size/L'], ['remove', 'size/S'],
  ])
  assert.deepEqual(await apply('true', ['size/M', 'size/L']), [['remove', 'size/L']])
})
