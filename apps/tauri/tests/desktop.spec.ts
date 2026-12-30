import { test, expect } from '@playwright/test'
import { createServer, type ViteDevServer } from 'vite'

let server: ViteDevServer

test.beforeAll(async () => {
  server = await createServer({ server: { host: '127.0.0.1', port: 0 } })
  await server.listen()
})
test.afterAll(async () => { await server?.close() })

test('a stalled or failed preview import shows startup status and offers a reload', async ({ page }) => {
  let failImport!: () => void
  const stalled = new Promise<void>(resolve => { failImport = resolve })
  await page.route('**/src/scenarios/PreviewHome.tsx*', async route => {
    await stalled
    await route.abort()
  })
  try {
    await page.goto(server.resolvedUrls!.local[0], { waitUntil: 'commit' })
    await expect(page.getByRole('status')).toHaveText('正在启动 Nia…', { timeout: 3000 })
    failImport()
    await expect(page.getByRole('alert')).toHaveText('Nia 界面加载失败。', { timeout: 3000 })
    await page.unroute('**/src/scenarios/PreviewHome.tsx*')
    await page.getByRole('button', { name: '重新加载' }).click()
    await expect(page.getByRole('heading', { name: 'Nia 桌面预览' })).toBeVisible()
  } finally {
    failImport()
  }
})

test('Nia opens in a browser without desktop permissions or an engine', async ({ page }) => {
  const errors: string[] = []
  page.on('pageerror', error => errors.push(error.message))
  await page.goto(server.resolvedUrls!.local[0])
  await expect(page.getByRole('heading', { name: 'Nia 桌面预览' })).toBeVisible()
  await page.getByRole('link', { name: 'Issues 示例' }).click()
  await expect(page.getByRole('textbox', { name: '搜索标识或标题...' })).toBeVisible()
  await expect(page.getByText('补 relay 单测')).toBeVisible()
  await page.getByRole('link', { name: '返回预览首页' }).click()
  await expect(page.getByRole('heading', { name: 'Nia 桌面预览' })).toBeVisible()
  expect(errors).toEqual([])
})

test('BOT-02 replays issue search from a shareable scenario URL after refresh', async ({ page }) => {
  await page.goto(server.resolvedUrls!.local[0] +
    '?scenario=BOT-02&lang=zh-Hans&theme=dark.solid&viewport=1200x900&events=search:relay')
  for (let i = 0; i < 2; i++) {
    const main = page.getByRole('main')
    await expect(main).toHaveAttribute('lang', 'zh-Hans')
    await expect(main).toHaveAttribute('data-theme', 'dark.solid')
    await expect(main).toHaveCSS('width', '1200px')
    await expect(main).toHaveCSS('height', '900px')
    await expect(page.getByRole('textbox')).toHaveValue('relay')
    await expect(page.getByText('补 relay 单测')).toBeVisible()
    await expect(page.getByText('修复登录超时')).toHaveCount(0)
    await page.getByRole('textbox').press('Escape')
    await expect(page.getByText('修复登录超时')).toBeVisible()
    if (i === 0) await page.reload()
  }
})

test('the search field and issue text follow the same live theme without leaking previous theme overrides', async ({ page }) => {
  await page.goto(server.resolvedUrls!.local[0] + '?scenario=BOT-02&theme=dark.solid')
  const main = page.getByRole('main')
  const field = page.getByRole('textbox')
  const row = page.getByText('补 relay 单测')
  for (const [mode, expected] of [['dark.solid', 'rgb(237, 237, 239)'], ['light.glass', 'rgb(27, 27, 29)']]) {
    await main.evaluate((node, mode) => { node.dataset.theme = mode }, mode)
    await expect(field).toHaveCSS('color', expected)
    await expect(row).toHaveCSS('color', expected)
  }
  expect(await main.evaluate(node => getComputedStyle(node).getPropertyValue('--nia-wall-scrim'))).toBe('')
})

test('BOT-01 groups by status with archived issues folded until keyboard activation', async ({ page }) => {
  await page.goto(server.resolvedUrls!.local[0] + '?scenario=BOT-01&lang=en')
  const groups = page.getByRole('button', { expanded: true })
  await expect(groups).toHaveCount(4)
  await expect(groups.first()).toHaveAccessibleName('Awaiting decision')
  const archived = page.getByRole('button', { name: 'Archived', exact: true })
  await expect(archived).toHaveAttribute('aria-expanded', 'false')
  await expect(page.getByText('旧的归档 Issue')).toHaveCount(0)
  await archived.press('Enter')
  await expect(page.getByText('旧的归档 Issue')).toBeVisible()
  await archived.press('Space')
  await expect(page.getByText('旧的归档 Issue')).toHaveCount(0)
})

test('BOT-02 filters by the effective group and restores matching rows when the filter is cleared', async ({ page }) => {
  await page.goto(server.resolvedUrls!.local[0] + '?scenario=BOT-02&lang=zh-Hans')
  const filter = page.getByRole('combobox', { name: '筛选' })
  await filter.selectOption({ label: '已完成' }, { timeout: 2500 })
  await expect(page.getByText('发布 3.2.0')).toBeVisible()
  await expect(page.getByRole('button', { name: '进行中' })).toHaveCount(0)
  await expect(page.getByText('旧的归档 Issue')).toHaveCount(0)
  await page.getByRole('textbox').fill('  RELAY ')
  await expect(page.getByText('没有匹配的 Issue')).toBeVisible()
  await filter.selectOption({ label: '全部状态' })
  await expect(page.getByText('补 relay 单测')).toBeVisible()
  await page.getByRole('button', { name: '折叠全部分组' }).click()
  await expect(page.getByText('补 relay 单测')).toHaveCount(0)
  await page.getByRole('button', { name: '展开全部分组' }).click()
  await expect(page.getByText('补 relay 单测')).toBeVisible()
})

test('BOT-04 archiving a waiting issue preserves its status when restored', async ({ page }) => {
  await page.goto(server.resolvedUrls!.local[0] + '?scenario=BOT-04')
  const row = page.getByRole('group', { name: 'tk-2 · 补 relay 单测' })
  await row.getByRole('button', { name: 'Archive issue' }).click({ timeout: 2500 })
  await expect(row).toHaveCount(0)
  await page.getByRole('button', { name: 'Archived', exact: true }).click()
  await expect(row.getByText('Waiting')).toBeVisible()
  await row.getByRole('button', { name: 'Restore issue' }).click()
  await expect(page.getByRole('button', { name: 'Awaiting decision' })).toBeVisible()
  await expect(row.getByRole('button', { name: 'Archive issue' })).toBeVisible()
})

test('BOT-06 deleting the last todo removes its group and a peer ticket can be edited too', async ({ page }) => {
  await page.goto(server.resolvedUrls!.local[0] + '?scenario=BOT-06')
  const todo = page.getByRole('group', { name: 'tk-3 · 整理发布说明' })
  await todo.getByRole('button', { name: 'Delete issue' }).click({ timeout: 2500 })
  await expect(todo).toHaveCount(0)
  await expect(page.getByRole('button', { name: 'Todo' })).toHaveCount(0)
  const peer = page.getByRole('group', { name: 'tk-6 · 别的设备的 Issue' })
  await expect(peer).toBeVisible()
  await expect(peer.getByRole('button', { name: /Delete issue|Archive issue/ })).toHaveCount(2)
  await peer.getByRole('button', { name: 'Archive issue' }).click()
  await expect(peer.getByRole('button', { name: 'Restore issue' })).toBeVisible()
  await peer.getByRole('button', { name: 'Delete issue' }).click()
  await expect(peer).toHaveCount(0)
})

test('preview links distinguish loading, empty, failure and keyboard focus', async ({ page }) => {
  const open = (state: string) => page.goto(server.resolvedUrls!.local[0] +
    '?scenario=BOT-01&lang=zh-Hans&state=' + state)
  await open('loading')
  await expect(page.getByRole('status')).toHaveText('加载中…')
  await open('empty')
  await expect(page.getByText('还没有 Issue')).toBeVisible()
  await open('error')
  await expect(page.getByRole('alert')).toHaveText('无法加载 Issue')
  await open('focus')
  await expect(page.getByRole('textbox')).toBeFocused()
})
