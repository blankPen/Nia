import { useRef, useState, useSyncExternalStore, type CSSProperties, type ReactNode } from 'react'
import type { Session } from '../../contracts/sessions'
import { SidebarEdge, savedSidebarWidth } from './SidebarEdge'
import './shell.css'

const routePrefix = '#/session/'
const subscribe = (listener: () => void) => {
  window.addEventListener('hashchange', listener)
  return () => window.removeEventListener('hashchange', listener)
}

function readRoute() {
  if (!location.hash.startsWith(routePrefix)) return null
  try { return decodeURIComponent(location.hash.slice(routePrefix.length)) }
  catch { return null }
}

interface Props {
  sessions: readonly Session[] | null
  error?: boolean
  sidebar?: ReactNode
  header?: ReactNode
  view?: (session: Session) => ReactNode
  newChat?: ReactNode
}

export function SessionShell({ sessions, error, sidebar, header, view, newChat }: Props) {
  const shell = useRef<HTMLDivElement>(null)
  const [initialWidth] = useState(savedSidebarWidth)
  const width = useRef(initialWidth)
  const selected = useSyncExternalStore(subscribe, readRoute)
  const rows = sessions?.filter(row => !row.archived && !row.parentChatId && !row.botId)
    .sort((a, b) => b.updated - a.updated || a.id.localeCompare(b.id))
  const active = rows?.find(row => row.id === selected)
  const heading = active ? active.title || 'Untitled chat' : selected ? 'Session' : 'New chat'

  return <div className="session-shell" ref={shell} style={{ '--sidebar-width': initialWidth + 'px' } as CSSProperties}>
    <aside className="session-sidebar" aria-label="Session sidebar">
      <header className="session-sidebar-header">
        <a className="session-row" href="#">New chat</a>
      </header>
      <nav aria-label="Sessions" className="session-list">
        {rows?.map(row => <a key={row.id}
          className="session-row"
          href={routePrefix + encodeURIComponent(row.id)}
          aria-current={row.id === selected ? 'page' : undefined}>
          {row.title || 'Untitled chat'}
        </a>)}
        {sessions && !rows?.length && <p>No sessions in this workspace.</p>}
        {error && <p role="alert">Unable to load sessions</p>}
        {!error && !sessions && <p role="status">Loading sessions…</p>}
      </nav>
      {sidebar}
      <SidebarEdge shell={shell} width={width} />
    </aside>
    <section className="session-page" aria-label={heading}>
      <header className="session-titlebar">
        <h1>{heading}</h1>
        {header}
      </header>
      {active && view?.(active)}
      {!selected && newChat}
      {selected && !active && rows && <p className="session-note">This session is unavailable.</p>}
    </section>
  </div>
}
