import { useQuery, useQueryClient } from '@tanstack/react-query'
import { Outlet } from '@tanstack/react-router'
import { RefreshCwIcon, ServerCrashIcon } from 'lucide-react'
import { Suspense, useCallback, useEffect } from 'react'
import { simulations, today } from '@/api/core'
import { errorMessage } from '@/api/http'
import type { Today } from '@/api/types'
import { useRefetchOn } from '@/lib/ws'
import { Button, Empty, Skeleton, Spinner } from '@/ui/kit'
import { useMediaQuery } from '@/ui/panels'
import { BrowserPickerDialog } from './browser-picker'
import { CommandMenu } from './command-menu'
import { DesktopNotifications, inDesktop, onMac, WindowControls } from './desktop'
import { Header } from './header'
import { MobileHeader, MobileNavigation } from './mobile-navigation'
import { PauseAlerts } from './pause'
import { SettingsDialog } from './settings'
import { Sidebar, useSidebarHidden } from './sidebar'
import { SignIn, Verification } from './sign-in'
import { useApplyAppearance } from './theme'
import { AutoUpdateWatcher, InstallingOverlay } from './update'

function StandaloneDesktopBar() {
  if (!inDesktop || onMac) return null
  return (
    <header
      data-tauri-drag-region="deep"
      className="fixed inset-x-0 top-0 z-20 flex h-12 items-center justify-end pl-3"
    >
      <WindowControls />
    </header>
  )
}

export function Shell() {
  useApplyAppearance()
  const query = useQuery({
    queryKey: ['today'],
    queryFn: () => today.get(),
    refetchInterval: (q) =>
      q.state.data === undefined && q.state.status === 'error' ? 3000 : false,
  })
  useRefetchOn('session', ['today'])

  if (query.isPending) {
    return (
      <div className="relative flex h-dvh items-center justify-center">
        <StandaloneDesktopBar />
        <AutoUpdateWatcher />
        <Spinner className="size-5" />
        <InstallingOverlay />
      </div>
    )
  }

  if (query.data === undefined) {
    return (
      <div className="relative flex h-dvh items-center justify-center p-6">
        <StandaloneDesktopBar />
        <AutoUpdateWatcher />
        <div className="w-full max-w-md rounded-lg border border-hairline bg-surface-1">
          {import.meta.env.DEV ? (
            <Empty icon={<ServerCrashIcon />} title="The backend is not answering">
              <p>{errorMessage(query.error)}</p>
              <code className="mt-3 block rounded-md bg-canvas px-2 py-1.5 text-caption break-all text-ink-muted">
                cargo run -p alphalabs-desktop
              </code>
            </Empty>
          ) : (
            <Empty icon={<ServerCrashIcon />} title="AlphaLAB is not running">
              <p>
                This window reconnects by itself as soon as it is back. If it does not come back,
                open AlphaLAB again.
              </p>
              <p className="mt-2">
                If it keeps stopping, the reason is in <span className="num">launcher.log</span> in
                its folder: on Windows,{' '}
                <span className="num break-all">%LOCALAPPDATA%\AlphaLAB</span>.
              </p>
            </Empty>
          )}
          <div className="flex justify-center border-t border-hairline p-3">
            <Button onClick={() => query.refetch()} loading={query.isFetching}>
              <RefreshCwIcon /> Try again
            </Button>
          </div>
        </div>
        <InstallingOverlay />
      </div>
    )
  }

  if (query.data.step === 'sign-in') {
    return (
      <>
        <AutoUpdateWatcher />
        <SignIn storedEmail={query.data.you.email} />
        <InstallingOverlay />
      </>
    )
  }
  return (
    <>
      <AutoUpdateWatcher />
      <Workspace you={query.data.you} />
    </>
  )
}

function Workspace({ you }: { you: Today['you'] }) {
  const phone = useMediaQuery('(max-width: 767px)')
  const hidden = useSidebarHidden((s) => s.hidden)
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
  return (
    <div className="workspace-shell flex h-dvh overflow-hidden bg-canvas">
      {!phone && <Sidebar you={you} collapsed={hidden} />}
      <div className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden">
        {phone ? <MobileHeader you={you} /> : <Header you={you} />}
        {inDesktop && <DesktopNotifications />}
        <PauseAlerts />
        <VerificationBanner />
        <main className="min-h-0 min-w-0 flex-1 overflow-auto max-md:overflow-x-hidden">
          <Suspense fallback={<ScreenSkeleton />}>
            <Outlet />
          </Suspense>
        </main>
        {phone && <MobileNavigation />}
      </div>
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
