import { invoke } from '@tauri-apps/api/core'
import type { QueueClient } from '../contracts/queue'

export function desktopQueue(chatId: string): QueueClient {
  return {
    begin: id => invoke('begin_queue_edit', { chatId, id }),
    renew: ({ id, leaseId }) => invoke('renew_queue_edit', { chatId, id, leaseId }),
    finish: (lease, action) => invoke('finish_queue_edit', { chatId, lease, action }),
    act: (id, operation) => invoke('queue_operation', { chatId, id, operation }),
  }
}
