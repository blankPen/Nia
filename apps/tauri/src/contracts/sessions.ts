export interface Session {
  id: string
  title: string | null
  archived: boolean
  parentChatId?: string | null
  botId?: string | null
  updated: number
}

export interface SessionsSnapshot {
  revision: number
  sessions: Session[] | null
  error: boolean
}
