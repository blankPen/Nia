import { useState } from 'react'
import type { Session } from '../contracts/sessions'
import type { TranscriptState } from '../contracts/transcript'
import { Composer } from '../features/composer/Composer'
import { DraftStore } from '../features/composer/DraftStore'
import { SessionShell } from '../features/shell/SessionShell'
import { Transcript } from '../features/shell/Transcript'

const sessions: Session[] = [
  { id: 'build', title: 'Fix the build', updated: 3, archived: false },
  { id: 'docs', title: 'Write the docs', updated: 2, archived: false },
  { id: 'release', title: 'Old release note', updated: 1, archived: true },
  { id: 'worker', title: 'Worker transcript', updated: 1, archived: false, parentChatId: 'build' },
  { id: 'keeper', title: 'Keeper home', updated: 1, archived: false, botId: 'keeper' },
]
type Message = Extract<TranscriptState, { state: 'ready' }>['messages'][number]

export function ShellScenario({ failSend }: { failSend: boolean }) {
  const [drafts] = useState(() => new DraftStore({
    load: async key => localStorage.getItem('nia-preview-draft/' + key) ?? '',
    save: async (key, text) => {
      if (text) localStorage.setItem('nia-preview-draft/' + key, text)
      else localStorage.removeItem('nia-preview-draft/' + key)
    },
  }))
  const [data, setData] = useState<Record<string, Message[]>>({})
  return <SessionShell sessions={sessions} view={session => {
    const messages = data[session.id] ?? []
    return <>
      <Transcript state={{ state: 'ready', messages, total: messages.length }} />
      <Composer key={session.id} drafts={drafts} sessionId={session.id} send={async text => {
        if (failSend) throw new Error('Simulated send failure')
        const row: Message = { id: crypto.randomUUID(), role: 'user', text }
        setData(prev => ({ ...prev, [session.id]: [...(prev[session.id] ?? []), row] }))
      }} />
    </>
  }} />
}
