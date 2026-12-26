import { useState } from 'react'
import type { InputPrompt, InputResponse } from '../contracts/input'
import { Composer } from '../features/composer/Composer'
import { DraftStore } from '../features/composer/DraftStore'
import { InputPanel } from '../features/composer/InputPanel'
import { SessionShell } from '../features/shell/SessionShell'
import { Transcript } from '../features/shell/Transcript'

const session = { id: 'input', title: 'Review agent requests', archived: false, updated: 0 }
const questions: InputPrompt = { requestId: 'questions', questions: [
  { id: 'destination', header: 'Deployment', question: 'Which environment should be used?',
    options: ['Preview', 'Staging'], multiSelect: false, multiline: false },
  { id: 'checks', header: 'Verification', question: 'Which checks should run?',
    options: ['Unit tests', 'Golden screenshots'], multiSelect: true, multiline: false },
  { id: 'note', header: 'Notes', question: 'What should the report say?',
    options: [], prefill: 'Preview ready', multiSelect: false, multiline: true },
] }
const approval: InputPrompt = {
  requestId: 'approval', questions: [{ id: 'approve', header: 'Approve command', question: 'Run the preview checks?',
    options: ['Yes', 'No'], multiSelect: false, multiline: false }],
  approval: { title: 'Run this command?', command: 'npm run test:window', detail: 'Verify both desktop startup modes.' },
}

export function InputScenario() {
  const [prompt, setPrompt] = useState<InputPrompt | null>(null)
  const [result, setResult] = useState<InputResponse>()
  const [attempts, setAttempts] = useState(0)
  const [drafts] = useState(() => new DraftStore({ load: async () => '', save: async () => {} }))

  return <SessionShell sessions={[session]} view={() => <>
    <Transcript state={{ state: 'ready', total: 1, messages: [
      { id: 'intro', role: 'assistant', text: 'I have a few questions before proceeding.' },
    ] }} />
    {prompt ? <InputPanel key={prompt.requestId} prompt={prompt} respond={async response => {
      setAttempts(total => total + 1)
      if (response.kind === 'answers' && attempts === 0) throw 'The fixture engine could not accept the response.'
      setResult(response)
      setPrompt(null)
    }} /> : <Composer drafts={drafts} sessionId={session.id} send={async () => {}} />}
    <div>
      <button type="button" onClick={() => setPrompt(questions)}>Ask fixture questions</button>
      <button type="button" onClick={() => setPrompt(approval)}>Ask for fixture approval</button>
      <output aria-label="Fixture responses">{attempts}</output>
      {result && <output aria-label="Last response">{JSON.stringify(result)}</output>}
    </div>
  </>} />
}
