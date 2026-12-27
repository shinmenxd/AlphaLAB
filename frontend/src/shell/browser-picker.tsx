import { ExternalLinkIcon, GlobeIcon } from 'lucide-react'
import { useState } from 'react'
import { create } from 'zustand'
import { persist } from 'zustand/middleware'
import { Button } from '@/ui/kit'
import { Dialog } from '@/ui/overlay'

export type BrowserId = 'default' | 'chrome' | 'edge' | 'brave' | 'firefox'

export const BROWSERS: { id: BrowserId; label: string; hint: string }[] = [
  { id: 'default', label: 'Default Browser', hint: 'Open in your active browser tab' },
  { id: 'chrome', label: 'Google Chrome', hint: 'Launch in Chrome' },
  { id: 'edge', label: 'Microsoft Edge', hint: 'Launch in Edge' },
  { id: 'brave', label: 'Brave Browser', hint: 'Launch in Brave' },
  { id: 'firefox', label: 'Mozilla Firefox', hint: 'Launch in Firefox' },
]

export const useBrowserChoice = create<{
  browser: BrowserId | null
  pendingUrl: string | null
  setBrowser: (b: BrowserId) => void
  requestOpen: (url: string) => void
  close: () => void
}>()(
  persist(
    (set, get) => ({
      browser: null,
      pendingUrl: null,
      setBrowser: (browser) => set({ browser }),
      requestOpen: (url) => {
        const chosen = get().browser
        if (chosen) {
          launchInBrowser(url, chosen)
        } else {
          set({ pendingUrl: url })
        }
      },
      close: () => set({ pendingUrl: null }),
    }),
    { name: 'alpha-lab-browser-choice', partialize: (s) => ({ browser: s.browser }) },
  ),
)

export function launchInBrowser(url: string, browser: BrowserId) {
  if (browser === 'edge') {
    window.open(`microsoft-edge:${url}`, '_blank', 'noopener,noreferrer')
    return
  }
  window.open(url, '_blank', 'noopener,noreferrer')
}

export function BrowserPickerDialog() {
  const pendingUrl = useBrowserChoice((s) => s.pendingUrl)
  const close = useBrowserChoice((s) => s.close)
  const setBrowser = useBrowserChoice((s) => s.setBrowser)
  const [remember, setRemember] = useState(true)

  if (!pendingUrl) return null

  return (
    <Dialog
      open
      onOpenChange={(open) => !open && close()}
      title="Choose Browser for BRAIN"
      description="Pick which browser to use when tapping Open in BRAIN."
    >
      <div className="flex flex-col gap-2">
        {BROWSERS.map((b) => (
          <button
            key={b.id}
            type="button"
            onClick={() => {
              if (remember) setBrowser(b.id)
              launchInBrowser(pendingUrl, b.id)
              close()
            }}
            className="flex items-center justify-between rounded-lg border border-hairline bg-surface-2 px-3.5 py-2.5 text-left transition-all hover:border-hairline-strong hover:bg-surface-3"
          >
            <span className="flex items-center gap-2.5">
              <GlobeIcon className="size-4 text-primary" aria-hidden />
              <span>
                <span className="block text-body font-medium text-ink">{b.label}</span>
                <span className="block text-caption text-ink-subtle">{b.hint}</span>
              </span>
            </span>
            <ExternalLinkIcon className="size-4 text-ink-subtle" aria-hidden />
          </button>
        ))}
        <label className="mt-2 flex items-center gap-2 text-caption text-ink-subtle">
          <input
            type="checkbox"
            checked={remember}
            onChange={(e) => setRemember(e.target.checked)}
          />
          Remember my browser choice (you can change it anytime from the top bar)
        </label>
        <div className="mt-2 flex justify-end">
          <Button variant="ghost" size="sm" onClick={close}>
            Cancel
          </Button>
        </div>
      </div>
    </Dialog>
  )
}

export function BrowserPreferenceButton() {
  const browser = useBrowserChoice((s) => s.browser)
  const current = BROWSERS.find((b) => b.id === browser)
  return (
    <button
      type="button"
      title="Choose browser for Open in BRAIN"
      onClick={() =>
        useBrowserChoice.setState({ pendingUrl: 'https://platform.worldquantbrain.com' })
      }
      className="flex items-center gap-1.5 rounded-md border border-hairline bg-surface-2 px-2 py-1 text-caption text-ink-muted transition-colors hover:border-hairline-strong hover:text-ink"
    >
      <GlobeIcon className="size-3.5 text-primary" aria-hidden />
      <span className="hidden sm:inline">{current ? current.label : 'Browser'}</span>
    </button>
  )
}
