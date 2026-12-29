import {
  type CSSProperties,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from 'react'
import './activity-ribbon.css'

export interface ActivityRibbonPoint {
  label: string
  value: number
}

export interface ActivityRibbonProps {
  label: string
  variant?: 'line' | 'bar'
  unit?: string | undefined
  data: ActivityRibbonPoint[]
  index?: number | undefined
  defaultIndex?: number | undefined
  onIndexChange?: ((index: number, point: ActivityRibbonPoint) => void) | undefined
  formatValue?: ((v: number) => string) | undefined
  /** Color of the active curve, fill and scrubber. Defaults to the current primary color. */
  color?: string | undefined
  /** Alias kept for callers migrating from accentColor. */
  accentColor?: string | undefined
  width?: number | string | undefined
  height?: number | undefined
  strokeWidth?: number | undefined
  rounded?: boolean | undefined
  showGrid?: boolean | undefined
  showDelta?: boolean | undefined
  showRange?: boolean | undefined
  /** When inside an existing Panel/Card, hide outer card frame padding/shadow. */
  flat?: boolean | undefined
  className?: string | undefined
}

const formatDefault = new Intl.NumberFormat('en-US')
const compact = new Intl.NumberFormat('en-US', { notation: 'compact', maximumFractionDigits: 2 })
const clamp = (i: number, n: number) => Math.max(0, Math.min(n - 1, Math.round(i)))

/**
 * Downsamples a dense time series into at most `maxPoints` evenly spaced points
 * while preserving the original start and end points.
 */
export function sampleRibbonPoints<T>(
  items: readonly T[],
  maxPoints = 64,
): { item: T; sourceIndex: number }[] {
  if (items.length === 0) return []
  if (items.length <= maxPoints) {
    return items.map((item, sourceIndex) => ({ item, sourceIndex }))
  }
  const out: { item: T; sourceIndex: number }[] = []
  const last = items.length - 1
  for (let i = 0; i < maxPoints; i++) {
    const idx = Math.round((i / (maxPoints - 1)) * last)
    const item = items[idx]
    if (item !== undefined) out.push({ item, sourceIndex: idx })
  }
  return out
}

function Readout({ text, index, measure }: { text: string; index: number; measure: string }) {
  const [roll, setRoll] = useState({
    from: { text, index },
    to: { text, index },
    direction: 1,
    position: 0,
    velocity: 0,
  })
  const target = useRef({ text, index })
  const start = useRef<() => void>(() => {})

  useLayoutEffect(() => {
    const reduced = window.matchMedia('(prefers-reduced-motion: reduce)')
    const wheel = {
      from: target.current,
      to: target.current,
      direction: 1,
      position: 0,
      velocity: 0,
    }
    let frame = 0
    let last = 0
    function settle() {
      cancelAnimationFrame(frame)
      frame = 0
      wheel.from = wheel.to = target.current
      wheel.position = wheel.velocity = 0
      setRoll({ ...wheel })
    }
    function tick(now: number) {
      const goal = target.current
      const reverse = (goal.index - wheel.from.index) * wheel.direction < 0
      const dest =
        goal.text === wheel.from.text ? 0 : goal.text === wheel.to.text ? 1 : reverse ? -1 : 2
      const dt = Math.max(0, Math.min((now - last) / 1000, 0.05))
      last = now
      const rate = dest === 2 || dest === -1 ? 18 : 27
      const distance = wheel.position - dest
      const slope = wheel.velocity + rate * distance
      const decay = Math.exp(-rate * dt)
      wheel.position = dest + (distance + slope * dt) * decay
      wheel.velocity = (wheel.velocity - rate * slope * dt) * decay
      if (dest === 2 && wheel.position >= 1) {
        wheel.from = wheel.to
        wheel.to = goal
        wheel.position -= 1
      } else if (dest === -1 && wheel.position <= 0) {
        wheel.to = wheel.from
        wheel.from = goal
        wheel.position += 1
      }
      if ((dest === 0 && wheel.position < 0.002) || (dest === 1 && wheel.position > 0.998)) {
        settle()
        return
      }
      setRoll({ ...wheel })
      frame = requestAnimationFrame(tick)
    }
    start.current = () => {
      const next = target.current
      if (reduced.matches) {
        settle()
        return
      }
      if (frame) {
        if (wheel.position < 0.03 && (next.index - wheel.from.index) * wheel.direction > 0) {
          wheel.to = next
        }
        return
      }
      if (next.text === wheel.from.text) {
        wheel.from = next
        return
      }
      wheel.direction = next.index >= wheel.from.index ? 1 : -1
      wheel.to = next
      last = performance.now()
      frame = requestAnimationFrame(tick)
    }
    reduced.addEventListener('change', settle)
    return () => {
      cancelAnimationFrame(frame)
      reduced.removeEventListener('change', settle)
    }
  }, [])

  useLayoutEffect(() => {
    target.current = { text, index }
    start.current()
  }, [text, index])

  const before = Array.from(roll.from.text)
  const after = Array.from(roll.to.text)
  const aligned = before.length === after.length
  const blur = Math.min(1.05, Math.abs(roll.velocity) * 0.072)
  const style = (offset: number): CSSProperties => {
    const y = (offset - roll.position) * roll.direction
    return {
      transform: `translateY(${y * 84}%) scaleY(${1 - y * y * 0.15})`,
      opacity: Math.min(1, (1 - Math.abs(y)) * 2.5),
      filter: blur > 0.1 ? `blur(${blur.toFixed(2)}px)` : undefined,
    }
  }

  return (
    <span className="activity-ribbon__number" data-measure={measure}>
      <span className="activity-ribbon__digits">
        {(aligned ? before : [roll.from.text]).map((char, i) => {
          const next = aligned ? after[i] : roll.to.text
          return (
            <span className="activity-ribbon__glyph" key={`${i}-${char}`}>
              {char === next ? (
                char
              ) : (
                <>
                  <span className="activity-ribbon__digit" style={style(0)}>
                    {char}
                  </span>
                  <span className="activity-ribbon__ghost" style={style(1)} data-in={next} />
                </>
              )}
            </span>
          )
        })}
      </span>
    </span>
  )
}

function niceCeil(v: number): number {
  if (v <= 0) return 1
  const order = 10 ** Math.floor(Math.log10(v))
  return Math.ceil(v / order) * order
}

function trace(data: ActivityRibbonPoint[], rounded: boolean) {
  const raw = data.map((p) => (Number.isFinite(p.value) ? p.value : 0))
  const minRaw = raw.reduce((m, v) => Math.min(m, v), raw[0] ?? 0)
  const maxRaw = raw.reduce((m, v) => Math.max(m, v), raw[0] ?? 0)

  const bottom = minRaw < 0 ? -niceCeil(Math.abs(minRaw)) : 0
  const top = maxRaw > bottom ? niceCeil(Math.max(maxRaw, bottom + 1e-6)) : bottom + 1
  const span = top - bottom || 1

  const last = raw.length - 1
  const y = raw.map((v) => 100 - ((v - bottom) / span) * 100)
  const tangent = y.map((v, i) => {
    const left = v - (y[i - 1] ?? v)
    const right = (y[i + 1] ?? v) - v
    if (i === 0) return right
    if (i === last) return left
    return left * right > 0 ? (2 * left * right) / (left + right) : 0
  })

  const step = 1000 / Math.max(1, last)
  const d = y
    .map((v, i) => {
      if (i === 0) return `M0 ${v}`
      if (!rounded) return `L${i * step} ${v}`
      return `C${(i - 2 / 3) * step} ${(y[i - 1] ?? v) + (tangent[i - 1] ?? 0) / 3} ${(i - 1 / 3) * step} ${v - (tangent[i] ?? 0) / 3} ${i * step} ${v}`
    })
    .join('')

  const sampleY = (f: number) => {
    if (last < 1) return y[0] ?? 100
    const i = Math.min(Math.floor(f * last), last - 1)
    const u = f * last - i
    const yi = y[i] ?? 0
    const yn = y[i + 1] ?? yi
    if (!rounded) return yi + (yn - yi) * u
    return (
      yi +
      (yn - yi) * u * u * (3 - 2 * u) +
      u * (1 - u) * ((1 - u) * (tangent[i] ?? 0) - u * (tangent[i + 1] ?? 0))
    )
  }

  return { d: last === 0 ? `M0 ${y[0] ?? 50}H1000` : d, sampleY, top, bottom }
}

export function ActivityRibbon({
  data,
  label,
  unit = '',
  variant = 'line',
  index,
  defaultIndex,
  onIndexChange,
  formatValue = formatDefault.format,
  color,
  accentColor,
  width = '100%',
  height = 128,
  strokeWidth = 2.25,
  rounded = true,
  showGrid = true,
  showDelta = true,
  showRange = true,
  flat = false,
  className = '',
}: ActivityRibbonProps) {
  const n = data.length
  const [cursor, setCursor] = useState(() => defaultIndex ?? Math.max(0, n - 1))

  useEffect(() => {
    if (index === undefined && defaultIndex === undefined) {
      setCursor(Math.max(0, n - 1))
    }
  }, [n, index, defaultIndex])

  const selected = clamp(index ?? cursor, Math.max(1, n))
  const [engaged, setEngaged] = useState(false)
  const resolvedColor = color ?? accentColor ?? 'var(--spec-primary)'
  const graphic = useMemo(() => trace(data, rounded), [data, rounded])
  const measure = useMemo(
    () =>
      data.reduce((widest, p) => {
        const next = formatValue(p.value)
        return next.length > widest.length ? next : widest
      }, ''),
    [data, formatValue],
  )
  const id = useId().replace(/:/g, '')
  const plot = useRef<HTMLDivElement>(null)
  const fraction = n > 1 ? selected / (n - 1) : 0.5
  const progress = useRef(fraction)
  const layoutLabels = useRef<(f: number) => void>(() => {})

  useEffect(() => {
    const el = plot.current
    const stamp = el?.querySelector<HTMLElement>('[data-stamp]')
    if (!el || !stamp || !showRange || n === 0) return
    const ticks = Array.from(el.querySelectorAll<HTMLElement>('[data-tick]'))
    const resize = () => {
      const elWidth = el.clientWidth
      const half = stamp.offsetWidth / 2
      const boxes = ticks.map((tick) => {
        const left = Number(tick.dataset['tick'] ?? 0) * (elWidth - tick.offsetWidth)
        return { tick, left, right: left + tick.offsetWidth }
      })
      layoutLabels.current = (f: number) => {
        const x = Math.min(elWidth - 12, Math.max(12, elWidth * f))
        for (const { tick, left, right } of boxes) {
          const gap = Math.max(left - x, x - right) - half
          tick.style.opacity = String(Math.max(0, Math.min(1, (gap - 4) / 12)))
        }
      }
      layoutLabels.current(progress.current)
    }
    const observer = new ResizeObserver(resize)
    for (const target of [el, stamp, ...ticks]) observer.observe(target)
    resize()
    return () => {
      observer.disconnect()
      layoutLabels.current = () => {}
    }
  }, [n, showRange])

  useEffect(() => {
    const el = plot.current
    if (!el) return
    const still = window.matchMedia('(prefers-reduced-motion: reduce)').matches
    const from = progress.current
    const duration = still ? 0 : Math.min(260, 80 + Math.abs(from - fraction) * 350)
    let frame = 0
    const start = performance.now()
    function draw(now: number) {
      const t = duration ? Math.max(0, Math.min(1, (now - start) / duration)) : 1
      const f = fraction + (from - fraction) * (1 - t) ** 3
      progress.current = f
      layoutLabels.current(f)
      el?.style.setProperty('--ac-x', `${f * 100}%`)
      el?.style.setProperty('--ac-y', `${graphic.sampleY(f)}%`)
      if (t < 1 && from !== fraction) frame = requestAnimationFrame(draw)
    }
    draw(start)
    return () => cancelAnimationFrame(frame)
  }, [fraction, graphic])

  const current = data[selected]
  if (!current || n === 0) return null

  const choose = (i: number) => {
    const next = clamp(i, n)
    if (selected === next) return
    if (index === undefined) setCursor(next)
    const pt = data[next]
    if (pt) onIndexChange?.(next, pt)
  }

  const point = (e: React.PointerEvent<HTMLDivElement>) => {
    const bounds = e.currentTarget.getBoundingClientRect()
    if (bounds.width) choose(((n - 1) * (e.clientX - bounds.left)) / bounds.width)
  }

  const valueText = formatValue(current.value)
  const prev = data[selected - 1]?.value
  const delta =
    prev !== undefined && Math.abs(prev) > 1e-9
      ? ((current.value - prev) / Math.abs(prev)) * 100
      : null
  const scale = [graphic.top, (graphic.top + graphic.bottom) / 2, graphic.bottom]
  const labels = [...new Set([0, Math.floor(n / 2), n - 1])]

  return (
    <div
      data-slot="activity-ribbon"
      className={`activity-ribbon ${flat ? 'activity-ribbon--flat' : ''} ${className}`.trim()}
      style={
        {
          width,
          '--ac-ink': resolvedColor,
          '--ac-x': `${fraction * 100}%`,
          '--ac-y': `${graphic.sampleY(fraction)}%`,
        } as CSSProperties
      }
    >
      <div className="activity-ribbon__header">
        <span className="activity-ribbon__label">
          <svg
            width="16"
            height="16"
            viewBox="0 0 16 16"
            fill="none"
            stroke="currentColor"
            strokeWidth="1.6"
            strokeLinecap="round"
            aria-hidden="true"
          >
            <path d="M2 12V9m4 3V4m4 8V7m4 5V2" />
          </svg>
          {label}
        </span>
        {showDelta && delta !== null && (
          <span
            className="activity-ribbon__delta"
            data-up={delta >= 0}
            title={`${delta.toFixed(1)}% from the previous sample`}
          >
            <svg
              width="14"
              height="14"
              viewBox="0 0 16 16"
              fill="none"
              stroke="currentColor"
              strokeWidth="1.65"
              strokeLinecap="round"
              strokeLinejoin="round"
              aria-hidden="true"
              style={{ transform: delta < 0 ? 'scaleY(-1)' : undefined }}
            >
              <path d={delta === 0 ? 'M2 8h12' : 'M1.5 11.5 6 7l3 3 5.5-6M10 4h4.5v4.5'} />
            </svg>
            {delta > 0 ? '+' : ''}
            {delta.toFixed(1)}%
          </span>
        )}
      </div>
      <div className="activity-ribbon__line" aria-hidden="true">
        <Readout index={selected} text={valueText} measure={measure} />
        {unit && <span className="activity-ribbon__unit">{unit}</span>}
      </div>
      <div className="activity-ribbon__chart">
        <div
          role="slider"
          aria-label={label}
          aria-valuetext={`${current.label}, ${valueText}${unit ? ` ${unit}` : ''}`}
          aria-valuenow={selected}
          aria-valuemin={0}
          aria-valuemax={n - 1}
          tabIndex={0}
          className="activity-ribbon__plot"
          style={{ height }}
          ref={plot}
          data-engaged={engaged}
          onKeyDown={(e) => {
            const page = Math.max(1, Math.floor(n / 10))
            const map: Record<string, number> = {
              ArrowLeft: selected - 1,
              ArrowDown: selected - 1,
              ArrowUp: selected + 1,
              ArrowRight: selected + 1,
              Home: 0,
              End: n - 1,
              PageUp: selected + page,
              PageDown: selected - page,
            }
            if (Object.hasOwn(map, e.key)) {
              e.preventDefault()
              const target = map[e.key]
              if (target !== undefined) choose(target)
            }
          }}
          onPointerEnter={(e) => {
            if (e.pointerType === 'mouse') setEngaged(true)
          }}
          onPointerMove={(e) => {
            if (e.pointerType === 'mouse' || e.currentTarget.hasPointerCapture(e.pointerId))
              point(e)
          }}
          onPointerDown={(e) => {
            if (!e.isPrimary || e.button !== 0) return
            e.currentTarget.setPointerCapture(e.pointerId)
            e.currentTarget.focus({ preventScroll: true })
            setEngaged(true)
            point(e)
          }}
          onPointerLeave={(e) => {
            if (!e.currentTarget.hasPointerCapture(e.pointerId)) setEngaged(false)
          }}
          onLostPointerCapture={(e) => {
            if (e.pointerType !== 'mouse' || !e.currentTarget.matches(':hover')) setEngaged(false)
          }}
          onFocus={(e) => {
            if (e.currentTarget.matches(':focus-visible')) setEngaged(true)
          }}
          onBlur={() => setEngaged(false)}
        >
          {showGrid &&
            scale.map((_, i) => (
              <span
                aria-hidden="true"
                key={i}
                className="activity-ribbon__guide"
                style={{ top: `${i * 50}%` }}
              />
            ))}
          <svg
            aria-hidden="true"
            className="activity-ribbon__curve"
            viewBox="0 0 1000 100"
            preserveAspectRatio="none"
            fill="none"
          >
            {variant === 'bar' ? (
              data.map(({ label, value }, index) => {
                const fraction = n === 1 ? 0.5 : index / (n - 1)
                const width = 600 / n
                const top = graphic.sampleY(fraction)
                return (
                  <rect
                    key={label}
                    x={Math.max(0, Math.min(1000 - width, fraction * 1000 - width / 2))}
                    y={top}
                    width={width}
                    height={100 - top}
                    rx={2}
                    fill="var(--ac-ink)"
                    opacity={index === selected ? 1 : value > 0 ? 0.65 : 0}
                  />
                )
              })
            ) : (
              <>
                <defs>
                  <linearGradient
                    id={id}
                    x1="0"
                    x2="0"
                    y1="0"
                    y2="100"
                    gradientUnits="userSpaceOnUse"
                  >
                    <stop stopColor="var(--ac-ink)" stopOpacity=".4" />
                    <stop offset="1" stopColor="var(--ac-ink)" stopOpacity=".015" />
                  </linearGradient>
                </defs>
                <path
                  d={graphic.d}
                  vectorEffect="non-scaling-stroke"
                  stroke="currentColor"
                  opacity=".23"
                  strokeWidth={strokeWidth}
                  strokeLinecap="round"
                  strokeLinejoin="round"
                />
                <g style={{ clipPath: 'inset(-10% calc(100% - var(--ac-x)) -10% -1%)' }}>
                  <path d={`${graphic.d}L1000 100H0Z`} fill={`url(#${id})`} />
                  <path
                    d={graphic.d}
                    vectorEffect="non-scaling-stroke"
                    stroke="var(--ac-ink)"
                    strokeWidth={strokeWidth}
                    strokeLinecap="round"
                    strokeLinejoin="round"
                  />
                </g>
              </>
            )}
          </svg>
          <div className="activity-ribbon__hairline" aria-hidden="true" />
          {variant === 'line' && <div className="activity-ribbon__point" aria-hidden="true" />}
          {showRange &&
            labels.map((i) => {
              const at = n === 1 ? 0.5 : i / (n - 1)
              const tickLabel = data[i]?.label ?? ''
              return (
                <span
                  aria-hidden="true"
                  data-tick={at}
                  className="activity-ribbon__tick"
                  key={`${i}-${tickLabel}`}
                  style={{
                    left: `${at * 100}%`,
                    transform: `translateX(-${at * 100}%)`,
                    opacity: 0,
                  }}
                >
                  {tickLabel}
                </span>
              )
            })}
          <span data-stamp="" className="activity-ribbon__stamp" aria-hidden="true">
            {current.label}
          </span>
        </div>
        {showGrid && (
          <div className="activity-ribbon__scale" aria-hidden="true">
            {scale.map((v, i) => (
              <span key={i}>{compact.format(v)}</span>
            ))}
          </div>
        )}
      </div>
    </div>
  )
}

export default ActivityRibbon
