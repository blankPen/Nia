import type { MarkdownBlock } from './markdown'
import type { ToolActivity } from './activity'
import type { AttachmentLabel } from './attachments'

export type TranscriptPart = { kind: 'text'; id: string; blocks: MarkdownBlock[] } | ToolActivity

export type TranscriptMessage = { id: string; role: 'user' | 'assistant' | 'system'; attachments?: AttachmentLabel[] } & (
  | { text: string; parts?: never }
  | { parts: TranscriptPart[]; text?: never }
)

export type TranscriptRow = TranscriptMessage | { id: string; role?: never }

export type TranscriptState =
  | { state: 'loading' }
  | { state: 'unavailable' }
  | { state: 'ready'; messages: TranscriptRow[]; total: number; historyPending?: boolean }
