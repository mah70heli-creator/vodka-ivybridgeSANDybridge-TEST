import assert from 'node:assert/strict'
import { registerHooks } from 'node:module'
import test from 'node:test'
import { LogBuffer, MAX_LOG_LINES, logSearch, matchesLog } from '../src/pages/log-buffer.ts'

// Resolve Vite's extensionless imports for the actual page and API handlers.
const hooks = registerHooks({
  resolve(specifier, context, next) {
    const local = specifier.startsWith('.') && context.parentURL?.includes('/launcher/src/')
    return next(local && !specifier.endsWith('.ts') ? specifier + '.ts' : specifier, context)
  },
})
const { state } = await import('../src/state.ts')
const { connectViews } = await import('../src/views.ts')
const { renderCrashCard, updateCrashCard } = await import('../src/pages/crash-card.ts')
const { appendLogs, logsPage, runLogAction, showProcessResult } = await import('../src/pages/logs.ts')
hooks.deregister()

const game = { source: 'stderr', category: 'game', level: 'info', text: 'Pipeline ready' }
const shader = { source: 'stdout', category: 'shaders', level: 'warn', text: 'Skipped [foo.*] [FOO.*]' }
const launcher = { source: 'launcher', category: 'launcher', level: 'error', text: 'Exit 1' }

test('log counts and Problems follow backend severity, including rollover and oversized batches', () => {
  const buffer = new LogBuffer()
  buffer.append([game, shader, launcher], '11:30')
  assert.deepEqual(buffer.counts, { all: 3, game: 1, shaders: 1, launcher: 1, problems: 2 })
  const select = filter => buffer.lines.filter(line => matchesLog(line, filter)).map(line => line.text)
  assert.deepEqual(select('problems'), [shader.text, launcher.text])
  assert.deepEqual(select('launcher'), [launcher.text])
  assert.deepEqual(select('game'), [game.text])
  assert.deepEqual(select('shaders'), [shader.text])
  assert.deepEqual(select('all'), [game.text, shader.text, launcher.text])
  buffer.append(Array(MAX_LOG_LINES - 1).fill(game), '11:31')
  assert.deepEqual(select('problems'), [launcher.text])
  assert.equal(buffer.lines[0].index, 2)
  buffer.append(Array(MAX_LOG_LINES + 1).fill(game), '11:32')
  assert.equal(buffer.lines.length, MAX_LOG_LINES)
  assert.equal(buffer.lines[0].timestamp, '11:32')
  assert.equal(buffer.lines[0].index, MAX_LOG_LINES + 3)
  assert.deepEqual(buffer.counts, { all: MAX_LOG_LINES, game: MAX_LOG_LINES, shaders: 0, launcher: 0, problems: 0 })
})

test('search is literal, case-insensitive and combines with the source and Problems filters', () => {
  const query = logSearch('[fOo.*]')
  assert.equal(matchesLog(shader, 'problems', query), true)
  assert.equal(matchesLog(shader, 'game', query), false)
  assert.equal(matchesLog(launcher, 'problems', query), false)
  assert.equal(matchesLog({ ...shader, text: 'foo bar' }, 'all', query), false)
  assert.equal(matchesLog(game, 'all', logSearch('')), true)
  assert.equal(matchesLog({ ...game, text: 'F:\\logs\\app' }, 'all', logSearch('F:\\logs\\')), true)
})

test('filtered rows append once per frame, preserve matching text, and expire without another match', async () => {
  const queue = []
  const elements = {}
  const listeners = {}
  const node = tag => ({
    tag, dataset: {}, children: [], hidden: false, setAttribute(name, value) { this[name] = value },
    addEventListener(name, handler) { listeners[name] = handler },
    append(...children) { this.children.push(...children) },
  })
  const rows = elements['log-rows'] = {
    children: [],
    get firstElementChild() { return this.children[0] },
    get childElementCount() { return this.children.length },
    append(fragment) { this.children.push(...fragment.children) },
    replaceChildren() { this.children = [] },
  }
  const output = elements['log-console'] = { ...node(), scrollHeight: 900, clientHeight: 300, scrollTop: 600 }
  const empty = elements['log-empty'] = node()
  const jump = elements['jump-latest'] = node()
  globalThis.document = {
    getElementById: id => elements[id],
    createElement: tag => ({
      ...node(tag), getAttribute() { return this.dataset.index }, remove() { rows.children.shift() },
    }),
    createDocumentFragment: node,
  }
  globalThis.requestAnimationFrame = callback => queue.push(callback)
  Object.assign(state, { tab: 'Logs', logFilter: 'problems', logSearch: '[foo.*]', autoScroll: true })
  logsPage.mounted()
  assert.match(empty.textContent, /No logs yet/)
  appendLogs([{ ...shader, text: 'Skipped [foo\x1b[32m.*]\x1b[0m [FOO.*]' }], '13:00')
  appendLogs([launcher], '13:01')
  assert.equal(queue.length, 1)
  queue.shift()()
  const first = rows.firstElementChild
  assert.equal(rows.childElementCount, 1)
  const marker = first.children[1].children[0]
  assert.equal(marker['aria-label'], 'Warning')
  assert.equal(marker.role, 'img')
  assert.match(marker.innerHTML, /<svg/)
  assert.deepEqual(first.children[2].children.filter(c => c.tag === 'mark').map(c => c.textContent), ['[foo.*]', '[FOO.*]'])
  output.scrollTop = 150
  listeners.scroll()
  assert.equal(state.autoScroll, false)
  assert.equal(jump.hidden, false)
  appendLogs([game], '13:02')
  queue.shift()()
  assert.equal(rows.firstElementChild, first)
  assert.equal(output.scrollTop, 150)
  output.scrollTop = 600
  listeners.scroll()
  assert.equal(state.autoScroll, true)
  assert.equal(jump.hidden, true)
  let copied
  navigator.clipboard = { writeText: text => { copied = text } }
  await runLogAction('copy-logs')
  assert.equal(copied, '[13:00] [stdout] ' + shader.text + '\n')
  appendLogs(Array(MAX_LOG_LINES).fill(game), '13:03')
  queue.shift()()
  assert.equal(rows.childElementCount, 0)
  assert.equal(empty.textContent, 'No lines match.')
  await runLogAction('clear-logs')
  assert.match(empty.textContent, /No logs yet/)
})

test('ANSI controls do not split matches or leak into copied log text', async () => {
  globalThis.document = { getElementById: () => null }
  const colored = { ...shader, text: '\x1b[?25l🔎 \x1b[1;32mshader_misses\x1b[0m=\x9b38:5:2m0\x1b[m' }
  const partial = { ...shader, text: 'shader_misses=0\x1b[31 [truncated]' }
  const malformed = { ...shader, text: 'm\x1b[12💡\x1b[0mshader_misses=0' }
  let copied
  navigator.clipboard = { writeText: text => { copied = text } }
  Object.assign(state, { tab: 'Play', logFilter: 'problems', logSearch: 'SHADER_MISSES=0' })
  appendLogs([colored, partial, malformed, { ...game, text: colored.text }], '14:00')
  await runLogAction('copy-logs')
  assert.equal(copied, '[14:00] [stdout] 🔎 shader_misses=0\n' +
    '[14:00] [stdout] shader_misses=0\x1b[31 [truncated]\n' +
    '[14:00] [stdout] m\x1b[12💡shader_misses=0\n')
  assert.ok(colored.text.includes('\x1b'))
  await runLogAction('clear-logs')
})

const crash = {
  id: 'test', exitCode: 0xc0000005, faultingModule: 'driver.dll', confidence: 'likely',
  likelyCause: 'A <fault> & a warning.', nextSteps: ['Try <one>.', 'Try two.'],
}

test('crash copy is escaped, conditional on confidence, ordered and honest about missing evidence', () => {
  const html = renderCrashCard(crash)
  assert.match(html, /A &lt;fault&gt; &amp; a warning\./)
  assert.doesNotMatch(html, /Possible cause/)
  assert.match(html, /<ol>.*Try &lt;one&gt;.*Try two\..*<\/ol>/)
  assert.match(html, /0xC0000005 · driver\.dll/)
  assert.match(renderCrashCard({ ...crash, exitCode: 1 }), /0x00000001/)
  const unknown = renderCrashCard({ ...crash, confidence: 'unknown', exitCode: null, faultingModule: null })
  assert.match(unknown, /Possible cause · A &lt;fault&gt; &amp; a warning\./)
  assert.doesNotMatch(unknown, /<code|0x|driver\.dll|null/)
})

test('a crash is announced once outside Play and never announced again after viewing the card', () => {
  const elements = {}
  globalThis.document = { getElementById: id => elements[id] }
  state.process = { kind: 'play', active: false, failed: true, crash }
  updateCrashCard()
  const notice = state.notice
  assert.equal(notice.actions[0].action, 'view-crash')
  assert.equal(notice.actions[0].label, 'View crash details')
  updateCrashCard()
  assert.equal(state.notice, notice)
  elements['crash-card'] = { hidden: true, scrollIntoView() {} }
  elements['dismiss-crash'] = elements['view-crash-log'] = {}
  updateCrashCard()
  assert.equal(state.notice, undefined)
  delete elements['crash-card']
  updateCrashCard()
  assert.equal(state.notice, undefined)
  state.process = { active: true, crash: null }
  updateCrashCard()
  state.process = { active: false, failed: true, crash }
  updateCrashCard()
  assert.equal(state.notice.actions[0].action, 'view-crash')
  state.process = { active: true, crash: null }
  updateCrashCard()
  assert.equal(state.notice, undefined)
})

test('a crash replaces the failure notice, View log resets stale filters, and dismissal survives remount', () => {
  const host = { hidden: true, replaceChildren() { this.innerHTML = '' }, scrollIntoView() {} }
  const elements = { 'crash-card': host, 'dismiss-crash': {}, 'view-crash-log': {} }
  globalThis.document = { getElementById: id => elements[id] }
  connectViews({ updateChrome: updateCrashCard })
  state.process = { kind: 'play', active: false, failed: true, message: 'legacy failure', crash }
  showProcessResult(state.process)
  assert.equal(state.notice, undefined)
  updateCrashCard()
  assert.equal(host.hidden, false)
  elements['view-crash-log'].onclick()
  assert.equal(state.logSearch, '')
  assert.equal(state.logFilter, 'problems')
  assert.equal(state.autoScroll, true)
  elements['dismiss-crash'].onclick()
  assert.equal(host.hidden, true)
  updateCrashCard()
  assert.equal(host.hidden, true)
  state.process = { ...state.process, crash }
  updateCrashCard()
  assert.equal(host.hidden, false)
  state.process = { active: true, crash: null }
  updateCrashCard()
  assert.equal(host.hidden, true)
  showProcessResult({ kind: 'shaders', failed: true, message: 'Shader preparation incomplete', total: 0 })
  assert.equal(state.notice.actions[0].action, 'notice-pick-game')
})

test('both support actions use the diagnostics API and report copy failure without a success toast', async () => {
  const calls = []
  let toast
  state.config = { paths: {} }
  globalThis.document = {
    getElementById: id => id === 'diagnostics-toast' ? toast : null,
    body: { append(element) { toast = element } },
    createElement: () => ({ setAttribute() {}, remove() { toast = undefined } }),
  }
  globalThis.window = {
    setTimeout() {},
    __TAURI_INTERNALS__: { invoke(cmd, args) { calls.push([cmd, args]); return 'Redacted fixture' } },
  }
  navigator.clipboard = { writeText() { throw Error('Clipboard unavailable') } }
  await runLogAction('copy-diagnostics')
  assert.equal(toast, undefined)
  assert.equal(state.notice.error, true)
  assert.match(state.notice.text, /Clipboard unavailable/)
  let copied
  navigator.clipboard = { writeText: text => { copied = text } }
  await runLogAction('copy-diagnostics')
  assert.equal(state.notice, undefined)
  assert.equal(copied, 'Redacted fixture')
  assert.equal(toast.textContent, 'Diagnostics copied with personal paths removed')
  assert.deepEqual(calls[1], ['build_diagnostics', { config: state.config, linesPerSource: 40 }])
  await runLogAction('report-issue')
  assert.deepEqual(calls[2], ['open_link', { name: 'report-issue' }])
})
