import { defineConfig } from 'vite'
import react from '@vitejs/plugin-react'

export default defineConfig({
  plugins: [
    react(),
    {
      name: 'nia-production-boundary',
      apply: 'build',
      generateBundle(_, bundle) {
        for (const asset of Object.values(bundle)) {
          if (asset.type !== 'chunk') continue
          for (const id of Object.keys(asset.modules)) {
            if (/\/(?:scenarios|fixtures|tests|test-drivers)\//.test(id.replaceAll('\\', '/'))) {
              this.error('development-only module in production: ' + id)
            }
          }
        }
      },
    },
  ],
  server: { host: '127.0.0.1', watch: { ignored: ['**/src-tauri/**'] } },
})
