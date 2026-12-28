import type { ReactNode } from 'react'

const examples = [
  { href: '?scenario=QUEUE-EDIT#/session/build', label: '待发队列' },
  { href: '?scenario=VIS-MARKDOWN#/session/markdown', label: '富文本与代码' },
  { href: '?scenario=VIS-HISTORY#/session/history', label: '长会话与历史' },
  { href: '?scenario=VIS-ACTIVITY#/session/activity', label: '工具活动' },
  { href: '?scenario=VIS-INPUT#/session/input', label: '代理提问和审批' },
  { href: '?scenario=VIS-SHELL', label: '会话侧栏' },
  { href: '?scenario=BOT-02&lang=zh-Hans', label: 'Issues 示例' },
  { href: '?scenario=BOT-04&lang=zh-Hans', label: '归档和恢复' },
  { href: '?scenario=BOT-06&lang=zh-Hans', label: '删除与只读 Issues' },
  { href: '?scenario=DEV-STREAM&clock=paused', label: '流式回放' },
]

export function PreviewHome({ children }: { children?: ReactNode }) {
  return <div className="preview-entry">
    <h1>Nia 桌面预览</h1>
    <nav className="preview-links" aria-label="可验证场景">
      {examples.map(({ href, label }) => <a key={href} href={href.includes('#') ? href.replace('#', '&from=preview#') : href + '&from=preview'}>{label}</a>)}
    </nav>
    {children}
  </div>
}

export function ScenarioPage({ children }: { children?: ReactNode }) {
  return <>
    <nav className="preview-return" aria-label="预览导航">
      <a href="./">返回预览首页</a>
    </nav>
    {children}
  </>
}
