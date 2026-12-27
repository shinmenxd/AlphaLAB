import { motion, useReducedMotion } from 'motion/react'
import { useEffect, useState } from 'react'
import { cn } from '@/lib/cn'

export const AI_LOADER_CYCLE_SECONDS = 1.2

export type AILoaderVariant = 'dots' | 'bar' | 'grid'

export type AILoaderProps = {
  className?: string | undefined
  label?: string | undefined
  showElapsed?: boolean | undefined
  variant?: AILoaderVariant | undefined
}

const EASE = [0.23, 1, 0.32, 1] as const
const GRID_DELAYS = [0, 0.12, 0.24, 0.12, 0.24, 0.36, 0.24, 0.36, 0.48] as const

function DotsIndicator({ reduced }: { reduced: boolean | null }) {
  return (
    <span aria-hidden className="inline-flex shrink-0 items-center gap-[3px]">
      {[0, 1, 2].map((i) => (
        <motion.span
          key={i}
          className="size-1 rounded-full bg-current"
          animate={
            reduced
              ? { opacity: 0.75, scale: 1 }
              : { opacity: [0.3, 1, 0.3], scale: [0.78, 1.15, 0.78] }
          }
          transition={
            reduced
              ? { duration: 0 }
              : {
                  duration: AI_LOADER_CYCLE_SECONDS,
                  repeat: Number.POSITIVE_INFINITY,
                  ease: EASE,
                  delay: i * 0.18,
                }
          }
        />
      ))}
    </span>
  )
}

function BarIndicator({ reduced }: { reduced: boolean | null }) {
  return (
    <span
      aria-hidden
      className="relative inline-flex h-1.5 w-14 shrink-0 overflow-hidden rounded-full bg-surface-3"
    >
      <motion.span
        className="absolute inset-y-0 w-1/2 rounded-full bg-current"
        animate={reduced ? { x: '50%', opacity: 0.85 } : { x: ['-100%', '200%'] }}
        transition={
          reduced
            ? { duration: 0 }
            : {
                duration: AI_LOADER_CYCLE_SECONDS,
                repeat: Number.POSITIVE_INFINITY,
                ease: EASE,
              }
        }
      />
    </span>
  )
}

function GridIndicator({ reduced }: { reduced: boolean | null }) {
  return (
    <span aria-hidden className="grid shrink-0 grid-cols-3 gap-[2px]">
      {GRID_DELAYS.map((delay, i) => (
        <motion.span
          key={i}
          className="size-1 rounded-[1px] bg-current"
          animate={
            reduced ? { opacity: 0.7 } : { opacity: [0.22, 1, 0.22], scale: [0.85, 1, 0.85] }
          }
          transition={
            reduced
              ? { duration: 0 }
              : {
                  duration: AI_LOADER_CYCLE_SECONDS,
                  repeat: Number.POSITIVE_INFINITY,
                  ease: EASE,
                  delay,
                }
          }
        />
      ))}
    </span>
  )
}

export function AILoader({
  className,
  label,
  showElapsed = false,
  variant = 'dots',
}: AILoaderProps) {
  const reduced = useReducedMotion()
  const [elapsed, setElapsed] = useState(0)

  useEffect(() => {
    if (!showElapsed) return
    const startedAt = performance.now()
    setElapsed(0)
    const id = window.setInterval(() => {
      setElapsed((performance.now() - startedAt) / 1000)
    }, 100)
    return () => window.clearInterval(id)
  }, [showElapsed])

  const formattedElapsed = elapsed < 10 ? `${elapsed.toFixed(1)}s` : `${Math.round(elapsed)}s`

  return (
    <span
      role="status"
      aria-live="polite"
      aria-label={label ?? 'Loading'}
      data-slot="ai-loader"
      data-variant={variant}
      className={cn(
        'inline-flex min-w-fit items-center justify-center gap-2 font-sans text-body-compact text-muted-foreground',
        className,
      )}
    >
      {variant === 'bar' ? (
        <BarIndicator reduced={reduced} />
      ) : variant === 'grid' ? (
        <GridIndicator reduced={reduced} />
      ) : (
        <DotsIndicator reduced={reduced} />
      )}
      {label && <span className="truncate text-ink-muted">{label}</span>}
      {showElapsed && (
        <span className="num text-caption text-ink-subtle tabular-nums">{formattedElapsed}</span>
      )}
    </span>
  )
}

export default AILoader
