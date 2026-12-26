import { createContext, useContext, useState } from 'react'
import type { LoadToolDetail, ToolActivity, ToolDetailKind, ToolRow } from '../../contracts/activity'
import { Markdown } from './Markdown'
import './activity.css'

export const ActivityPreferences = createContext<Map<string, boolean> | null>(null)
export const ToolDetails = createContext<LoadToolDetail | undefined>(undefined)

function useDisclosure(key: string, openByDefault: boolean) {
  const preferences = useContext(ActivityPreferences)
  const [choice, setChoice] = useState(() => preferences?.get(key))
  const expanded = choice ?? openByDefault
  return [expanded, () => {
    preferences?.set(key, !expanded)
    setChoice(!expanded)
  }] as const
}

const statuses = { running: 'Running', completed: 'Complete', failed: 'Failed', stopped: 'Stopped' }
const reviews = { reviewing: 'Reviewing', approved: 'Approved', denied: 'Denied', 'timed-out': 'Review timed out' }

function Detail({ messageId, row, kind }: { messageId: string; row: ToolRow; kind: ToolDetailKind }) {
  const load = useContext(ToolDetails)
  const [result, setResult] = useState<{ text: string; trimmed?: boolean }>()
  const [pending, setPending] = useState(false)
  const [error, setError] = useState('')
  const label = kind === 'diff' ? 'Show full diff' : row.outputLines ? `Show all ${row.outputLines} lines` : 'Show full output'
  const text = result?.text ?? (kind === 'diff' ? row.diff : row.output)
  async function show() {
    if (!load || pending) return
    setPending(true)
    setError('')
    try { setResult(await load(messageId, row.partIndex, kind)) }
    catch (error) { setError(typeof error === 'string' ? error : 'Unable to load tool details. Try again.') }
    finally { setPending(false) }
  }

  return <>
    {result?.trimmed && <p>… earlier output trimmed</p>}
    {text && (kind === 'diff' ? <pre aria-label="File diff">{text.split('\n').map((line, index) =>
      <span key={index} className={line.startsWith('+') ? 'tool-additions' : line.startsWith('-') ? 'tool-deletions' : undefined}>
        {index > 0 && '\n'}{line}
      </span>)}</pre> : <pre aria-label="Tool output">{text}</pre>)}
    {!result && load && (kind === 'diff' ? row.fullDiff : row.fullOutput) &&
      <button type="button" className="tool-more" disabled={pending} onClick={() => void show()}>{pending ? 'Loading…' : label}</button>}
    {error && <p role="alert">{error}</p>}
  </>
}

function Tool({ messageId, row }: { messageId: string; row: ToolRow }) {
  const [expanded, toggle] = useDisclosure(JSON.stringify([messageId, row.id, row.partIndex]), false)
  const hasDetails = !!(row.detail || row.output || row.exitCode !== undefined || row.fullOutput || row.diff || row.stats?.length || row.fullDiff || row.review?.reason)
  const line = <>
    <span className="tool-verb">{row.verb}</span>
    {row.target && <span className="tool-target" title={row.target}>{row.target}</span>}
    <span className="tool-status">{statuses[row.status]}</span>
    {row.review && <span className="tool-review">{reviews[row.review.status]}{row.review.risk && ` · ${row.review.risk}`}</span>}
  </>
  return <li className="tool-activity-row" data-status={row.status}>
    {hasDetails
      ? <button type="button" className="activity-line" aria-expanded={expanded} onClick={toggle}>{line}</button>
      : <div className="activity-line">{line}</div>}
    {hasDetails && expanded && <div className="tool-details">
      {row.detail && <pre aria-label="Tool call">{row.detail}</pre>}
      {row.review?.reason && <p>{row.review.reason}</p>}
      {row.exitCode !== undefined && <p>Exit code {row.exitCode}</p>}
      {(row.output || row.fullOutput) && <Detail messageId={messageId} row={row} kind="output" />}
      {!!row.stats?.length && <ul aria-label="Changed files">{row.stats.map(stat => <li key={stat.path}>
        {stat.path} <span className="tool-additions">+{stat.additions}</span> <span className="tool-deletions">−{stat.deletions}</span>
      </li>)}</ul>}
      {(row.diff || row.fullDiff) && <Detail messageId={messageId} row={row} kind="diff" />}
    </div>}
  </li>
}

export function Activity({ messageId, activity }: { messageId: string; activity: ToolActivity }) {
  const [expanded, toggle] = useDisclosure(JSON.stringify([messageId, activity.id]), activity.live)
  return <section className="tool-activity" aria-label="Tool activity">
    <button type="button" className="activity-toggle" aria-expanded={expanded} onClick={toggle}>
      <span className="activity-chevron" aria-hidden="true">›</span>
      {activity.summary}
    </button>
    {expanded && <ul className="activity-rows">
      {activity.rows.map(row => row.kind === 'thought'
        ? <li key={row.id} className="activity-thought"><Markdown blocks={row.blocks} /></li>
        : <Tool key={row.partIndex} messageId={messageId} row={row} />)}
    </ul>}
  </section>
}
