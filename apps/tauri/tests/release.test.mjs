import { test } from 'node:test'
import assert from 'node:assert/strict'
import { build } from 'vite'
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'

test('production builds reject a leaked dev-only scenario import', async () => {
  const dir = mkdtempSync(join(process.cwd(), 'test-results-fixture-'))
  try {
    const entry = join(dir, 'leak.ts')
    writeFileSync(entry, "import { scenario } from '../src/scenarios'; console.log(scenario)")
    await assert.rejects(build({
      logLevel: 'silent',
      build: { write: false, rolldownOptions: { input: entry } },
    }), /development-only module/)
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
})
