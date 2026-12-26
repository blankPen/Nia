import { expect, test } from '@playwright/test'
import { openPreview } from '../tools/preview.mjs'

test('question pages remember selections and a failed response preserves the answer and the unsent message', async ({ page }) => {
  const { server, config } = await openPreview()
  try {
    await page.goto(config.build.devUrl + '?scenario=VIS-INPUT#/session/input')
    const draft = page.getByRole('textbox', { name: 'Message', exact: true })
    await draft.fill('Keep this draft')
    await page.getByRole('button', { name: 'Ask fixture questions' }).click()
    const question = page.getByRole('form', { name: 'Agent question' })
    await question.press('2')
    await expect(question.getByRole('heading')).toHaveText('Which checks should run?')
    await question.getByRole('checkbox', { name: 'Unit tests' }).click()
    await question.getByRole('checkbox', { name: 'Golden screenshots' }).click()
    await question.getByRole('button', { name: 'Back' }).click()
    await expect(question.getByRole('radio', { name: 'Staging' })).toHaveAttribute('aria-checked', 'true')
    await question.getByRole('button', { name: 'Next' }).click()
    await expect(question.getByRole('checkbox', { checked: true })).toHaveCount(2)
    await question.getByRole('button', { name: 'Next' }).click()
    const answer = question.getByRole('textbox', { name: 'Your answer' })
    await expect(answer).toHaveValue('Preview ready')
    await answer.focus()
    await answer.evaluate(element => {
      const field = element as HTMLTextAreaElement
      field.setSelectionRange(field.value.length, field.value.length)
    })
    await answer.press('Shift+Enter')
    await answer.pressSequentially('Checked on macOS')
    await answer.dispatchEvent('compositionstart')
    await answer.dispatchEvent('keydown', { key: 'Enter', isComposing: true })
    await expect(page.getByLabel('Fixture responses')).toHaveText('0')
    await answer.dispatchEvent('compositionend')
    await answer.press('Enter')
    await expect(question.getByRole('alert')).toContainText('could not accept the response')
    await expect(answer).toHaveValue('Preview ready\nChecked on macOS')
    await question.getByRole('button', { name: 'Submit' }).click()
    await expect(question).toHaveCount(0)
    expect(JSON.parse((await page.getByLabel('Last response').textContent())!)).toEqual({
      kind: 'answers', answers: [
        { questionId: 'destination', labels: ['Staging'] },
        { questionId: 'checks', labels: ['Unit tests', 'Golden screenshots'] },
        { questionId: 'note', labels: ['Preview ready\nChecked on macOS'] },
      ],
    })
    await expect(draft).toHaveValue('Keep this draft')
  } finally {
    await server.close()
  }
})

test('dismiss skips unanswered questions, while an approval waits for an explicit decision', async ({ page }) => {
  const { server, config } = await openPreview()
  try {
    await page.goto(config.build.devUrl + '?scenario=VIS-INPUT#/session/input')
    await page.getByRole('button', { name: 'Ask fixture questions' }).click()
    await page.getByRole('form', { name: 'Agent question' }).press('Escape')
    await expect(page.getByLabel('Last response')).toHaveText('{"kind":"dismiss"}')
    await page.getByRole('button', { name: 'Ask for fixture approval' }).click()
    const approval = page.getByRole('form', { name: 'Agent approval' })
    await expect(approval.locator('pre')).toHaveText('npm run test:window')
    await approval.press('Escape')
    await approval.press('Enter')
    await expect(page.getByLabel('Fixture responses')).toHaveText('1')
    await approval.getByRole('button', { name: 'Deny', exact: true }).click()
    await expect(page.getByLabel('Last response')).toHaveText('{"kind":"deny"}')
    await page.getByRole('button', { name: 'Ask for fixture approval' }).click()
    await approval.getByRole('button', { name: 'Allow', exact: true }).click()
    await expect(page.getByLabel('Last response')).toHaveText('{"kind":"allow"}')
  } finally {
    await server.close()
  }
})
