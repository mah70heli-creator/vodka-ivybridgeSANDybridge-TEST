import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'
import { runInNewContext } from 'node:vm'

// The issue action runs without a checkout. Exercise the inline callback
// here without a token, network access or a live issue.
const workflow = readFileSync(new URL('../../.github/workflows/issue-logs-check.yml', import.meta.url), 'utf8')
const script = workflow.split(/\n +script: \|\r?\n/)[1]
const check = runInNewContext('(async (github, context) => {\n' + script + '\n})', { URL })

async function actions(body, comments = [], labeled = false) {
  const calls = []
  const issues = {
    removeLabel: async () => calls.push('remove'),
    addLabels: async () => calls.push('label'),
    createComment: async () => calls.push('comment'),
  }
  const labels = labeled ? [{ name: 'needs-logs' }] : [{ name: 'bug' }]
  const issue = { number: 1, body, labels, user: { login: 'reporter' } }
  await check({ rest: { issues }, paginate: async () => comments },
    { payload: { issue }, eventName: 'issues', repo: { owner: 'test', repo: 'test' } })
  return calls
}

const files = 'https://github.com/user-attachments/files/123/'
test('reporters can supply attached, compressed or externally hosted logs', async () => {
  for (const link of [
    files + 'launcher.1.log', files + 'crashes.log.gz', 'https://github.com/owner/repo/files/5/run.zip',
    'https://example.org/dump.7z?v=1', 'https://gist.github.com/user/name', 'https://pastebin.com/example',
  ]) assert.deepEqual(await actions('[logs](' + link + ')'), [], link)
})

test('incomplete uploads, screenshots and release links still need logs', async () => {
  for (const text of [
    'launcher.log', '[Uploading launcher.log…]()', files + 'screen.png', files,
    'https://github.com/a/b/releases/download/v1/build.zip', 'https://github.com/a/b/archive/main.zip',
    'https://git.gtahub.st/a/b/releases/download/v1/vodka-win64.zip',
    'https://raw.githubusercontent.com/a/b/main/example.txt',
  ]) assert.deepEqual(await actions(text), ['label', 'comment'], text)
})

test('only the reporter’s attachments clear a pending request', async () => {
  const reply = login => ({ body: files + 'logs.zip', user: { login } })
  assert.deepEqual(await actions('', [reply('reporter')], true), ['remove'])
  assert.deepEqual(await actions('', [reply('someone-else')], true), [])
})
