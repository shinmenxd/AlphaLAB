import { CheckIcon, StickyNoteIcon } from 'lucide-react'
import { useEffect, useState } from 'react'

const NOTE_STORAGE_KEY = 'alphalab.dashboard.note.v1'

export function TranslucentNote() {
  const [text, setText] = useState(() => localStorage.getItem(NOTE_STORAGE_KEY) ?? '')
  const [savedAt, setSavedAt] = useState<string | null>(() =>
    localStorage.getItem(NOTE_STORAGE_KEY) ? 'Saved' : null,
  )

  useEffect(() => {
    const id = setTimeout(() => {
      localStorage.setItem(NOTE_STORAGE_KEY, text)
      setSavedAt(
        new Date().toLocaleTimeString(undefined, { hour: '2-digit', minute: '2-digit' }),
      )
    }, 250)
    return () => clearTimeout(id)
  }, [text])

  return (
    <div className="relative overflow-hidden rounded-2xl border border-white/15 bg-surface-1/40 p-4 shadow-[0_8px_32px_rgba(0,0,0,0.45)] backdrop-blur-xl sm:p-5">
      {/* Ambient translucent glow behind glass */}
      <div
        aria-hidden="true"
        className="pointer-events-none absolute -top-16 -right-16 size-48 rounded-full bg-primary/25 blur-3xl"
      />
      <div
        aria-hidden="true"
        className="pointer-events-none absolute -bottom-16 -left-16 size-44 rounded-full bg-[#252445]/60 blur-3xl"
      />

      <div className="relative z-10 flex h-full flex-col justify-between gap-3">
        <div className="flex items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            <StickyNoteIcon className="size-4 text-link" aria-hidden />
            <h2 className="text-body font-semibold text-ink">Quick Note</h2>
          </div>
          <span className="inline-flex items-center gap-1 rounded-full border border-white/15 bg-white/5 px-2.5 py-0.5 text-[11px] font-medium text-ink-muted backdrop-blur-md">
            <CheckIcon className="size-3 text-[#22c55e]" aria-hidden />
            {savedAt ? `Saved · ${savedAt}` : 'Auto-saved'}
          </span>
        </div>

        <textarea
          value={text}
          onChange={(e) => setText(e.target.value)}
          placeholder="Jot down alpha hypotheses, dataset ideas, or reminders..."
          rows={5}
          className="min-h-[120px] w-full resize-y rounded-xl border border-white/12 bg-white/[0.04] px-3.5 py-2.5 text-body text-ink placeholder:text-ink-tertiary backdrop-blur-md transition-colors focus:border-primary focus:bg-white/[0.06] focus:outline-none"
        />
      </div>
    </div>
  )
}
