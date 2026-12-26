import { useState } from 'react'
import type { ToolActivity } from '../contracts/activity'
import { SessionShell } from '../features/shell/SessionShell'
import { Transcript } from '../features/shell/Transcript'

const session = { id: 'activity', title: 'Review tool activity', archived: false, updated: 0 }

export function ActivityScenario() {
  const [live, setLive] = useState(true)
  const [requests, setRequests] = useState(0)
  const activity: ToolActivity = {
    kind: 'activity', id: 'group', live, summary: 'Ran 1 command · read 1 file · 1 failed',
    rows: [
      { kind: 'thought', id: 'thought', blocks: [{ kind: 'paragraph', runs: [{ text: 'Verify the desktop build first.' }] }] },
      { kind: 'tool', id: 'command', partIndex: 1, verb: 'Ran', target: 'npm run test:window',
        status: live ? 'running' : 'completed', exitCode: live ? undefined : 0,
        output: live ? undefined : 'Last visible line', outputLines: 30, fullOutput: !live },
      { kind: 'tool', id: 'read', partIndex: 2, verb: 'Read', target: 'settings.toml',
        status: 'failed', output: 'The file was not available' },
    ],
  }
  return <SessionShell sessions={[session]} view={() => <>
    <Transcript state={{ state: 'ready', total: 1, messages: [{ id: 'reply', role: 'assistant', parts: [activity] }] }}
      loadToolDetail={async (messageId, index, kind) => {
        if (messageId !== 'reply' || index !== 1 || kind !== 'output') throw 'Unexpected fixture request'
        setRequests(count => count + 1)
        if (requests === 0) throw 'The device that ran this command is offline.'
        return { text: 'First fetched line\nLast visible line' }
      }} />
    <div>
      <button type="button" onClick={() => setLive(false)}>Finish fixture activity</button>
      <output aria-label="Fixture detail requests">{requests}</output>
    </div>
  </>} />
}
