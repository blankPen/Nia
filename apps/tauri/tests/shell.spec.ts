import { test, expect } from '@playwright/test'
import { openPreview } from '../tools/preview.mjs'

test('the shell lists top-level sessions, routes by ID and preserves selection when reloaded', async ({ page }) => {
  const { server, config } = await openPreview()
  try {
    await page.goto(config.build.devUrl + '?scenario=VIS-SHELL&theme=dark.solid')
    const sessions = page.getByRole('navigation', { name: 'Sessions' })
    await expect(sessions).toBeVisible()
    await expect(sessions.getByText('Old release note')).toHaveCount(0)
    await expect(sessions.getByText('Worker transcript')).toHaveCount(0)
    await expect(sessions.getByText('Keeper home')).toHaveCount(0)
    await sessions.getByRole('link', { name: 'Fix the build' }).click()
    await expect(page.getByRole('heading', { name: 'Fix the build' })).toBeVisible()
    await expect(page).toHaveURL(/#\/session\/build$/)
    await sessions.getByRole('link', { name: 'Write the docs' }).click()
    await expect(page.getByRole('heading', { name: 'Write the docs' })).toBeVisible()
    await page.reload()
    await expect(sessions.getByRole('link', { name: 'Write the docs' })).toHaveAttribute('aria-current', 'page')
    await page.goBack()
    await expect(page.getByRole('heading', { name: 'Fix the build' })).toBeVisible()
    await page.getByRole('link', { name: 'New chat' }).click()
    await expect(page.getByRole('heading', { name: 'New chat' })).toBeVisible()
  } finally {
    await server.close()
  }
})

test('the sidebar clamps a drag to the old range, restores its width and resets it on double-click', async ({ page }) => {
  const { server, config } = await openPreview()
  try {
    await page.goto(config.build.devUrl + '?scenario=VIS-SHELL')
    const sidebar = page.getByRole('complementary', { name: 'Session sidebar' })
    const edge = page.getByRole('separator', { name: 'Resize sidebar' })
    await expect(sidebar).toHaveCSS('width', '272px')
    const drag = async (delta: number) => {
      const box = await edge.boundingBox()
      const x = box!.x + box!.width / 2
      const y = box!.y + 160
      await page.mouse.move(x, y)
      await page.mouse.down()
      await page.mouse.move(x + delta, y, { steps: 5 })
      await page.mouse.up()
    }
    await drag(80)
    await expect(sidebar).toHaveCSS('width', '352px')
    await page.reload()
    await expect(sidebar).toHaveCSS('width', '352px')
    await drag(300)
    await expect(sidebar).toHaveCSS('width', '400px')
    await drag(-300)
    await expect(sidebar).toHaveCSS('width', '242px')
    await edge.dblclick()
    await expect(sidebar).toHaveCSS('width', '272px')
  } finally {
    await server.close()
  }
})
