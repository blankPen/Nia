import { Fragment, createContext, useContext, useEffect, useRef, useState, useSyncExternalStore, type ReactNode } from 'react'
import type { InlineRun, MarkdownBlock } from '../../contracts/markdown'
import './markdown.css'

function Runs({ runs }: { runs: InlineRun[] }) {
  return runs.map((run, index) => {
    let text: ReactNode = run.text
    if (run.task !== undefined) text = <input type="checkbox" checked={run.task} disabled />
    if (run.code || run.math) text = <code>{text}</code>
    if (run.bold) text = <strong>{text}</strong>
    if (run.italic) text = <em>{text}</em>
    if (run.strikethrough) text = <del>{text}</del>
    return <Fragment key={index}>{text}</Fragment>
  })
}

const headings = ['h1', 'h2', 'h3', 'h4', 'h5', 'h6'] as const

export const browserCopy = (text: string) => navigator.clipboard.writeText(text)
export const MarkdownClipboard = createContext(browserCopy)

const fitKey = 'nia-markdown-code-fit'
const subscribeFit = (listener: () => void) => {
  addEventListener(fitKey, listener)
  addEventListener('storage', listener)
  return () => {
    removeEventListener(fitKey, listener)
    removeEventListener('storage', listener)
  }
}
const readFit = () => localStorage.getItem(fitKey) === 'true'

function CodeBlock({ code, language }: { code: string; language: string | null }) {
  const fit = useSyncExternalStore(subscribeFit, readFit)
  const copy = useContext(MarkdownClipboard)
  const [status, setStatus] = useState<'idle' | 'copied' | 'failed'>('idle')
  const timer = useRef<ReturnType<typeof setTimeout>>(undefined)
  useEffect(() => () => clearTimeout(timer.current), [])

  const shown = code.replace(/\n$/, '').replaceAll('\t', '    ')
  async function copyCode() {
    clearTimeout(timer.current)
    try {
      await copy(shown)
      setStatus('copied')
      timer.current = setTimeout(() => setStatus('idle'), 1400)
    } catch {
      setStatus('failed')
    }
  }

  return <div className="markdown-code">
    <div className="markdown-code-toolbar">
      <span>{language || 'text'}</span>
      <button type="button" aria-pressed={fit} onClick={() => {
        localStorage.setItem(fitKey, String(!fit))
        dispatchEvent(new Event(fitKey))
      }}>Fit content</button>
      <button type="button" aria-label="Copy code" onClick={() => void copyCode()}>
        {status === 'copied' ? 'Copied' : 'Copy'}
      </button>
    </div>
    {status === 'failed' && <p role="status">Unable to copy code</p>}
    <pre data-fit={fit}><code data-language={language ?? undefined}>{shown}</code></pre>
  </div>
}

function Block({ block }: { block: MarkdownBlock }) {
  switch (block.kind) {
    case 'paragraph': return <p><Runs runs={block.runs} /></p>
    case 'heading': {
      const Heading = headings[block.level - 1] ?? 'h6'
      return <Heading><Runs runs={block.runs} /></Heading>
    }
    case 'code': return <CodeBlock code={block.code} language={block.language} />
    case 'quote': return <blockquote><Blocks blocks={block.children} /></blockquote>
    case 'list': {
      const items = block.items.map((children, index) => <li key={index}><Blocks blocks={children} /></li>)
      return block.start === null ? <ul>{items}</ul> : <ol start={block.start}>{items}</ol>
    }
    case 'table': return <div className="markdown-table">
      <table>
        <thead><tr>{block.header.map((runs, index) => <th key={index} scope="col"
          style={{ textAlign: block.align[index] }}><Runs runs={runs} /></th>)}</tr></thead>
        <tbody>{block.rows.map((row, index) => <tr key={index}>{row.map((runs, column) =>
          <td key={column} style={{ textAlign: block.align[column] }}><Runs runs={runs} /></td>)}</tr>)}</tbody>
      </table>
    </div>
    case 'math': return <p className="markdown-math"><code>{block.tex}</code></p>
    case 'rule': return <hr />
  }
}

function Blocks({ blocks }: { blocks: MarkdownBlock[] }) {
  return blocks.map((block, index) => <Block key={index} block={block} />)
}

export function Markdown({ blocks }: { blocks: MarkdownBlock[] }) {
  return <div className="transcript-markdown"><Blocks blocks={blocks} /></div>
}
