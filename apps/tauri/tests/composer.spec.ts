import { test, expect } from '@playwright/test'
import { openPreview } from '../tools/preview.mjs'

test('existing sessions keep separate drafts and IME confirmation does not send', async ({ page }) => {
  const { server, config } = await openPreview()
  try {
    await page.goto(config.build.devUrl + '?scenario=VIS-SHELL#/session/build')
    const draft = page.getByRole('textbox', { name: 'Message' })
    const transcript = page.getByRole('region', { name: 'Transcript' })

    await draft.fill('检查构建')
    await draft.dispatchEvent('compositionstart')
    await draft.dispatchEvent('keydown', { key: 'Enter', isComposing: true })
    await draft.dispatchEvent('compositionend')
    await expect(draft).toHaveValue('检查构建')
    await expect(transcript.getByText('检查构建')).toHaveCount(0)

    await draft.press('End')
    await draft.press('Shift+Enter')
    await page.keyboard.insertText('再看测试结果')
    await expect(draft).toHaveValue('检查构建\n再看测试结果')
    await page.getByRole('link', { name: 'Write the docs' }).click()
    await expect(draft).toHaveValue('')
    await draft.fill('文档草稿')

    await page.getByRole('link', { name: 'Fix the build' }).click()
    await expect(draft).toHaveValue('检查构建\n再看测试结果')
    await draft.press('Enter')
    await expect(transcript.locator('article')).toHaveText('检查构建 再看测试结果')
    await expect(draft).toHaveValue('')
    await page.getByRole('link', { name: 'Write the docs' }).click()
    await expect(draft).toHaveValue('文档草稿')
    await page.reload()
    await expect(draft).toHaveValue('文档草稿')
  } finally {
    await server.close()
  }
})

test('a failed send preserves the text for deliberate retry', async ({ page }) => {
  const { server, config } = await openPreview()
  try {
    await page.goto(config.build.devUrl + '?scenario=VIS-SHELL&send=error#/session/build')
    const draft = page.getByRole('textbox', { name: 'Message' })
    await draft.fill('Keep this draft')
    await page.getByRole('button', { name: 'Send' }).click()
    await expect(page.getByRole('alert')).toHaveText('Unable to send. Your draft is still here.')
    await expect(draft).toHaveValue('Keep this draft')
    await expect(page.getByRole('region', { name: 'Transcript' }).locator('article')).toHaveCount(0)
    await expect(page.getByRole('button', { name: 'Send' })).toBeEnabled()
  } finally {
    await server.close()
  }
})
