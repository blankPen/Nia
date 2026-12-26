import type { Attachment, UploadAttachment } from '../../contracts/attachments'
import type { DraftStore } from './DraftStore'

type Row = { key: string; name: string; size: number } & (
  | { status: 'uploading'; received: number }
  | { status: 'failed'; error: string }
  | { status: 'ready'; file: Attachment }
)

interface View { ready: boolean; rows: Row[] }
interface Entry {
  storageKey: string
  view: View
  files: Map<string, File>
  uploads: Map<string, AbortController>
  listeners: Set<() => void>
}

const loading: View = { ready: false, rows: [] }
export const noAttachments: View = { ready: true, rows: [] }

export class AttachmentDrafts {
  private entries = new Map<string, Entry>()

  constructor(private drafts: DraftStore, private upload: UploadAttachment) {}

  private entry(key: string) {
    const existing = this.entries.get(key)
    if (existing) return existing
    const entry: Entry = {
      storageKey: ':attachments:' + JSON.stringify(key), view: loading,
      files: new Map(), uploads: new Map(), listeners: new Set(),
    }
    this.entries.set(key, entry)
    void this.drafts.read(entry.storageKey).then(saved => {
      const files = saved ? JSON.parse(saved) as Attachment[] : []
      this.update(entry, files.map(file => ({ key: file.id, name: file.name, size: file.size, status: 'ready', file })))
    }).catch(() => this.update(entry, []))
    return entry
  }

  get(key: string) { return this.entries.get(key)?.view ?? loading }

  subscribe(key: string, listener: () => void) {
    const entry = this.entry(key)
    entry.listeners.add(listener)
    return () => { entry.listeners.delete(listener) }
  }

  private update(entry: Entry, rows: Row[], persist = false) {
    entry.view = { ready: true, rows }
    if (persist) {
      const files = rows.flatMap(row => row.status === 'ready' ? [row.file] : [])
      this.drafts.edit(entry.storageKey, files.length ? JSON.stringify(files) : '')
      this.drafts.flush(entry.storageKey)
    }
    for (const listener of entry.listeners) listener()
  }

  add(key: string, files: readonly File[]) {
    const entry = this.entry(key)
    if (!entry.view.ready || !files.length) return
    const rows = files.map(file => {
      const id = crypto.randomUUID()
      entry.files.set(id, file)
      return { key: id, name: file.name, size: file.size, status: 'uploading', received: 0 } as const
    })
    this.update(entry, [...entry.view.rows, ...rows])
    for (const row of rows) this.retry(key, row.key)
  }

  retry(key: string, id: string) {
    const entry = this.entry(key)
    const file = entry.files.get(id)
    if (!file || entry.uploads.has(id)) return
    const request = new AbortController()
    entry.uploads.set(id, request)
    const change = (row: Row, persist = false) => {
      if (!request.signal.aborted) this.update(entry, entry.view.rows.map(item => item.key === id ? row : item), persist)
    }
    const progress = (received: number) => change({ key: id, name: file.name, size: file.size, status: 'uploading', received })
    progress(0)
    void this.upload(file, request.signal, progress).then(stored => {
      entry.files.delete(id)
      change({ key: id, name: stored.name, size: stored.size, status: 'ready', file: stored }, true)
    }, error => change({ key: id, name: file.name, size: file.size, status: 'failed',
      error: typeof error === 'string' ? error : 'Could not upload the attachment' })).finally(() => entry.uploads.delete(id))
  }

  remove(key: string, id: string) {
    const entry = this.entry(key)
    entry.files.delete(id)
    entry.uploads.get(id)?.abort()
    this.update(entry, entry.view.rows.filter(row => row.key !== id), true)
  }

  sent(key: string, ids: string[]) {
    const entry = this.entry(key)
    const sent = new Set(ids)
    this.update(entry, entry.view.rows.filter(row => row.status !== 'ready' || !sent.has(row.file.id)), true)
  }
}
