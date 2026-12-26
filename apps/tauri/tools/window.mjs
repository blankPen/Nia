import { spawn } from 'node:child_process'
import { once } from 'node:events'
import { mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { configureEngine, openPreview } from './preview.mjs'

const development = process.argv.includes('--dev')
const preview = development && await openPreview()
const engine = process.env.NIA_PREVIEW_TEST_ENGINE
const scratch = engine && mkdtempSync(join(tmpdir(), 'nia-window-'))
try {
  const args = ['test', '--locked', '--test', 'window']
  let env = { ...process.env }
  for (const key of ['TAURI_CONFIG', 'NIA_EXPECT_PREVIEW', 'NIA_PREVIEW_ROOT']) delete env[key]
  if (development) {
    env.TAURI_CONFIG = JSON.stringify(preview.config)
    env.NIA_EXPECT_PREVIEW = preview.config.build.devUrl
  } else {
    args.push('--features', 'tauri/custom-protocol')
  }
  if (engine) {
    env = configureEngine({
      ...env,
      NIA_PREVIEW_TEST_ENGINE: resolve(engine),
      NIA_PREVIEW_ENGINE: resolve(engine),
      NIA_PREVIEW_ROOT: scratch,
    }, preview ? preview.config.build.devUrl : 'http://127.0.0.1:32143/')
  }
  const child = spawn('cargo', args, { cwd: 'src-tauri', stdio: 'inherit', env })
  const [code] = await once(child, 'exit')
  process.exitCode = code ?? 1
  // Preserve a failed run's workspace and its engine logs for diagnosis.
  if (scratch && code === 0) rmSync(scratch, { recursive: true })
  else if (scratch) console.error('Preview test data:', scratch)
} finally {
  if (preview) await preview.server.close()
}
