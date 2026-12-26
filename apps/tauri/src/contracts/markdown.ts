export interface InlineRun {
  text: string
  bold?: boolean
  italic?: boolean
  code?: boolean
  strikethrough?: boolean
  math?: boolean
  link?: string
  task?: boolean
}

export type MarkdownBlock =
  | { kind: 'paragraph'; runs: InlineRun[] }
  | { kind: 'heading'; level: number; runs: InlineRun[] }
  | { kind: 'code'; language: string | null; code: string }
  | { kind: 'quote'; children: MarkdownBlock[] }
  | { kind: 'list'; start: number | null; items: MarkdownBlock[][] }
  | { kind: 'table'; header: InlineRun[][]; rows: InlineRun[][][]; align: ('left' | 'center' | 'right')[] }
  | { kind: 'math'; tex: string }
  | { kind: 'rule' }
