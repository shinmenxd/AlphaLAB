import { useQuery } from '@tanstack/react-query'
import { Link, useRouter, useRouterState } from '@tanstack/react-router'
import { ArrowLeftIcon, ArrowRightIcon, BellIcon, ClockIcon, PauseIcon, ZapIcon } from 'lucide-react'
import { useEffect, useMemo, useState } from 'react'
import { simulations, today } from '@/api/core'
import type { Today } from '@/api/types'
import { cn } from '@/lib/cn'
import { fmt } from '@/lib/format'
import { useCores, useLive } from '@/lib/live'
import { coreBlocks } from '@/lib/matrix'
import { useNow } from '@/lib/now'
import { useRefetchOn } from '@/lib/ws'
import { Menu, Tooltip } from '@/ui/overlay'
import { inDesktop, onMac, WindowControls } from './desktop'
import { pausesOf } from './pause'
import { AccountMenu, SidebarToggle } from './sidebar'
import { UpdateBadge } from './update'

function HistoryNav() {
  const router = useRouter()
  const navState = useRouterState({
    select: (s) => ({
      href: s.location.href,
      index:
        typeof (s.location.state as { __TSR_index?: number } | undefined)?.__TSR_index === 'number'
          ? (s.location.state as { __TSR_index: number }).__TSR_index
          : null,
    }),
  })
  const [maxIndex, setMaxIndex] = useState(0)
  const [pulse, setPulse] = useState<'back' | 'forward' | null>(null)
  useEffect(() => {
    if (navState.index !== null && navState.index > maxIndex) {
      setMaxIndex(navState.index)
    }
  }, [navState.index, maxIndex])
  useEffect(() => {
    if (!pulse) return
    const t = setTimeout(() => setPulse(null), 180)
    return () => clearTimeout(t)
  }, [pulse])
  const canBack = navState.index !== null ? navState.index > 0 : window.history.length > 1
  const canForward = navState.index !== null && navState.index < maxIndex

  return (
    <div className="flex items-center gap-2" role="group" aria-label="Page navigation">
      <Tooltip content="Back">
        <button
          type="button"
          aria-label="Go back"
          disabled={!canBack}
          onClick={() => {
            setPulse('back')
            router.history.back()
          }}
          className={cn(
            'inline-flex cursor-pointer items-center justify-center border-0 bg-transparent p-1 text-ink-muted shadow-none transition-all duration-150 ease-out hover:-translate-x-0.5 hover:text-ink active:scale-75 disabled:cursor-default disabled:opacity-30 disabled:hover:translate-x-0',
            pulse === 'back' && '-translate-x-1.5 scale-90 text-ink',
          )}
        >
          <ArrowLeftIcon className="size-4" />
        </button>
      </Tooltip>
      <Tooltip content="Forward">
        <button
          type="button"
          aria-label="Go forward"
          disabled={!canForward}
          onClick={() => {
            setPulse('forward')
            router.history.forward()
          }}
          className={cn(
            'inline-flex cursor-pointer items-center justify-center border-0 bg-transparent p-1 text-ink-muted shadow-none transition-all duration-150 ease-out hover:translate-x-0.5 hover:text-ink active:scale-75 disabled:cursor-default disabled:opacity-30 disabled:hover:translate-x-0',
            pulse === 'forward' && 'translate-x-1.5 scale-90 text-ink',
          )}
        >
          <ArrowRightIcon className="size-4" />
        </button>
      </Tooltip>
    </div>
  )
}

export function Header({ you }: { you: Today['you'] }) {
  return (
    <header
      data-tauri-drag-region={inDesktop ? 'deep' : undefined}
      className={cn(
        'flex h-12 shrink-0 items-center justify-between gap-3 bg-canvas px-3 sm:px-4',
        inDesktop && !onMac && 'pr-0',
      )}
    >
      <div className="flex min-w-0 flex-1 items-center gap-2.5 overflow-hidden">
        <SidebarToggle />
        <HistoryNav />
      </div>
      <div className="flex shrink-0 items-center gap-1.5">
        <Clocks />
        <PauseChip />
        <ConnectionNotice />
        <UpdateBadge compact />
        <NotificationBell />
        <AccountMenu you={you} />
        {inDesktop && !onMac && <WindowControls />}
      </div>
    </header>
  )
}

export function HeaderCores() {
  const live = useLive((s) => s.simulations)
  const active = useQuery({
    queryKey: ['simulations', 'active'],
    queryFn: () => simulations.active(),
    enabled: live === null,
    refetchInterval: 5000,
  })
  const engine = useQuery({
    queryKey: ['simulations', 'engine'],
    queryFn: () => simulations.engine(),
    refetchInterval: 10_000,
  })
  useRefetchOn('simulations', ['simulations', 'engine'], 2000)
  useRefetchOn('session', ['simulations', 'engine'])

  const slots = engine.data?.slots ?? 8
  const maxBatch = engine.data?.maxBatch ?? 10
  const paused = pausesOf(engine.data).length > 0
  const { cores } = useCores(live ?? active.data, slots, maxBatch)

  const blocks = useMemo(() => coreBlocks(cores, slots), [cores, slots])

  return (
    <nav
      aria-label={`${slots} simulation cores execution matrix`}
      className="flex min-w-0 items-center gap-1.5 overflow-x-auto rounded-md border border-hairline bg-surface-1 p-1 [scrollbar-width:none]"
    >
      <Link
        to="/matrix"
        className="flex items-center gap-1.5 rounded-xs transition-colors hover:bg-surface-2 focus-visible:-outline-offset-2"
        aria-label="Open Simulation Matrix"
      >
        {blocks.map((block) => {
          const holder = block.holder
          let state: 'running' | 'queued' | 'warning' | 'idle' = 'idle'
          if (paused) {
            state = 'warning'
          } else if (holder) {
            state = holder.status === 'RUNNING' ? 'running' : 'queued'
          }

          const stateClasses = {
            running: 'bg-status-running text-white',
            queued: 'bg-status-queued text-ink',
            warning: 'bg-status-warning text-ink',
            idle: 'border border-dashed border-status-idle bg-surface-1 text-ink-subtle hover:text-ink',
          }[state]

          const where =
            block.span === 1
              ? `Core ${block.start + 1}`
              : `Cores ${block.start + 1}\u2013${block.start + block.span}`
          const label =
            state === 'idle'
              ? 'Idle'
              : state === 'running'
                ? 'Running'
                : state === 'warning'
                  ? 'Warning'
                  : 'Pending'

          const tooltipContent = (
            <div className="flex flex-col gap-1 text-caption">
              <span className="font-medium text-ink">
                {where}: {label}
              </span>
              {holder && (
                <>
                  <span className="text-ink-muted">
                    {holder.region} · D{holder.delay} · {holder.universe}
                  </span>
                  {block.span > 1 && (
                    <span className="text-ink-muted">
                      One simulation holding <span className="num">{block.span}</span> cores
                    </span>
                  )}
                  <span className="num text-ink-subtle">
                    {holder.task} ({fmt.pct(holder.progress, 0)})
                  </span>
                </>
              )}
            </div>
          )

          return (
            <Tooltip
              key={holder ? `sim-${holder.id}` : `idle-${block.start}`}
              content={tooltipContent}
            >
              <span className="flex gap-px">
                {Array.from({ length: block.span }, (_, k) => (
                  <span
                    key={k}
                    role="status"
                    aria-label={`${where}: ${label}`}
                    className={cn(
                      'num relative flex size-7 shrink-0 items-center justify-center overflow-hidden text-caption font-medium select-none transition-colors max-sm:size-5',
                      stateClasses,
                      block.span === 1
                        ? 'rounded-xs'
                        : k === 0
                          ? 'rounded-l-xs'
                          : k === block.span - 1
                            ? 'rounded-r-xs'
                            : 'rounded-none',
                    )}
                  >
                    <span className="max-sm:hidden">C{block.start + k + 1}</span>
                    <span className="sm:hidden">{block.start + k + 1}</span>
                    {state === 'warning' && <span aria-hidden>!</span>}
                    {state === 'running' && holder && (
                      <span
                        aria-hidden
                        className="absolute inset-x-0 bottom-0 h-0.5 origin-left bg-ink transition-transform"
                        style={{
                          transform: `scaleX(${Math.min(1, Math.max(0, holder.progress ?? 0))})`,
                        }}
                      />
                    )}
                  </span>
                ))}
              </span>
            </Tooltip>
          )
        })}
      </Link>
    </nav>
  )
}

function PauseChip() {
  const engine = useQuery({ queryKey: ['simulations', 'engine'], queryFn: simulations.engine })
  const [pause] = pausesOf(engine.data)
  if (!pause) return null
  return (
    <Tooltip
      content={
        <span className="flex max-w-80 flex-col gap-1">
          <span className="font-medium text-ink">{pause.title}</span>
          <span className="text-ink-muted">{pause.body}</span>
        </span>
      }
    >
      <Link
        to="/matrix"
        aria-label={`Sending paused: ${pause.title}`}
        className="flex h-7 items-center gap-1.5 rounded-md border border-status-warning-edge bg-status-warning-tint px-3 text-body-compact whitespace-nowrap text-status-warning"
      >
        <PauseIcon className="size-3.5" aria-hidden />
        <span className="max-sm:sr-only">{pause.chip}</span>
      </Link>
    </Tooltip>
  )
}

function ConnectionNotice() {
  const connected = useLive((s) => s.connected)
  const [lost, setLost] = useState(false)
  useEffect(() => {
    if (connected) return
    const timer = setTimeout(() => setLost(true), 2000)
    return () => {
      clearTimeout(timer)
      setLost(false)
    }
  }, [connected])

  if (connected || !lost) return null
  return (
    <Tooltip content="Live updates are paused: the connection to the backend dropped. The matrix and counts resume when it reconnects.">
      <span
        role="status"
        className="flex h-7 items-center gap-1.5 rounded-md border border-status-warning-edge bg-status-warning-tint px-3 text-body-compact whitespace-nowrap text-status-warning"
      >
        <span className="size-1.5 animate-pulse rounded-pill bg-status-warning" aria-hidden />
        Reconnecting…
      </span>
    </Tooltip>
  )
}

function NotificationBell() {
  const liveSims = useLive((s) => s.simulations)
  const liveSync = useLive((s) => s.sync)
  const runningCount = (liveSims ?? []).filter((s) => s.status === 'RUNNING').length
  const queuedCount = (liveSims ?? []).filter((s) => s.status !== 'RUNNING').length
  const syncing = liveSync?.status === 'RUNNING'
  const hasUnread = runningCount > 0 || queuedCount > 0 || syncing

  return (
    <Menu
      align="end"
      trigger={
        <button
          type="button"
          aria-label="Notifications"
          className="relative flex size-7 cursor-pointer items-center justify-center rounded-full border border-hairline bg-surface-2 text-ink-muted transition-colors hover:border-hairline-strong hover:bg-surface-3 hover:text-ink"
        >
          <BellIcon className="size-3.5" aria-hidden />
          {hasUnread && (
            <span
              aria-hidden
              className="absolute top-1 right-1 size-1.5 rounded-full bg-status-warning"
            />
          )}
        </button>
      }
      items={[
        {
          label: `Simulations: ${runningCount} running · ${queuedCount} queued`,
          onClick: () => {},
        },
        {
          label: syncing ? 'Catalog sync: Running…' : 'Catalog sync: Up to date',
          onClick: () => {},
        },
      ]}
    />
  )
}

function Clocks() {
  const bar = useQuery({
    queryKey: ['bar'],
    queryFn: () => today.bar(),
    refetchInterval: 30_000,
  })
  useRefetchOn('simulations', ['bar'], 3000)
  useRefetchOn('session', ['bar'])
  const elapsed = Math.max(0, Math.floor((useNow(1000) - bar.dataUpdatedAt) / 1000))
  if (!bar.data) return null

  const session =
    bar.data.expiresInSeconds == null ? null : Math.max(0, bar.data.expiresInSeconds - elapsed)
  const { remaining, exact } = bar.data.simulations

  return (
    <div className="flex h-7 items-center gap-2 rounded-full border border-hairline bg-surface-1 px-2.5 text-caption text-ink-muted transition-colors hover:border-hairline-strong">
      <Tooltip content="BRAIN Session Time To Live">
        <span className="inline-flex items-center gap-1 whitespace-nowrap">
          <ClockIcon className="size-3.5 text-ink-subtle" aria-hidden />
          <span
            className={cn(
              'num font-medium',
              session !== null && session < 1800 ? 'text-status-warning' : 'text-ink',
            )}
          >
            {fmt.countdown(session)}
          </span>
        </span>
      </Tooltip>
      <span className="h-2.5 w-px bg-hairline-strong" aria-hidden />
      <Tooltip content="Simulations Left in Today's Quota">
        <span className="inline-flex items-center gap-1 whitespace-nowrap">
          <ZapIcon className="size-3 text-primary" aria-hidden />
          <span className="num font-semibold text-ink">
            {exact ? '' : '~'}
            {fmt.int(remaining)}
          </span>
        </span>
      </Tooltip>
      <span className="max-lg:hidden h-2.5 w-px bg-hairline-strong" aria-hidden />
      <Tooltip content="Simulation Quota Reset in">
        <span className="max-lg:hidden inline-flex items-center gap-1 whitespace-nowrap">
          <span className="num font-medium text-ink">
            {fmt.countdown(Math.max(0, bar.data.resetsInSeconds - elapsed))}
          </span>
        </span>
      </Tooltip>
    </div>
  )
}
