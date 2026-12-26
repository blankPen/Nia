import { useMemo, useRef, useState } from 'react'
import type { QueueClient, WaitingMessage } from '../contracts/queue'
import { DraftStore } from '../features/composer/DraftStore'
import { QueueComposer } from '../features/composer/QueueComposer'
import { SessionShell } from '../features/shell/SessionShell'

export function QueueScenario({ lostLease }: { lostLease: boolean }) {
  const [items, setItems] = useState<WaitingMessage[]>([
    { id: 'first', index: 0, text: 'First queued message', gate: 'open', delivery: 'steer' },
    { id: 'second', index: 1, text: 'Second queued message', gate: 'open', delivery: 'interrupt' },
    { id: 'locked', index: 2, text: 'Message edited elsewhere', gate: 'editing', delivery: 'steer' },
  ])
  const [drafts] = useState(() => new DraftStore({
    load: async key => localStorage.getItem('nia-preview-queue/' + key) ?? '',
    save: async (key, text) => {
      const path = 'nia-preview-queue/' + key
      if (text) localStorage.setItem(path, text)
      else localStorage.removeItem(path)
    },
  }))
  const current = useRef(items)
  current.current = items
  const client: QueueClient = useMemo(() => ({
    begin: async id => {
      const target = current.current.find(item => item.id === id)
      if (!target || target.gate === 'editing') throw 'This message is being edited'
      return { id, text: target.text, baseTextHash: target.text, leaseId: id, expiresAtMs: Date.now() + 60000 }
    },
    renew: async () => {
      if (lostLease) throw 'The queue edit lease is no longer active'
      return Date.now() + 60000
    },
    finish: async (lease, action) => {
      if (action.kind === 'commit') setItems(prev =>
        prev.map(item => item.id === lease.id ? { ...item, text: action.text } : item))
    },
    act: async (id, action) => {
      setItems(prev => {
        const next = prev.filter(item => item.id !== id)
        const item = prev.find(item => item.id === id)
        if (item && action.kind === 'move') next.splice(action.toIndex, 0, item)
        return next.map((row, index) => ({ ...row, index }))
      })
    },
  }), [lostLease])
  return <SessionShell sessions={[
    { id: 'build', title: 'Fix the build', archived: false, updated: 1 },
    { id: 'docs', title: 'Write the docs', archived: false, updated: 0 },
  ]} view={session => <QueueComposer key={session.id} items={session.id === 'build' ? items : []}
    client={client} drafts={drafts} sessionId={session.id} send={async () => {}} />} />
}
