import { expect, test } from '@playwright/test'
import { openPreview } from '../tools/preview.mjs'

test('live activity settles, and a command fetches full output only when requested', async ({ page }) => {
  const { server, config } = await openPreview()
  try {
    await page.goto(config.build.devUrl + '?scenario=VIS-ACTIVITY#/session/activity')
    const group = page.getByRole('region', { name: 'Tool activity' })
    const disclosure = group.getByRole('button', { name: 'Ran 1 command · read 1 file · 1 failed' })
    await expect(disclosure).toHaveAttribute('aria-expanded', 'true')
    await expect(group.getByText('Running', { exact: true })).toBeVisible()
    await expect(group.getByText('Failed', { exact: true })).toBeVisible()
    await page.getByRole('button', { name: 'Finish fixture activity' }).click()
    await expect(disclosure).toHaveAttribute('aria-expanded', 'false')
    await disclosure.press('Enter')
    await group.getByRole('button', { name: /npm run test:window/ }).press('Space')
    await expect(group.getByText('Exit code 0', { exact: true })).toBeVisible()
    await expect(group.getByText('Last visible line', { exact: true })).toBeVisible()
    const requests = page.getByLabel('Fixture detail requests')
    await expect(requests).toHaveText('0')
    const more = group.getByRole('button', { name: 'Show all 30 lines' })
    await more.click()
    await expect(group.getByRole('alert')).toHaveText('The device that ran this command is offline.')
    await expect(group.getByText('Last visible line', { exact: true })).toBeVisible()
    await more.click()
    await expect(requests).toHaveText('2')
    await expect(group.getByText('First fetched line', { exact: false })).toBeVisible()
    await expect(more).toHaveCount(0)
  } finally {
    await server.close()
  }
})
