import { Channel, invoke } from '@tauri-apps/api/core'
import { writeText } from '@tauri-apps/plugin-clipboard-manager'
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import type { TranscriptMessage, TranscriptRow, TranscriptState } from '../contracts/transcript'
import type { LoadToolDetail } from '../contracts/activity'
import type { InputPrompt, InputResponse } from '../contracts/input'
import { InputPanel } from '../features/composer/InputPanel'
import { QueueComposer } from '../features/composer/QueueComposer'
import type { WaitingMessage } from '../contracts/queue'
import { desktopQueue } from './desktopQueue'
import type { DraftStore } from '../features/composer/DraftStore'
import type { AttachmentDrafts } from '../features/composer/AttachmentDrafts'
import { Transcript } from '../features/shell/Transcript'

type Queue = WaitingMessage[]
type Event =
  | { state: 'messages'; order?: string[]; changes: TranscriptMessage[]; total: number; historyPending: boolean }
  | { state: 'unavailable' }
  | { state: 'input'; prompt: InputPrompt | null }
  | { state: 'queue'; items: Queue }
  | { state: 'queue_unavailable' }

export function DesktopTranscript({ chatId, drafts, attachments }: {
  chatId: string
  drafts: DraftStore
  attachments: AttachmentDrafts
}) {
  const [state, setState] = useState<TranscriptState>({ state: 'loading' })
  const queueClient = useMemo(() => desktopQueue(chatId), [chatId])
  const [queue, setQueue] = useState<Queue | null>([])
  const [prompt, setPrompt] = useState<InputPrompt | null>(null)
  const channelId = useRef<number>(undefined)
  const requestRows = useCallback((ids: string[]) => {
    if (channelId.current === undefined) return
    void invoke('request_transcript_rows', { channelId: channelId.current, ids }).catch(() => {})
  }, [])
  const loadToolDetail = useCallback<LoadToolDetail>((messageId, partIndex, kind) => {
    const id = channelId.current
    if (id === undefined) return Promise.reject('The conversation is no longer open')
    return invoke('read_transcript_tool_detail', { channelId: id, messageId, partIndex, kind })
  }, [])
  const respond = useCallback((requestId: string, response: InputResponse) => {
    const id = channelId.current
    if (id === undefined) return Promise.reject('The conversation is no longer open')
    return invoke<void>('respond_transcript_input', { channelId: id, requestId, response })
  }, [])
  useEffect(() => {
    let active = true
    let messageOrder: string[] = []
    const messages = new Map<string, TranscriptMessage>()
    const channel = new Channel<Event>(event => {
      if (!active) return
      if (event.state === 'queue') setQueue(event.items)
      else if (event.state === 'queue_unavailable') setQueue(null)
      else if (event.state === 'input') setPrompt(event.prompt)
      else if (event.state === 'messages') {
        for (const message of event.changes) messages.set(message.id, message)
        if (event.order) {
          messageOrder = event.order
          const visible = new Set(messageOrder)
          for (const id of messages.keys()) if (!visible.has(id)) messages.delete(id)
        }
        const rows: TranscriptRow[] = messageOrder.map(id => messages.get(id) ?? { id })
        setState({ state: 'ready', messages: rows, total: event.total, historyPending: event.historyPending })
      }
      else { setPrompt(null); setState(event) }
    })
    channelId.current = channel.id
    const opened = invoke('watch_transcript', { chatId, channel })
    void opened.catch(() => {
      if (active) setState({ state: 'unavailable' })
    })
    return () => {
      active = false
      channelId.current = undefined
      void opened.then(() => invoke('unwatch_transcript', { channelId: channel.id })).catch(() => {})
    }
  }, [chatId])

  const delivered = new Set(state.state === 'ready' ? state.messages.map(message => message.id) : [])
  const waiting = queue?.filter(item => !delivered.has(item.id))
  return <>
    <Transcript state={state} copyText={writeText} requestRows={requestRows} loadToolDetail={loadToolDetail} />
    {queue === null && <p role="status">Unable to read waiting messages</p>}
    <QueueComposer items={waiting ?? []} client={queueClient} drafts={drafts} sessionId={chatId} attachments={attachments}
      replacement={prompt && <InputPanel key={prompt.requestId} prompt={prompt} respond={response => respond(prompt.requestId, response)} />}
      send={(text, attachmentIds) => invoke('send_session_message', { sessionId: chatId, text, attachmentIds })} />
  </>
}
