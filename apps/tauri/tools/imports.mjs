import { readFileSync, readdirSync } from 'node:fs'
import { posix as path } from 'node:path'
import { parseSync } from 'vite'

export function violations(file, source) {
  const { module, errors } = parseSync(file, source)
  if (errors.length) throw new Error(file + ': ' + errors[0].message)
  const requests = [
    ...module.staticImports.map(i => i.moduleRequest),
    ...module.staticExports.flatMap(e => e.entries.map(i => i.moduleRequest).filter(Boolean)),
    ...module.dynamicImports.map(({ moduleRequest: r }) => {
      const raw = source.slice(r.start, r.end)
      const literal = /^(['"])([^'"\\]+)\1$/.exec(raw)
      return { start: r.start, value: literal?.[2] ?? '<dynamic>' }
    }),
  ]
  const [, layer, feature] = file.split('/')
  return requests.sort((a, b) => a.start - b.start).map(r => r.value).filter(id => {
    if (id.startsWith('@tauri-apps/')) return layer !== 'platform'
    if (layer !== 'features' && layer !== 'design') return false
    if (/^react(?:-dom)?(\/|$)/.test(id)) return false
    if (layer === 'features' && feature === 'shell' && id === '@tanstack/react-virtual') return false
    const target = path.join(path.dirname(file), id).split('/')
    if (!id.startsWith('.') || target[0] !== 'src') return true
    if (target[1] === 'design' || target[1] === 'contracts') return false
    return layer !== 'features' || target[1] !== layer || target[2] !== feature
  })
}

if (import.meta.main) {
  for (const name of readdirSync('src', { recursive: true })) {
    if (!/\.[jt]sx?$/.test(name)) continue
    const file = 'src/' + name.replaceAll('\\', '/')
    for (const id of violations(file, readFileSync(file, 'utf8'))) {
      console.error(file + ' cannot import ' + id)
      process.exitCode = 1
    }
  }
}
