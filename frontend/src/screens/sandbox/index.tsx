import { useMutation } from '@tanstack/react-query'
import {
  ArrowUpIcon,
  CheckIcon,
  CopyIcon,
  MessageSquareIcon,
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
import { Button, Page, Panel } from '@/ui/kit'

interface Message {
  id: number
  role: 'user' | 'assistant'
  text: string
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
  const [threads, setThreads] = useState<ChatThread[]>(loadLocalThreads)
  const [activeId, setActiveId] = useState<string>(() => {
    const initial = loadLocalThreads()
    return initial[0]?.id ?? `chat-${Date.now()}`
  })
  const [input, setInput] = useState('')
  const [model, setModel] = useState<string>(() => localStorage.getItem(MODEL_KEY) || MODELS[0].id)
  const [editingId, setEditingId] = useState<number | null>(null)
  const [editDraft, setEditDraft] = useState('')
  const endRef = useRef<HTMLDivElement>(null)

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
      localStorage.setItem(THREADS_KEY, JSON.stringify(threads))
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
    mutationFn: (text: string) => http.post<{ reply: string }>('/api/chat', { text, model }),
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

  const send = (raw?: string) => {
    const text = (raw ?? input).trim()
    if (!text || ask.isPending) return
    setMessages((prev) => [...prev, { id: Date.now(), role: 'user', text }])
    if (!raw) setInput('')
    ask.mutate(text)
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
    ask.mutate(trimmed)
  }

  return (
    <Page className="flex h-[calc(100svh-4rem)] flex-col">
      <div className="mx-auto flex min-h-0 w-full max-w-3xl flex-1 flex-col gap-3">
        <div className="flex flex-wrap items-center justify-between gap-2 px-1 pt-1">
          <div className="flex items-center gap-2.5">
            <SparklesIcon className="size-4 text-primary" aria-hidden />
            <h1 className="text-body font-semibold text-ink">Alpha Chatbox</h1>
            <select
              aria-label="Select AI Model"
              value={model}
              onChange={(e) => setModel(e.target.value)}
              className="rounded-lg border border-hairline bg-surface-2 px-2.5 py-1 text-caption text-ink-muted outline-none transition-colors hover:border-hairline-strong hover:text-ink"
            >
              {MODELS.map((m) => (
                <option key={m.id} value={m.id} className="bg-surface-2 text-ink">
                  {m.label}
                </option>
              ))}
            </select>
          </div>
          <div className="flex items-center gap-1.5">
            <Button
              size="sm"
              variant="secondary"
              onClick={openNewChat}
              disabled={ask.isPending}
              aria-label="New chat"
            >
              <PlusIcon className="size-3.5" aria-hidden />
              New Chat
            </Button>
            {threads.length > 0 && (
              <Button
                size="sm"
                variant="ghost"
                onClick={() => {
                  setThreads([])
                  setActiveId(`chat-${Date.now()}`)
                  try {
                    localStorage.removeItem(THREADS_KEY)
                    localStorage.removeItem(STORAGE_KEY)
                  } catch {}
                  void http.del('/api/chat/threads').catch(() => {})
                }}
                aria-label="Clear chat"
              >
                <Trash2Icon className="size-3.5" aria-hidden />
                Clear
              </Button>
            )}
          </div>
        </div>

        {threads.some((t) => t.messages.length > 0) && (
          <div className="flex items-center gap-1.5 overflow-x-auto px-1 pb-0.5">
            {threads
              .filter((t) => t.messages.length > 0)
              .map((t) => {
                const isCurrent = t.id === activeId
                return (
                  <button
                    key={t.id}
                    type="button"
                    onClick={() => {
                      setActiveId(t.id)
                      setEditingId(null)
                    }}
                    className={cn(
                      'flex max-w-[200px] shrink-0 items-center gap-1.5 rounded-lg border px-2.5 py-1 text-caption transition-colors',
                      isCurrent
                        ? 'border-hairline-strong bg-surface-2 text-ink'
                        : 'border-hairline bg-surface-1 text-ink-subtle hover:border-hairline-strong hover:text-ink',
                    )}
                  >
                    <MessageSquareIcon className="size-3 shrink-0" aria-hidden />
                    <span className="truncate">{t.title}</span>
                  </button>
                )
              })}
          </div>
        )}

        <Panel className="flex min-h-0 flex-1 flex-col gap-4 overflow-y-auto p-4">
          {messages.length === 0 ? (
            <div className="m-auto flex max-w-lg flex-col items-center gap-4 text-center">
              <span className="flex size-10 items-center justify-center rounded-pill border border-hairline bg-surface-2 text-primary">
                <SparklesIcon className="size-5" aria-hidden />
              </span>
              <div>
                <h2 className="text-title font-semibold text-ink">What alpha should we build?</h2>
                <p className="mt-1 text-caption text-ink-subtle">
                  Ask for FastExpr ideas, factor combinations, or turnover/Sharpe improvements.
                </p>
              </div>
              <div className="flex flex-wrap justify-center gap-2">
                {STARTERS.map((s) => (
                  <button
                    key={s}
                    type="button"
                    onClick={() => send(s)}
                    className="rounded-lg border border-hairline bg-surface-2 px-3 py-2 text-left text-caption text-ink-muted transition-colors hover:border-hairline-strong hover:text-ink"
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
                  <div className="flex w-full max-w-[85%] flex-col gap-2 rounded-lg border border-hairline-strong bg-surface-2 p-2.5">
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
                ) : (
                  <div
                    className={cn(
                      'max-w-[85%] rounded-lg px-3.5 py-2.5 text-body-compact whitespace-pre-wrap',
                      m.role === 'user'
                        ? 'bg-surface-3 text-ink'
                        : 'border border-hairline bg-surface-2/60 text-ink',
                    )}
                  >
                    {m.text}
                  </div>
                )}

                <div className="flex items-center gap-2 px-1">
                  {m.role === 'user' && editingId !== m.id && (
                    <button
                      type="button"
                      onClick={() => {
                        setEditingId(m.id)
                        setEditDraft(m.text)
                      }}
                      className="inline-flex items-center gap-1 text-[11px] text-ink-subtle hover:text-ink"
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
                      className="inline-flex items-center gap-1 text-[11px] text-ink-subtle hover:text-ink"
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
            <div className="flex items-start">
              <div className="rounded-lg border border-hairline bg-surface-2/60 px-3.5 py-2.5 text-caption text-ink-subtle">
                Thinking…
              </div>
            </div>
          )}
          <div ref={endRef} />
        </Panel>

        <form
          onSubmit={(e) => {
            e.preventDefault()
            send()
          }}
          className="flex items-center gap-2 rounded-lg border border-hairline bg-surface-1 p-2 focus-within:border-hairline-strong"
        >
          <input
            type="text"
            value={input}
            onChange={(e) => setInput(e.target.value)}
            placeholder="Message Alpha Chatbox..."
            className="min-w-0 flex-1 bg-transparent px-2.5 py-1.5 text-body text-ink placeholder:text-ink-subtle focus:outline-none"
          />
          <Button
            type="submit"
            size="icon-sm"
            variant="primary"
            disabled={!input.trim() || ask.isPending}
            aria-label="Send message"
          >
            <ArrowUpIcon className="size-4" aria-hidden />
          </Button>
        </form>
      </div>
    </Page>
  )
}
