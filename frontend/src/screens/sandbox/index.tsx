import { useMutation } from '@tanstack/react-query'
import { useNavigate } from '@tanstack/react-router'
import {
  ArrowUpIcon,
  CheckIcon,
  CopyIcon,
  FileTextIcon,
  FlaskConicalIcon,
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
import { cn } from '@/lib/cn'
import { Button, Page } from '@/ui/kit'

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
}

function extractTemplateFromReply(text: string): string | null {
  const fenced = /```(?:fastexpr|expr|alpha)?\s*\n([\s\S]*?)```/i.exec(text)
  if (fenced?.[1]?.trim()) return fenced[1].trim()
  const inline = /`([a-zA-Z_][a-zA-Z0-9_]*\([^`]+\))`/.exec(text)
  if (inline?.[1]?.trim()) return inline[1].trim()
  return null
}

interface ChatThread {
  id: string
  title: string
  messages: Message[]
  updatedAt: number
}

const MODELS = [
  { id: 'gemini-3-flash-preview', label: 'Gemini 3 Flash Preview' },
  { id: 'gemini-3.1-flash-lite-preview', label: 'Gemini 3.1 Flash Lite' },
  { id: 'gemini-flash-lite-latest', label: 'Gemini Flash Lite Latest' },
  { id: 'local-fastexpr', label: 'Local FastExpr Engine' },
] as const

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

export function SandboxScreen() {
  const navigate = useNavigate()
  const [threads, setThreads] = useState<ChatThread[]>(loadLocalThreads)
  const [activeId, setActiveId] = useState<string>(() => {
    const initial = loadLocalThreads()
    return initial[0]?.id ?? `chat-${Date.now()}`
  })
  const [input, setInput] = useState('')
  const [pendingFiles, setPendingFiles] = useState<ChatAttachment[]>([])
  const [model, setModel] = useState<string>(() => localStorage.getItem(MODEL_KEY) || MODELS[0].id)
  const [editingId, setEditingId] = useState<number | null>(null)
  const [editDraft, setEditDraft] = useState('')
  const [sidebarOpen, setSidebarOpen] = useState(true)
  const endRef = useRef<HTMLDivElement>(null)
  const fileInputRef = useRef<HTMLInputElement>(null)

  const activeThread = threads.find((t) => t.id === activeId)
  const messages = activeThread?.messages ?? []

  const setMessages = (updater: Message[] | ((prev: Message[]) => Message[])) => {
    setThreads((prev) => {
      const existing = prev.find((t) => t.id === activeId)
      const prevMsgs = existing?.messages ?? []
      const nextMsgs = typeof updater === 'function' ? updater(prevMsgs) : updater
      const title =
        nextMsgs.find((m) => m.role === 'user')?.text.slice(0, 36) || existing?.title || 'New Chat'
      if (existing) {
        return prev.map((t) =>
          t.id === activeId ? { ...t, title, messages: nextMsgs, updatedAt: Date.now() } : t,
        )
      }
      return [{ id: activeId, title, messages: nextMsgs, updatedAt: Date.now() }, ...prev]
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
    if (threads.length > 0) return
    http
      .get<Message[]>('/api/chat/threads')
      .then((rows) => {
        if (Array.isArray(rows) && rows.length > 0) {
          const id = `chat-${Date.now()}`
          const title = rows.find((m) => m.role === 'user')?.text.slice(0, 36) || 'Saved Chat'
          setThreads([{ id, title, messages: rows, updatedAt: Date.now() }])
          setActiveId(id)
        }
      })
      .catch(() => {})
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
    mutationFn: ({ text, attachments }: { text: string; attachments?: ChatAttachment[] }) =>
      http.post<{ reply: string }>('/api/chat', {
        text,
        model,
        attachments: attachments?.map((att) => ({
          name: att.name,
          mimeType: att.mimeType,
          data: att.data,
          ...(att.textContent ? { textContent: att.textContent } : {}),
        })),
      }),
    onSuccess: (res) => {
      setMessages((prev) => [
        ...prev,
        { id: Date.now() + 1, role: 'assistant', text: res.reply },
      ])
    },
    onError: () => {
      toast.error('Could not reach Alpha Chatbox')
    },
  })

  useEffect(() => {
    endRef.current?.scrollIntoView({ behavior: 'smooth' })
  }, [messages, ask.isPending])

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
        file.type.startsWith('text/') ||
        /\.(txt|md|markdown|csv|json|py|tex)$/i.test(lower)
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

  const send = (raw?: string) => {
    const text = (raw ?? input).trim()
    const files = raw ? [] : pendingFiles
    if ((!text && files.length === 0) || ask.isPending) return
    const hasDocs = files.some((f) => !f.mimeType.startsWith('image/'))
    const promptText =
      text ||
      (hasDocs
        ? 'Read the attached hypothesis document/PDF, extract the core alpha thesis, and create FastExpr alpha formulas with recommended settings.'
        : 'Analyze the attached image(s) and suggest a FastExpr alpha template.')
    setMessages((prev) => [
      ...prev,
      files.length > 0
        ? { id: Date.now(), role: 'user', text: promptText, attachments: files }
        : { id: Date.now(), role: 'user', text: promptText },
    ])
    if (!raw) {
      setInput('')
      setPendingFiles([])
    }
    ask.mutate({ text: promptText, attachments: files })
  }

  const openInTemplateLab = (expr: string) => {
    sessionStorage.setItem('alphalabs_template_prefill', JSON.stringify({ text: expr }))
    void navigate({ to: '/labs/template' })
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
    ask.mutate({ text: trimmed })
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
    <Page className="flex h-[calc(100svh-4rem)] flex-col overflow-hidden">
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
                          ? 'bg-surface-2 text-ink font-medium'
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
                        <MessageSquareIcon className="size-3.5 shrink-0 text-ink-subtle" aria-hidden />
                        <span className="truncate">{t.title}</span>
                      </button>
                      <button
                        type="button"
                        aria-label="Delete chat"
                        onClick={() => deleteThread(t.id)}
                        className="opacity-0 transition-opacity group-hover:opacity-100 text-ink-subtle hover:text-ink"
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
                      Ask for FastExpr ideas, factor combinations, or turnover and Sharpe improvements.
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
                      {m.role === 'assistant' && (() => {
                        const extracted = extractTemplateFromReply(m.text)
                        return (
                          <>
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
                            {extracted && (
                              <button
                                type="button"
                                onClick={() => openInTemplateLab(extracted)}
                                className="inline-flex items-center gap-1 rounded-md border border-hairline bg-surface-2 px-2 py-0.5 text-[11px] font-medium text-primary transition-colors hover:border-hairline-strong"
                              >
                                <FlaskConicalIcon className="size-3" aria-hidden />
                                Open in Template Lab
                              </button>
                            )}
                          </>
                        )
                      })()}
                    </div>
                  </div>
                ))
              )}
              {ask.isPending && (
                <div className="flex items-center gap-3">
                  <span className="flex size-7 shrink-0 items-center justify-center rounded-full border border-hairline bg-surface-2 text-primary">
                    <SparklesIcon className="size-3.5 animate-pulse" aria-hidden />
                  </span>
                  <span className="text-caption text-ink-subtle">Thinking…</span>
                </div>
              )}
              <div ref={endRef} />
            </div>
          </div>

          <div className="mx-auto w-full max-w-3xl px-2 pb-1">
            <form
              onSubmit={(e) => {
                e.preventDefault()
                send()
              }}
              className="flex flex-col gap-2 rounded-2xl border border-hairline-strong bg-surface-1 px-4 py-3 shadow-sm transition-colors focus-within:border-ink-subtle"
            >
              {pendingFiles.length > 0 && (
                <div className="flex flex-wrap gap-2 pb-1">
                  {pendingFiles.map((file, i) => (
                    <div key={i} className="relative">
                      {file.previewUrl ? (
                        <img
                          src={file.previewUrl}
                          alt={file.name}
                          className="size-14 rounded-lg border border-hairline object-cover"
                        />
                      ) : (
                        <div className="flex h-10 items-center gap-2 rounded-lg border border-hairline bg-surface-2 px-2.5 pr-6 text-xs text-ink">
                          <FileTextIcon className="size-4 shrink-0 text-primary" aria-hidden />
                          <div className="flex min-w-0 flex-col leading-tight">
                            <span className="max-w-36 truncate font-medium">{file.name}</span>
                            <span className="text-[10px] text-ink-subtle">
                              {(file.size / 1024).toFixed(0)} KB
                            </span>
                          </div>
                        </div>
                      )}
                      <button
                        type="button"
                        onClick={() => setPendingFiles((prev) => prev.filter((_, idx) => idx !== i))}
                        className="absolute -top-1.5 -right-1.5 flex size-4 items-center justify-center rounded-full bg-surface-3 text-ink shadow"
                        aria-label={`Remove ${file.name}`}
                      >
                        <XIcon className="size-3" aria-hidden />
                      </button>
                    </div>
                  ))}
                </div>
              )}
              <textarea
                rows={1}
                value={input}
                onChange={(e) => setInput(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === 'Enter' && !e.shiftKey) {
                    e.preventDefault()
                    send()
                  }
                }}
                placeholder="Upload hypothesis PDF/image, paste fields, or ask Alpha Chatbox..."
                className="max-h-40 min-h-[28px] w-full resize-none bg-transparent text-body text-ink placeholder:text-ink-subtle focus:outline-none"
              />
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div className="flex flex-wrap items-center gap-2">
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
                  <button
                    type="button"
                    onClick={() => fileInputRef.current?.click()}
                    className="inline-flex items-center gap-1.5 rounded-lg border border-hairline bg-surface-2 px-2.5 py-1 text-[11px] text-ink-muted transition-colors hover:border-hairline-strong hover:text-ink"
                  >
                    <PaperclipIcon className="size-3.5" aria-hidden />
                    Attach PDF / Image
                  </button>
                  <select
                    aria-label="Select AI Model"
                    value={model}
                    onChange={(e) => setModel(e.target.value)}
                    className="rounded-lg border border-hairline bg-surface-2 px-2.5 py-1 text-[11px] font-medium text-ink outline-none transition-colors hover:border-hairline-strong"
                  >
                    {MODELS.map((m) => (
                      <option key={m.id} value={m.id} className="bg-surface-2 text-ink">
                        {m.label}
                      </option>
                    ))}
                  </select>
                  <span className="hidden text-[11px] text-ink-subtle sm:inline">
                    Enter to send · Shift+Enter for new line
                  </span>
                </div>
                <button
                  type="submit"
                  disabled={(!input.trim() && pendingFiles.length === 0) || ask.isPending}
                  aria-label="Send message"
                  className="flex size-8 items-center justify-center rounded-full bg-primary text-on-primary transition-opacity hover:opacity-90 disabled:opacity-35"
                >
                  <ArrowUpIcon className="size-4" aria-hidden />
                </button>
              </div>
            </form>
          </div>
        </div>
      </div>
    </Page>
  )
}
