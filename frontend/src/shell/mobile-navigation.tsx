import { useQuery } from '@tanstack/react-query'
import { Link, useRouterState } from '@tanstack/react-router'
import { LayoutGridIcon, ZapIcon } from 'lucide-react'
import { useState } from 'react'
import { today } from '@/api/core'
import type { Today } from '@/api/types'
import { cn } from '@/lib/cn'
import { fmt } from '@/lib/format'
import { Dialog } from '@/ui/overlay'
import { inDesktop, onMac, WindowControls } from './desktop'
import { AlphaLabMark } from './logo'
import { NAV } from './nav'
import { AccountMenu } from './sidebar'

const SHORTCUTS = [
  { path: '/dashboard', label: 'Home' },
  { path: '/data', label: 'Data' },
  { path: '/labs', label: 'Labs' },
  { path: '/sandbox', label: 'Chat' },
] as const

const activeClass = 'bg-primary-subtle text-primary'
const inactiveClass = 'text-ink-muted hover:bg-surface-2 hover:text-ink'
const matchesPath = (pathname: string, path: string) =>
  pathname === path || pathname.startsWith(`${path}/`)

export function MobileHeader({ you }: { you: Today['you'] }) {
  const bar = useQuery({ queryKey: ['bar'], queryFn: today.bar, refetchInterval: 15_000 })
  return (
    <header
      data-tauri-drag-region={inDesktop ? 'deep' : undefined}
      className="flex min-h-14 shrink-0 items-center justify-between gap-2 border-b border-hairline bg-surface-1 px-3 pt-[env(safe-area-inset-top)]"
    >
      <Link to="/dashboard" className="flex min-h-11 min-w-0 items-center gap-2 text-ink">
        <AlphaLabMark className="size-5 text-ink" />
        <span className="truncate font-semibold tracking-tight">AlphaLAB</span>
      </Link>
      <div className="flex shrink-0 items-center gap-2">
        {bar.data?.signedIn && (
          <span className="num inline-flex h-8 items-center gap-1.5 rounded-full border border-hairline px-2.5 text-caption text-ink-muted">
            <ZapIcon className="size-3.5 text-primary" aria-hidden />
            {fmt.int(bar.data.simulations.remaining)} left
          </span>
        )}
        <AccountMenu you={you} />
        {inDesktop && !onMac && <WindowControls />}
      </div>
    </header>
  )
}

export function MobileNavigation() {
  const [open, setOpen] = useState(false)
  const pathname = useRouterState({ select: (state) => state.location.pathname })
  const more = !SHORTCUTS.some(({ path }) => matchesPath(pathname, path))
  return (
    <>
      <nav
        aria-label="Mobile navigation"
        className="mobile-navigation grid shrink-0 grid-cols-5 gap-1 border-t border-hairline bg-surface-1 px-2 pt-1.5 pb-[max(0.375rem,env(safe-area-inset-bottom))]"
      >
        {SHORTCUTS.map(({ path, label }) => {
          const item = NAV.find(({ to }) => to === path)
          if (!item) return null
          const Icon = item.icon
          const active = matchesPath(pathname, path)
          return (
            <Link
              key={path}
              to={path}
              aria-current={active ? 'page' : undefined}
              className={cn(
                'flex min-h-12 flex-col items-center justify-center gap-1 rounded-lg text-xs font-medium',
                active ? activeClass : inactiveClass,
              )}
            >
              <Icon className="size-[19px]" aria-hidden />
              {label}
            </Link>
          )
        })}
        <button
          type="button"
          aria-haspopup="dialog"
          aria-expanded={open}
          onClick={() => setOpen(true)}
          className={cn(
            'flex min-h-12 flex-col items-center justify-center gap-1 rounded-lg text-xs font-medium',
            more || open ? activeClass : inactiveClass,
          )}
        >
          <LayoutGridIcon className="size-[19px]" aria-hidden />
          More
        </button>
      </nav>
      <Dialog
        open={open}
        onOpenChange={setOpen}
        title="AlphaLAB navigation"
        className="top-auto bottom-0 max-h-[82dvh] w-full max-w-none translate-y-0 rounded-t-2xl rounded-b-none pb-[env(safe-area-inset-bottom)]"
      >
        <div className="grid grid-cols-2 gap-2">
          {NAV.map((item) => {
            const active = matchesPath(pathname, item.to)
            return (
              <Link
                key={item.to}
                to={item.to}
                onClick={() => setOpen(false)}
                aria-current={active ? 'page' : undefined}
                className={cn(
                  'flex min-h-12 items-center gap-2 rounded-lg border border-hairline px-3 py-2 text-sm font-medium',
                  active ? activeClass : inactiveClass,
                )}
              >
                <item.icon className="size-[17px] shrink-0" aria-hidden />
                <span>{item.label}</span>
              </Link>
            )
          })}
        </div>
      </Dialog>
    </>
  )
}
