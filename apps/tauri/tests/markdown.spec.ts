import { expect, test } from '@playwright/test'
import { openPreview } from '../tools/preview.mjs'

test('code controls preserve the shown text and share the wrap preference across fences', async ({ page }) => {
  const { server, config } = await openPreview()
  try {
    await page.addInitScript(() => {
      let clipboard = ''
      Object.defineProperty(navigator, 'clipboard', { value: {
        writeText: async (value: string) => { clipboard = value },
        readText: async () => clipboard,
      } })
    })
    await page.goto(config.build.devUrl + '?scenario=VIS-MARKDOWN#/session/markdown')
    const first = page.locator('pre').first()
    const second = page.locator('pre').nth(1)
    await expect(first).toHaveCSS('white-space', 'pre')
    await page.getByRole('button', { name: 'Fit content' }).first().click({ timeout: 3000 })
    await expect(first).toHaveCSS('white-space', 'pre-wrap')
    await expect(second).toHaveCSS('white-space', 'pre-wrap')
    await page.reload()
    await expect(page.getByRole('button', { name: 'Fit content', pressed: true })).toHaveCount(2)
    await page.getByRole('button', { name: 'Copy code' }).first().click()
    await expect(page.getByText('Copied', { exact: true })).toBeVisible()
    expect(await page.evaluate(() => navigator.clipboard.readText())).toBe('npm run test:window\n    # verify startup and rendering')
  } finally {
    await server.close()
  }
})
