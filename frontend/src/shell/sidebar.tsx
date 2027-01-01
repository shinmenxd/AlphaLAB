import { useMutation, useQueryClient } from '@tanstack/react-query'
import { Link, useRouterState } from '@tanstack/react-router'
import {
  CheckIcon,
  ChevronsUpDownIcon,
  ExternalLinkIcon,
  FolderOpenIcon,
  LifeBuoyIcon,
  LogOutIcon,
  PanelLeftIcon,
  PowerIcon,
  SettingsIcon,
  ShieldCheckIcon,
} from 'lucide-react'
import {
  type PointerEvent as ReactPointerEvent,
  useEffect,
  useRef,
  useState,
  useSyncExternalStore,
} from 'react'
import { toast } from 'sonner'
import { create } from 'zustand'
import { persist } from 'zustand/middleware'
import { auth, diagnostics } from '@/api/core'
import { errorMessage } from '@/api/http'
import { PLATFORM_URL } from '@/api/platform'
import type { Today } from '@/api/types'
import { cn } from '@/lib/cn'
import { Empty } from '@/ui/kit'
import { Confirm, Dialog, Menu, Tooltip } from '@/ui/overlay'
import { inDesktop, MOD } from './desktop'
import { AlphaLabLogo, AlphaLabMark } from './logo'
import { NAV } from './nav'
import { SETTINGS_SHORTCUT, useSettings } from './settings'
import { UpdateBadge, useQuitApp, useUpdateStatus } from './update'

const ONBOARDING: readonly string[] = ['data', 'ai']

const useVisited = create<{
  visited: string[]
  visit: (area: string) => void
}>()(
  persist(
    (set) => ({
      visited: [],
      visit: (area) =>
        set((s) => (s.visited.includes(area) ? s : { visited: [...s.visited, area] })),
    }),
    { name: 'alpha-labs-onboarding' },
  ),
)

let closing: ReturnType<typeof setTimeout> | undefined
const PEEK_CLOSE_MS = 200

export const SIDEBAR_COLLAPSED_WIDTH = 58
export const SIDEBAR_MIN_WIDTH = 200
export const SIDEBAR_WIDTH = 248
export const SIDEBAR_MAX_WIDTH = 340
const SIDEBAR_COLLAPSE_THRESHOLD = 132
const SIDEBAR_EXPAND_THRESHOLD = 104

export const useSidebarHidden = create<{
  hidden: boolean
  peek: boolean
  width: number
  setWidth: (width: number) => void
  setHidden: (hidden: boolean) => void
  toggle: () => void
  openPeek: () => void
  closePeek: () => void
}>()(
  persist(
    (set) => ({
      hidden: false,
      peek: false,
      width: SIDEBAR_WIDTH,
      setWidth: (width) =>
        set({
          width: Math.min(SIDEBAR_MAX_WIDTH, Math.max(SIDEBAR_MIN_WIDTH, Math.round(width))),
        }),
      setHidden: (hidden) => {
        clearTimeout(closing)
        set({ hidden, peek: false })
      },
      toggle: () => {
        clearTimeout(closing)
        set((s) => ({ hidden: !s.hidden, peek: false }))
      },
      openPeek: () => {
        clearTimeout(closing)
        set((s) => (s.hidden ? { peek: true } : s))
      },
      closePeek: () => {
        clearTimeout(closing)
        closing = setTimeout(() => set({ peek: false }), PEEK_CLOSE_MS)
      },
    }),
    { name: 'alpha-labs-sidebar', partialize: (s) => ({ hidden: s.hidden, width: s.width }) },
  ),
)

const NARROW_QUERY = '(max-width: 767px)'

/** Below md the labelled sidebar would leave almost no room for content
 * (248px of a 390px phone), so it stays on the icon rail there whatever
 * width was stored on desktop. */
function useNarrowViewport() {
  return useSyncExternalStore(
    (onChange) => {
      const query = window.matchMedia(NARROW_QUERY)
      query.addEventListener('change', onChange)
      return () => query.removeEventListener('change', onChange)
    },
    () => window.matchMedia(NARROW_QUERY).matches,
    () => false,
  )
}

export const SIDEBAR_SHORTCUT = `${MOD}B`

export function SidebarToggle() {
  const hidden = useSidebarHidden((s) => s.hidden)
  const label = hidden ? 'Show sidebar' : 'Hide sidebar'
  return (
    <button
      type="button"
      aria-label={label}
      aria-expanded={!hidden}
      title={`${label} (${SIDEBAR_SHORTCUT})`}
      onClick={() => useSidebarHidden.getState().toggle()}
      className="inline-flex size-7 cursor-pointer items-center justify-center rounded-md text-ink-muted transition-colors hover:bg-surface-2 hover:text-ink active:scale-95"
    >
      <PanelLeftIcon className="size-4" aria-hidden />
    </button>
  )
}

export function Sidebar({
  collapsed = false,
  onMouseEnter,
  onMouseLeave,
}: {
  you?: Today['you']
  collapsed?: boolean
  onMouseEnter?: (() => void) | undefined
  onMouseLeave?: (() => void) | undefined
}) {
  const toggle = useSidebarHidden((s) => s.toggle)
  const narrow = useNarrowViewport()
  const storedWidth = useSidebarHidden((s) => s.width)
  const setWidth = useSidebarHidden((s) => s.setWidth)
  const setHidden = useSidebarHidden((s) => s.setHidden)
  const asideRef = useRef<HTMLElement>(null)
  const [dragWidth, setDragWidth] = useState<number | null>(null)
  const area = useRouterState({
    select: (s) => s.location.pathname.split('/')[1] ?? '',
  })
  const visited = useVisited((s) => s.visited)
  const visit = useVisited((s) => s.visit)
  useEffect(() => {
    if (ONBOARDING.includes(area)) visit(area)
  }, [area, visit])

  const startDrag = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (event.button !== 0) return
    event.preventDefault()
    const startedCollapsed = collapsed
    const asideLeft = asideRef.current?.getBoundingClientRect().left ?? 0
    const clampDrag = (x: number) =>
      Math.min(SIDEBAR_MAX_WIDTH, Math.max(SIDEBAR_COLLAPSED_WIDTH, Math.round(x - asideLeft)))
    let latest = clampDrag(event.clientX)
    setDragWidth(latest)
    document.body.style.cursor = 'col-resize'
    document.body.style.userSelect = 'none'

    const onMove = (moveEvent: PointerEvent) => {
      latest = clampDrag(moveEvent.clientX)
      setDragWidth(latest)
    }

    const finish = () => {
      window.removeEventListener('pointermove', onMove)
      window.removeEventListener('pointerup', finish)
      window.removeEventListener('pointercancel', finish)
      document.body.style.cursor = ''
      document.body.style.userSelect = ''
      setDragWidth(null)
      if (startedCollapsed) {
        if (latest >= SIDEBAR_EXPAND_THRESHOLD) {
          setHidden(false)
          if (latest >= SIDEBAR_MIN_WIDTH) setWidth(latest)
        } else {
          setHidden(true)
        }
      } else if (latest < SIDEBAR_COLLAPSE_THRESHOLD) {
        setHidden(true)
      } else {
        setHidden(false)
        setWidth(Math.max(SIDEBAR_MIN_WIDTH, latest))
      }
    }

    window.addEventListener('pointermove', onMove)
    window.addEventListener('pointerup', finish)
    window.addEventListener('pointercancel', finish)
  }

  const effectiveCollapsed = narrow || (dragWidth !== null ? dragWidth < 120 : collapsed)
  const effectiveWidth = narrow
    ? SIDEBAR_COLLAPSED_WIDTH
    : dragWidth !== null
      ? dragWidth
      : collapsed
        ? SIDEBAR_COLLAPSED_WIDTH
        : Math.min(SIDEBAR_MAX_WIDTH, Math.max(SIDEBAR_MIN_WIDTH, storedWidth || SIDEBAR_WIDTH))

  const groups: { name: string; items: (typeof NAV)[number][] }[] = []
  for (const item of NAV) {
    const groupName = item.group || 'Core'
    const last = groups[groups.length - 1]
    if (last && last.name === groupName) {
      last.items.push(item)
    } else {
      groups.push({ name: groupName, items: [item] })
    }
  }

  return (
    <aside
      ref={asideRef}
      aria-label="Primary navigation"
      style={{ width: `${effectiveWidth}px` }}
      className={cn(
        'relative flex h-full shrink-0 flex-col bg-canvas',
        dragWidth !== null
          ? 'select-none transition-none'
          : 'transition-[width] duration-300 ease-[cubic-bezier(0.22,1,0.36,1)]',
      )}
      onMouseEnter={onMouseEnter}
      onMouseLeave={onMouseLeave}
    >
      {effectiveCollapsed ? (
        <div className="flex h-12 shrink-0 items-center justify-center">
          {narrow ? (
            <Link
              to="/dashboard"
              aria-label="AlphaLAB home"
              className="flex size-9 items-center justify-center rounded-lg transition-colors hover:bg-surface-2/80"
            >
              <AlphaLabMark className="h-[19px] w-[25px] text-ink" />
            </Link>
          ) : (
            <Tooltip content="Expand sidebar">
              <button
                type="button"
                aria-label="Expand sidebar"
                onClick={toggle}
                className="flex size-9 cursor-pointer items-center justify-center rounded-lg transition-colors hover:bg-surface-2/80"
              >
                <AlphaLabMark className="h-[19px] w-[25px] text-ink" />
              </button>
            </Tooltip>
          )}
        </div>
      ) : (
        <div
          data-tauri-drag-region={inDesktop ? 'deep' : undefined}
          className="flex h-12 shrink-0 items-center overflow-hidden px-4"
        >
          <Link to="/dashboard" className="flex items-center transition-opacity hover:opacity-90">
            <AlphaLabLogo />
          </Link>
        </div>
      )}

      <div className="flex min-h-0 flex-1 flex-col justify-center py-4">
        <div
          data-slot="sidebar-dock"
          className={cn(
            'relative flex min-h-0 max-h-full flex-col rounded-r-2xl border-y border-r border-hairline bg-surface-1 shadow-custom transition-all duration-300 ease-[cubic-bezier(0.22,1,0.36,1)]',
            effectiveCollapsed ? 'items-center py-2.5' : 'py-2.5',
          )}
        >
          {!narrow && (
            <div
              role="separator"
              aria-orientation="vertical"
              aria-label="Drag to resize or collapse sidebar"
              title="Drag right to open, drag left to close (double-click to toggle)"
              onPointerDown={startDrag}
              onDoubleClick={toggle}
              className="group/drag absolute inset-y-3 -right-1.5 z-30 flex w-3 cursor-col-resize items-center justify-center touch-none select-none"
            >
              <span
                aria-hidden
                className={cn(
                  'h-full w-[2px] rounded-full transition-colors',
                  dragWidth !== null
                    ? 'bg-primary'
                    : 'bg-transparent group-hover/drag:bg-primary/65',
                )}
              />
            </div>
          )}

          <nav
            aria-label="Main"
            className={cn(
              'flex min-h-0 flex-col overflow-y-auto overflow-x-hidden [scrollbar-width:thin]',
              effectiveCollapsed ? 'items-center gap-1 px-1.5' : 'gap-2.5 px-2.5',
            )}
          >
            {groups.map((group, groupIndex) => (
              <div
                key={group.name}
                className={cn(
                  'flex flex-col',
                  effectiveCollapsed ? 'items-center gap-1' : 'gap-0.5',
                )}
              >
                {effectiveCollapsed
                  ? groupIndex > 0 && <div className="my-1 h-px w-6 bg-hairline" aria-hidden />
                  : group.name !== 'Core' && (
                      <span className="truncate px-2.5 pb-0.5 text-[11px] font-medium tracking-wider text-ink-tertiary uppercase">
                        {group.name}
                      </span>
                    )}
                {group.items.map((item) => {
                  const needsAttention =
                    ONBOARDING.includes(item.to.slice(1)) && !visited.includes(item.to.slice(1))
                  return effectiveCollapsed ? (
                    <Tooltip key={item.to} content={item.label}>
                      <Link
                        to={item.to}
                        aria-label={item.label}
                        className="group relative flex size-9 items-center justify-center rounded-xl border border-transparent text-[#F5F5F3] transition-all duration-250 ease-[cubic-bezier(0.22,1,0.36,1)] hover:bg-surface-2 hover:text-white active:scale-95 data-[status=active]:border-white/15 data-[status=active]:bg-[#18181F] data-[status=active]:text-white"
                      >
                        <span
                          aria-hidden
                          className="pointer-events-none absolute left-0 top-1/2 h-4 w-[3px] -translate-y-1/2 rounded-r-full bg-[#9D7DF2] opacity-0 transition-opacity duration-200 group-data-[status=active]:opacity-100"
                        />
                        <item.icon
                          className="size-4 shrink-0 text-[#F5F5F3] transition-colors duration-250 group-data-[status=active]:text-white"
                          aria-hidden
                        />
                        {needsAttention && (
                          <span
                            aria-hidden
                            className="absolute top-1.5 right-1.5 size-1.5 rounded-full bg-status-warning"
                          />
                        )}
                      </Link>
                    </Tooltip>
                  ) : (
                    <Link
                      key={item.to}
                      to={item.to}
                      className="group relative flex items-center justify-between gap-2.5 rounded-xl border border-transparent px-2.5 py-1.5 text-[13px] font-medium whitespace-nowrap text-[#F5F5F3] transition-all duration-250 ease-[cubic-bezier(0.22,1,0.36,1)] hover:translate-x-0.5 hover:bg-surface-2 hover:text-white active:scale-[0.98] data-[status=active]:border-white/15 data-[status=active]:bg-[#18181F] data-[status=active]:text-white"
                    >
                      <span
                        aria-hidden
                        className="pointer-events-none absolute left-0 top-1/2 h-4 w-[3px] -translate-y-1/2 rounded-r-full bg-[#9D7DF2] opacity-0 transition-opacity duration-200 group-data-[status=active]:opacity-100"
                      />
                      <span className="flex min-w-0 items-center gap-2.5">
                        <item.icon
                          className="size-4 shrink-0 text-[#F5F5F3] transition-colors duration-250 group-data-[status=active]:text-white"
                          aria-hidden
                        />
                        <span className="truncate">{item.label}</span>
                      </span>
                      {needsAttention && (
                        <span
                          aria-hidden
                          className="size-1.5 shrink-0 rounded-full bg-status-warning"
                        />
                      )}
                    </Link>
                  )
                })}
              </div>
            ))}
          </nav>

          <UpdateBadge collapsed={effectiveCollapsed} />
        </div>
      </div>
    </aside>
  )
}

export function AccountMenu({ you }: { you: Today['you'] }) {
  const queryClient = useQueryClient()
  const [quitting, setQuitting] = useState(false)
  const [permissions, setPermissions] = useState(false)
  const quit = useQuitApp()
  const launched = useUpdateStatus().data?.launcher != null

  const signOut = useMutation({
    mutationFn: () => auth.logout(),
    onSuccess: async () => {
      queryClient.removeQueries({ predicate: (query) => query.queryKey[0] !== 'today' })
      await queryClient.refetchQueries({ queryKey: ['today'] })
    },
  })

  const displayId = you.userId ?? you.fullName ?? 'Signed in'
  const initialsSource = you.fullName ?? you.userId ?? 'U'
  const initials = initialsSource
    .split(/\s+/)
    .map((part) => part[0])
    .join('')
    .slice(0, 2)
    .toUpperCase()

  return (
    <>
      <Menu
        align="end"
        trigger={
          <button
            type="button"
            aria-label={`Account: ${displayId}`}
            className="flex h-7 cursor-pointer items-center gap-2 rounded-pill border border-hairline bg-surface-2 pr-2.5 pl-1 text-left transition-colors hover:border-hairline-strong hover:bg-surface-3 data-[popup-open]:bg-surface-4"
          >
            <span className="num flex size-5 shrink-0 items-center justify-center rounded-pill bg-surface-3 text-[11px] font-semibold text-ink">
              {initials}
            </span>
            <span className="num max-w-32 truncate text-caption font-medium text-ink max-sm:hidden">
              {displayId}
            </span>
            <ChevronsUpDownIcon className="size-3.5 shrink-0 text-ink-subtle" aria-hidden />
          </button>
        }
        items={[
          {
            label: 'Settings',
            icon: <SettingsIcon />,
            shortcut: SETTINGS_SHORTCUT,
            onClick: () => useSettings.getState().setOpen(true),
          },
          {
            label: 'Permissions',
            icon: <ShieldCheckIcon />,
            onClick: () => setPermissions(true),
          },
          {
            label: 'Open BRAIN',
            icon: <ExternalLinkIcon />,
            onClick: () => window.open(PLATFORM_URL, '_blank', 'noopener,noreferrer'),
          },
          {
            label: 'Export Diagnostics',
            icon: <LifeBuoyIcon />,
            onClick: () =>
              toast.promise(diagnostics.export(), {
                loading: 'Saving diagnostics…',
                success: (saved) => ({
                  message: 'Diagnostics saved',
                  description: `${saved.path}. Send this file when you ask for help: names and ids in it are scrubbed.`,
                }),
                error: (error) => errorMessage(error),
              }),
          },
          ...(launched
            ? [
                {
                  label: 'Open Log Folder',
                  icon: <FolderOpenIcon />,
                  onClick: () =>
                    void diagnostics.openLogs().catch((error) => toast.error(errorMessage(error))),
                },
              ]
            : []),
          {
            label: 'Sign Out',
            icon: <LogOutIcon />,
            danger: true,
            disabled: signOut.isPending,
            onClick: () => signOut.mutate(),
          },
          ...(launched
            ? [
                {
                  label: 'Quit AlphaLAB',
                  icon: <PowerIcon />,
                  onClick: () => setQuitting(true),
                },
              ]
            : []),
        ]}
      />
      <Dialog
        open={permissions}
        onOpenChange={setPermissions}
        className="max-w-2xl"
        title="Permissions"
        description={`${you.permissions.length} granted to this account, as BRAIN names them.`}
      >
        {you.permissions.length ? (
          <ul className="grid grid-cols-1 gap-2 sm:grid-cols-2">
            {you.permissions.map((code) => (
              <li
                key={code}
                title={code}
                className="flex min-w-0 items-center gap-2 rounded-md border border-hairline bg-surface-2 px-3 py-2"
              >
                <CheckIcon className="size-3.5 shrink-0 text-pnl-positive-text" aria-hidden />
                <span className="num min-w-0 truncate text-body-compact text-ink">{code}</span>
              </li>
            ))}
          </ul>
        ) : (
          <Empty title="BRAIN reported no permissions for this account" />
        )}
      </Dialog>
      <Confirm
        open={quitting}
        onOpenChange={setQuitting}
        title="Quit AlphaLAB?"
        confirmLabel="Quit"
        pending={quit.isPending}
        onConfirm={() => quit.mutate()}
      >
        Simulations already on BRAIN keep running there. Queued work waits until you open AlphaLAB
        again.
      </Confirm>
    </>
  )
}
