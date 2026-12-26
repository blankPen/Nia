import { useEffect, useRef, useState, type ReactNode } from 'react'
import type { QueueClient, QueueFinish, QueueLease, QueueOperation, WaitingMessage } from '../../contracts/queue'
import { Composer } from './Composer'
import type { DraftStore } from './DraftStore'
import type { AttachmentDrafts } from './AttachmentDrafts'

interface Edit { lease: QueueLease; key: string; text: string }
const delivery = { next: 'Send next', steer: 'Steer', interrupt: 'Send now' } as const

export function QueueComposer({ drafts, sessionId, send, items, client, replacement, attachments }: {
  drafts: DraftStore
  sessionId: string
  send: (text: string, attachmentIds: string[]) => Promise<void>
  items: WaitingMessage[]
  client: QueueClient
  replacement?: ReactNode
  attachments?: AttachmentDrafts
}) {
  const [edit, setEdit] = useState<Edit>()
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const mounted = useRef(false)
  const busyRef = useRef(false)
  const current = useRef<Edit | undefined>(undefined)
  const finishing = useRef(false)
  const composing = useRef(false)
  const drag = useRef<string | undefined>(undefined)
  function record(next?: Edit) {
    current.current = next
    setEdit(next)
  }

  useEffect(() => {
    mounted.current = true
    const persist = () => {
      const active = current.current
      if (active) drafts.flush(active.key)
    }
    addEventListener('pagehide', persist)
    return () => {
      mounted.current = false
      removeEventListener('pagehide', persist)
      persist()
      const active = current.current
      if (active && !finishing.current && active.text === active.lease.text) {
        void client.finish(active.lease, { kind: 'releaseUnchanged' }).catch(() => {})
      }
    }
  }, [client, drafts])

  const lease = edit?.lease
  useEffect(() => {
    if (!lease) return
    const held = lease
    let cancelled = false
    let timer: ReturnType<typeof setTimeout>
    function schedule(expires: number) {
      timer = setTimeout(async () => {
        try {
          const next = await client.renew(held)
          if (!cancelled) schedule(next)
        } catch {
          if (!cancelled && !finishing.current) setError('Could not renew the edit. Your text is still here.')
        }
      }, Math.max(1000, Math.min(30000, (expires - Date.now()) / 2)))
    }
    schedule(lease.expiresAtMs)
    return () => { cancelled = true; clearTimeout(timer) }
  }, [client, lease])

  async function run(action: () => Promise<void>) {
    if (busyRef.current) return
    busyRef.current = true
    setBusy(true)
    setError('')
    try { await action() }
    catch (error) {
      if (mounted.current) setError(typeof error === 'string' ? error : 'Unable to update the waiting message')
    } finally {
      busyRef.current = false
      if (mounted.current) setBusy(false)
    }
  }

  function begin(id: string) {
    void run(async () => {
      const lease = await client.begin(id)
      const key = ':queue-edit:' + JSON.stringify([sessionId, lease.id, lease.baseTextHash])
      const saved = await drafts.read(key)
      const text = saved ? JSON.parse(saved) as string : lease.text
      if (!mounted.current) {
        if (text === lease.text) await client.finish(lease, { kind: 'releaseUnchanged' })
        return
      }
      composing.current = false
      record({ lease, key, text })
    })
  }

  function finish(action: QueueFinish) {
    const active = current.current
    if (!active) return
    void run(async () => {
      finishing.current = true
      try {
        await client.finish(active.lease, action)
        drafts.edit(active.key, '')
        drafts.flush(active.key)
        if (mounted.current) record()
      } finally {
        finishing.current = false
      }
    })
  }

  function move(id: string, toIndex: number) {
    const from = items.find(item => item.id === id)
    if (!from || from.index === toIndex) return
    act(id, { kind: 'move', toIndex })
  }

  function act(id: string, action: QueueOperation) {
    if (!current.current) void run(() => client.act(id, action))
  }

  return <>
    {!!items.length && <ul className="waiting-messages" aria-label="Waiting messages">
      {items.map((item, index) => {
        const locked = item.gate === 'editing' || item.gate === 'editing_here'
        const inactive = busy || !!edit
        return <li key={item.id} className="waiting-row" onDragOver={event => {
          if (!inactive && drag.current) event.preventDefault()
        }} onDrop={event => {
          if (!drag.current) return
          event.preventDefault()
          const source = drag.current
          drag.current = undefined
          move(source, item.index)
        }}>
          <button type="button" className="waiting-grip" aria-label="Reorder message"
            disabled={inactive || locked} draggable={!inactive && !locked}
            onKeyDown={event => {
              const direction = event.key === 'ArrowUp' ? -1 : event.key === 'ArrowDown' ? 1 : 0
              const target = direction && items[index + direction]
              if (target) { event.preventDefault(); move(item.id, target.index) }
            }} onDragStart={event => {
              drag.current = item.id
              event.dataTransfer.setData('text/plain', item.id)
              event.dataTransfer.effectAllowed = 'move'
            }} onDragEnd={() => { drag.current = undefined }}>⠿</button>
          <span className="waiting-text">{item.text || 'Attachments'}</span>
          {item.attachments?.map((attachment, index) => <span className="attachment-label" key={index}>{attachment.name}</span>)}
          {edit?.lease.id === item.id ? <span>Editing in composer</span> : <>
            {item.gate === 'review' && <span>Review required</span>}
            {locked && <span>Being edited</span>}
            <button type="button" disabled={inactive || locked || index === 0}
              onClick={() => move(item.id, items[index - 1]!.index)} aria-label="Move up">↑</button>
            <button type="button" disabled={inactive || locked || index === items.length - 1}
              onClick={() => move(item.id, items[index + 1]!.index)} aria-label="Move down">↓</button>
            <button type="button" disabled={inactive || item.gate === 'editing'} onClick={() => begin(item.id)}>Edit</button>
            <button type="button" disabled={inactive || locked} onClick={() => act(item.id, { kind: 'remove' })}>Remove</button>
            <button type="button" disabled={inactive || item.gate !== 'open'}
              onClick={() => act(item.id, { kind: item.delivery })}>{delivery[item.delivery]}</button>
          </>}
        </li>
      })}
    </ul>}
    {error && <p className="queue-error" role="alert">{error}</p>}
    {replacement ?? (edit ? <form className="session-composer" aria-label="Edit waiting message" onSubmit={event => {
      event.preventDefault()
      if (!composing.current) finish({ kind: 'commit', text: edit.text })
    }}>
      <div className="composer-field">
        <textarea rows={2} autoFocus aria-label="Edit queued message" value={edit.text}
          readOnly={busy} onChange={event => {
            const text = event.target.value
            drafts.edit(edit.key, text === edit.lease.text ? '' : JSON.stringify(text))
            record({ ...edit, text })
          }}
          onBlur={() => drafts.flush(edit.key)}
          onCompositionStart={() => { composing.current = true }}
          onCompositionEnd={() => { composing.current = false }}
          onKeyDown={event => {
            if (busy || composing.current || event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) return
            if (event.key === 'Escape') {
              event.preventDefault()
              finish({ kind: 'cancel' })
            } else if (event.key === 'Enter' && !event.shiftKey && !event.altKey && !event.metaKey && !event.ctrlKey) {
              event.preventDefault()
              if (!event.repeat) event.currentTarget.form?.requestSubmit()
            }
          }} />
        <button type="submit" disabled={busy}>Save to queue</button>
        <button type="button" disabled={busy} onClick={() => finish({ kind: 'cancel' })}>Cancel</button>
      </div>
    </form> : <Composer drafts={drafts} sessionId={sessionId} send={send} attachments={attachments} />)}
  </>
}
