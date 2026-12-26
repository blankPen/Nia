import { useVirtualizer } from '@tanstack/react-virtual'
import { memo, useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react'
import type { TranscriptMessage, TranscriptRow, TranscriptState } from '../../contracts/transcript'
import type { LoadToolDetail } from '../../contracts/activity'
import { Activity, ActivityPreferences, ToolDetails } from './Activity'
import { Markdown, MarkdownClipboard, browserCopy } from './Markdown'

const Message = memo(function Message({ message }: { message: TranscriptMessage }) {
  return <article data-role={message.role}>
    {message.parts ? message.parts.map(part => part.kind === 'activity'
      ? <Activity key={part.id} messageId={message.id} activity={part} />
      : <Markdown key={part.id} blocks={part.blocks} />) : <p>{message.text}</p>}
    {!!message.attachments?.length && <div className="transcript-attachments" aria-label="Message attachments">
      {message.attachments.map((attachment, index) => <span className="attachment-label" key={index}>{attachment.name}</span>)}
    </div>}
  </article>
})

const emptyRows: TranscriptRow[] = []
const estimateRow = () => 52
const endThreshold = 24

export function Transcript({ state, copyText = browserCopy, requestRows, loadToolDetail }: {
  state: TranscriptState
  copyText?: (text: string) => Promise<void>
  requestRows?: (ids: string[]) => void
  loadToolDetail?: LoadToolDetail
}) {
  const scroller = useRef<HTMLElement>(null)
  const opened = useRef(false)
  const waitingForHistory = useRef(false)
  const movedDuringOpening = useRef(false)
  const [away, setAway] = useState(false)
  const [activityPreferences] = useState(() => new Map<string, boolean>())
  const rows = state.state === 'ready' ? state.messages : emptyRows
  const getItemKey = useCallback((index: number) => rows[index]!.id, [rows])
  const virtualizer = useVirtualizer({
    count: rows.length,
    getScrollElement: () => scroller.current,
    estimateSize: estimateRow,
    getItemKey,
    anchorTo: 'end',
    followOnAppend: true,
    scrollEndThreshold: endThreshold,
    overscan: 6,
    useAnimationFrameWithResizeObserver: true,
  })
  const items = virtualizer.getVirtualItems()
  const pendingRows = JSON.stringify(items.flatMap(item => rows[item.index]!.role ? [] : [rows[item.index]!.id]))

  useEffect(() => {
    const ids = JSON.parse(pendingRows) as string[]
    if (ids.length) requestRows?.(ids)
  }, [pendingRows, requestRows])

  const hasRows = rows.length > 0
  const historyPending = state.state === 'ready' && state.historyPending === true
  useLayoutEffect(() => {
    if (hasRows && (!opened.current || (waitingForHistory.current && !historyPending && !movedDuringOpening.current))) {
      opened.current = true
      virtualizer.scrollToEnd()
    }
    waitingForHistory.current = historyPending
  }, [hasRows, historyPending, virtualizer])

  const readingInput = () => { movedDuringOpening.current = true }
  return <div className="session-transcript-area">
    <section ref={scroller} className="session-transcript" aria-label="Transcript" tabIndex={0}
      onWheel={readingInput} onPointerDown={readingInput} onKeyDown={readingInput}
      onScroll={event => {
        const view = event.currentTarget
        setAway(view.scrollHeight - view.scrollTop - view.clientHeight > endThreshold)
      }}>
      {state.state === 'loading' && <p role="status">Loading conversation…</p>}
      {state.state === 'unavailable' && <p role="alert">Unable to load conversation</p>}
      {state.state === 'ready' && <>
        {state.historyPending && !hasRows && <p role="status">Loading conversation…</p>}
        {!state.historyPending && state.total === 0 && <p>No messages yet.</p>}
        {!state.historyPending && state.total > 0 && !hasRows && <p>No text messages.</p>}
        <MarkdownClipboard.Provider value={copyText}>
          <ActivityPreferences.Provider value={activityPreferences}><ToolDetails.Provider value={loadToolDetail}>
          {hasRows && <div className="transcript-rows" style={{ height: virtualizer.getTotalSize() }}>
            {items.map(item => {
              const row = rows[item.index]!
              return <div key={item.key} data-index={item.index} className="transcript-row"
                ref={row.role ? virtualizer.measureElement : undefined} style={{ transform: `translateY(${item.start}px)` }}>
                {row.role ? <Message message={row} /> : <div aria-hidden style={{ height: item.size }} />}
              </div>
            })}
          </div>}
          </ToolDetails.Provider></ActivityPreferences.Provider>
        </MarkdownClipboard.Provider>
      </>}
    </section>
    {hasRows && away && <button type="button" className="transcript-latest" aria-label="Jump to latest" onClick={() => {
      scroller.current?.focus({ preventScroll: true })
      virtualizer.scrollToEnd()
    }}>Jump to latest <span aria-hidden="true">↓</span></button>}
  </div>
}
