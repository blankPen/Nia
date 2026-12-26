export interface Attachment {
  id: string
  name: string
  size: number
}

export interface AttachmentLabel {
  name: string
  image: boolean
}

export type UploadAttachment = (file: File, signal: AbortSignal, progress: (received: number) => void) => Promise<Attachment>
