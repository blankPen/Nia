import { useEffect, useState } from 'react'

// Render from an event prefix so resume/replay cannot append a delta twice.
export function Playback({ frames, paused }: { frames: string[]; paused: boolean }) {
  const [index, setIndex] = useState(0)
  const [running, setRunning] = useState(!paused)
  const done = index === frames.length
  useEffect(() => {
    if (done || !running) return
    const timeout = window.setTimeout(() => setIndex(index + 1), 250)
    return () => window.clearTimeout(timeout)
  }, [done, running, index])
  return <section aria-label="Stream playback">
    <button disabled={done} onClick={() => setRunning(!running)}>
      {running && !done ? 'Pause' : 'Play'}
    </button>
    <button disabled={done} onClick={() => { setRunning(false); setIndex(index + 1) }}>
      Next frame
    </button>
    <button onClick={() => { setRunning(false); setIndex(0) }}>Replay</button>
    <progress aria-label="Frame" value={index} max={frames.length} />
    <div role="log">{frames.slice(0, index).join('')}</div>
  </section>
}
