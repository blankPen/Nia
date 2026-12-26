import type { ReactNode } from 'react'

export interface AppProps {
  lang?: 'en' | 'zh-Hans'
  theme?: string
  viewport?: { width: number; height: number }
  children?: ReactNode
}

export function App({ lang = 'en', theme, viewport, children }: AppProps) {
  return <main aria-label="Nia" lang={lang} data-theme={theme}
    style={viewport ?? { minHeight: '100dvh' }}>{children}</main>
}
