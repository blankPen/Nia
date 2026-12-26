// Input is apps/zgx/tools/theme_usage.py stdout, computed by the pinned ZGX runtime.
import { readFileSync, writeFileSync } from 'node:fs'

const { modes, colors } = JSON.parse(readFileSync(process.argv[2], 'utf8'))
const keys = Object.keys(colors).sort()
const variables = keys.map(key => '--' + key.replaceAll('.', '-'))
if (new Set(variables).size !== keys.length) throw new Error('Ambiguous CSS token name')
let css = '/* Generated from ZGX by tools/colors.mjs. */\n'
for (const mode of ['light.glass', 'light.solid', 'dark.glass', 'dark.solid']) {
  if (!modes.includes(mode)) throw new Error('Missing theme ' + mode)
  css += '\n[data-theme="' + mode + '"] {\n'
  keys.forEach((key, index) => {
    const value = colors[key][mode]?.[0]
    if (value === undefined) console.warn(mode + ' has no ' + key)
    else if (!/^#[0-9a-f]{8}$/i.test(value)) throw new Error(mode + ': invalid ' + key)
    css += '  ' + variables[index] + ': ' + (value ?? 'initial') + ';\n'
  })
  css += '}\n'
}
writeFileSync(new URL('../src/design/colors.css', import.meta.url), css)
