import { useRef, type PointerEvent, type RefObject } from 'react'

// apps/zgx/ui/screens/shell/fit_policy.luau
const min = 242
const max = 400
const initial = 272
const storageKey = 'shell_sidebar_width'
const bound = (width: number) => Math.max(min, Math.min(max, Math.round(width)))

export function savedSidebarWidth() {
  try {
    const stored = Number(localStorage.getItem(storageKey))
    if (Number.isFinite(stored) && stored > 0) return bound(stored)
  } catch {
    // Some WebViews disable storage. Resizing still works for this window.
  }
  return initial
}

export function SidebarEdge({ shell, width }: {
  shell: RefObject<HTMLDivElement | null>
  width: RefObject<number>
}) {
  const drag = useRef<{ id: number; left: number; startWidth: number } | null>(null)

  function resize(next: number, reset = false) {
    width.current = bound(next)
    const container = shell.current
    container?.classList.toggle('sidebar-resetting', reset)
    container?.style.setProperty('--sidebar-width', width.current + 'px')
  }

  function save() {
    try { localStorage.setItem(storageKey, String(width.current)) } catch {}
  }

  function begin(event: PointerEvent<HTMLDivElement>) {
    if (event.button !== 0 || drag.current) return
    event.preventDefault()
    const visualWidth = shell.current?.querySelector('aside')?.getBoundingClientRect().width
    const startWidth = visualWidth ?? width.current
    resize(startWidth)
    drag.current = { id: event.pointerId, left: event.clientX, startWidth }
    event.currentTarget.setPointerCapture(event.pointerId)
  }

  function move(event: PointerEvent<HTMLDivElement>) {
    const start = drag.current
    if (start?.id === event.pointerId) resize(start.startWidth + event.clientX - start.left)
  }

  function end(event: PointerEvent<HTMLDivElement>) {
    if (drag.current?.id !== event.pointerId) return
    move(event)
    drag.current = null
    save()
  }

  function cancel(event: PointerEvent<HTMLDivElement>) {
    if (drag.current?.id !== event.pointerId) return
    resize(drag.current.startWidth)
    drag.current = null
  }

  return <div className="sidebar-edge" role="separator" aria-label="Resize sidebar" aria-orientation="vertical"
    onPointerDown={begin} onPointerMove={move} onPointerUp={end}
    onPointerCancel={cancel} onLostPointerCapture={cancel}
    onDoubleClick={() => { resize(initial, true); save() }} />
}
