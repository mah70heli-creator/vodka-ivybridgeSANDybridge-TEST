import assert from 'node:assert/strict'
import test from 'node:test'
import { runInNewContext } from 'node:vm'
import ts from 'typescript'
import { launcherScript, statements } from './launcher-source.mjs'
import { t } from '../src/i18n.ts'

const names = ['esc', 'tx', 'renderSetup', 'renderHardware', 'renderSetupRow', 'renderRuntimeRow', 'renderRuntimes',
  'renderRuntimeBadgeHtml', 'runtimeDot', 'runSetupAction', 'applySetupFix', 'reviewSetupChange', 'applyAllSetupFixes', 'compactGpuName', 'formatBytes', 'larpRootDir',
  'isBulkSetupFix', 'confirmSaveImport', 'confirmSaveRestore', 'slotCount', 'saveDate']
const functions = statements.filter(n => ts.isFunctionDeclaration(n) && names.includes(n.name.text))
assert.equal(functions.length, names.length)
const script = launcherScript(functions.map(n => n.getText().replace(/^export /, '')).join('\n'))

function fixture() {
  const pkg = (id, status) => ({ id, title: id, detail: id, status, missing: [], mismatched: [] })
  const packages = [pkg('core', 'Verified'), pkg('fx', 'Installed'), pkg('extra', 'Missing')]
  const check = (status, id) => ({ status, id, title: id, detail: 'Details' })
  const s = {
    config: { paths: { larpExe: '/install/vodka.exe' } },
    packages, runtimesChecked: true,
    hardware: { logicalCores: 12, os: 'Example OS', vramBytes: 8 * 2 ** 30, gpu: 'Example GPU' },
    setupChecks: [check('ok', 'passed'), check('info', 'note'),
      { ...check('warn', 'driver'), detail: 'Version 550.12. Older than 555.55: update.', fix: 'Update' },
      { ...check('bad', 'problem'), admin: true, reboot: true, fix: 'Fix' }],
    setupResults: {}, icons: { search: '<i-search>', revert: '<i-revert>', refresh: '<i-refresh>' }, backendText: String, getLanguage: () => 'en',
    renderSetupGuide: check => check.guide ? `<details class="setup-guide" data-guide="${check.guide}"></details>` : '',
    t,
    selectedRuntimes: () => ({ recommended: packages.slice(0, 1), optional: packages.slice(1), verified: 1, pending: [] }),
    confirmChange: (heading, body, action) => ({ heading, body, action }),
  }
  runInNewContext(script, s)
  return s
}

test('System puts failures first, keeps info visible and collapses only successful checks', () => {
  const s = fixture()
  const html = s.renderSetup()
  assert.match(html, /problem<[^]*Admin<[^]*Restart<[^]*data-fix="problem"[^]*driver<[^]*note<[^]*<details id="passed-checks">[^]*1 check passed[^]*>passed</)
  assert.match(html, /Example GPU[^]*8 GB[^]*550\.12[^]*12 threads[^]*Example OS/)
  assert.doesNotMatch(s.renderHardware(), /555\.55/)
  s.hardware = undefined
  s.setupChecks = []
  assert.doesNotMatch(s.renderHardware(), /Example|threads|550\.12|undefined/)
  assert.match(s.renderHardware(), /Not reported/)
})

test('reviewed PC Setup changes get their own Review and Restore buttons and never join bulk fixes', () => {
  const s = fixture()
  s.setupChecks = [
    { status: 'bad', id: 'pagefile', title: 'Pagefile', detail: 'Tight', admin: true, reboot: true, review: 'Review fix', restore: true, guide: 'pagefile-manual' },
    { status: 'warn', id: 'dxr', title: 'Ray tracing (DXR)', detail: 'Off', admin: true, review: 'Review fix' },
    { status: 'ok', id: 'pagefile2', title: 'Restarted', detail: 'Pending', pendingRestart: true, restore: true },
    { status: 'bad', id: 'hags', title: 'HAGS', detail: 'Off', fix: 'Fix', admin: true, reboot: true },
  ]
  const html = s.renderSetup()
  assert.match(html, /id="setup-review-pagefile" data-action="setup-review" data-fix="pagefile"[^]*<i-search>[^]*Review fix/)
  assert.match(html, /id="setup-restore-pagefile" data-action="setup-restore" data-fix="pagefile"[^]*<i-revert>[^]*Restore previous/)
  assert.match(html, /data-guide="pagefile-manual"/)
  assert.match(html, /id="setup-review-dxr"/)
  assert.doesNotMatch(html, /id="setup-restore-dxr"/)
  assert.match(html, /Restarted<[^]*Restart needed/)
  assert.doesNotMatch(html, /data-action="setup-fix" data-fix="(pagefile|dxr)"/)
  assert.deepEqual(s.setupChecks.filter(s.isBulkSetupFix).map(c => c.id), ['hags'])
  // Even if an older backend still offers a direct fix, the reviewed checks stay out of "Apply all".
  assert.equal(s.isBulkSetupFix({ id: 'pagefile', fix: 'Fix' }), false)
  assert.equal(s.isBulkSetupFix({ id: 'dxr', fix: 'Fix' }), false)
  s.setupBusy = 'dxr'
  assert.match(s.renderSetup(), /id="setup-review-dxr"[^>]*disabled[^]*Checking/)
})

test('System shows the preferred adapter driver even without an NVIDIA setup check', () => {
  const s = fixture()
  s.hardware.driverVersion = '32.0.15.7242 (NVIDIA 572.42)'
  assert.match(s.renderHardware(), /32\.0\.15\.7242 \(NVIDIA 572\.42\)/)
  assert.doesNotMatch(s.renderHardware(), /550\.12|555\.55/)
  s.setupChecks = []
  s.hardware.driverVersion = '32.0.21001.9024'
  assert.match(s.renderHardware(), /32\.0\.21001\.9024/)
})

test('components group by plan and preserve each secondary action and inline progress', () => {
  const s = fixture()
  const html = s.renderRuntimes()
  assert.match(html, /id="runtime-section"[^]*Recommended for your GPU[^]*package-core[^]*Optional[^]*package-fx[^]*Needs repair[^]*Repair[^]*package-extra[^]*Not installed[^]*Install/)
  assert.doesNotMatch(html, /data-runtime="core"|data-runtime="all"|All recommended runtimes are verified/)
  assert.equal(html.match(/data-action="refresh-runtimes"/g)?.length, 1)
  assert.match(html, /class="card-head"[^]*data-action="refresh-runtimes"[^]*Verify all runtimes[^]*Recommended for your GPU/)
  for (const { id } of s.packages) {
    const row = html.split('id="package-' + id + '"')[1].split('</article>')[0]
    assert.ok(row.includes('id="progress-' + id + '"'))
    assert.match(row, /popover="auto"[^]*data-runtime="import"[^]*data-open-runtime-folder[^]*Open folder/)
    assert.doesNotMatch(row, /refresh-runtimes|Verify again/)
  }
  s.runtimeBusy = true
  assert.match(s.renderRuntimes(), /data-action="refresh-runtimes" disabled/)
})

test('Recheck all refreshes both inventories and never wipes a save result', async () => {
  const s = fixture()
  const calls = []
  s.refreshPcChecks = () => calls.push('pc')
  s.refreshRuntimes = () => calls.push('components')
  s.setupResults = { problem: 'previous', 'saves:one': 'imported' }
  s.setupBusy = 'saves-backup'
  await s.runSetupAction('setup-recheck')
  assert.deepEqual(calls, [])
  s.setupBusy = null
  await s.runSetupAction('setup-recheck')
  assert.deepEqual(calls, ['pc', 'components'])
  assert.deepEqual(s.setupResults, { 'saves:one': 'imported' })
})

test('confirmation shows exact slot identities, age, escaping and the scope of restore', () => {
  const s = fixture()
  const preview = { slots: 3, source: 'A & B', newest: 1712345000, currentNewest: 1712345500, older: true,
    replacedSlots: [{ profile: '<user>', title: 'game', name: 'slot-2' }] }
  const { body } = s.confirmSaveImport(preview)
  assert.match(body, /A &amp; B[^]*3 slots[^]*older than yours[^]*&lt;user&gt; \/ game \/ slot-2/)
  assert.ok(body.includes(s.saveDate(preview.newest)))
  assert.ok(body.includes(s.saveDate(preview.currentNewest)))
  const fresh = s.confirmSaveImport({ ...preview, older: false, replacedSlots: [] })
  assert.doesNotMatch(fresh.body, /older than yours/)
  assert.match(fresh.body, /No current slots will be replaced/)
  const restore = s.confirmSaveRestore({ slots: 1, created: 1, id: 'restore & undo' })
  assert.match(restore.body, /1 slot[^]*restore &amp; undo[^]*replaces all current saves/)
  for (const text of [body, fresh.body, restore.body]) {
    assert.doesNotMatch(text, /<user>/)
  }
})

test('PC Setup helper outcomes for a refused approval or a held lock are explained, never an unknown error', async () => {
  // The page imports browser modules; evaluate only this function.
  const { readFileSync } = await import('node:fs')
  const source = readFileSync(new URL('../src/pages/setup-review.ts', import.meta.url), 'utf8')
  const file = ts.createSourceFile('setup-review.ts', source, ts.ScriptTarget.Latest, true)
  const fn = file.statements.find(n => ts.isFunctionDeclaration(n) && n.name?.text === 'setupOutcomeText')
  assert.ok(fn, 'setupOutcomeText')
  const js = ts.transpileModule(fn.getText().replace(/^export /, ''), { compilerOptions: { target: ts.ScriptTarget.ES2022 } }).outputText
  const evaluated = runInNewContext(js + '\nsetupOutcomeText', { t, String })
  const setupOutcomeText = (...args) => ({ ...evaluated(...args) })
  const stale = setupOutcomeText('dxr', false, { outcome: 'stale', code: null })
  assert.deepEqual(setupOutcomeText('dxr', false, { outcome: 'notApproved', code: null }), stale)
  assert.deepEqual(setupOutcomeText('pagefile', true, { outcome: 'notApproved', code: null }), stale)
  const busy = setupOutcomeText('pagefile', false, { outcome: 'busy', code: null })
  assert.deepEqual(busy, { text: t('Another launcher operation is in progress'), error: true })
  for (const outcome of ['busy', 'notApproved']) {
    assert.doesNotMatch(setupOutcomeText('pagefile', false, { outcome, code: null }).text, /could not be started/)
  }
})

test('PC fixes wait for automatic install cleanup only when taking the installation lock', async () => {
  const s = fixture()
  const calls = []
  s.runtimeAuto = { async stop() { await Promise.resolve(); calls.push('stopped ' + s.setupBusy) }, settled() {} }
  s.invoke = async (cmd, args) => { calls.push(cmd + ' ' + args.id); return {} }
  s.refreshPcChecks = s.setNotice = s.updateChrome = s.el = () => {}
  s.setupChecks = ['gpupref', 'nvprofile', 'shaders', 'hags'].map(id => ({ id, fix: 'Fix' }))
  await s.runSetupAction('setup-apply-all')
  assert.deepEqual(calls.splice(0), ['stopped gpupref', 'pc_fix gpupref', 'stopped nvprofile', 'pc_fix nvprofile',
    'pc_fix hags'])
  await s.runSetupAction('setup-fix', { dataset: { fix: 'shaders' } })
  assert.deepEqual(calls.splice(0), ['stopped shaders', 'pc_fix shaders'])
  s.setupOutcomeText = () => ({ text: 'Done', error: false })
  s.confirmSetupPreview = () => false
  await s.reviewSetupChange('dxr', false)
  assert.deepEqual(calls.splice(0), ['pc_setup_preview dxr'])
  s.confirmSetupPreview = () => true
  for (const restore of [false, true]) {
    await s.reviewSetupChange('dxr', restore)
    assert.deepEqual(calls.splice(0), ['pc_setup_preview dxr', 'stopped dxr', 'pc_setup_apply dxr'])
  }
  await s.reviewSetupChange('pagefile', false)
  assert.deepEqual(calls, ['pc_setup_preview pagefile', 'pc_setup_apply pagefile'])
})
