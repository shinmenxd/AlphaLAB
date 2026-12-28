import { useMutation, useQueryClient } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import { ArrowLeftIcon, EyeIcon, EyeOffIcon, RotateCcwIcon, ShieldCheckIcon } from 'lucide-react'
import { type FormEvent, useCallback, useEffect, useRef, useState } from 'react'
import { catalog } from '@/api/catalog'
import { auth } from '@/api/core'
import { ApiError, errorMessage } from '@/api/http'
import { cn } from '@/lib/cn'
import { inDesktop, onMac, WindowControls } from '@/shell/desktop'
import { AlphaLabLogo, AlphaLabMark } from '@/shell/logo'
import { ThemePicker } from '@/shell/theme'
import { UpdateBadge } from '@/shell/update'
import AILoader from '@/ui/ai-loader'
import { Button, Checkbox, ErrorNotice, Notice } from '@/ui/kit'

const VERIFY_EVERY_MS = 2_500

class FieldError extends Error {
  field: 'email' | 'password'
  constructor(field: 'email' | 'password', message: string) {
    super(message)
    this.field = field
  }
}

export function SignIn({
  storedEmail,
  signedIn = false,
}: {
  storedEmail: string | null
  signedIn?: boolean | undefined
}) {
  const queryClient = useQueryClient()
  const emailTouchedRef = useRef(false)
  const [email, setEmail] = useState(storedEmail ?? '')
  const [password, setPassword] = useState('')
  const [shown, setShown] = useState(false)
  const [syncOnSignIn, setSyncOnSignIn] = useState(true)
  const [remember, setRemember] = useState(true)
  const syncing = false

  useEffect(() => {
    if (!emailTouchedRef.current && storedEmail && !email) setEmail(storedEmail)
  }, [storedEmail, email])

  const matchesStored =
    Boolean(storedEmail) && email.trim().toLowerCase() === (storedEmail ?? '').toLowerCase()

  const triggerInitialSync = useCallback(() => {
    void catalog.syncAll().catch(() => {})
  }, [])

  const signIn = useMutation({
    meta: { inline: true },
    mutationFn: async () => {
      const trimmed = email.trim()
      const reuseStored = Boolean(!password && storedEmail && trimmed && matchesStored)
      if (!trimmed) throw new FieldError('email', 'Enter your BRAIN account email.')
      if (!password && !reuseStored) throw new FieldError('password', 'Enter your password.')
      const session = reuseStored
        ? await auth.login(undefined, undefined, remember)
        : await auth.login(trimmed, password, remember)
      if (!session.authenticated) {
        throw new ApiError(401, {
          code: session.verificationUrl ? 'verification_required' : 'not_authenticated',
          message: session.detail || 'That email and password were not accepted.',
          ...(session.verificationUrl ? { verificationUrl: session.verificationUrl } : {}),
          ...(session.inquiry ? { inquiry: session.inquiry } : {}),
        })
      }
      if (syncOnSignIn) {
        triggerInitialSync()
      }
      return session
    },
    onSuccess: () => {
      setPassword('')
      void queryClient.invalidateQueries()
    },
  })

  const failed = signIn.error instanceof ApiError ? signIn.error : null
  const verificationUrl =
    typeof failed?.body.verificationUrl === 'string' ? failed.body.verificationUrl : null
  const inquiry = typeof failed?.body['inquiry'] === 'string' ? failed.body['inquiry'] : null
  const missing = signIn.error instanceof FieldError ? signIn.error : null

  const done = useCallback(() => {
    setPassword('')
    if (syncOnSignIn) {
      triggerInitialSync()
    }
    signIn.reset()
    void queryClient.invalidateQueries()
  }, [queryClient, signIn, syncOnSignIn, triggerInitialSync])

  return (
    <div
      className={cn(
        'relative flex flex-col items-center justify-center bg-background px-4 py-12 text-foreground',
        signedIn ? 'min-h-[calc(100svh-8rem)]' : 'min-h-svh pt-14',
      )}
    >
      {!signedIn && (
        <header
          data-tauri-drag-region={inDesktop ? 'deep' : undefined}
          className={cn(
            'fixed inset-x-0 top-0 z-20 flex h-12 items-center justify-end gap-2 pl-3',
            !(inDesktop && !onMac) && 'pr-3',
          )}
        >
          <UpdateBadge compact />
          <ThemePicker />
          {inDesktop && !onMac && <WindowControls />}
        </header>
      )}

      {signedIn && (
        <div className="absolute top-4 left-4 z-10">
          <Link
            to="/dashboard"
            className="inline-flex h-8 items-center gap-1.5 rounded-full border border-border bg-card px-3 text-body-compact font-medium text-muted-foreground shadow-custom transition-colors hover:text-foreground"
          >
            <ArrowLeftIcon className="size-3.5" aria-hidden />
            Back to Dashboard
          </Link>
        </div>
      )}

      <div className="flex w-full max-w-sm flex-col gap-5">
        <div className="flex flex-col gap-6 rounded-2xl bg-card px-6 py-8 text-card-foreground shadow-custom ring-1 ring-foreground/8">
          <div className="flex flex-col items-center gap-3 text-center">
            <div className="flex size-12 items-center justify-center rounded-2xl bg-secondary text-foreground shadow-custom ring-1 ring-border">
              <AlphaLabMark className="h-6 w-8" />
            </div>
            <div className="flex flex-col items-center gap-1">
              <AlphaLabLogo markClassName="hidden" textClassName="text-xl" />
              <h1 className="text-base font-medium tracking-tight text-foreground">
                Sign in to BRAIN
              </h1>
              <p className="text-body text-muted-foreground">
                Use your WorldQuant BRAIN account credentials.
              </p>
            </div>
          </div>

          <form
            autoComplete="off"
            className="flex flex-col gap-4"
            onSubmit={(event: FormEvent) => {
              event.preventDefault()
              signIn.mutate()
            }}
          >
            <div className="flex flex-col gap-1.5">
              <div className="flex items-center justify-between gap-2">
                <label htmlFor="brain-email" className="text-caption font-medium text-foreground">
                  Email
                </label>
                {storedEmail && (email || password) && (
                  <button
                    type="button"
                    disabled={signIn.isPending || syncing}
                    onClick={() => {
                      emailTouchedRef.current = true
                      signIn.reset()
                      setEmail('')
                      setPassword('')
                      void auth
                        .logout(true)
                        .then(() => queryClient.invalidateQueries({ queryKey: ['today'] }))
                        .catch(() => {})
                    }}
                    className="cursor-pointer text-caption text-muted-foreground transition-colors hover:text-foreground hover:underline disabled:opacity-40"
                  >
                    Use another account
                  </button>
                )}
              </div>
              <input
                id="brain-email"
                type="email"
                autoComplete="email"
                placeholder="you@example.com"
                required
                value={email}
                disabled={signIn.isPending || syncing}
                aria-invalid={missing?.field === 'email'}
                className={cn(
                  'h-10 w-full min-w-0 rounded-full border border-border bg-(--input-field) px-4 text-body text-foreground shadow-(--field-shadow) transition-colors placeholder:text-muted-foreground hover:border-hairline-strong focus-visible:border-ring focus-visible:outline-none disabled:opacity-60 aria-invalid:border-pnl-negative',
                )}
                onChange={(event) => {
                  emailTouchedRef.current = true
                  signIn.reset()
                  setEmail(event.target.value)
                }}
              />
              {missing?.field === 'email' && (
                <span role="alert" className="px-1 text-caption text-pnl-negative-text">
                  {missing.message}
                </span>
              )}
            </div>

            <div className="flex flex-col gap-1.5">
              <div className="flex items-center justify-between gap-2">
                <label
                  htmlFor="brain-password"
                  className="text-caption font-medium text-foreground"
                >
                  Password
                </label>
                <a
                  href="https://platform.worldquantbrain.com/forgot-password"
                  target="_blank"
                  rel="noreferrer"
                  className="text-caption text-muted-foreground transition-colors hover:text-foreground hover:underline"
                >
                  Forgot password?
                </a>
              </div>
              <div className="relative">
                <input
                  id="brain-password"
                  type={shown ? 'text' : 'password'}
                  autoComplete="current-password"
                  placeholder={
                    matchesStored ? 'Leave blank for saved password' : 'Your BRAIN password'
                  }
                  value={password}
                  disabled={signIn.isPending || syncing}
                  aria-invalid={missing?.field === 'password'}
                  className="h-10 w-full min-w-0 rounded-full border border-border bg-(--input-field) pr-10 pl-4 text-body text-foreground shadow-(--field-shadow) transition-colors placeholder:text-muted-foreground hover:border-hairline-strong focus-visible:border-ring focus-visible:outline-none disabled:opacity-60 aria-invalid:border-pnl-negative"
                  onChange={(event) => {
                    signIn.reset()
                    setPassword(event.target.value)
                  }}
                />
                <button
                  type="button"
                  aria-label={shown ? 'Hide password' : 'Show password'}
                  aria-pressed={shown}
                  aria-controls="brain-password"
                  disabled={signIn.isPending || syncing}
                  onClick={() => setShown((s) => !s)}
                  className="absolute inset-y-0 right-1.5 my-auto inline-flex size-7 cursor-pointer items-center justify-center rounded-full text-muted-foreground transition-colors hover:bg-muted hover:text-foreground disabled:opacity-40"
                >
                  {shown ? (
                    <EyeOffIcon className="size-3.5" aria-hidden />
                  ) : (
                    <EyeIcon className="size-3.5" aria-hidden />
                  )}
                </button>
              </div>
              {missing?.field === 'password' && (
                <span role="alert" className="px-1 text-caption text-pnl-negative-text">
                  {missing.message}
                </span>
              )}
            </div>

            <Checkbox
              label="Sync datasets, fields & alphas on sign-in"
              checked={syncOnSignIn}
              disabled={signIn.isPending || syncing}
              onChange={setSyncOnSignIn}
              className="px-0.5"
            />
            <Checkbox
              label="Keep me signed in on this device"
              checked={remember}
              disabled={signIn.isPending || syncing}
              onChange={setRemember}
              className="px-0.5"
            />

            {verificationUrl && inquiry ? (
              <Verification url={verificationUrl} inquiry={inquiry} onVerified={done} />
            ) : (
              signIn.isError &&
              !missing && (
                <ErrorNotice
                  error={signIn.error}
                  title={
                    failed?.message.includes('BIOMETRICS_THROTTLED')
                      ? 'WorldQuant BRAIN cooldown active'
                      : 'Sign-in failed'
                  }
                />
              )
            )}

            <button
              type="submit"
              disabled={signIn.isPending || syncing}
              className="mt-1 inline-flex h-10 w-full cursor-pointer items-center justify-center gap-2 rounded-full bg-primary px-4 text-body font-medium text-primary-foreground transition-colors hover:bg-primary-hover active:bg-primary-focus disabled:pointer-events-none disabled:opacity-60"
            >
              {signIn.isPending || syncing ? (
                <AILoader
                  variant="dots"
                  label={syncing ? 'Syncing data…' : 'Signing in…'}
                  className="text-current [&_span]:text-current"
                />
              ) : (
                'Sign in'
              )}
            </button>
          </form>
        </div>

        <div className="flex flex-col items-center gap-1.5 text-center text-caption text-muted-foreground">
          <p>
            New to WorldQuant BRAIN?{' '}
            <a
              href="https://platform.worldquantbrain.com/sign-up"
              target="_blank"
              rel="noreferrer"
              className="font-medium text-foreground underline-offset-2 transition-colors hover:underline"
            >
              Create an account
            </a>
          </p>
          <p>
            Built by{' '}
            <a
              href="https://github.com/shinmenxd"
              target="_blank"
              rel="noreferrer"
              className="inline-flex items-center gap-0.5 font-medium text-foreground transition-colors hover:underline"
            >
              Shinmen
              <span aria-hidden>↗</span>
            </a>
          </p>
        </div>
      </div>
    </div>
  )
}

export function Verification({
  url,
  inquiry,
  onVerified,
}: {
  url: string | null
  inquiry: string | null
  onVerified: () => void | Promise<void>
}) {
  const [check, setCheck] = useState(url && inquiry ? { url, inquiry } : null)
  const [waiting, setWaiting] = useState(false)
  const [problem, setProblem] = useState<string | null>(null)
  const popup = useRef<Window | null>(null)

  useEffect(() => {
    setCheck((held) =>
      url && inquiry ? (held?.inquiry === inquiry ? held : { url, inquiry }) : null,
    )
  }, [url, inquiry])

  const pending = check?.inquiry
  useEffect(() => {
    if (!waiting || !pending) return
    let stopped = false
    const stop = () => {
      stopped = true
      clearInterval(timer)
    }
    const timer = setInterval(async () => {
      try {
        const session = await auth.verify(pending)
        if (stopped) return
        if (session.authenticated) {
          stop()
          popup.current?.close()
          void onVerified()
        } else if (session.verificationExpired) {
          stop()
          setWaiting(false)
          setCheck(null)
        }
      } catch (error) {
        stop()
        setWaiting(false)
        setProblem(error instanceof ApiError ? error.message : 'The check could not be read.')
      }
    }, VERIFY_EVERY_MS)
    return stop
  }, [waiting, pending, onVerified])

  const newCheck = useMutation({
    mutationFn: auth.newCheck,
    onSuccess: (session) => {
      if (session.authenticated) void onVerified()
      else if (session.verificationUrl && session.inquiry)
        setCheck({ url: session.verificationUrl, inquiry: session.inquiry })
      else setProblem(session.detail || 'BRAIN did not start a new check. Sign in again.')
    },
    onError: (error) => setProblem(errorMessage(error)),
  })

  const open = () => {
    if (!check) return
    setProblem(null)
    setWaiting(true)
    popup.current = window.open(check.url, 'brain-identity-check', 'width=520,height=760')
    if (!popup.current) {
      setWaiting(false)
      setProblem(
        'Your browser blocked the window. Allow pop-ups for this page, or open the check in a new tab.',
      )
    }
  }

  if (!check) {
    return (
      <Notice tone="warn" title="BRAIN's identity check expired">
        <div className="flex flex-col gap-3">
          <p>
            It closed before it was finished. A new one opens the same way, with no password to
            type. Queued work waits until BRAIN accepts it.
          </p>
          {problem && <p className="text-status-warning">{problem}</p>}
          <div>
            <Button
              variant="primary"
              loading={newCheck.isPending}
              onClick={() => {
                setProblem(null)
                newCheck.mutate()
              }}
            >
              <RotateCcwIcon />
              Start a new check
            </Button>
          </div>
        </div>
      </Notice>
    )
  }

  return (
    <Notice tone="warn" title="BRAIN needs to verify your identity">
      <div className="flex flex-col gap-3">
        <p>
          {waiting
            ? 'Finish the check in the window that opened. AlphaLAB carries on as soon as BRAIN accepts it — leave this page open.'
            : 'The check opens in its own window; you will not need to type your password again. Queued work waits until BRAIN accepts it.'}
        </p>
        {problem && <p className="text-status-warning">{problem}</p>}
        <div className="flex flex-wrap items-center gap-3">
          <Button variant="primary" onClick={open} loading={waiting}>
            <ShieldCheckIcon />
            {waiting ? 'Waiting for BRAIN…' : 'Verify identity'}
          </Button>
          {waiting && (
            <button
              type="button"
              className="text-body text-ink-subtle underline-offset-2 hover:underline"
              onClick={() => setWaiting(false)}
            >
              Stop waiting
            </button>
          )}
        </div>
      </div>
    </Notice>
  )
}
