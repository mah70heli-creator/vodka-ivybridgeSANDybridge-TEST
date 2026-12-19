const { readFileSync } = require('node:fs')

const hour = 3600000
const cap = 3
const bot = 'github-actions[bot]'
const notice = {
  limit: 'Please keep at most three open PRs, including drafts. Close or merge enough PRs within 72 hours. Otherwise the newest excess PRs will be closed first.',
  conflict: 'This PR has merge conflicts. Please resolve them. After seven days of inactivity with conflicts, this PR may be closed.',
  reminder: 'The merge conflicts remain. Please update this PR within 48 hours to keep it open.',
  clearLimit: 'This PR is now within the three-PR limit. The previous warning is cleared.',
  clearConflict: 'The merge conflicts have cleared. The previous warning is cleared.',
  triage: 'A maintainer has requested an update. Please address their feedback or reply within 72 hours. A maintainer will follow up manually.',
}

// Never accept a contributor's copy of a bot marker as a warning.
function plan(pr, excess, comments, now, reopened = false) {
  const actions = []
  const markers = comments.filter(c => c.user?.login === bot).reverse()
  const last = key => markers.find(c => c.body?.startsWith('<!-- vodka:' + key + ' '))
  const limit = last('limit')
  const conflict = last('conflict')
  const warned = limit?.body.startsWith('<!-- vodka:limit warn -->')
  if (excess) {
    if (!warned || reopened) actions.push('limit')
    else if (now - Date.parse(limit.created_at) >= 72 * hour) return ['closeLimit']
  } else if (warned) actions.push('clearLimit')

  // GitHub calculates mergeability asynchronously. Only an explicit conflict counts.
  if (pr.mergeable === true) {
    if (conflict && !conflict.body.startsWith('<!-- vodka:conflict clear -->')) actions.push('clearConflict')
  } else if (pr.mergeable === false && pr.mergeable_state === 'dirty') {
    const head = pr.head.sha
    const reminded = conflict?.body.startsWith(`<!-- vodka:conflict reminder ${head} -->`)
    if (reopened || !(reminded || conflict?.body.startsWith(`<!-- vodka:conflict warn ${head} -->`))) {
      actions.push('conflict')
    } else {
      const sent = Date.parse(conflict.created_at)
      // Metadata can trail a bot comment by a second. Keep genuine replies
      // visible even inside this timestamp tolerance.
      const metadata = Date.parse(pr.updated_at)
      const updated = comments.reduce((latest, c) =>
        Math.max(latest, Date.parse(c.updated_at || c.created_at)), metadata <= sent + 2000 ? sent : metadata)
      // A reminder follows five quiet days. Later activity starts a fresh window.
      if (reminded && updated <= sent) {
        if (now - sent >= 48 * hour) return ['closeConflict']
      } else if (now - Math.max(updated, sent) >= 120 * hour) actions.push('reminder')
    }
  }
  return actions
}

function vouched(text) {
  const logins = new Set()
  for (const line of text.split(/\r?\n/)) {
    const login = line.trim().toLowerCase()
    if (!login || login.startsWith('#')) continue
    if (!/^(?=.{1,39}$)[a-z0-9]+(-[a-z0-9]+)*$/.test(login)) throw Error('Invalid login in VOUCHED.td')
    logins.add(login)
  }
  return logins
}

async function run(github, context, enforce, now = Date.now(), trusted = vouched(readFileSync(__dirname + '/../VOUCHED.td', 'utf8'))) {
  const { repo, payload } = context
  const { pulls, issues, repos } = github.rest
  const event = payload.pull_request || payload.issue
  const list = (method, args) => github.paginate(method, { ...repo, per_page: 100, ...args })
  const open = () => list(pulls.list, { state: 'open', sort: 'created', direction: 'asc' })
  const byAuthor = (prs, login) => prs.filter(p => p.user?.login === login)
    .sort((a, b) => a.created_at.localeCompare(b.created_at) || a.number - b.number)
  async function maintainer(username) {
    const { data } = await repos.getCollaboratorPermissionLevel({ ...repo, username })
    return ['write', 'maintain', 'admin'].includes(data.permission)
  }

  // Scheduled sweeps must also see reopens, even at the same head SHA.
  async function history(issue) {
    const comments = await list(issues.listComments, issue)
    if (!comments.some(c => c.user?.login === bot && c.body?.startsWith('<!-- vodka:'))) return comments
    const events = await list(issues.listEvents, issue)
    const reopened = events.filter(e => e.event === 'reopened')
      .reduce((last, e) => Math.max(last, Date.parse(e.created_at)), -Infinity)
    return comments.filter(c => Date.parse(c.created_at) > reopened)
  }

  const all = await open()
  const authors = new Set(event ? [event.user?.login] : all.map(p => p.user?.login))
  for (const login of authors) {
    if (!login || trusted.has(login.toLowerCase()) || await maintainer(login)) continue
    const prs = byAuthor(all, login)
    for (let index = prs.length - 1; index >= 0; index--) {
      const number = prs[index].number
      const pull = { ...repo, pull_number: number }
      const issue = { ...repo, issue_number: number }
      const { data: pr } = await pulls.get(pull)
      if (pr.state !== 'open' || pr.user?.login !== login) continue
      const comments = await history(issue)
      const excess = index >= cap
      const reopened = event?.number === number && payload.action === 'reopened'
      const actions = plan(pr, excess, comments, now, reopened)
      const command = payload.comment
      if (event?.number === number && payload.action === 'created' &&
          command?.body?.trim() === '/vodka needs-update' && await maintainer(command.user.login) &&
          !comments.some(c => c.user?.login === bot && c.body?.startsWith(`<!-- vodka:triage ${command.id} -->`))) {
        actions.push('triage')
      }
      const tags = {
        limit: 'limit warn', clearLimit: 'limit clear', clearConflict: 'conflict clear',
        conflict: 'conflict warn ' + pr.head.sha, reminder: 'conflict reminder ' + pr.head.sha,
        triage: 'triage ' + command?.id,
      }
      for (const action of actions) {
        console.log(`#${number} ${enforce === 'true' ? 'apply' : 'dry run'} ${action}`)
        if (enforce !== 'true') continue
        if (!action.startsWith('close')) {
          await issues.createComment({ ...issue, body: `<!-- vodka:${tags[action]} -->\n${notice[action]}` })
          continue
        }
        // Recheck immediately before closing. A stale sweep must not close an
        // updated PR or one that has since moved back within the author's cap.
        if (action === 'closeLimit' && !byAuthor(await open(), login).slice(cap).some(p => p.number === number)) break
        const latest = await history(issue)
        if (await maintainer(login)) break
        const { data: fresh } = await pulls.get(pull)
        if (fresh.state !== 'open' || fresh.user?.login !== login || fresh.updated_at !== pr.updated_at ||
            fresh.head.sha !== pr.head.sha || fresh.base.sha !== pr.base.sha ||
            !plan(fresh, excess, latest, now).includes(action)) break
        await pulls.update({ ...pull, state: 'closed' })
        break
      }
    }
  }
}

module.exports = { plan, run, vouched }
