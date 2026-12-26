export interface DraftStorage {
  load(key: string): Promise<string>
  save(key: string, text: string): Promise<void>
}

interface Draft {
  text: string
  ready: boolean
  pending: boolean
  error?: string
  storageError?: string
}

interface Entry {
  draft: Draft
  revision: number
  dirty: boolean
  timer?: ReturnType<typeof setTimeout>
  loading: Promise<void>
  saving: Promise<void>
  listeners: Set<() => void>
}

const empty: Draft = { text: '', ready: false, pending: false }

export class DraftStore {
  private entries = new Map<string, Entry>()

  constructor(private storage: DraftStorage) {}

  private entry(key: string): Entry {
    const existing = this.entries.get(key)
    if (existing) return existing
    const entry: Entry = {
      draft: empty, revision: 0, dirty: false, loading: Promise.resolve(),
      saving: Promise.resolve(), listeners: new Set(),
    }
    this.entries.set(key, entry)
    entry.loading = this.storage.load(key).then(
      text => this.update(entry, { text, ready: true }),
      () => this.update(entry, { ready: true, storageError: 'Unable to load the saved draft' }),
    )
    return entry
  }

  private update(entry: Entry, patch: Partial<Draft>) {
    entry.draft = { ...entry.draft, ...patch }
    for (const listener of entry.listeners) listener()
  }

  get(key: string) {
    return this.entries.get(key)?.draft ?? empty
  }

  async read(key: string) {
    const entry = this.entry(key)
    await entry.loading
    if (entry.revision === 0 && entry.draft.storageError) throw entry.draft.storageError
    return entry.draft.text
  }

  subscribe(key: string, listener: () => void) {
    const entry = this.entry(key)
    entry.listeners.add(listener)
    return () => { entry.listeners.delete(listener) }
  }

  edit(key: string, text: string) {
    const entry = this.entry(key)
    if (!entry.draft.ready || text === entry.draft.text) return
    entry.revision++
    entry.dirty = true
    this.update(entry, { text, error: undefined })
    clearTimeout(entry.timer)
    entry.timer = setTimeout(() => this.flush(key), 180)
  }

  flush(key: string) {
    const entry = this.entries.get(key)
    if (!entry?.dirty) return
    clearTimeout(entry.timer)
    const { text } = entry.draft
    const revision = entry.revision
    entry.dirty = false
    entry.saving = entry.saving.then(() => this.storage.save(key, text)).then(
      () => this.update(entry, { storageError: undefined }),
      () => {
        if (entry.revision === revision) entry.dirty = true
        this.update(entry, { storageError: 'Unable to save this draft' })
      },
    )
  }

  async submit(key: string, send: (text: string) => Promise<void>, hasAttachments = false) {
    const entry = this.entry(key)
    const { text, pending, ready } = entry.draft
    if (!ready || pending || (!text.trim() && !hasAttachments)) return
    const revision = entry.revision
    this.update(entry, { pending: true, error: undefined })
    this.flush(key)
    try {
      await send(text)
      if (entry.revision === revision) {
        this.edit(key, '')
        this.flush(key)
      }
    } catch (error) {
      this.update(entry, { error: typeof error === 'string' ? error : 'Unable to send. Your draft is still here.' })
    } finally {
      this.update(entry, { pending: false })
    }
  }
}
