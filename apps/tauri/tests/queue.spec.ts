import { expect, test } from '@playwright/test'
import { openPreview } from '../tools/preview.mjs'

test('queued edits preserve the current draft and require the lease before changing any text', async ({ page }) => {
  const { server, config } = await openPreview()
  try {
    await page.goto(config.build.devUrl + '?scenario=QUEUE-EDIT#/session/build')
    const queue = page.getByRole('list', { name: 'Waiting messages' })
    const first = queue.getByRole('listitem').filter({ hasText: 'First queued message' })
    const draft = page.getByRole('textbox', { name: 'Message', exact: true })
    await expect(first).toBeVisible()
    await draft.fill('An independent draft')
    await first.getByRole('button', { name: 'Edit', exact: true }).click()
    const edit = page.getByRole('textbox', { name: 'Edit queued message' })
    await expect(edit).toHaveValue('First queued message')
    await edit.fill('Change that will be cancelled')
    await edit.press('Escape')
    await expect(draft).toHaveValue('An independent draft')
    await expect(first).toContainText('First queued message')

    await first.getByRole('button', { name: 'Edit', exact: true }).click()
    await edit.fill('Edited first message')
    await page.getByRole('button', { name: 'Save to queue', exact: true }).click()
    await expect(draft).toHaveValue('An independent draft')
    await expect(queue.getByRole('listitem').first()).toContainText('Edited first message')
    await expect(queue.getByText('Change that will be cancelled')).toHaveCount(0)

    const locked = queue.getByRole('listitem').filter({ hasText: 'Message edited elsewhere' })
    await expect(locked.getByRole('button', { name: 'Edit', exact: true })).toBeDisabled()
    await expect(locked.getByRole('button', { name: 'Remove', exact: true })).toBeDisabled()
    await expect(locked.getByRole('button', { name: 'Steer', exact: true })).toBeDisabled()
  } finally {
    await server.close()
  }
})

test('drag reorder changes the waiting order and actions apply only to their own row', async ({ page }) => {
  const { server, config } = await openPreview()
  try {
    await page.goto(config.build.devUrl + '?scenario=QUEUE-EDIT#/session/build')
    const list = page.getByRole('list', { name: 'Waiting messages' })
    const first = list.getByRole('listitem').filter({ hasText: 'First queued message' })
    const second = list.getByRole('listitem').filter({ hasText: 'Second queued message' })
    await second.getByRole('button', { name: 'Reorder message' }).dragTo(first)
    await expect(list.getByRole('listitem').first()).toContainText('Second queued message')
    await second.getByRole('button', { name: 'Send now' }).click()
    await expect(second).toHaveCount(0)
    await expect(first).toBeVisible()
    await first.getByRole('button', { name: 'Remove' }).click()
    await expect(list.getByRole('listitem')).toHaveCount(1)
    await expect(list).toContainText('Message edited elsewhere')
  } finally {
    await server.close()
  }
})

test('an interrupted queue edit recovers its text from the same base after reload and reports a lost renewal', async ({ page }) => {
  const { server, config } = await openPreview()
  try {
    await page.clock.install()
    await page.goto(config.build.devUrl + '?scenario=QUEUE-EDIT&lease=lost#/session/build')
    const item = page.getByRole('listitem').filter({ hasText: 'First queued message' })
    const edit = page.getByRole('textbox', { name: 'Edit queued message' })
    await item.getByRole('button', { name: 'Edit', exact: true }).click()
    await edit.fill('Recover this text')
    await page.getByRole('link', { name: 'Write the docs' }).click()
    await expect(edit).toHaveCount(0)
    await page.getByRole('link', { name: 'Fix the build' }).click()
    await item.getByRole('button', { name: 'Edit', exact: true }).click()
    await expect(edit).toHaveValue('Recover this text')
    await page.clock.runFor(250)
    await page.reload()
    await item.getByRole('button', { name: 'Edit', exact: true }).click()
    await expect(edit).toHaveValue('Recover this text')
    await page.clock.fastForward(31000)
    await expect(page.getByRole('alert')).toContainText('Could not renew the edit')
    await expect(edit).toHaveValue('Recover this text')
    await expect(item).toContainText('First queued message')
    await page.getByRole('button', { name: 'Cancel', exact: true }).click()
    await item.getByRole('button', { name: 'Edit', exact: true }).click()
    await expect(edit).toHaveValue('First queued message')
  } finally {
    await server.close()
  }
})
