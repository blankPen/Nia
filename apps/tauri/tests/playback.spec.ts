import { test, expect } from '@playwright/test'
import { openPreview } from '../tools/preview.mjs'

test('a paused stream advances one frame, resumes without duplicate chunks, and can replay', async ({ page }) => {
  const { server, config } = await openPreview()
  try {
    await page.clock.install()
    await page.goto(config.build.devUrl + '?scenario=DEV-STREAM&clock=paused')
    const output = page.getByRole('log')
    const progress = page.getByRole('progressbar')
    await expect(output).toHaveText('')
    await page.getByRole('button', { name: 'Next frame' }).click()
    await expect(output).toHaveText('The')
    await expect(progress).toHaveAttribute('value', '1')
    await page.getByRole('button', { name: 'Play', exact: true }).click()
    await expect(output).toHaveText('The plan costs $5 and $10 a seat.')
    await expect(progress).toHaveAttribute('value', '4')
    await page.getByRole('button', { name: 'Replay' }).click()
    await expect(output).toHaveText('')
    await expect(progress).toHaveAttribute('value', '0')
    await page.getByRole('button', { name: 'Play', exact: true }).click()
    await page.getByRole('button', { name: 'Pause' }).click()
    const frozen = await output.textContent()
    await page.clock.fastForward(1000)
    expect(await output.textContent()).toBe(frozen)
  } finally {
    await server.close()
  }
})
