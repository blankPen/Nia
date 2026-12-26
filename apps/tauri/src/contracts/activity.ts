import type { MarkdownBlock } from './markdown'

export interface ToolStats {
  path: string
  additions: number
  deletions: number
}

export interface ToolRow {
  kind: 'tool'
  id: string
  partIndex: number
  verb: string
  target?: string
  status: 'running' | 'completed' | 'failed' | 'stopped'
  detail?: string
  output?: string
  exitCode?: number
  outputLines?: number
  fullOutput?: boolean
  diff?: string
  fullDiff?: boolean
  stats?: ToolStats[]
  review?: { status: 'reviewing' | 'approved' | 'denied' | 'timed-out'; risk?: string; reason?: string }
}

export interface ToolActivity {
  kind: 'activity'
  id: string
  summary: string
  live: boolean
  rows: (ToolRow | { kind: 'thought'; id: string; blocks: MarkdownBlock[] })[]
}

export type ToolDetailKind = 'output' | 'diff'
export type LoadToolDetail = (messageId: string, partIndex: number, kind: ToolDetailKind) => Promise<{
  text: string
  trimmed?: boolean
}>
