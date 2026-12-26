import { useCallback, useEffect, useRef, useSyncExternalStore, type FormEvent } from 'react'
import type { DraftStore } from './DraftStore'
import { type AttachmentDrafts, noAttachments } from './AttachmentDrafts'
import './composer.css'

const unsubscribeNothing = () => {}

export function Composer({ drafts, sessionId, send, canSend = true, attachments }: {
  drafts: DraftStore
  sessionId: string
  canSend?: boolean
  send: (text: string, attachmentIds: string[]) => Promise<void>
  attachments?: AttachmentDrafts
}) {
  const subscribe = useCallback((listener: () => void) => drafts.subscribe(sessionId, listener), [drafts, sessionId])
  const draft = useSyncExternalStore(subscribe, () => drafts.get(sessionId))
  const subscribeAttachments = useCallback((listener: () => void) => attachments?.subscribe(sessionId, listener) ?? unsubscribeNothing, [attachments, sessionId])
  const cargo = useSyncExternalStore(subscribeAttachments, () => attachments?.get(sessionId) ?? noAttachments)
  const picker = useRef<HTMLInputElement>(null)
  const composing = useRef(false)
  useEffect(() => {
    const persist = () => drafts.flush(sessionId)
    addEventListener('pagehide', persist)
    return () => {
      removeEventListener('pagehide', persist)
      persist()
    }
  }, [drafts, sessionId])

  const readyToSend = canSend && draft.ready && !draft.pending && cargo.ready && cargo.rows.every(row => row.status === 'ready')
    && (!!draft.text.trim() || cargo.rows.length > 0)
  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    if (!readyToSend || composing.current) return
    const ids = cargo.rows.flatMap(row => row.status === 'ready' ? [row.file.id] : [])
    void drafts.submit(sessionId, async text => {
      await send(text, ids)
      if (ids.length) attachments?.sent(sessionId, ids)
    }, ids.length > 0)
  }

  return <form className="session-composer" onSubmit={submit} aria-label="Composer"
    onDragOver={event => {
      if (attachments && event.dataTransfer.types.includes('Files')) event.preventDefault()
    }} onDrop={event => {
      if (!attachments || !event.dataTransfer.files.length) return
      event.preventDefault()
      attachments.add(sessionId, [...event.dataTransfer.files])
    }}>
    {draft.error && <p role="alert">{draft.error}</p>}
    {draft.storageError && <p role="status">{draft.storageError}</p>}
    {attachments && <input ref={picker} type="file" multiple hidden aria-label="Attach files"
      onChange={event => {
        attachments.add(sessionId, [...(event.target.files ?? [])])
        event.target.value = ''
      }} />}
    {attachments && cargo.rows.length > 0 && <ul aria-label="Draft attachments" className="draft-attachments">
      {cargo.rows.map(row => <li key={row.key}>
        <span className="draft-attachment-name" title={row.name}>{row.name}</span>
        {row.status === 'uploading' && <progress aria-label={`Uploading ${row.name}`} max={row.size || 1} value={row.received} />}
        {row.status === 'failed' && <>
          <span role="alert">{row.error}</span>
          <button type="button" aria-label={`Retry ${row.name}`} onClick={() => attachments.retry(sessionId, row.key)}>Retry</button>
        </>}
        <button type="button" aria-label={`Remove ${row.name}`} onClick={() => attachments.remove(sessionId, row.key)}>×</button>
      </li>)}
    </ul>}
    <div className="composer-field">
      {attachments && <button type="button" className="composer-attach" aria-label="Attach files"
        disabled={!cargo.ready} onClick={() => picker.current?.click()}>+</button>}
      <textarea rows={2} aria-label="Message" placeholder="Do anything, @ to mention…"
        value={draft.text} disabled={!draft.ready}
        onChange={event => drafts.edit(sessionId, event.target.value)}
        onBlur={() => drafts.flush(sessionId)}
        onPaste={event => {
          if (!attachments || !event.clipboardData.files.length) return
          event.preventDefault()
          attachments.add(sessionId, [...event.clipboardData.files])
        }}
        onCompositionStart={() => { composing.current = true }}
        onCompositionEnd={() => { composing.current = false }}
        onKeyDown={event => {
          if (event.key !== 'Enter' || event.shiftKey || event.altKey || event.metaKey || event.ctrlKey
            || composing.current || event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) return
          event.preventDefault()
          if (readyToSend && !event.repeat) event.currentTarget.form?.requestSubmit()
        }} />
      <button type="submit" aria-label="Send" disabled={!readyToSend}>
        {draft.pending ? 'Sending…' : 'Send'}
      </button>
    </div>
  </form>
}
