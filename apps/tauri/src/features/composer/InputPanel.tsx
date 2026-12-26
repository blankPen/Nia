import { useEffect, useRef, useState, type KeyboardEvent } from 'react'
import type { InputPrompt, InputResponse } from '../../contracts/input'
import './input-panel.css'

interface DraftAnswer { picks: string[]; text: string }

export function InputPanel({ prompt, respond }: {
  prompt: InputPrompt
  respond: (response: InputResponse) => Promise<void>
}) {
  const [page, setPage] = useState(0)
  const [answers, setAnswers] = useState(() => new Map<string, DraftAnswer>())
  const [status, setStatus] = useState<'ready' | 'sending' | 'waiting'>('ready')
  const [error, setError] = useState('')
  const form = useRef<HTMLFormElement>(null)
  const busy = useRef(false)
  const composing = useRef(false)
  const { approval, questions } = prompt
  const question = questions[page]!
  const current = answers.get(question.id) ?? { picks: [], text: question.prefill ?? '' }
  const last = page === questions.length - 1
  const disabled = status !== 'ready'
  const canAnswer = current.picks.length > 0 || current.text.trim().length > 0

  useEffect(() => { form.current?.focus({ preventScroll: true }) }, [page])

  async function deliver(response: InputResponse) {
    if (busy.current) return
    busy.current = true
    setError('')
    setStatus('sending')
    try {
      await respond(response)
      setStatus('waiting')
    } catch (error) {
      setError(typeof error === 'string' ? error : 'Unable to respond. Your answers are still here.')
      busy.current = false
      setStatus('ready')
    }
  }

  function advance(answer: DraftAnswer) {
    const next = new Map(answers).set(question.id, answer)
    setAnswers(next)
    if (!last) {
      setPage(index => index === page ? index + 1 : index)
      return
    }
    void deliver({ kind: 'answers', answers: questions.map(q => {
      const draft = next.get(q.id)!
      return { questionId: q.id, labels: draft.picks.length ? q.options.filter(option => draft.picks.includes(option)) : [draft.text.trim()] }
    }) })
  }

  function pick(option: string) {
    if (busy.current) return
    if (!question.multiSelect) {
      advance({ ...current, picks: [option] })
      return
    }
    setAnswers(drafts => {
      const draft = drafts.get(question.id) ?? current
      const picks = draft.picks.includes(option) ? draft.picks.filter(choice => choice !== option) : [...draft.picks, option]
      return new Map(drafts).set(question.id, { ...draft, picks })
    })
  }

  function onKeys(event: KeyboardEvent<HTMLFormElement>) {
    if (approval || disabled || composing.current || event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) return
    if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey || event.repeat) return
    if (event.key === 'Escape' && !canAnswer) {
      event.preventDefault()
      void deliver({ kind: 'dismiss' })
    }
    if (event.target instanceof HTMLTextAreaElement && event.key === 'Enter') {
      event.preventDefault()
      if (canAnswer) form.current?.requestSubmit()
    }
    if (!(event.target instanceof HTMLTextAreaElement) && /^[1-9]$/.test(event.key)) {
      const option = question.options[Number(event.key) - 1]
      if (option !== undefined) {
        event.preventDefault()
        pick(option)
      }
    }
  }

  return <form ref={form} className="session-composer agent-input" aria-label={approval ? 'Agent approval' : 'Agent question'}
    tabIndex={-1} onKeyDown={onKeys} onSubmit={event => {
      event.preventDefault()
      if (!approval && !disabled && !composing.current && canAnswer) advance(current)
    }}>
    <div className="agent-input-heading">
      <span>{approval ? 'Approval' : question.header || 'Question'}</span>
      {!approval && questions.length > 1 && <span>{page + 1}/{questions.length}</span>}
      {!approval && <button type="button" className="agent-input-close" aria-label="Close question" disabled={disabled}
        onClick={() => void deliver({ kind: 'dismiss' })}>×</button>}
    </div>
    {approval ? <>
      <h2>{approval.title}</h2>
      {approval.command && <pre>{approval.command}</pre>}
      {approval.detail && <p>{approval.detail}</p>}
    </> : <>
      <h2>{question.question}</h2>
      {question.multiSelect && <p className="agent-input-hint">Select one or more options.</p>}
      {!!question.options.length && <div className="agent-input-options"
        role={question.multiSelect ? 'group' : 'radiogroup'} aria-label={question.question}>
        {question.options.map((option, index) => <button key={index} type="button"
          role={question.multiSelect ? 'checkbox' : 'radio'} aria-label={option} aria-checked={current.picks.includes(option)}
          disabled={disabled} onClick={() => pick(option)}>
          {index < 9 && <kbd aria-hidden="true">{index + 1}</kbd>}{option}
        </button>)}
      </div>}
      <textarea key={question.id} aria-label="Your answer" rows={question.multiline ? 3 : 1}
        placeholder={question.options.length ? 'Type your own answer, or pick an option above' : 'Type your answer'}
        disabled={disabled} value={current.text} onChange={event => {
          const text = event.target.value
          setAnswers(drafts => new Map(drafts).set(question.id, { ...(drafts.get(question.id) ?? current), text }))
        }} onCompositionStart={() => { composing.current = true }} onCompositionEnd={() => { composing.current = false }} />
    </>}
    {error && <p role="alert">{error}</p>}
    {status === 'waiting' && <p role="status">Waiting for the agent…</p>}
    <div className="agent-input-actions">
      {approval ? <>
        <button type="button" disabled={disabled} onClick={() => void deliver({ kind: 'deny' })}>Deny</button>
        <button type="button" className="agent-input-primary" disabled={disabled} onClick={() => void deliver({ kind: 'allow' })}>Allow</button>
      </> : <>
        {page > 0 && <button type="button" disabled={disabled} onClick={() => setPage(index => index - 1)}>Back</button>}
        <button type="submit" className="agent-input-primary" disabled={disabled || !canAnswer}>{last ? 'Submit' : 'Next'}</button>
      </>}
    </div>
  </form>
}
