import { SearchIcon } from 'lucide-react'
import { useCallback, useMemo, useRef, useState } from 'react'
import { cn } from '@/lib/cn'
import { fmt } from '@/lib/format'

export interface BarSeriesPoint {
  date: string
  primary: number
  secondary?: number
}

interface PeriodRow {
  label: string
  range: string
  primary: number
  secondary?: number
  total: number
  highlight?: boolean
}

function formatAxisDate(iso: string) {
  const dt = new Date(`${iso}T00:00:00Z`)
  if (Number.isNaN(dt.getTime())) return iso
  return dt.toLocaleDateString('en-GB', {
    day: 'numeric',
    month: 'short',
    timeZone: 'UTC',
  })
}

function formatTableDate(iso: string) {
  const [y, m, d] = iso.split('-')
  if (!y || !m || !d) return iso
  return `${m}/${d}/${y}`
}

function sumRange(points: BarSeriesPoint[], startIso: string, endIso: string) {
  let primary = 0
  let secondary = 0
  for (const p of points) {
    if (p.date >= startIso && p.date <= endIso) {
      primary += p.primary
      secondary += p.secondary ?? 0
    }
  }
  return { primary, secondary, total: primary + secondary }
}

function niceTicks(maxVal: number): number[] {
  if (maxVal <= 0) return [0, 1, 2, 3, 4]
  const rawStep = maxVal / 4
  const mag = 10 ** Math.floor(Math.log10(rawStep))
  const norm = rawStep / mag
  const step = norm <= 1 ? mag : norm <= 2 ? 2 * mag : norm <= 5 ? 5 * mag : 10 * mag
  const ticks: number[] = []
  for (let v = 0; v <= maxVal + step * 0.25; v += step) {
    ticks.push(Math.round(v * 100) / 100)
  }
  return ticks.length >= 2 ? ticks : [0, maxVal]
}

export function ScrollableBarChart({
  title,
  points,
  primaryLabel = 'Value',
  secondaryLabel,
  primaryColor,
  secondaryColor = '#22c55e',
  isCurrency = false,
  emptyMessage = 'No activity recorded yet.',
}: {
  title: string
  points: BarSeriesPoint[]
  primaryLabel?: string
  secondaryLabel?: string
  primaryColor: string
  secondaryColor?: string
  isCurrency?: boolean
  emptyMessage?: string
}) {
  const sorted = useMemo(
    () => [...points].sort((a, b) => a.date.localeCompare(b.date)),
    [points],
  )
  const n = sorted.length
  const [range, setRange] = useState<[number, number]>([0, 1])
  const [hoverIdx, setHoverIdx] = useState<number | null>(null)
  const sliderRef = useRef<HTMLDivElement>(null)

  const startIdx = n > 0 ? Math.min(n - 1, Math.max(0, Math.floor(range[0] * (n - 1)))) : 0
  const endIdx = n > 0 ? Math.min(n - 1, Math.max(startIdx, Math.ceil(range[1] * (n - 1)))) : 0
  const visible = useMemo(
    () => (n > 0 ? sorted.slice(startIdx, endIdx + 1) : []),
    [n, sorted, startIdx, endIdx],
  )

  const maxVal = useMemo(() => {
    let m = 0
    for (const p of visible) {
      const total = p.primary + (p.secondary ?? 0)
      if (total > m) m = total
    }
    return m
  }, [visible])

  const ticks = useMemo(() => niceTicks(maxVal), [maxVal])
  const yMax = ticks[ticks.length - 1] || 1

  const formatMetric = useCallback(
    (v: number) => {
      if (isCurrency) return `$${v.toFixed(2)}`
      return fmt.int(Math.round(v))
    },
    [isCurrency],
  )

  const summaryRows = useMemo<PeriodRow[]>(() => {
    const first = sorted[0]
    const last = sorted[sorted.length - 1]
    if (!first || !last) return []
    const firstDate = first.date
    const lastDate = last.date
    const dispStart = visible[0]?.date ?? firstDate
    const dispEnd = visible[visible.length - 1]?.date ?? lastDate

    const today = new Date()
    const yesterdayDt = new Date(today.getTime() - 86_400_000)
    const yesterdayIso = yesterdayDt.toISOString().slice(0, 10)
    const yearStartIso = `${today.getUTCFullYear()}-01-01`

    // Current 2-month period & previous 2-month period (matching BRAIN dashboard style)
    const curMonth = today.getUTCMonth()
    const curPeriodStartMonth = curMonth - (curMonth % 2)
    const curStart = new Date(Date.UTC(today.getUTCFullYear(), curPeriodStartMonth, 1))
      .toISOString()
      .slice(0, 10)
    const curEnd = today.toISOString().slice(0, 10)

    const prevEndDt = new Date(Date.UTC(today.getUTCFullYear(), curPeriodStartMonth, 0))
    const prevStartDt = new Date(Date.UTC(prevEndDt.getUTCFullYear(), prevEndDt.getUTCMonth() - 1, 1))
    const prevStart = prevStartDt.toISOString().slice(0, 10)
    const prevEnd = prevEndDt.toISOString().slice(0, 10)

    const dispSum = sumRange(sorted, dispStart, dispEnd)
    const yestSum = sumRange(sorted, yesterdayIso, yesterdayIso)
    const curSum = sumRange(sorted, curStart, curEnd)
    const prevSum = sumRange(sorted, prevStart, prevEnd)
    const ytdSum = sumRange(sorted, yearStartIso, curEnd)
    const allSum = sumRange(sorted, firstDate, lastDate)

    return [
      {
        label: 'Displayed Period',
        range: `${formatTableDate(dispStart)} - ${formatTableDate(dispEnd)}`,
        ...dispSum,
      },
      {
        label: 'Yesterday',
        range: formatTableDate(yesterdayIso),
        ...yestSum,
      },
      {
        label: 'Current period',
        range: `${formatTableDate(curStart)} - ${formatTableDate(curEnd)}`,
        ...curSum,
      },
      {
        label: 'Previous period',
        range: `${formatTableDate(prevStart)} - ${formatTableDate(prevEnd)}`,
        ...prevSum,
      },
      {
        label: 'Year to date',
        range: `${formatTableDate(yearStartIso)} - ${formatTableDate(curEnd)}`,
        ...ytdSum,
      },
      {
        label: 'Total',
        range: `${formatTableDate(firstDate)} - ${formatTableDate(lastDate)}`,
        ...allSum,
        highlight: true,
      },
    ]
  }, [sorted, visible])

  const startDragHandle = (handle: 'left' | 'right' | 'window', startClientX: number) => {
    const track = sliderRef.current
    if (!track) return
    const rect = track.getBoundingClientRect()
    const initial = range
    const onMove = (e: PointerEvent) => {
      const dx = (e.clientX - startClientX) / Math.max(1, rect.width)
      if (handle === 'left') {
        const nextLeft = Math.max(0, Math.min(initial[1] - 0.04, initial[0] + dx))
        setRange([nextLeft, initial[1]])
      } else if (handle === 'right') {
        const nextRight = Math.min(1, Math.max(initial[0] + 0.04, initial[1] + dx))
        setRange([initial[0], nextRight])
      } else {
        const span = initial[1] - initial[0]
        const nextLeft = Math.max(0, Math.min(1 - span, initial[0] + dx))
        setRange([nextLeft, nextLeft + span])
      }
    }
    const onUp = () => {
      window.removeEventListener('pointermove', onMove)
      window.removeEventListener('pointerup', onUp)
    }
    window.addEventListener('pointermove', onMove)
    window.addEventListener('pointerup', onUp)
  }

  const xTickIndices = useMemo(() => {
    if (visible.length === 0) return []
    const count = Math.min(7, visible.length)
    if (count === 1) return [0]
    return Array.from({ length: count }, (_, i) =>
      Math.round((i / (count - 1)) * (visible.length - 1)),
    )
  }, [visible])

  const hovered = hoverIdx != null ? visible[hoverIdx] : null

  return (
    <div className="flex flex-col gap-3 rounded-2xl border border-hairline bg-surface-1 p-5 sm:p-6">
      <div className="flex items-center justify-between border-b border-hairline pb-3">
        <h3 className="text-balance text-[16px] font-semibold text-ink">{title}</h3>
        {hovered && (
          <div className="flex items-center gap-2 rounded-md border border-hairline bg-surface-2 px-2 py-0.5 text-caption">
            <span className="text-ink-subtle">{formatTableDate(hovered.date)}</span>
            <span className="num font-semibold text-ink">{formatMetric(hovered.primary)}</span>
            {secondaryLabel && hovered.secondary != null && hovered.secondary > 0 && (
              <span className="num font-semibold text-[#4ade80]">
                +{formatMetric(hovered.secondary)} {secondaryLabel}
              </span>
            )}
          </div>
        )}
      </div>

      {sorted.length === 0 ? (
        <div className="flex h-44 items-center justify-center rounded-lg border border-dashed border-hairline bg-surface-2/40 px-4 text-center text-caption text-ink-subtle">
          {emptyMessage}
        </div>
      ) : (
        <>
          <div className="relative flex h-44 gap-2 pt-2">
            {/* Y-Axis labels */}
            <div className="flex w-10 shrink-0 flex-col justify-between pb-5 text-right text-[11px] text-ink-subtle tabular-nums">
              {[...ticks].reverse().map((t) => (
                <span key={t}>{isCurrency ? `$${t}` : fmt.int(t)}</span>
              ))}
            </div>

            {/* Plot area */}
            <div className="relative flex min-w-0 flex-1 flex-col">
              <div className="relative flex-1 border-b border-hairline">
                {/* Horizontal grid lines */}
                {ticks.slice(1).map((t) => (
                  <div
                    key={t}
                    className="pointer-events-none absolute inset-x-0 border-t border-hairline-subtle"
                    style={{ bottom: `${(t / yMax) * 100}%` }}
                  />
                ))}

                {/* Bars */}
                <div className="relative z-10 flex h-full items-end gap-[2px] px-1">
                  {visible.map((p, idx) => {
                    const pPct = Math.min(100, (p.primary / yMax) * 100)
                    const sPct = Math.min(100 - pPct, ((p.secondary ?? 0) / yMax) * 100)
                    const hasValue = p.primary > 0 || (p.secondary ?? 0) > 0
                    return (
                      <div
                        key={p.date}
                        onMouseEnter={() => setHoverIdx(idx)}
                        onMouseLeave={() => setHoverIdx(null)}
                        className="group relative flex h-full min-w-0 flex-1 items-end justify-center"
                      >
                        <div className="flex h-full w-full max-w-[12px] flex-col justify-end">
                          {sPct > 0 && (
                            <div
                              className="w-full rounded-t-[4px] transition-opacity group-hover:opacity-85"
                              style={{
                                height: `${Math.max(2, sPct)}%`,
                                backgroundColor: secondaryColor,
                              }}
                            />
                          )}
                          {pPct > 0 && (
                            <div
                              className={cn(
                                'w-full transition-opacity group-hover:opacity-85',
                                sPct === 0 && 'rounded-t-[4px]',
                              )}
                              style={{
                                height: `${Math.max(hasValue ? 2 : 0, pPct)}%`,
                                backgroundColor: primaryColor,
                              }}
                            />
                          )}
                        </div>
                      </div>
                    )
                  })}
                </div>
              </div>

              {/* X-Axis dates */}
              <div className="flex h-5 items-center justify-between pt-1 text-[10px] text-ink-subtle tabular-nums">
                {xTickIndices.map((idx) => (
                  <span key={`${visible[idx]?.date}-${idx}`}>
                    {visible[idx] ? formatAxisDate(visible[idx].date) : ''}
                  </span>
                ))}
              </div>
            </div>
          </div>

          {/* Scaling scroll line */}
          <div className="flex items-center gap-2">
            <div
              ref={sliderRef}
              className="relative h-4 flex-1 rounded-full border border-hairline bg-surface-2"
            >
              <div
                onPointerDown={(e) => {
                  e.preventDefault()
                  startDragHandle('window', e.clientX)
                }}
                className="absolute inset-y-0.5 cursor-grab rounded-full bg-ink-subtle/35 transition-colors hover:bg-ink-subtle/50 active:cursor-grabbing"
                style={{
                  left: `${range[0] * 100}%`,
                  width: `${Math.max(4, (range[1] - range[0]) * 100)}%`,
                }}
              />
              <button
                type="button"
                aria-label="Adjust range start"
                onPointerDown={(e) => {
                  e.preventDefault()
                  e.stopPropagation()
                  startDragHandle('left', e.clientX)
                }}
                className="absolute top-1/2 h-5 w-2.5 -translate-x-1/2 -translate-y-1/2 cursor-ew-resize rounded-xs border border-hairline-strong bg-surface-3 shadow-xs hover:bg-primary"
                style={{ left: `${range[0] * 100}%` }}
              />
              <button
                type="button"
                aria-label="Adjust range end"
                onPointerDown={(e) => {
                  e.preventDefault()
                  e.stopPropagation()
                  startDragHandle('right', e.clientX)
                }}
                className="absolute top-1/2 h-5 w-2.5 -translate-x-1/2 -translate-y-1/2 cursor-ew-resize rounded-xs border border-hairline-strong bg-surface-3 shadow-xs hover:bg-primary"
                style={{ left: `${range[1] * 100}%` }}
              />
            </div>
            <button
              type="button"
              title="Reset zoom"
              aria-label="Reset zoom"
              onClick={() => setRange([0, 1])}
              className="inline-flex size-6 shrink-0 cursor-pointer items-center justify-center rounded-md border border-hairline bg-surface-2 text-ink-muted transition-colors hover:border-primary hover:bg-primary hover:text-on-primary"
            >
              <SearchIcon className="size-3.5" />
            </button>
          </div>

          {/* Period breakdown table */}
          <div className="overflow-x-auto pt-1">
            <table className="w-full text-left text-[12px]">
              <thead>
                <tr className="border-b border-hairline text-ink-subtle">
                  <th className="py-1.5 font-medium">Period</th>
                  <th className="py-1.5 font-medium">Range</th>
                  {secondaryLabel ? (
                    <>
                      <th className="py-1.5 text-right font-medium">{primaryLabel}</th>
                      <th className="py-1.5 text-right font-medium">{secondaryLabel}</th>
                      <th className="py-1.5 text-right font-medium">Total</th>
                    </>
                  ) : (
                    <th className="py-1.5 text-right font-medium">Count</th>
                  )}
                </tr>
              </thead>
              <tbody className="divide-y divide-hairline-subtle">
                {summaryRows.map((row) => (
                  <tr
                    key={row.label}
                    className={cn(row.highlight && 'bg-surface-2/60 font-semibold')}
                  >
                    <td className="py-1.5 text-ink">{row.label}</td>
                    <td className="num py-1.5 text-ink-subtle">{row.range}</td>
                    {secondaryLabel ? (
                      <>
                        <td
                          className={cn(
                            'num py-1.5 text-right font-medium',
                            row.highlight ? 'text-[#4ade80]' : 'text-ink',
                          )}
                        >
                          {formatMetric(row.primary)}
                        </td>
                        <td
                          className={cn(
                            'num py-1.5 text-right font-medium',
                            row.highlight ? 'text-[#4ade80]' : 'text-ink',
                          )}
                        >
                          {formatMetric(row.secondary ?? 0)}
                        </td>
                        <td
                          className={cn(
                            'num py-1.5 text-right font-semibold',
                            row.highlight ? 'text-[#4ade80]' : 'text-ink',
                          )}
                        >
                          {formatMetric(row.total)}
                        </td>
                      </>
                    ) : (
                      <td
                        className={cn(
                          'num py-1.5 text-right font-semibold',
                          row.highlight ? 'text-[#38bdf8]' : 'text-ink',
                        )}
                      >
                        {formatMetric(row.total)}
                      </td>
                    )}
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </>
      )}
    </div>
  )
}
