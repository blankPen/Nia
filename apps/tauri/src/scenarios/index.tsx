import { QueueScenario } from './QueueScenario'
import { MarkdownScenario } from './MarkdownScenario'
import { HistoryScenario } from './HistoryScenario'
import { ActivityScenario } from './ActivityScenario'
import { InputScenario } from './InputScenario'
import { ShellScenario } from './ShellScenario'
import { Playback } from './Playback'
import { useState } from 'react'
import type { AppProps } from '../App'
import { Issues, type Ticket } from '../features/bots/Issues'

const tickets: Ticket[] = [
  { title: '修复登录超时', status: 'running' },
  { title: '补 relay 单测', status: 'waiting', alias: 'relay' },
  { title: '整理发布说明', status: 'todo' },
  { title: '发布 3.2.0', status: 'done' },
  { title: '旧的归档 Issue', status: 'done', archived: true },
].map<Ticket>((data, i) => ({
  id: 'tk-' + (i + 1), number: i + 1, updatedAt: '2026-12-21T12:0' + (i + 1) + ':00Z',
  alias: 'nia', ...data, status: data.status as Ticket['status'],
}))

export function scenario(params: URLSearchParams): AppProps {
  const id = params.get('scenario')
  const lang = params.get('lang') === 'zh-Hans' ? 'zh-Hans' : 'en'
  const theme = params.get('theme') ?? 'dark.glass'
  const size = /^(\d{1,4})x(\d{1,4})$/.exec(params.get('viewport') ?? '1200x900')
  if (!size || !+size[1] || !+size[2]) throw new Error('Invalid viewport')
  const viewport = { width: +size[1], height: +size[2] }
  if (id === 'VIS-MARKDOWN') return { lang, theme, viewport, children: <MarkdownScenario /> }
  if (id === 'VIS-HISTORY') return { lang, theme, viewport, children: <HistoryScenario /> }
  if (id === 'VIS-ACTIVITY') return { lang, theme, viewport, children: <ActivityScenario /> }
  if (id === 'VIS-INPUT') return { lang, theme, viewport, children: <InputScenario /> }
  if (id === 'QUEUE-EDIT') return { lang, theme, viewport, children: <QueueScenario lostLease={params.get('lease') === 'lost'} /> }
  if (id === 'VIS-SHELL') {
    return { lang, theme, viewport, children: <ShellScenario failSend={params.get('send') === 'error'} /> }
  }
  if (id === 'DEV-STREAM') {
    const events = params.getAll('events')
    const frames = events.length ? events : ['The', ' plan costs', ' $5 and', ' $10 a seat.']
    return { lang, theme, viewport,
      children: <Playback frames={frames} paused={params.get('clock') === 'paused'} /> }
  }
  if (!id || !['BOT-01', 'BOT-02', 'BOT-04', 'BOT-06'].includes(id)) throw new Error('Unknown scenario ' + id)
  let search = ''
  for (const event of params.getAll('events')) {
    if (event.startsWith('search:')) search = event.slice(7)
    else if (event === 'Escape') search = ''
    else throw new Error('Unknown issue event ' + event)
  }
  return {
    lang, theme, viewport,
    children: <IssueScenario state={params.get('state')} peer={id === 'BOT-06'} initialSearch={search} lang={lang} />,
  }
}

function IssueScenario({ initialSearch, lang, peer, state }: { state: string | null; peer: boolean; initialSearch: string; lang: 'en' | 'zh-Hans' }) {
  const [rows, setRows] = useState<Ticket[]>(() => peer ? [...tickets, {
    id: 'tk-6', number: 6, title: '别的设备的 Issue', status: 'running', deviceId: 'dev-other',
    alias: 'nia', updatedAt: '2026-12-21T12:06:00Z',
  }] : tickets)
  const error = lang === 'zh-Hans' ? '无法加载 Issue' : 'Unable to load issues'
  return <Issues tickets={state === 'empty' ? [] : rows}
    loading={state === 'loading'} error={state === 'error' ? error : undefined}
    autoFocus={state === 'focus'} initialSearch={initialSearch} lang={lang}
    onDelete={async id => setRows(prev => prev.filter(row => row.id !== id))}
    onArchive={async (id, archived) => {
      setRows(prev => prev.map(row => row.id === id ? { ...row, archived } : row))
    }} />
}
