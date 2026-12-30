import { useMutation } from '@tanstack/react-query'
import {
  CheckIcon,
  CopyIcon,
  FileTextIcon,
  GlobeIcon,
  MessageSquareIcon,
  PanelLeftIcon,
  PaperclipIcon,
  PencilIcon,
  PlusIcon,
  SparklesIcon,
  Trash2Icon,
  XIcon,
} from 'lucide-react'
import { useEffect, useRef, useState } from 'react'
import { toast } from 'sonner'
import { http } from '@/api/http'
import { toScopeBody } from '@/api/types'
import { cn } from '@/lib/cn'
import { useScope } from '@/lib/scope'
import type { ChatReply } from '@/screens/ai/api'
import { type ChatDraft, DraftReview } from '@/screens/ai/draft-review'
import { useProviderLabel, useRunnableModels } from '@/screens/ai/shared'
import AILoader from '@/ui/ai-loader'
import { Button, Page } from '@/ui/kit'
import { Dialog } from '@/ui/overlay'
import {
  PromptBar,
  type PromptCommand,
  type PromptModel,
  type PromptSendMeta,
  type PromptSource,
} from '@/ui/prompt-bar'
import { ScopePicker } from '@/ui/scope-picker'

interface ChatAttachment {
  name: string
  mimeType: string
  size: number
  data: string
  previewUrl?: string
  textContent?: string
}

interface Message {
  id: number
  role: 'user' | 'assistant'
  text: string
  attachments?: ChatAttachment[]
  images?: ChatAttachment[]
  draft?: ChatDraft | null
  catalogNote?: string | null
}

interface SpeechRecognitionResultLike {
  readonly 0?: { readonly transcript?: string }
}

interface SpeechRecognitionEventLike {
  readonly results: ArrayLike<SpeechRecognitionResultLike>
}

interface SpeechRecognitionLike {
  continuous: boolean
  interimResults: boolean
  lang: string
  onresult: ((event: SpeechRecognitionEventLike) => void) | null
  onerror: (() => void) | null
  onend: (() => void) | null
  start: () => void
  stop: () => void
}

type SpeechRecognitionCtor = new () => SpeechRecognitionLike

interface ChatThread {
  id: string
  title: string
  messages: Message[]
  updatedAt: number
  serverId?: number | undefined
}

const EFFORTS = ['Low', 'Medium', 'High', 'Extra', 'Max']

const COMMANDS: PromptCommand[] = [
  { key: 'summarize', name: 'summarize', description: 'Digest the thread so far' },
  { key: 'alpha', name: 'alpha', description: 'Draft a FastExpr alpha formula' },
  { key: 'improve', name: 'improve', description: 'Refine turnover, Sharpe, or drawdown' },
]

const STARTERS = [
  'Suggest a low-turnover Power Pool momentum alpha in FastExpr',
  'Give me a sector-neutral volatility reversion formula',
  'How can I reduce turnover on ts_delta(close, 5)?',
]

const STORAGE_KEY = 'alpha-labs-chatbox-history-v1'
const THREADS_KEY = 'alpha-labs-chatbox-threads-v1'
const MODEL_KEY = 'alpha-labs-chatbox-model-v1'

function loadLocalThreads(): ChatThread[] {
  try {
    const raw = localStorage.getItem(THREADS_KEY)
    if (raw) {
      const parsed = JSON.parse(raw)
      if (Array.isArray(parsed) && parsed.length > 0) return parsed
    }
    const legacy = localStorage.getItem(STORAGE_KEY)
    if (legacy) {
      const msgs = JSON.parse(legacy)
      if (Array.isArray(msgs) && msgs.length > 0) {
        return [
          {
            id: `chat-${Date.now()}`,
            title: String(msgs[0]?.text ?? 'Saved Chat').slice(0, 36),
            messages: msgs,
            updatedAt: Date.now(),
          },
        ]
      }
    }
  } catch {
    // ignore
  }
  return []
}

function buildSummarizePayload(msgs: Message[]): string {
  const recent = msgs
    .slice(-12)
    .map((m) => `${m.role === 'user' ? 'USER' : 'ASSISTANT'}: ${m.text.slice(0, 1200)}`)
    .join('\n\n')
  return `Digest the conversation thread below into: (1) core alpha thesis, (2) candidate FastExpr formulas discussed, and (3) recommended next simulation/validation steps.\n\n${recent}`
}

export function SandboxScreen() {
  const [threads, setThreads] = useState<ChatThread[]>(loadLocalThreads)
  const [activeId, setActiveId] = useState<string>(() => {
    const initial = loadLocalThreads()
    return initial[0]?.id ?? `chat-${Date.now()}`
  })
  const [input, setInput] = useState('')
  const [pendingFiles, setPendingFiles] = useState<ChatAttachment[]>([])
  const [model, setModel] = useState<string>(() => localStorage.getItem(MODEL_KEY) || 'auto')
  const [effort, setEffort] = useState<string>('Medium')
  const [activeSources, setActiveSources] = useState<string[]>([])
  const [dictating, setDictating] = useState(false)
  const [editingId, setEditingId] = useState<number | null>(null)
  const [editDraft, setEditDraft] = useState('')
  const [sidebarOpen, setSidebarOpen] = useState(true)
  const [historyOpen, setHistoryOpen] = useState(false)
  const endRef = useRef<HTMLDivElement>(null)
  const fileInputRef = useRef<HTMLInputElement>(null)
  const controllerRef = useRef<AbortController | null>(null)
  const recognitionRef = useRef<SpeechRecognitionLike | null>(null)

  const [scope, setScope] = useScope('ai-chat')
  const runnable = useRunnableModels()
  const providerLabel = useProviderLabel()
  const models: PromptModel[] = [
    { key: 'auto', name: 'Automatic' },
    ...runnable.runnable.map((item) => ({
      key: item.ref,
      name: item.id,
      tag: providerLabel(item.provider),
    })),
    { key: 'local-fastexpr', name: 'Local FastExpr', tag: 'Local' },
  ]
  const selectedModel = models.some((item) => item.key === model) ? model : 'auto'

  const activeThread = threads.find((t) => t.id === activeId)
  const messages = activeThread?.messages ?? []

  const sources: PromptSource[] = [
    {
      key: 'files',
      name: 'Photos & files',
      description: 'Attach hypothesis PDF, image, or notes',
      icon: <PaperclipIcon className="size-3.5" aria-hidden />,
      attach: true,
    },
    {
      key: 'web',
      name: 'Web search',
      description: 'Include broader market & research context',
      icon: <GlobeIcon className="size-3.5" aria-hidden />,
    },
  ]

  const setMessages = (
    updater: Message[] | ((prev: Message[]) => Message[]),
    targetId = activeId,
    serverId?: number,
  ) => {
    setThreads((prev) => {
      const existing = prev.find((t) => t.id === targetId)
      const prevMsgs = existing?.messages ?? []
      const nextMsgs = typeof updater === 'function' ? updater(prevMsgs) : updater
      const title =
        nextMsgs.find((m) => m.role === 'user')?.text.slice(0, 36) || existing?.title || 'New Chat'
      if (existing) {
        return prev.map((t) =>
          t.id === targetId
            ? {
                ...t,
                title,
                messages: nextMsgs,
                updatedAt: Date.now(),
                serverId: serverId ?? t.serverId,
              }
            : t,
        )
      }
      return [
        {
          id: targetId,
          title,
          messages: nextMsgs,
          updatedAt: Date.now(),
          ...(serverId === undefined ? {} : { serverId }),
        },
        ...prev,
      ]
    })
  }

  useEffect(() => {
    try {
      // Keep attachment metadata in localStorage while stripping heavy binary payloads (>32KB).
      const compact = threads.map((t) => ({
        ...t,
        messages: t.messages.map((m) => ({
          ...m,
          attachments: m.attachments?.map((a) =>
            a.data.length > 32768 ? { ...a, data: '', previewUrl: undefined } : a,
          ),
        })),
      }))
      localStorage.setItem(THREADS_KEY, JSON.stringify(compact))
    } catch {
      // ignore storage quota errors
    }
  }, [threads])

  useEffect(() => {
    try {
      localStorage.setItem(MODEL_KEY, model)
    } catch {
      // ignore
    }
  }, [model])

  useEffect(() => {
    return () => {
      controllerRef.current?.abort()
      recognitionRef.current?.stop()
    }
  }, [])

  const openNewChat = () => {
    if (ask.isPending) return
    const freshId = `chat-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`
    setActiveId(freshId)
    setEditingId(null)
    setEditDraft('')
    setInput('')
  }

  const ask = useMutation({
    mutationFn: ({
      text,
      attachments,
      modelId,
      reasoningEffort,
      newThread,
    }: {
      text: string
      attachments?: ChatAttachment[]
      modelId?: string
      reasoningEffort?: string
      newThread?: boolean
    }) => {
      controllerRef.current?.abort()
      const controller = new AbortController()
      controllerRef.current = controller
      const requested = modelId ?? selectedModel
      return http
        .post<ChatReply>(
          '/api/chat',
          {
            text,
            model: requested === 'auto' ? null : requested,
            scope: toScopeBody(scope),
            thread_id: newThread ? null : activeThread?.serverId,
            reasoning: (reasoningEffort ?? effort).toLowerCase(),
            attachments: attachments?.map((att) => ({
              name: att.name,
              mimeType: att.mimeType,
              data: att.data,
              ...(att.textContent ? { textContent: att.textContent } : {}),
            })),
          },
          controller.signal,
        )
        .then((reply) => ({ ...reply, clientThreadId: activeId }))
    },
    onSuccess: (res) => {
      setMessages(
        (prev) => [
          ...prev,
          {
            id: Date.now() + 1,
            role: 'assistant',
            text: res.reply,
            draft: res.draft ?? null,
            catalogNote: res.catalogNote ?? null,
          },
        ],
        res.clientThreadId,
        res.threadId,
      )
    },
    onError: (err) => {
      if (
        (err instanceof DOMException && err.name === 'AbortError') ||
        (err instanceof Error && err.name === 'AbortError')
      ) {
        return
      }
      toast.error('Could not reach Alpha Chatbox')
    },
    onSettled: () => {
      controllerRef.current = null
    },
  })

  const scrollKey = `${messages.length}-${ask.isPending ? 1 : 0}`
  useEffect(() => {
    if (!scrollKey) return
    endRef.current?.scrollIntoView({ behavior: 'smooth' })
  }, [scrollKey])

  const onPickFiles = async (files: FileList | null) => {
    if (!files || files.length === 0) return
    const next: ChatAttachment[] = []
    for (const file of Array.from(files).slice(0, 6)) {
      if (file.size > 16 * 1024 * 1024) {
        toast.error(`${file.name} is larger than 16 MB`)
        continue
      }
      const lower = file.name.toLowerCase()
      const isImage = file.type.startsWith('image/')
      const isPdf = file.type === 'application/pdf' || lower.endsWith('.pdf')
      const isText =
        file.type.startsWith('text/') || /\.(txt|md|markdown|csv|json|py|tex)$/i.test(lower)
      if (!isImage && !isPdf && !isText) {
        toast.error(`Unsupported file type: ${file.name}`)
        continue
      }
      const mimeType = file.type || (isPdf ? 'application/pdf' : 'text/plain')
      const dataUrl = await new Promise<string>((resolve) => {
        const reader = new FileReader()
        reader.onload = () => resolve(String(reader.result ?? ''))
        reader.readAsDataURL(file)
      })
      const base64 = dataUrl.split(',')[1] ?? ''
      let textContent: string | undefined
      if (isText) {
        try {
          textContent = (await file.text()).slice(0, 80_000)
        } catch {
          // ignore
        }
      }
      if (base64 || textContent) {
        next.push({
          name: file.name,
          mimeType,
          size: file.size,
          data: base64,
          ...(isImage ? { previewUrl: dataUrl } : {}),
          ...(textContent ? { textContent } : {}),
        })
      }
    }
    if (next.length > 0) setPendingFiles((prev) => [...prev, ...next].slice(0, 6))
  }

  const triggerSummarize = () => {
    if (ask.isPending) return
    if (messages.length === 0) {
      toast.info('Nothing in this thread to summarize yet')
      return
    }
    const payload = buildSummarizePayload(messages)
    setMessages((prev) => [
      ...prev,
      { id: Date.now(), role: 'user', text: '/summarize — Digest the thread so far' },
    ])
    setInput('')
    ask.mutate({ text: payload, modelId: selectedModel, reasoningEffort: effort })
  }

  const send = (raw?: string, meta?: PromptSendMeta) => {
    const trimmed = (raw ?? input).trim()
    const files = raw !== undefined && meta === undefined ? [] : pendingFiles
    if ((!trimmed && files.length === 0) || ask.isPending) return

    if (trimmed === '/summarize' || trimmed.startsWith('/summarize ')) {
      triggerSummarize()
      return
    }

    let displayText = trimmed
    let requestText = trimmed

    if (trimmed.startsWith('/alpha ')) {
      const rest = trimmed.slice('/alpha '.length).trim()
      displayText = trimmed
      requestText = `Generate a concrete WorldQuant BRAIN FastExpr alpha formula (with recommended settings) for: ${rest}`
    } else if (trimmed.startsWith('/improve ')) {
      const rest = trimmed.slice('/improve '.length).trim()
      displayText = trimmed
      requestText = `Optimize turnover, Sharpe ratio, and drawdown for this FastExpr alpha idea: ${rest}`
    }

    const hasDocs = files.some((f) => !f.mimeType.startsWith('image/'))
    if (!displayText) {
      displayText = hasDocs
        ? 'Read the attached hypothesis document/PDF, extract the core alpha thesis, and create FastExpr alpha formulas with recommended settings.'
        : 'Analyze the attached image(s) and suggest a FastExpr alpha template.'
      requestText = displayText
    }

    const sourcesForSend = meta?.activeSources ?? activeSources
    if (sourcesForSend.includes('web')) {
      requestText = `${requestText}\n\n[Web search context enabled: reference relevant market regimes, empirical literature, and cross-asset intuition where helpful.]`
    }

    setMessages((prev) => [
      ...prev,
      files.length > 0
        ? { id: Date.now(), role: 'user', text: displayText, attachments: files }
        : { id: Date.now(), role: 'user', text: displayText },
    ])
    if (raw === undefined || meta !== undefined) {
      setInput('')
      setPendingFiles([])
    }
    ask.mutate({
      text: requestText,
      attachments: files,
      modelId: meta?.model ?? selectedModel,
      reasoningEffort: meta?.effort ?? effort,
    })
  }

  const handleDictate = () => {
    if (dictating) {
      recognitionRef.current?.stop()
      setDictating(false)
      return
    }
    const win = window as unknown as {
      SpeechRecognition?: SpeechRecognitionCtor
      webkitSpeechRecognition?: SpeechRecognitionCtor
    }
    const Ctor = win.SpeechRecognition ?? win.webkitSpeechRecognition
    if (!Ctor) {
      toast.info('Voice dictation is not supported in this browser')
      return
    }
    const rec = new Ctor()
    rec.continuous = false
    rec.interimResults = false
    rec.lang = 'en-US'
    rec.onresult = (event) => {
      const transcript = event.results[0]?.[0]?.transcript?.trim()
      if (transcript) {
        setInput((prev) => (prev ? `${prev.trimEnd()} ${transcript}` : transcript))
      }
    }
    rec.onerror = () => {
      setDictating(false)
    }
    rec.onend = () => {
      setDictating(false)
      recognitionRef.current = null
    }
    recognitionRef.current = rec
    setDictating(true)
    rec.start()
  }

  const saveEdit = (id: number) => {
    const trimmed = editDraft.trim()
    if (!trimmed || ask.isPending) return
    const idx = messages.findIndex((m) => m.id === id)
    if (idx === -1) return
    const prefix = messages.slice(0, idx)
    setMessages([...prefix, { id, role: 'user', text: trimmed }])
    setEditingId(null)
    setEditDraft('')
    ask.mutate({ text: trimmed, modelId: selectedModel, reasoningEffort: effort, newThread: true })
  }

  const savedThreads = threads.filter((t) => t.messages.length > 0)

  const deleteThread = (id: string) => {
    setThreads((prev) => prev.filter((t) => t.id !== id))
    if (activeId === id) {
      setActiveId(`chat-${Date.now()}`)
      setEditingId(null)
    }
  }

  return (
    <Page className="flex h-full min-h-0 flex-col overflow-hidden md:h-[calc(100svh-8.25rem)] md:min-h-[420px]">
      <div className="flex min-h-0 flex-1 gap-3">
        {sidebarOpen && (
          <aside className="hidden w-64 shrink-0 flex-col rounded-2xl border border-hairline bg-surface-1 p-3 md:flex">
            <div className="mb-3 flex items-center gap-1.5">
              <button
                type="button"
                onClick={openNewChat}
                disabled={ask.isPending}
                className="flex flex-1 items-center gap-2 rounded-xl border border-hairline bg-surface-2 px-3 py-2 text-caption font-medium text-ink transition-colors hover:border-hairline-strong hover:bg-surface-3 disabled:opacity-50"
              >
                <PlusIcon className="size-3.5" aria-hidden />
                New chat
              </button>
              <button
                type="button"
                onClick={() => setSidebarOpen(false)}
                aria-label="Hide chat sidebar"
                className="flex size-8 items-center justify-center rounded-xl text-ink-subtle transition-colors hover:bg-surface-2 hover:text-ink"
              >
                <PanelLeftIcon className="size-4" aria-hidden />
              </button>
            </div>

            <div className="mb-1.5 px-2 text-[11px] font-medium tracking-wider text-ink-subtle uppercase">
              Recents
            </div>
            <div className="flex min-h-0 flex-1 flex-col gap-0.5 overflow-y-auto">
              {savedThreads.length === 0 ? (
                <p className="px-2 py-4 text-caption text-ink-subtle">No saved chats yet.</p>
              ) : (
                savedThreads.map((t) => {
                  const isCurrent = t.id === activeId
                  return (
                    <div
                      key={t.id}
                      className={cn(
                        'group flex items-center gap-1 rounded-xl px-2.5 py-2 text-caption transition-colors',
                        isCurrent
                          ? 'bg-surface-2 font-medium text-ink'
                          : 'text-ink-muted hover:bg-surface-2/60 hover:text-ink',
                      )}
                    >
                      <button
                        type="button"
                        onClick={() => {
                          setActiveId(t.id)
                          setEditingId(null)
                        }}
                        className="flex min-w-0 flex-1 items-center gap-2 text-left"
                      >
                        <MessageSquareIcon
                          className="size-3.5 shrink-0 text-ink-subtle"
                          aria-hidden
                        />
                        <span className="truncate">{t.title}</span>
                      </button>
                      <button
                        type="button"
                        aria-label="Delete chat"
                        onClick={() => deleteThread(t.id)}
                        className="text-ink-subtle opacity-0 transition-opacity group-hover:opacity-100 hover:text-ink"
                      >
                        <Trash2Icon className="size-3.5" aria-hidden />
                      </button>
                    </div>
                  )
                })
              )}
            </div>

            {savedThreads.length > 0 && (
              <button
                type="button"
                onClick={() => {
                  setThreads([])
                  setActiveId(`chat-${Date.now()}`)
                  try {
                    localStorage.removeItem(THREADS_KEY)
                    localStorage.removeItem(STORAGE_KEY)
                  } catch {}
                  void http.del('/api/chat/threads').catch(() => {})
                }}
                className="mt-2 flex items-center justify-center gap-1.5 rounded-xl border border-hairline px-3 py-1.5 text-caption text-ink-subtle transition-colors hover:border-hairline-strong hover:text-ink"
              >
                <Trash2Icon className="size-3.5" aria-hidden />
                Clear history
              </button>
            )}
          </aside>
        )}

        <div className="flex min-h-0 min-w-0 flex-1 flex-col">
          <div className="flex items-center justify-between gap-2 px-2 pb-2">
            <div className="flex items-center gap-2">
              <Button
                size="sm"
                variant="secondary"
                className="min-h-10 md:hidden"
                onClick={() => setHistoryOpen(true)}
              >
                <MessageSquareIcon aria-hidden />
                Chats
              </Button>
              {!sidebarOpen && (
                <button
                  type="button"
                  onClick={() => setSidebarOpen(true)}
                  aria-label="Show chat sidebar"
                  className="flex size-8 items-center justify-center rounded-xl text-ink-subtle transition-colors hover:bg-surface-2 hover:text-ink"
                >
                  <PanelLeftIcon className="size-4" aria-hidden />
                </button>
              )}
              <button
                type="button"
                onClick={openNewChat}
                disabled={ask.isPending}
                aria-label="New chat"
                className="flex items-center gap-1.5 rounded-xl border border-hairline bg-surface-2 px-2.5 py-1 text-caption text-ink-muted transition-colors hover:border-hairline-strong hover:text-ink md:hidden"
              >
                <PlusIcon className="size-3.5" aria-hidden />
                New chat
              </button>
            </div>
            <span className="text-caption font-medium text-ink-subtle">Alpha Chatbox</span>
          </div>

          <div className="flex min-h-0 flex-1 flex-col overflow-y-auto px-2 py-4">
            <div className="mx-auto flex w-full max-w-3xl flex-1 flex-col gap-6">
              {messages.length === 0 ? (
                <div className="m-auto flex max-w-xl flex-col items-center gap-5 text-center">
                  <div className="flex size-11 items-center justify-center rounded-2xl border border-hairline bg-surface-2 text-primary">
                    <SparklesIcon className="size-5" aria-hidden />
                  </div>
                  <div>
                    <h1 className="text-xl font-semibold tracking-tight text-ink">
                      What alpha should we build?
                    </h1>
                    <p className="mt-1.5 text-caption text-ink-subtle">
                      Ask for FastExpr ideas, factor combinations, or turnover and Sharpe
                      improvements.
                    </p>
                  </div>
                  <div className="grid w-full grid-cols-1 gap-2 sm:grid-cols-3">
                    {STARTERS.map((s) => (
                      <button
                        key={s}
                        type="button"
                        onClick={() => send(s)}
                        className="rounded-2xl border border-hairline bg-surface-1 p-3 text-left text-caption text-ink-muted transition-colors hover:border-hairline-strong hover:bg-surface-2 hover:text-ink"
                      >
                        {s}
                      </button>
                    ))}
                  </div>
                </div>
              ) : (
                messages.map((m) => (
                  <div
                    key={m.id}
                    className={cn(
                      'group flex flex-col gap-1.5',
                      m.role === 'user' ? 'items-end' : 'items-start',
                    )}
                  >
                    {m.role === 'user' && editingId === m.id ? (
                      <div className="flex w-full max-w-[80%] flex-col gap-2 rounded-2xl border border-hairline-strong bg-surface-2 p-3">
                        <textarea
                          rows={2}
                          value={editDraft}
                          onChange={(e) => setEditDraft(e.target.value)}
                          className="w-full resize-none bg-transparent text-body-compact text-ink outline-none"
                        />
                        <div className="flex justify-end gap-1.5">
                          <Button
                            size="sm"
                            variant="ghost"
                            onClick={() => {
                              setEditingId(null)
                              setEditDraft('')
                            }}
                          >
                            <XIcon className="size-3.5" aria-hidden />
                            Cancel
                          </Button>
                          <Button size="sm" variant="primary" onClick={() => saveEdit(m.id)}>
                            <CheckIcon className="size-3.5" aria-hidden />
                            Save &amp; Send
                          </Button>
                        </div>
                      </div>
                    ) : m.role === 'user' ? (
                      <div className="flex max-w-[80%] flex-col gap-2 rounded-2xl border border-hairline bg-surface-2 px-4 py-2.5 text-body-compact whitespace-pre-wrap text-ink">
                        {(() => {
                          const list = m.attachments ?? m.images ?? []
                          if (list.length === 0) return null
                          return (
                            <div className="flex flex-wrap gap-2">
                              {list.map((att, idx) =>
                                att.previewUrl ? (
                                  <img
                                    key={idx}
                                    src={att.previewUrl}
                                    alt={att.name || 'Attached'}
                                    className="max-h-40 rounded-lg border border-hairline object-cover"
                                  />
                                ) : (
                                  <span
                                    key={idx}
                                    className="inline-flex items-center gap-1.5 rounded-lg border border-hairline bg-surface-1 px-2.5 py-1 text-xs text-ink"
                                  >
                                    <FileTextIcon className="size-3.5 text-primary" aria-hidden />
                                    <span className="max-w-48 truncate">{att.name}</span>
                                  </span>
                                ),
                              )}
                            </div>
                          )
                        })()}
                        <span>{m.text}</span>
                      </div>
                    ) : (
                      <div className="flex w-full items-start gap-3">
                        <span className="mt-0.5 flex size-7 shrink-0 items-center justify-center rounded-full border border-hairline bg-surface-2 text-primary">
                          <SparklesIcon className="size-3.5" aria-hidden />
                        </span>
                        <div className="min-w-0 flex-1 pt-0.5 text-body-compact leading-relaxed whitespace-pre-wrap text-ink">
                          {m.text}
                        </div>
                      </div>
                    )}

                    {m.draft && <DraftReview draft={m.draft} />}
                    {m.catalogNote && (
                      <p className="pl-10 text-caption text-ink-subtle">{m.catalogNote}</p>
                    )}
                    <div
                      className={cn(
                        'flex items-center gap-2',
                        m.role === 'user' ? 'px-1' : 'pl-10',
                      )}
                    >
                      {m.role === 'user' && editingId !== m.id && (
                        <button
                          type="button"
                          onClick={() => {
                            setEditingId(m.id)
                            setEditDraft(m.text)
                          }}
                          className="inline-flex items-center gap-1 text-[11px] text-ink-subtle transition-colors hover:text-ink"
                        >
                          <PencilIcon className="size-3" aria-hidden />
                          Edit
                        </button>
                      )}
                      {m.role === 'assistant' && (
                        <button
                          type="button"
                          onClick={() => {
                            void navigator.clipboard.writeText(m.text)
                            toast.success('Copied')
                          }}
                          className="inline-flex items-center gap-1 text-[11px] text-ink-subtle transition-colors hover:text-ink"
                        >
                          <CopyIcon className="size-3" aria-hidden />
                          Copy
                        </button>
                      )}
                    </div>
                  </div>
                ))
              )}
              {ask.isPending && (
                <div className="flex items-center gap-3">
                  <AILoader variant="dots" label="Thinking" showElapsed />
                </div>
              )}
              <div ref={endRef} />
            </div>
          </div>

          <div className="mx-auto w-full max-w-3xl px-2 pb-1">
            <input
              ref={fileInputRef}
              type="file"
              accept="image/*,application/pdf,.pdf,.txt,.md,.csv,.json"
              multiple
              className="hidden"
              onChange={(e) => {
                void onPickFiles(e.target.files)
                e.target.value = ''
              }}
            />
            <div className="mb-2 px-2">
              <ScopePicker scope={scope} onChange={setScope} disabled={ask.isPending} />
            </div>
            <PromptBar
              value={input}
              onValueChange={setInput}
              placeholder="Paste a research prompt or AI reply, or ask for a lab draft…"
              sources={sources}
              commands={COMMANDS}
              models={models}
              efforts={EFFORTS}
              model={selectedModel}
              onModelChange={setModel}
              effort={effort}
              onEffortChange={setEffort}
              activeSources={activeSources}
              onActiveSourcesChange={setActiveSources}
              attachments={pendingFiles}
              onRemoveAttachment={(index) =>
                setPendingFiles((prev) => prev.filter((_, idx) => idx !== index))
              }
              busy={ask.isPending}
              dictating={dictating}
              onSend={(text, meta) => send(text, meta)}
              onStop={() => controllerRef.current?.abort()}
              onAttach={() => fileInputRef.current?.click()}
              onDictate={handleDictate}
              onCommandSelect={(cmd) => {
                if (cmd.key === 'summarize') {
                  triggerSummarize()
                  return true
                }
                return false
              }}
              sparkColor="#905bff"
              sparkBoost={1}
              radius={22}
              maxRows={5}
              morphDuration={240}
              squash={0.12}
              tilt={8}
              pressScale={0.96}
            />
          </div>
        </div>
      </div>
      <Dialog open={historyOpen} onOpenChange={setHistoryOpen} title="Recent chats">
        {savedThreads.length === 0 ? (
          <p className="text-body text-ink-muted">No saved chats yet.</p>
        ) : (
          <ul className="flex flex-col gap-2">
            {savedThreads.map((thread) => (
              <li key={thread.id} className="flex min-w-0 items-center gap-2">
                <Button
                  variant="secondary"
                  className="min-h-11 min-w-0 flex-1 justify-start"
                  onClick={() => {
                    setActiveId(thread.id)
                    setEditingId(null)
                    setHistoryOpen(false)
                  }}
                >
                  <span className="truncate">{thread.title}</span>
                </Button>
                <Button
                  variant="ghost"
                  size="icon"
                  aria-label={`Delete ${thread.title}`}
                  onClick={() => deleteThread(thread.id)}
                >
                  <Trash2Icon aria-hidden />
                </Button>
              </li>
            ))}
          </ul>
        )}
      </Dialog>
    </Page>
  )
}
