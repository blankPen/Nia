import { expect, test } from '@playwright/test'
import { openPreview } from '../tools/preview.mjs'

test('long conversations open at the latest message and preserve the reader’s place as history and replies arrive', async ({ page }) => {
  const { server, config } = await openPreview()
  try {
    await page.goto(config.build.devUrl + '?scenario=VIS-HISTORY#/session/history')
    const transcript = page.getByRole('region', { name: 'Transcript' })
    const jump = page.getByRole('button', { name: 'Jump to latest' })
    await expect(transcript.getByText('History entry 280', { exact: true })).toBeInViewport()
    await expect(jump).toBeHidden()
    await expect.poll(() => transcript.getByRole('article').count()).toBeLessThan(40)

    await transcript.hover()
    await page.mouse.wheel(0, -520)
    await expect(transcript.getByText('History entry 280', { exact: true })).not.toBeInViewport()
    await expect(jump).toBeVisible({ timeout: 3000 })
    const readingPlace = () => transcript.evaluate(element => {
      const top = element.getBoundingClientRect().top
      const row = [...element.querySelectorAll('article')].find(article => article.getBoundingClientRect().bottom > top + 12)
      return row && { text: row.textContent, top: Math.round(row.getBoundingClientRect().top - top) }
    })
    const anchor = await readingPlace()
    expect(anchor?.text).toContain('History entry')
    await page.getByRole('button', { name: 'Deliver older fixture entries' }).click()
    await expect.poll(readingPlace).toEqual(anchor)
    await page.getByRole('button', { name: 'Deliver a live reply' }).click()
    await expect.poll(readingPlace).toEqual(anchor)

    await transcript.evaluate(element => { element.scrollTop = 0 })
    await expect(transcript.getByText(/^History entry 1\s/)).toBeInViewport()
    await jump.click()
    await expect(transcript.getByText('Live reply 1', { exact: true })).toBeInViewport()
    await expect(jump).toBeHidden()
    await page.getByRole('button', { name: 'Deliver a live reply' }).click()
    await expect(transcript.getByText('Live reply 2', { exact: true })).toBeInViewport()
    await page.getByRole('button', { name: 'Grow the live reply' }).click()
    await expect.poll(() => transcript.evaluate(element => element.scrollHeight - element.scrollTop - element.clientHeight)).toBeLessThan(4)
  } finally {
    await server.close()
  }
})

test('opening history stays at the latest message when the reader has not moved', async ({ page }) => {
  const { server, config } = await openPreview()
  try {
    await page.goto(config.build.devUrl + '?scenario=VIS-HISTORY#/session/history')
    const latest = page.getByText('History entry 280', { exact: true })
    await expect(latest).toBeInViewport()
    await page.getByRole('button', { name: 'Deliver older fixture entries' }).click()
    await expect(latest).toBeInViewport()
  } finally {
    await server.close()
  }
})
