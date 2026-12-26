import { useState } from 'react'
import labels from './labels.json'
import './issues.css'

const groups = ['waiting', 'running', 'todo', 'done', 'cancelled', 'archived'] as const
type Group = typeof groups[number]

export interface Ticket {
  id: string
  title: string
  number: number
  alias: string
  status: Exclude<Group, 'archived'>
  archived?: boolean
  deviceId?: string
  updatedAt: string
}

export function Issues({ tickets, initialSearch, lang, onArchive, onDelete, loading, error, autoFocus }: {
  tickets: Ticket[]
  loading?: boolean
  error?: string
  autoFocus?: boolean
  initialSearch: string
  lang: keyof typeof labels
  onDelete?: (ticketId: string) => Promise<void>
  onArchive?: (ticketId: string, archived: boolean) => Promise<void>
}) {
  const t = labels[lang]
  const [failure, setFailure] = useState('')
  const [query, setQuery] = useState(initialSearch)
  const [folded, setFolded] = useState<Partial<Record<Group, boolean>>>({ archived: true })
  const [filter, setFilter] = useState('all')
  const anyOpen = groups.some(group => !folded[group])
  const toggleAll = () => setFolded(Object.fromEntries(groups.map(group => [group, anyOpen])))
  const needle = query.trim().toLowerCase()
  const matches = tickets.filter(ticket => {
    const key = ticket.archived ? 'archived' : ticket.status
    if (filter !== 'all' && filter !== key) return false
    return [ticket.title, ticket.alias, ticket.id, ticket.number].join(' ').toLowerCase().includes(needle)
  })
  if (loading) return <div role="status">{lang === 'zh-Hans' ? '加载中…' : 'Loading…'}</div>
  if (error) return <div role="alert">{error}</div>
  return <section className="issues" aria-label={t.tab}>
    <div className="issue-tools">
    <input autoFocus={autoFocus} aria-label={t.search} placeholder={t.search} value={query}
      onChange={event => setQuery(event.target.value)}
      onKeyDown={event => {
        if (event.key === 'Escape' && !event.nativeEvent.isComposing) setQuery('')
      }} />
    <select aria-label={t.filter} value={filter} onChange={event => setFilter(event.target.value)}>
      <option value="all">{t.filter_all}</option>
      {groups.map(group => <option key={group} value={group}>{t[`filter_${group}`]}</option>)}
    </select>
    <button onClick={toggleAll}>{anyOpen ? t.collapse_all : t.expand_all}</button>
    </div>
    {failure && <div role="alert">{failure}</div>}
    {!matches.length && <div role="status">
      <strong>{tickets.length ? t.none_title : t.empty_title}</strong>
      <p>{tickets.length ? t.none_body : t.empty_body}</p>
    </div>}
    {groups.map(group => {
      const items = matches.filter(item => (item.archived ? 'archived' : item.status) === group)
        .sort((a, b) => b.updatedAt.localeCompare(a.updatedAt) || b.number - a.number)
      if (!items.length) return null
      const title = t[`group_${group}`]
      return <div key={group}>
        <button className="issue-group" aria-expanded={!folded[group]} aria-label={title}
          onClick={() => setFolded({ ...folded, [group]: !folded[group] })}>
          {title} <span>{items.length}</span>
        </button>
        {!folded[group] && items.map(ticket => <div className="issue-row" key={ticket.id}
          role="group" aria-label={`${ticket.id} · ${ticket.title}`}>
          <span>{ticket.id.toUpperCase()}</span>
          <strong>{ticket.title}</strong>
          {ticket.archived && <span>{t[`status_${ticket.status}`]}</span>}
          {!ticket.deviceId && onArchive && <button className={ticket.archived ? 'restore' : 'archive'}
            aria-label={ticket.archived ? t.restore : t.archive}
            onClick={async () => {
              setFailure('')
              try { await onArchive(ticket.id, !ticket.archived) }
              catch { setFailure(ticket.archived ? t.restore_failed : t.archive_failed) }
            }} />}
          {!ticket.deviceId && onDelete && <button className="delete" aria-label={t.delete}
            onClick={async () => {
              setFailure('')
              try { await onDelete(ticket.id) }
              catch { setFailure(t.delete_failed) }
            }} />}
        </div>)}
      </div>
    })}
  </section>
}
