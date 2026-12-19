import assert from 'node:assert/strict'
import { readdirSync } from 'node:fs'
import test from 'node:test'

test('catalogs do not promise a 2 GB shader heap for the NVIDIA profile', async () => {
  const locales = new URL('../src/locales/', import.meta.url)
  const files = readdirSync(locales).filter(name => name.endsWith('.ts'))
  assert.ok(files.includes('fr.ts'))
  for (const file of files) {
    const { default: messages } = await import(new URL(file, locales))
    for (const key of Object.keys(messages)) {
      if (/NVIDIA Profile/i.test(key)) {
        assert.doesNotMatch(key, /2\s*GB shader heap/i, file + ': ' + key)
      }
    }
  }
})
