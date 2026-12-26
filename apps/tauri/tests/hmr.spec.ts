import { openPreview } from '../tools/preview.mjs'
import { test, expect } from '@playwright/test'
import { cpSync, mkdtempSync, symlinkSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { createServer } from 'vite'

test('an edited semantic color updates both controls without resetting search or reloading', async ({ page }) => {
  const other = await openPreview()
  const parallel = await page.context().newPage()
  await parallel.goto(other.config.build.devUrl + '?scenario=BOT-01')
  await parallel.getByRole('textbox').fill('keep me')
  const root = mkdtempSync(join(tmpdir(), 'nia-hmr-'))
  symlinkSync(join(process.cwd(), 'node_modules'), join(root, 'node_modules'), 'junction')
  cpSync('src', join(root, 'src'), { recursive: true })
  cpSync('index.html', join(root, 'index.html'))
  const vite = await createServer({
    root, configFile: join(process.cwd(), 'vite.config.ts'),
    cacheDir: join(root, '.vite'), server: { host: '127.0.0.1', port: 0 },
  })
  try {
    await vite.listen()
    let navigations = 0
    page.on('framenavigated', frame => { if (frame === page.mainFrame()) navigations++ })
    await page.goto(vite.resolvedUrls!.local[0] + '?scenario=BOT-02&theme=dark.solid')
    const field = page.getByRole('textbox')
    await field.fill('relay')
    const css = join(root, 'src/design/colors.css')
    const before = readFileSync(css, 'utf8')
    writeFileSync(css, before.replaceAll('--text-primary: #ededefff', '--text-primary: #50e070ff'))
    await expect(field).toHaveCSS('color', 'rgb(80, 224, 112)')
    await expect(page.getByText('补 relay 单测')).toHaveCSS('color', 'rgb(80, 224, 112)')
    await expect(field).toHaveValue('relay')
    expect(navigations).toBe(1)
    await page.reload()
    await expect(field).toHaveValue('')
    expect(navigations).toBe(2)
    await expect(parallel.getByRole('textbox')).toHaveValue('keep me', { timeout: 1200 })
  } finally {
    await other.server.close()
    await vite.close()
    rmSync(root, { recursive: true, force: true })
  }
})
