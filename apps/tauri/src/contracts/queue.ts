import type { AttachmentLabel } from './attachments'

export type QueueDelivery = 'next' | 'steer' | 'interrupt'

export interface WaitingMessage {
  id: string
  text: string
  index: number
  gate: 'open' | 'editing' | 'editing_here' | 'review'
  delivery: QueueDelivery
  attachments?: AttachmentLabel[]
}

export interface QueueLease {
  id: string
  leaseId: string
  baseTextHash: string
  text: string
  expiresAtMs: number
}

export type QueueFinish =
  | { kind: 'commit'; text: string }
  | { kind: 'cancel' | 'releaseUnchanged' }

export type QueueOperation =
  | { kind: 'move'; toIndex: number }
  | { kind: 'remove' }
  | { kind: QueueDelivery }

export interface QueueClient {
  begin(id: string): Promise<QueueLease>
  renew(lease: QueueLease): Promise<number>
  finish(lease: QueueLease, action: QueueFinish): Promise<void>
  act(id: string, action: QueueOperation): Promise<void>
}
