import { DesktopWorkspace } from './DesktopWorkspace'
import type { ReactNode } from 'react'
import { invoke, isTauri } from '@tauri-apps/api/core'
import { useEffect, useState } from 'react'

export const hasDesktopHost = isTauri

const labels = {
  disabled: 'Preview engine is not configured',
  connecting: 'Connecting to Nia Engine…',
  connected: 'Nia Engine connected',
  reconnecting: 'Reconnecting to Nia Engine…',
  unreachable: 'Unable to reach Nia Engine',
  incompatible: 'Nia Engine needs a compatible version',
}

interface EngineStatus {
  revision: number
  phase: keyof typeof labels
}

export function DesktopEngine({ preview }: { preview?: ReactNode }) {
  const [status, setStatus] = useState<EngineStatus>()
  useEffect(() => {
    let active = true
    async function watch() {
      let revision: number | undefined
      while (active) {
        const next = await invoke<EngineStatus>('engine_status', { after: revision })
        if (!active) return
        setStatus(next)
        if (next.phase === 'disabled') return
        revision = next.revision
      }
    }
    void watch().catch(() => {
      if (active) setStatus({ phase: 'unreachable', revision: -1 })
    })
    return () => { active = false }
  }, [])
  if (status?.phase === 'connected') {
    return <DesktopWorkspace header={<span role="status" data-engine-status="connected">
      {labels.connected}
    </span>} />
  }
  if (!status) return <div className="preview-entry"><p role="status">Checking Nia Engine…</p></div>
  return <div className="preview-entry" data-engine-status={status.phase}>
    <p role="status">{labels[status.phase]}</p>
    {status.phase === 'disabled' && <p>Start the preview with <code>NIA_PREVIEW_ENGINE</code> to load Bots and issues.</p>}
    {preview}
    {status.phase === 'unreachable' && status.revision !== -1 &&
      <button onClick={() => void invoke('retry_engine')}>Retry</button>}
  </div>
}
