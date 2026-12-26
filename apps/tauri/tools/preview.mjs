import { spawn } from 'node:child_process'
import { once } from 'node:events'
import { resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { createServer } from 'vite'

export async function openPreview() {
  const server = await createServer({ server: { host: '127.0.0.1', port: 0, strictPort: true } })
  await server.listen()
  const devUrl = server.resolvedUrls.local[0]
  return { server, config: { build: { devUrl, beforeDevCommand: null } } }
}

export function configureEngine(env, origin) {
  if (!env.NIA_PREVIEW_ENGINE) return env
  return {
    ...env,
    NIA_PREVIEW_ENGINE: resolve(env.NIA_PREVIEW_ENGINE),
    NIA_PREVIEW_ROOT: resolve(env.NIA_PREVIEW_ROOT ?? '.nia-preview'),
    NIA_PREVIEW_PORT: env.NIA_PREVIEW_PORT ?? new URL(origin).port,
    NIA_PREVIEW_TEMPLATES: fileURLToPath(new URL('../../zgx/ui/templates', import.meta.url)),
  }
}

if (import.meta.main) {
  const { server, config } = await openPreview()
  try {
    server.printUrls()
    const cli = fileURLToPath(new URL('../node_modules/@tauri-apps/cli/tauri.js', import.meta.url))
    const child = spawn(process.execPath, [cli, 'dev', '--config', JSON.stringify(config), ...process.argv.slice(2)],
      { stdio: 'inherit', env: configureEngine(process.env, config.build.devUrl) })
    const [code] = await once(child, 'exit')
    process.exitCode = code ?? 1
  } finally {
    await server.close()
  }
}
