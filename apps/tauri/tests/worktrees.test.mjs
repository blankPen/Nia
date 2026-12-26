import test from 'node:test'
import assert from 'node:assert/strict'
import { openPreview } from '../tools/preview.mjs'

test('parallel desktop previews bind separate loopback origins and publish the selected port to Tauri', async t => {
  const a = await openPreview()
  t.after(() => a.server.close())
  const b = await openPreview()
  t.after(() => b.server.close())
  assert.notEqual(a.config.build.devUrl, b.config.build.devUrl)
  for (const preview of [a, b]) {
    const url = new URL(preview.config.build.devUrl)
    assert.equal(url.hostname, '127.0.0.1')
    const response = await fetch(url)
    assert.equal(response.status, 200)
    assert.match(await response.text(), /src\/main.tsx/)
    assert.equal(preview.config.build.beforeDevCommand, null)
  }
})

test('desktop launch options reuse a worktree profile and resolve the helper against the caller', async t => {
  const { join, resolve } = await import('node:path')
  const { existsSync } = await import('node:fs')
  const { configureEngine } = await import('../tools/preview.mjs')
  const env = configureEngine(
    { NIA_PREVIEW_ENGINE: '../../target/debug/nia-engine' },
    new URL('http://127.0.0.1:45678/'),
  )
  assert.equal(env.NIA_PREVIEW_ENGINE, resolve('../../target/debug/nia-engine'))
  assert.equal(env.NIA_PREVIEW_ROOT, join(process.cwd(), '.nia-preview'))
  assert.equal(env.NIA_PREVIEW_PORT, '45678')
  assert.ok(existsSync(join(env.NIA_PREVIEW_TEMPLATES, 'nia-v2')))
})
