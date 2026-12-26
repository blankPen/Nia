export interface InputQuestion {
  id: string
  header: string
  question: string
  options: string[]
  multiSelect: boolean
  prefill?: string
  multiline: boolean
}

export interface InputPrompt {
  requestId: string
  questions: InputQuestion[]
  approval?: { title: string; command?: string; detail?: string }
}

export type InputResponse =
  | { kind: 'answers'; answers: { questionId: string; labels: string[] }[] }
  | { kind: 'dismiss' | 'allow' | 'deny' }
