const sizes = ['size/XS', 'size/S', 'size/M', 'size/L', 'size/XL']

function sizeOf({ additions, deletions }) {
  if (![additions, deletions].every(n => Number.isSafeInteger(n) && n >= 0)) return
  const lines = additions + deletions
  return sizes[[10, 30, 100, 500].filter(min => lines >= min).length]
}

async function run(github, context, enforce) {
  const { issues, pulls } = github.rest
  const number = context.payload.pull_request.number
  const { data: pr } = await pulls.get({ ...context.repo, pull_number: number })
  const size = sizeOf(pr)
  if (pr.state !== 'open' || !size) return

  const params = { ...context.repo, issue_number: number }
  const labels = pr.labels.map(label => label.name)
  const stale = labels.filter(name => sizes.includes(name) && name !== size)
  if (!stale.length && labels.includes(size)) return
  console.log(`#${number} ${enforce === 'true' ? 'apply' : 'dry run'} ${size}, remove [${stale}]`)
  if (enforce !== 'true') return

  if (!labels.includes(size)) {
    try {
      await issues.getLabel({ ...context.repo, name: size })
    } catch (error) {
      if (error.status !== 404) throw error
      try {
        await issues.createLabel({ ...context.repo, name: size, color: 'bfdadc' })
      } catch (creation) {
        // Another PR may have created this label after the lookup.
        if (creation.status !== 422) throw creation
        await issues.getLabel({ ...context.repo, name: size })
      }
    }
    await issues.addLabels({ ...params, labels: [size] })
  }
  for (const name of stale) await issues.removeLabel({ ...params, name })
}

module.exports = { run, sizeOf }
