import { type ComponentPropsWithoutRef, useEffect, useRef, useState } from 'react'
import { cn } from '@/lib/cn'

export interface NumberTickerProps extends Omit<ComponentPropsWithoutRef<'span'>, 'children'> {
  /** Target numeric value to animate towards. */
  value: number
  /** Initial value used on the first mount animation. Defaults to `0`. */
  startValue?: number | undefined
  /** Direction of initial counting when `startValue` is used. Defaults to `'up'`. */
  direction?: 'up' | 'down' | undefined
  /** Optional delay in seconds before starting the transition. */
  delay?: number | undefined
  /** Animation duration in milliseconds. Defaults to `650`. */
  durationMs?: number | undefined
  /** Fixed decimal places to display. Defaults to `0`. */
  decimalPlaces?: number | undefined
  /** Locale passed to `Intl.NumberFormat`. Defaults to `'en-US'`. */
  locale?: string | undefined
  /** Optional prefix rendered before the formatted number. */
  prefix?: string | undefined
  /** Optional suffix rendered after the formatted number. */
  suffix?: string | undefined
  /** Apply subtle SmoothUI shimmer highlight class to the rendered number. */
  shimmer?: boolean | undefined
}

function easeOutQuint(t: number): number {
  return 1 - (1 - t) ** 5
}

function formatTickValue(
  val: number,
  locale: string,
  decimalPlaces: number,
  prefix: string,
  suffix: string,
): string {
  const fixed = Number(val.toFixed(decimalPlaces))
  const safe = Object.is(fixed, -0) ? 0 : fixed
  const formatted = new Intl.NumberFormat(locale, {
    minimumFractionDigits: decimalPlaces,
    maximumFractionDigits: decimalPlaces,
  }).format(safe)
  return `${prefix}${formatted}${suffix}`
}

/**
 * Animated numeric counter inspired by SmoothUI's NumberTicker.
 * Uses `requestAnimationFrame` with SmoothUI quintic-out easing and respects
 * `prefers-reduced-motion`, smoothly interpolating both on mount and on live updates.
 */
export function NumberTicker({
  value,
  startValue = 0,
  direction = 'up',
  delay = 0,
  durationMs = 650,
  decimalPlaces = 0,
  locale = 'en-US',
  prefix = '',
  suffix = '',
  shimmer = false,
  className,
  ...props
}: NumberTickerProps) {
  const initial = direction === 'down' ? value : startValue
  const target = direction === 'down' ? startValue : value

  const [display, setDisplay] = useState<string>(() =>
    formatTickValue(initial, locale, decimalPlaces, prefix, suffix),
  )
  const currentRef = useRef<number>(initial)
  const hasMountedRef = useRef<boolean>(false)

  useEffect(() => {
    const nextTarget = hasMountedRef.current ? value : target
    hasMountedRef.current = true

    const reducedMotion =
      typeof window !== 'undefined' &&
      typeof window.matchMedia === 'function' &&
      window.matchMedia('(prefers-reduced-motion: reduce)').matches

    if (reducedMotion || durationMs <= 0) {
      currentRef.current = nextTarget
      setDisplay(formatTickValue(nextTarget, locale, decimalPlaces, prefix, suffix))
      return
    }

    const from = currentRef.current
    if (Math.abs(from - nextTarget) < 1e-9) {
      setDisplay(formatTickValue(nextTarget, locale, decimalPlaces, prefix, suffix))
      return
    }

    let rafId = 0
    let timeoutId: ReturnType<typeof setTimeout> | undefined

    const runAnimation = () => {
      const startTs = performance.now()
      const step = (now: number) => {
        const elapsed = now - startTs
        const progress = Math.min(1, elapsed / durationMs)
        const eased = easeOutQuint(progress)
        const next = from + (nextTarget - from) * eased
        currentRef.current = next
        setDisplay(formatTickValue(next, locale, decimalPlaces, prefix, suffix))

        if (progress < 1) {
          rafId = requestAnimationFrame(step)
        } else {
          currentRef.current = nextTarget
          setDisplay(formatTickValue(nextTarget, locale, decimalPlaces, prefix, suffix))
        }
      }
      rafId = requestAnimationFrame(step)
    }

    if (delay > 0) {
      timeoutId = setTimeout(runAnimation, delay * 1000)
    } else {
      runAnimation()
    }

    return () => {
      if (timeoutId !== undefined) clearTimeout(timeoutId)
      if (rafId) cancelAnimationFrame(rafId)
    }
  }, [value, target, delay, durationMs, decimalPlaces, locale, prefix, suffix])

  return (
    <span
      data-slot="number-ticker"
      className={cn('inline-block tabular-nums', shimmer && 'loading-shimmer', className)}
      {...props}
    >
      {display}
    </span>
  )
}
