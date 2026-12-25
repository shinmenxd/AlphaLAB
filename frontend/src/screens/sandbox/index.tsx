import { useMutation } from '@tanstack/react-query'
import { ArrowUpIcon, CopyIcon, SparklesIcon, Trash2Icon } from 'lucide-react'
import { useEffect, useRef, useState } from 'react'
import { toast } from 'sonner'
import { http } from '@/api/http'
import { cn } from '@/lib/cn'
import { Button, Page } from '@/ui/kit'

interface Message {
  id: number
  role: 'user' | 'assistant'
  text: string
}

const STARTERS = [
  'Suggest a low-turnover Power Pool momentum alpha in FastExpr',
  'Give me a sector-neutral volatility reversion formula',
  'How can I reduce turnover on ts_delta(close, 5)?',
]

export function SandboxScreen() {
  const [messages, setMessages] = useState<Message[]>([])
  const [input, setInput] = useState('')
  const endRef = useRef<HTMLDivElement>(null)

  const ask = useMutation({
    mutationFn: (text: string) => http.post<{ reply: string }>('/api/chat', { text }),
    onSuccess: (res) => {
      setMessages((prev) => [
        ...prev,
        { id: Date.now() + 1, role: 'assistant', text: res.reply },
      ])
    },
    onError: () => {
      toast.error('Could not reach Alpha Sandbox AI')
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

  return (
    <Page className="flex h-[calc(100svh-4rem)] flex-col">
      <div className="mx-auto flex min-h-0 w-full max-w-3xl flex-1 flex-col gap-3">
        <div className="flex items-center justify-between px-1 pt-1">
          <div className="flex items-center gap-2">
            <SparklesIcon className="size-4 text-primary" aria-hidden />
            <h1 className="text-body font-semibold text-ink">Alpha Sandbox</h1>
          </div>
          {messages.length > 0 && (
            <Button
              size="sm"
              variant="ghost"
              onClick={() => setMessages([])}
              aria-label="Clear chat"
            >
              <Trash2Icon className="size-3.5" aria-hidden />
              Clear
            </Button>
          )}
        </div>

        <div className="flex min-h-0 flex-1 flex-col gap-4 overflow-y-auto rounded-2xl border border-hairline bg-surface-1 p-4">
          {messages.length === 0 ? (
            <div className="m-auto flex max-w-lg flex-col items-center gap-4 text-center">
              <span className="flex size-10 items-center justify-center rounded-full border border-hairline bg-surface-2 text-primary">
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
                    className="rounded-xl border border-hairline bg-surface-2 px-3 py-2 text-left text-caption text-ink-muted transition-colors hover:border-hairline-strong hover:text-ink"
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
                  'flex flex-col gap-1.5',
                  m.role === 'user' ? 'items-end' : 'items-start',
                )}
              >
                <div
                  className={cn(
                    'max-w-[85%] rounded-2xl px-4 py-2.5 text-body-compact whitespace-pre-wrap',
                    m.role === 'user'
                      ? 'bg-surface-3 text-ink'
                      : 'border border-hairline bg-surface-2/60 text-ink',
                  )}
                >
                  {m.text}
                </div>
                {m.role === 'assistant' && (
                  <button
                    type="button"
                    onClick={() => {
                      void navigator.clipboard.writeText(m.text)
                      toast.success('Copied')
                    }}
                    className="inline-flex items-center gap-1 px-1 text-[11px] text-ink-subtle hover:text-ink"
                  >
                    <CopyIcon className="size-3" aria-hidden />
                    Copy
                  </button>
                )}
              </div>
            ))
          )}
          {ask.isPending && (
            <div className="flex items-start">
              <div className="rounded-2xl border border-hairline bg-surface-2/60 px-4 py-2.5 text-caption text-ink-subtle">
                Thinking…
              </div>
            </div>
          )}
          <div ref={endRef} />
        </div>

        <form
          onSubmit={(e) => {
            e.preventDefault()
            send()
          }}
          className="flex items-center gap-2 rounded-2xl border border-hairline bg-surface-1 p-2 focus-within:border-hairline-strong"
        >
          <input
            type="text"
            value={input}
            onChange={(e) => setInput(e.target.value)}
            placeholder="Message Alpha Sandbox..."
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
