import { useQuery, useQueryClient } from '@tanstack/react-query'
import { Outlet } from '@tanstack/react-router'
import { RefreshCwIcon, ServerCrashIcon } from 'lucide-react'
import { Suspense, useCallback, useEffect } from 'react'
import { simulations, today } from '@/api/core'
import { errorMessage } from '@/api/http'
import type { Today } from '@/api/types'
import { useRefetchOn } from '@/lib/ws'
import { Button, Empty, Skeleton, Spinner } from '@/ui/kit'
import { useMediaQuery, WIDE } from '@/ui/panels'
import { BrowserPickerDialog } from './browser-picker'
import { CommandMenu } from './command-menu'
import { DesktopNotifications, inDesktop } from './desktop'
import { Header } from './header'
import { PauseAlerts } from './pause'
import { SettingsDialog } from './settings'
import { Sidebar, useSidebarHidden } from './sidebar'
import { SignIn, Verification } from './sign-in'
import { InstallingOverlay } from './update'

export function Shell() {
  const query = useQuery({
    queryKey: ['today'],
    queryFn: () => today.get(),
    refetchInterval: (q) =>
      q.state.data === undefined && q.state.status === 'error' ? 3000 : false,
  })
  useRefetchOn('session', ['today'])

  if (query.isPending) {
    return (
      <div className="flex h-svh items-center justify-center">
        <Spinner className="size-5" />
      </div>
    )
  }

  if (query.data === undefined) {
    return (
      <div className="flex h-svh items-center justify-center p-6">
        <div className="w-full max-w-md rounded-lg border border-hairline bg-surface-1">
          {import.meta.env.DEV ? (
            <Empty icon={<ServerCrashIcon />} title="The backend is not answering">
              <p>{errorMessage(query.error)}</p>
              <code className="mt-3 block rounded-md bg-canvas px-2 py-1.5 text-caption break-all text-ink-muted">
                cd backend && uv run uvicorn alpha_labs.main:app --reload --port 8000
              </code>
            </Empty>
          ) : (
            <Empty icon={<ServerCrashIcon />} title="AlphaLabs is not running">
              <p>
                This window reconnects by itself as soon as it is back. If it does not come back,
                open AlphaLabs again.
              </p>
              <p className="mt-2">
                If it keeps stopping, the reason is in <span className="num">launcher.log</span> in
                its folder: on Windows,{' '}
                <span className="num break-all">%LOCALAPPDATA%\AlphaLabs</span>.
              </p>
            </Empty>
          )}
          <div className="flex justify-center border-t border-hairline p-3">
            <Button onClick={() => query.refetch()} loading={query.isFetching}>
              <RefreshCwIcon /> Try again
            </Button>
          </div>
        </div>
      </div>
    )
  }

  if (query.data.step === 'sign-in') return <SignIn storedEmail={query.data.you.email} />
  return <Workspace you={query.data.you} />
}

function Workspace({ you }: { you: Today['you'] }) {
  const wide = useMediaQuery(WIDE)
  const hidden = useSidebarHidden((s) => s.hidden)
  const peek = useSidebarHidden((s) => s.peek)
  const openPeek = useSidebarHidden((s) => s.openPeek)
  const closePeek = useSidebarHidden((s) => s.closePeek)
  const width = useSidebarHidden((s) => s.width)
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if ((event.metaKey || event.ctrlKey) && !event.altKey && event.key.toLowerCase() === 'b') {
        event.preventDefault()
        useSidebarHidden.getState().toggle()
      }
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [])
  const rail = !wide
  return (
    <div className="flex h-svh flex-col overflow-x-hidden">
      <Header you={you} />
      {inDesktop && <DesktopNotifications />}
      <PauseAlerts />
      <div className="flex min-h-0 flex-1 overflow-x-hidden">
        {!hidden && (
          <div className="relative z-40 w-[72px] shrink-0">
            <Sidebar you={you} collapsed />
          </div>
        )}
        <div className="flex min-h-0 min-w-0 flex-1 flex-col">
          <VerificationBanner />
          <main className="min-h-0 flex-1 overflow-auto">
            <Suspense fallback={<ScreenSkeleton />}>
              <Outlet />
            </Suspense>
          </main>
        </div>
      </div>
      {hidden && (
        <>
          <div
            aria-hidden
            className="fixed top-12 bottom-0 left-0 z-30 w-2"
            onMouseEnter={openPeek}
            onMouseLeave={closePeek}
          />
          {peek && (
            <div
              className="fixed top-12 bottom-0 left-0 z-40 shadow-float"
              style={{ width: rail ? 52 : width }}
            >
              <Sidebar
                you={you}
                collapsed={rail}
                onMouseEnter={openPeek}
                onMouseLeave={closePeek}
              />
            </div>
          )}
        </>
      )}
      <CommandMenu />
      <SettingsDialog />
      <BrowserPickerDialog />
      <InstallingOverlay />
    </div>
  )
}

function VerificationBanner() {
  const queryClient = useQueryClient()
  const engine = useQuery({ queryKey: ['simulations', 'engine'], queryFn: simulations.engine })
  const onVerified = useCallback(() => void queryClient.invalidateQueries(), [queryClient])
  const connection = engine.data?.connection
  if (connection?.state !== 'VERIFYING' && connection?.state !== 'VERIFYING_EXPIRED') return null
  return (
    <div className="border-b border-hairline p-2">
      <Verification
        url={connection.verificationUrl}
        inquiry={connection.inquiry}
        onVerified={onVerified}
      />
    </div>
  )
}

function ScreenSkeleton() {
  return (
    <div className="flex flex-col gap-3 p-4">
      <div className="grid grid-cols-2 gap-3 xl:grid-cols-4">
        {Array.from({ length: 4 }, (_, i) => (
          <Skeleton key={i} className="h-24" />
        ))}
      </div>
      <Skeleton className="h-80" label="Loading" />
    </div>
  )
}
