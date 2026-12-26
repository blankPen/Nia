import { invoke } from '@tauri-apps/api/core'
import { useEffect, useRef, useState } from 'react'
import { Composer } from '../features/composer/Composer'
import type { DraftStore } from '../features/composer/DraftStore'
import type { AttachmentDrafts } from '../features/composer/AttachmentDrafts'

type Agent = { id: string; name: string }

export function NewDesktopChat({ drafts, attachments }: { drafts: DraftStore; attachments: AttachmentDrafts }) {
  const [agents, setAgents] = useState<Agent[]>()
  const [agent, setAgent] = useState('')
  const [error, setError] = useState(false)
  const pendingChat = useRef<{ id: string; agent: string } | null>(null)
  useEffect(() => {
    let active = true
    void invoke<Agent[]>('local_agents').then(
      catalog => { if (active) setAgents(catalog) },
      () => { if (active) setError(true) },
    )
    return () => { active = false }
  }, [])
  return <div className="new-chat-entry">
    <Composer drafts={drafts} sessionId=":new" canSend={!!agent} attachments={attachments} send={async (text, attachmentIds) => {
      // The same draft can retry a failed create without minting a second row.
      if (!pendingChat.current || pendingChat.current.agent !== agent) {
        pendingChat.current = { id: crypto.randomUUID(), agent }
      }
      const { id } = pendingChat.current
      await invoke('create_local_session', { sessionId: id, agentId: agent })
      await invoke('send_session_message', { sessionId: id, text, attachmentIds })
      pendingChat.current = null
      if (!location.hash || location.hash === '#') location.hash = '/session/' + encodeURIComponent(id)
    }} />
    <label className="new-chat-agent">
      <span>Agent</span>
      <select aria-label="Agent" value={agent} disabled={!agents?.length}
        onChange={event => setAgent(event.target.value)}>
        <option value="">{agents?.length ? 'Select an agent' : 'No agent selected'}</option>
        {agents?.map(option => <option key={option.id} value={option.id}>{option.name}</option>)}
      </select>
    </label>
    {error && <p role="alert">Unable to load agents</p>}
    {!error && !agents && <p role="status">Loading agents…</p>}
    {agents?.length === 0 && <p role="status">No enabled agents on this device.</p>}
  </div>
}
