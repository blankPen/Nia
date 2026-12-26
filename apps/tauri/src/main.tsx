import './design/base.css'
import { createRoot } from 'react-dom/client'
import { App } from './App'
import { DesktopEngine, hasDesktopHost } from './platform/DesktopEngine'

const root = createRoot(document.getElementById('root')!)
const theme = matchMedia('(prefers-color-scheme: dark)').matches ? 'dark.solid' : 'light.solid'

async function start() {
  if (import.meta.env.DEV) {
    const params = new URLSearchParams(location.search)
    const { PreviewHome, ScenarioPage } = await import('./scenarios/PreviewHome')
    if (params.has('scenario')) {
      try {
        const { scenario } = await import('./scenarios')
        const props = scenario(params)
        root.render(<App {...props}>
          {params.get('from') === 'preview' ? <ScenarioPage>{props.children}</ScenarioPage> : props.children}
        </App>)
      } catch {
        root.render(<App theme={theme} lang="zh-Hans">
          <ScenarioPage><p role="alert">无法打开此场景</p></ScenarioPage>
        </App>)
      }
      return
    }
    root.render(<App theme={theme} lang="zh-Hans">
      {hasDesktopHost() ? <DesktopEngine preview={<PreviewHome />} /> : <PreviewHome />}
    </App>)
    return
  }
  root.render(<App theme={theme}>
    {hasDesktopHost() ? <DesktopEngine /> : <div className="preview-entry">
      <h1>Nia</h1>
      <p>Open the Nia desktop app to connect to Nia Engine.</p>
    </div>}
  </App>)
}

void start().catch(error => {
  console.error('Unable to start Nia', error)
  root.render(<App theme={theme} lang="zh-Hans">
    <div className="preview-entry">
      <p role="alert">Nia 界面加载失败。</p>
      <button type="button" onClick={() => location.reload()}>重新加载</button>
    </div>
  </App>)
})
