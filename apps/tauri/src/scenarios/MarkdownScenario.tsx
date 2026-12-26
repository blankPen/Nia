import { SessionShell } from '../features/shell/SessionShell'
import { Transcript } from '../features/shell/Transcript'

const session = { id: 'markdown', title: 'Review the rollout', archived: false, updated: 0 }

export function MarkdownScenario() {
  return <SessionShell sessions={[session]} view={() => <Transcript state={{
    state: 'ready', total: 1, messages: [{ id: 'reply', role: 'assistant', parts: [{
      kind: 'text', id: 'body', blocks: [
        { kind: 'heading', level: 2, runs: [{ text: 'Rollout checklist' }] },
        { kind: 'paragraph', runs: [{ text: 'Verify both launch modes', bold: true }, { text: ' before merging.' }] },
        { kind: 'code', language: 'sh', code: 'npm run test:window\n\t# verify startup and rendering\n' },
        { kind: 'code', language: 'ts', code: 'const rollout = { embedded: true, development: true };\n' },
        { kind: 'table', align: ['left', 'right'], header: [[{ text: 'Mode' }], [{ text: 'Status' }]],
          rows: [[[ { text: 'Embedded resources' } ], [ { text: 'Ready' } ]]] },
      ],
    }] }],
  }} />} />
}
