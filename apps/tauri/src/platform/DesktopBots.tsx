import { invoke } from '@tauri-apps/api/core'
import { useEffect, useState } from 'react'
import { Issues, type Ticket } from '../features/bots/Issues'

interface Snapshot {
  revision: number
  bots: { id: string; name: string }[] | null
  tickets: (Ticket & { botId: string })[] | null
  error: boolean
}

export function DesktopBots() {
  const [snapshot, setSnapshot] = useState<Snapshot>()
  const [selection, setSelection] = useState<string>()
  useEffect(() => {
    let active = true
    async function watch() {
      let revision: number | undefined
      while (active) {
        const next = await invoke<Snapshot | null>('bot_snapshot', { after: revision })
        if (!active) return
        if (next) {
          setSnapshot(next)
          revision = next.revision
        }
      }
    }
    void watch().catch(() => {
      if (active) setSnapshot({ revision: -1, bots: null, tickets: null, error: true })
    })
    return () => { active = false }
  }, [])

  if (snapshot?.error) return <p role="alert">Unable to load Bots</p>
  if (!snapshot?.bots || !snapshot.tickets) return <p role="status">Loading Bots…</p>
  if (!snapshot.bots.length) return <p>No Bots in this preview workspace.</p>
  return <>
    <nav aria-label="Bots">
      {snapshot.bots.map(bot => <button key={bot.id}
        aria-pressed={bot.id === selection} onClick={() => setSelection(bot.id)}>{bot.name}</button>)}
    </nav>
    {snapshot.bots.some(bot => bot.id === selection) &&
      <Issues key={selection} lang="en" initialSearch=""
        tickets={snapshot.tickets.filter(ticket => ticket.botId === selection)}
        onArchive={(ticketId, archived) => invoke('archive_ticket', { ticketId, archived })}
        onDelete={ticketId => invoke('delete_ticket', { ticketId })} />}
  </>
}
