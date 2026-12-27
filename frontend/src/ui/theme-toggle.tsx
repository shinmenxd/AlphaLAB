import { MonitorIcon, MoonIcon, SunIcon } from 'lucide-react'
import { AnimatePresence, motion, useReducedMotion } from 'motion/react'
import { useId, useState } from 'react'
import { cn } from '@/lib/cn'

export type ThemeMode = 'light' | 'dark' | 'system'
export type ThemeToggleVariant = 'sun-moon' | 'pill' | 'switch' | 'orb'
export type ThemeToggleSize = 'sm' | 'md' | 'lg'

export interface ThemeToggleProps {
  variant?: ThemeToggleVariant | undefined
  size?: ThemeToggleSize | undefined
  value?: ThemeMode | undefined
  defaultValue?: ThemeMode | undefined
  onChange?: ((mode: ThemeMode) => void) | undefined
  showSystem?: boolean | undefined
  className?: string | undefined
  'aria-label'?: string | undefined
}

const EASE = [0.23, 1, 0.32, 1] as const

const SIZE_ICON: Record<ThemeToggleSize, string> = {
  sm: 'size-3.5',
  md: 'size-4',
  lg: 'size-5',
}

const SIZE_BUTTON: Record<ThemeToggleSize, string> = {
  sm: 'size-7',
  md: 'size-9',
  lg: 'size-11',
}

const SWITCH_METRICS: Record<
  ThemeToggleSize,
  { track: string; thumb: string; travel: number; icon: string }
> = {
  sm: { track: 'h-6 w-11 px-0.5', thumb: 'size-4.5', travel: 20, icon: 'size-2.5' },
  md: { track: 'h-7 w-13 px-0.5', thumb: 'size-5.5', travel: 24, icon: 'size-3' },
  lg: { track: 'h-8 w-15 px-1', thumb: 'size-6', travel: 26, icon: 'size-3.5' },
}

const PILL_ITEM: Record<ThemeToggleSize, string> = {
  sm: 'size-6',
  md: 'size-7',
  lg: 'size-8',
}

function ModeIcon({ mode, className }: { mode: ThemeMode; className: string }) {
  if (mode === 'light') return <SunIcon className={className} aria-hidden />
  if (mode === 'dark') return <MoonIcon className={className} aria-hidden />
  return <MonitorIcon className={className} aria-hidden />
}

function nextMode(current: ThemeMode, showSystem: boolean): ThemeMode {
  if (showSystem) {
    if (current === 'light') return 'dark'
    if (current === 'dark') return 'system'
    return 'light'
  }
  return current === 'light' ? 'dark' : 'light'
}

export function ThemeToggle({
  variant = 'sun-moon',
  size = 'md',
  value,
  defaultValue = 'dark',
  onChange,
  showSystem = false,
  className,
  'aria-label': ariaLabel,
}: ThemeToggleProps) {
  const [internal, setInternal] = useState<ThemeMode>(defaultValue)
  const reduced = useReducedMotion()
  const pillId = useId()

  const mode = value ?? internal
  const setMode = (next: ThemeMode) => {
    if (value === undefined) setInternal(next)
    onChange?.(next)
  }

  const label =
    ariaLabel ??
    (mode === 'light'
      ? 'Switch to Dark Mode'
      : mode === 'dark'
        ? showSystem
          ? 'Switch to System Mode'
          : 'Switch to Light Mode'
        : 'Switch to Light Mode')

  if (variant === 'pill') {
    const options: ThemeMode[] = showSystem ? ['light', 'dark', 'system'] : ['light', 'dark']
    return (
      <div
        role="radiogroup"
        aria-label={ariaLabel ?? 'Theme'}
        className={cn(
          'inline-flex items-center gap-0.5 rounded-full border border-border bg-muted p-0.5 shadow-custom',
          className,
        )}
      >
        {options.map((opt) => {
          const active = mode === opt
          return (
            <button
              key={opt}
              type="button"
              role="radio"
              aria-checked={active}
              aria-label={`Use ${opt} theme`}
              title={`${opt.charAt(0).toUpperCase()}${opt.slice(1)} theme`}
              onClick={() => setMode(opt)}
              className={cn(
                'relative inline-flex cursor-pointer items-center justify-center rounded-full transition-colors',
                PILL_ITEM[size],
                active ? 'text-foreground' : 'text-muted-foreground hover:text-foreground',
              )}
            >
              {active && (
                <motion.span
                  layoutId={`theme-pill-${pillId}`}
                  transition={
                    reduced ? { duration: 0 } : { type: 'spring', stiffness: 420, damping: 32 }
                  }
                  className="absolute inset-0 rounded-full border border-border bg-background shadow-custom"
                />
              )}
              <span className="relative z-1">
                <ModeIcon mode={opt} className={SIZE_ICON[size]} />
              </span>
            </button>
          )
        })}
      </div>
    )
  }

  if (variant === 'switch') {
    const m = SWITCH_METRICS[size]
    const isDark = mode === 'dark'
    return (
      <button
        type="button"
        role="switch"
        aria-checked={isDark}
        aria-label={label}
        title={label}
        onClick={() => setMode(isDark ? 'light' : 'dark')}
        className={cn(
          'relative inline-flex shrink-0 cursor-pointer items-center rounded-full border border-border bg-muted shadow-custom transition-colors hover:border-hairline-strong',
          m.track,
          className,
        )}
      >
        <span className="pointer-events-none flex w-full items-center justify-between px-1 text-muted-foreground">
          <SunIcon className={m.icon} aria-hidden />
          <MoonIcon className={m.icon} aria-hidden />
        </span>
        <motion.span
          aria-hidden
          animate={{ x: isDark ? m.travel : 0 }}
          transition={reduced ? { duration: 0 } : { type: 'spring', stiffness: 460, damping: 32 }}
          className={cn(
            'absolute left-0.5 flex items-center justify-center rounded-full border border-border bg-background text-foreground shadow-custom',
            m.thumb,
          )}
        >
          <AnimatePresence mode="wait" initial={false}>
            <motion.span
              key={mode}
              initial={reduced ? false : { opacity: 0, rotate: -35, scale: 0.7 }}
              animate={{ opacity: 1, rotate: 0, scale: 1 }}
              exit={reduced ? { opacity: 0 } : { opacity: 0, rotate: 35, scale: 0.7 }}
              transition={reduced ? { duration: 0 } : { duration: 0.16, ease: EASE }}
              className="flex items-center justify-center"
            >
              <ModeIcon mode={mode} className={m.icon} />
            </motion.span>
          </AnimatePresence>
        </motion.span>
      </button>
    )
  }

  if (variant === 'orb') {
    const isDark = mode === 'dark'
    const isSystem = mode === 'system'
    return (
      <button
        type="button"
        aria-label={label}
        title={label}
        onClick={() => setMode(nextMode(mode, showSystem))}
        className={cn(
          'relative inline-flex shrink-0 cursor-pointer items-center justify-center overflow-hidden rounded-full border border-border bg-card text-foreground shadow-custom transition-colors hover:border-hairline-strong hover:bg-muted active:scale-95',
          SIZE_BUTTON[size],
          className,
        )}
      >
        <motion.span
          aria-hidden
          animate={{
            scale: isDark ? 0.92 : 1,
            rotate: isDark ? -15 : isSystem ? 45 : 0,
          }}
          transition={reduced ? { duration: 0 } : { type: 'spring', stiffness: 360, damping: 24 }}
          className="relative flex size-4/7 items-center justify-center rounded-full"
        >
          <span
            className="absolute inset-0 rounded-full transition-colors duration-300"
            style={{
              background: isSystem
                ? 'linear-gradient(135deg, oklch(0.84 0.15 75) 50%, oklch(0.88 0.02 250) 50%)'
                : isDark
                  ? 'oklch(0.92 0.02 250)'
                  : 'oklch(0.82 0.17 75)',
              boxShadow: isDark
                ? '0 0 10px color-mix(in oklab, var(--white) 22%, transparent)'
                : '0 0 10px oklch(0.82 0.17 75 / 45%)',
            }}
          />
          <motion.span
            initial={false}
            animate={{
              x: isDark ? 4 : 14,
              y: isDark ? -4 : -14,
              scale: isDark ? 1 : 0,
            }}
            transition={reduced ? { duration: 0 } : { duration: 0.28, ease: EASE }}
            className="absolute inset-0 rounded-full bg-card"
          />
        </motion.span>
      </button>
    )
  }

  return (
    <button
      type="button"
      aria-label={label}
      title={label}
      onClick={() => setMode(nextMode(mode, showSystem))}
      className={cn(
        'relative inline-flex shrink-0 cursor-pointer items-center justify-center overflow-hidden rounded-full border border-border bg-card text-foreground shadow-custom transition-colors hover:border-hairline-strong hover:bg-muted active:scale-95',
        SIZE_BUTTON[size],
        className,
      )}
    >
      <AnimatePresence mode="wait" initial={false}>
        <motion.span
          key={mode}
          initial={reduced ? false : { opacity: 0, rotate: -45, scale: 0.72 }}
          animate={{ opacity: 1, rotate: 0, scale: 1 }}
          exit={reduced ? { opacity: 0 } : { opacity: 0, rotate: 45, scale: 0.72 }}
          transition={reduced ? { duration: 0 } : { duration: 0.22, ease: EASE }}
          className="flex items-center justify-center"
        >
          <ModeIcon mode={mode} className={SIZE_ICON[size]} />
        </motion.span>
      </AnimatePresence>
    </button>
  )
}
