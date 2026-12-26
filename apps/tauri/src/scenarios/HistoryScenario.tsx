import { useState } from 'react'
import type { TranscriptMessage } from '../contracts/transcript'
import { SessionShell } from '../features/shell/SessionShell'
import { Transcript } from '../features/shell/Transcript'

const session = { id: 'history', title: 'Review conversation history', archived: false, updated: 0 }
const history: TranscriptMessage[] = Array.from({ length: 280 }, (_, index) => ({
  id: `history-${index + 1}`,
  role: index % 2 ? 'assistant' : 'user',
  text: `History entry ${index + 1}${index % 4 === 0 ? '\nAn additional line in the same message.' : ''}`,
}))

export function HistoryScenario() {
  const [opening, setOpening] = useState(true)
  const [live, setLive] = useState<{ id: string; role: 'assistant'; text: string }[]>([])
  const messages = [...(opening ? history.slice(-120) : history), ...live]
  return <SessionShell sessions={[session]} view={() => <>
    <Transcript state={{ state: 'ready', messages, total: messages.length, historyPending: opening }} />
    <div>
      <button type="button" onClick={() => setOpening(false)} disabled={!opening}>Deliver older fixture entries</button>
      <button type="button" onClick={() => setLive(rows => [...rows, {
        id: `live-${rows.length + 1}`, role: 'assistant', text: `Live reply ${rows.length + 1}`,
      }])}>Deliver a live reply</button>
      <button type="button" onClick={() => setLive(rows => rows.map((message, index) => index === rows.length - 1
        ? { ...message, text: `${message.text}\n${'The same reply keeps growing.\n'.repeat(8)}End of live reply` } : message))}
        disabled={!live.length}>Grow the live reply</button>
    </div>
  </>} />
}
