import { invoke } from '@tauri-apps/api/core'
import { useEffect, useState, type ReactNode } from 'react'
import type { SessionsSnapshot } from '../contracts/sessions'
import { DraftStore } from '../features/composer/DraftStore'
import { AttachmentDrafts } from '../features/composer/AttachmentDrafts'
import { SessionShell } from '../features/shell/SessionShell'
import { DesktopBots } from './DesktopBots'
import { DesktopTranscript } from './DesktopTranscript'
import { NewDesktopChat } from './NewDesktopChat'
import { uploadAttachment } from './desktopAttachments'

export function DesktopWorkspace({ header }: { header: ReactNode }) {
  const [drafts] = useState(() => new DraftStore({
    load: sessionId => invoke('load_draft', { sessionId }),
    save: (sessionId, text) => invoke('save_draft', { sessionId, text }),
  }))
  const [attachments] = useState(() => new AttachmentDrafts(drafts, uploadAttachment))
  const [snapshot, setSnapshot] = useState<SessionsSnapshot>()
  useEffect(() => {
    let active = true
    async function watch() {
      let revision: number | undefined
      while (active) {
        const next = await invoke<SessionsSnapshot | null>('sessions_snapshot', { after: revision })
        if (!active) return
        if (next) {
          setSnapshot(next)
          revision = next.revision
        }
      }
    }
    void watch().catch(() => {
      if (active) setSnapshot({ revision: -1, sessions: null, error: true })
    })
    return () => { active = false }
  }, [])

  return <SessionShell sessions={snapshot?.sessions ?? null} error={snapshot?.error}
    header={header} sidebar={<DesktopBots />} newChat={<NewDesktopChat drafts={drafts} attachments={attachments} />}
    view={session => <DesktopTranscript key={session.id} chatId={session.id} drafts={drafts} attachments={attachments} />} />
}
