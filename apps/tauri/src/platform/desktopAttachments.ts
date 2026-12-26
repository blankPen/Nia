import { invoke } from '@tauri-apps/api/core'
import type { Attachment, UploadAttachment } from '../contracts/attachments'

const chunkBytes = 48 * 1024

export const uploadAttachment: UploadAttachment = async (file, signal, progress) => {
  signal.throwIfAborted()
  const receipt = await invoke<Attachment>('start_attachment_upload', { name: file.name, size: file.size })
  try {
    let at = 0
    do {
      signal.throwIfAborted()
      const end = Math.min(at + chunkBytes, file.size)
      const bytes = await file.slice(at, end).arrayBuffer()
      await invoke('append_attachment_upload', bytes, { headers: { 'x-nia-upload-id': receipt.id } })
      at = end
      progress(at)
    } while (at < file.size)
    signal.throwIfAborted()
    await invoke('finish_attachment_upload', { id: receipt.id })
    return receipt
  } catch (error) {
    void invoke('cancel_attachment_upload', { id: receipt.id }).catch(() => {})
    throw error
  }
}
