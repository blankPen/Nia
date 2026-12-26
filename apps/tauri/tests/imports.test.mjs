import { test } from 'node:test'
import assert from 'node:assert/strict'
import { violations } from '../tools/imports.mjs'

test('a chat component can use its own state and UI kit but cannot reach desktop or bot internals', () => {
  const imports = violations('src/features/chat/Composer.tsx', `
    import type { Chat } from '../../contracts/chat'
    import { Button } from '../../design/Button'
    import { draft } from './state'
    import { invoke } from '@tauri-apps/api/core'
    export { issues } from '../bots/state'
    const later = () => import('../../platform/desktop')
  `)
  assert.deepEqual(imports, ['@tauri-apps/api/core', '../bots/state', '../../platform/desktop'])
})
