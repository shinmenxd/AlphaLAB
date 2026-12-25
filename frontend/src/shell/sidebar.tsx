import { useMutation, useQueryClient } from '@tanstack/react-query'
import { Link, useRouterState } from '@tanstack/react-router'
import {
  CheckIcon,
  ChevronsUpDownIcon,
  ExternalLinkIcon,
  FolderOpenIcon,
  LifeBuoyIcon,
  LogOutIcon,
  MessageSquareTextIcon,
  PanelLeftIcon,
  PowerIcon,
  SettingsIcon,
  ShieldCheckIcon,
} from 'lucide-react'
import { useEffect, useState } from 'react'
import { toast } from 'sonner'
import { create } from 'zustand'
import { persist } from 'zustand/middleware'
import { auth, diagnostics } from '@/api/core'
import { errorMessage } from '@/api/http'
import { PLATFORM_URL } from '@/api/platform'
import type { Today } from '@/api/types'
import { Button, Empty, Kbd } from '@/ui/kit'
import { Confirm, Dialog, Menu, Tooltip } from '@/ui/overlay'
import { MOD } from './desktop'
import { NAV } from './nav'
import { SETTINGS_SHORTCUT, useSettings } from './settings'
import { UpdateBadge, useQuitApp, useUpdateStatus } from './update'

const FEEDBACK_URL = 'https://github.com/shinmenxd/AlphaLabss/issues/new/choose'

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

export const SIDEBAR_WIDTH = 248

export const useSidebarHidden = create<{
  hidden: boolean
  peek: boolean
  width: number
  setWidth: (width: number) => void
  toggle: () => void
  openPeek: () => void
  closePeek: () => void
}>()(
  persist(
    (set) => ({
      hidden: false,
      peek: false,
      width: SIDEBAR_WIDTH,
      setWidth: (width) => set({ width }),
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

export const SIDEBAR_SHORTCUT = `${MOD}B`

export function SidebarToggle() {
  const hidden = useSidebarHidden((s) => s.hidden)
  const toggle = useSidebarHidden((s) => s.toggle)
  const openPeek = useSidebarHidden((s) => s.openPeek)
  const closePeek = useSidebarHidden((s) => s.closePeek)
  const label = hidden ? 'Show sidebar' : 'Hide sidebar'
  return (
    <Tooltip
      content={
        <span className="flex items-center gap-2">
          {label} <Kbd>{SIDEBAR_SHORTCUT}</Kbd>
        </span>
      }
    >
      <Button
        size="icon-sm"
        variant="ghost"
        aria-label={label}
        aria-expanded={!hidden}
        onClick={toggle}
        onMouseEnter={openPeek}
        onMouseLeave={closePeek}
      >
        <PanelLeftIcon />
      </Button>
    </Tooltip>
  )
}

export function Sidebar({
  onMouseEnter,
  onMouseLeave,
}: {
  you?: Today['you']
  collapsed?: boolean
  onMouseEnter?: () => void
  onMouseLeave?: () => void
}) {
  const area = useRouterState({
    select: (s) => s.location.pathname.split('/')[1] ?? '',
  })
  const visited = useVisited((s) => s.visited)
  const visit = useVisited((s) => s.visit)
  useEffect(() => {
    if (ONBOARDING.includes(area)) visit(area)
  }, [area, visit])

  return (
    <aside
      className="group/dock relative z-40 flex h-full min-h-0 w-[72px] items-center justify-start px-2 py-3"
      onMouseEnter={onMouseEnter}
      onMouseLeave={onMouseLeave}
    >
      <div className="flex max-h-[calc(100vh-5.5rem)] w-13 shrink-0 flex-col items-stretch gap-1.5 overflow-x-hidden overflow-y-auto rounded-[9999px] border border-hairline bg-surface-1/95 px-1.5 py-2.5 shadow-float backdrop-blur-xl transition-[width,border-radius] duration-250 ease-[cubic-bezier(0.22,1,0.36,1)] group-hover/dock:w-52 group-hover/dock:rounded-[24px] [scrollbar-width:none]">
        <nav aria-label="Main" className="flex flex-col gap-1">
          {NAV.map((item) => {
            const needsAttention =
              ONBOARDING.includes(item.to.slice(1)) && !visited.includes(item.to.slice(1))
            return (
              <Link
                key={item.to}
                to={item.to}
                aria-label={item.label}
                title={item.label}
                className="relative flex h-10 shrink-0 items-center gap-3 rounded-pill px-3 text-ink-muted transition-all duration-200 hover:bg-surface-3 hover:text-ink data-[status=active]:bg-surface-4 data-[status=active]:text-ink"
              >
                <item.icon className="size-4 shrink-0" aria-hidden />
                <span className="truncate text-body-compact font-medium opacity-0 transition-opacity duration-200 group-hover/dock:opacity-100">
                  {item.label}
                </span>
                {needsAttention && (
                  <span
                    aria-hidden
                    className="absolute top-2 left-7 size-1.5 rounded-pill bg-status-warning"
                  />
                )}
              </Link>
            )
          })}
        </nav>

        <div className="mx-auto my-0.5 h-px w-6 bg-hairline transition-all duration-200 group-hover/dock:w-full" />

        <a
          href={FEEDBACK_URL}
          target="_blank"
          rel="noopener noreferrer"
          aria-label="Give Feedback"
          title="Give Feedback"
          className="flex h-10 shrink-0 items-center gap-3 rounded-pill px-3 text-ink-muted transition-all duration-200 hover:bg-surface-3 hover:text-ink"
        >
          <MessageSquareTextIcon className="size-4 shrink-0" aria-hidden />
          <span className="truncate text-body-compact font-medium opacity-0 transition-opacity duration-200 group-hover/dock:opacity-100">
            Give Feedback
          </span>
        </a>
        <UpdateBadge collapsed />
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

  const name = you.fullName ?? you.userId ?? 'Signed in'
  const initials = name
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
            aria-label={`Account: ${name}`}
            className="flex h-8 items-center gap-2 rounded-pill border border-hairline bg-surface-2 pr-2.5 pl-1 text-left transition-colors hover:border-hairline-strong hover:bg-surface-3 data-[popup-open]:bg-surface-4"
          >
            <span className="num flex size-6 shrink-0 items-center justify-center rounded-pill bg-primary text-[11px] font-semibold text-on-primary">
              {initials}
            </span>
            <span className="max-w-36 truncate text-caption font-medium text-ink">{name}</span>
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
                  label: 'Quit AlphaLabs',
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
        title="Quit AlphaLabs?"
        confirmLabel="Quit"
        pending={quit.isPending}
        onConfirm={() => quit.mutate()}
      >
        Simulations already on BRAIN keep running there. Queued work waits until you open AlphaLabs
        again.
      </Confirm>
    </>
  )
}
