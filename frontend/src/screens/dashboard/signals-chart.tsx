import { useQuery } from '@tanstack/react-query'
import { useMemo, useState } from 'react'
import { http } from '@/api/http'
import { fmt } from '@/lib/format'
import { Panel, Skeleton } from '@/ui/kit'

interface SubmissionItem {
  alphaId: string
  name: string
  dateSubmitted: string | null
  region: string
  universe: string
  sharpe: number
  fitness: number
  turnover: number
  returns: number
  afterCostReturn: number
  drawdown: number
}

interface PerformancePoint {
  date: string
  pnl: number
  afterCost: number
}

interface SubmissionPerformanceResponse {
  signedIn: boolean
  submissions: SubmissionItem[]
  series: PerformancePoint[]
}

const fmtK = (v: number) => {
  const abs = Math.abs(v)
  if (abs >= 1_000_000) return `${v < 0 ? '-' : ''}$${(abs / 1_000_000).toFixed(2)}M`
  if (abs >= 1_000) return `${v < 0 ? '-' : ''}$${Math.round(abs / 1_000)}k`
  return `$${Math.round(v)}`
}

export function SignalsChart() {
  const [hovered, setHovered] = useState<number | null>(null)
  const q = useQuery({
    queryKey: ['account', 'submission-performance'],
    queryFn: () => http.get<SubmissionPerformanceResponse>('/api/account/submission-performance'),
    staleTime: 5 * 60 * 1000,
  })

  const series = q.data?.series ?? []
  const submissions = q.data?.submissions ?? []

  const width = 820
  const height = 220
  const padLeft = 56
  const padRight = 18
  const padTop = 16
  const padBottom = 26
  const plotW = width - padLeft - padRight
  const plotH = height - padTop - padBottom

  const { isLine, acLine, coords, yTicks } = useMemo(() => {
    if (series.length < 2) {
      return { isLine: '', acLine: '', coords: [], yTicks: [0] }
    }
    let minVal = 0
    let maxVal = 0
    for (const p of series) {
      minVal = Math.min(minVal, p.pnl, p.afterCost)
      maxVal = Math.max(maxVal, p.pnl, p.afterCost)
    }
    if (maxVal <= minVal) maxVal = minVal + 1000
    const span = maxVal - minVal
    const toY = (val: number) => padTop + plotH - ((val - minVal) / span) * plotH
    const pts = series.map((p, i) => ({
      x: padLeft + (i / (series.length - 1)) * plotW,
      yPnl: toY(p.pnl),
      yAc: toY(p.afterCost),
      point: p,
    }))
    const toPath = (pick: (pt: (typeof pts)[number]) => number) =>
      pts.map((pt, i) => `${i === 0 ? 'M' : 'L'} ${pt.x} ${pick(pt)}`).join(' ')
    const ticks = [minVal, minVal + span * 0.5, maxVal]
    return {
      isLine: toPath((p) => p.yPnl),
      acLine: toPath((p) => p.yAc),
      coords: pts,
      yTicks: ticks,
    }
  }, [series, plotW, plotH])

  const active =
    coords.length > 0
      ? ((hovered !== null ? coords[hovered] : coords[coords.length - 1]) ?? coords[0])
      : null

  return (
    <Panel className="flex flex-col gap-3 p-4">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div>
          <h2 className="text-body font-semibold text-ink">
            5-Year After-Cost Submission Performance
          </h2>
          {active ? (
            <p className="text-caption text-ink-subtle">
              {active.point.date} ·{' '}
              <span className="num font-medium text-primary">
                {fmtK(active.point.afterCost)} after cost
              </span>{' '}
              <span className="text-ink-tertiary">/</span>{' '}
              <span className="num text-ink-muted">{fmtK(active.point.pnl)} gross</span>
            </p>
          ) : (
            <p className="text-caption text-ink-subtle">
              Submission-wise 5-year after-cost performance driving Value Factor (VF) &amp; CAP
            </p>
          )}
        </div>

        <div className="flex flex-wrap items-center gap-4 text-caption text-ink-subtle">
          <span className="inline-flex items-center gap-1.5">
            <span className="h-0.5 w-3.5 rounded-full bg-primary" />
            5Y After-Cost PnL
          </span>
          <span className="inline-flex items-center gap-1.5">
            <span className="h-0.5 w-3.5 rounded-full bg-ink-subtle" />
            Gross PnL
          </span>
        </div>
      </div>

      {q.isPending ? (
        <Skeleton className="h-44" label="Loading 5Y after-cost submission performance" />
      ) : series.length < 2 ? (
        <div className="rounded-lg border border-hairline bg-surface-2/40 p-6 text-center text-caption text-ink-subtle">
          {submissions.length === 0
            ? 'No submitted alphas yet on this BRAIN account. Submit an alpha to track 5-year after-cost VF & CAP performance.'
            : 'PnL recordset unavailable for submitted alphas.'}
        </div>
      ) : (
        <div className="relative w-full overflow-hidden rounded-lg border border-hairline bg-canvas/60">
          <svg
            viewBox={`0 0 ${width} ${height}`}
            className="h-52 w-full select-none"
            onMouseLeave={() => setHovered(null)}
          >
            {yTicks.map((tick, idx) => {
              const minVal = yTicks[0] ?? 0
              const maxVal = yTicks[yTicks.length - 1] ?? 1
              const span = maxVal - minVal || 1
              const y = padTop + plotH - ((tick - minVal) / span) * plotH
              return (
                <g key={idx}>
                  <line
                    x1={padLeft}
                    y1={y}
                    x2={width - padRight}
                    y2={y}
                    stroke="currentColor"
                    className="text-hairline"
                    strokeDasharray="2 3"
                  />
                  <text
                    x={padLeft - 8}
                    y={y + 4}
                    textAnchor="end"
                    className="fill-ink-subtle text-[10px]"
                  >
                    {fmtK(tick)}
                  </text>
                </g>
              )
            })}
            <path d={isLine} fill="none" stroke="currentColor" className="text-ink-subtle" strokeWidth={1.5} strokeDasharray="3 3" />
            <path d={acLine} fill="none" stroke="currentColor" className="text-primary" strokeWidth={2.2} />
            {coords.map((pt, i) => (
              <rect
                key={pt.point.date + i}
                x={pt.x - plotW / Math.max(coords.length * 2, 1)}
                y={padTop}
                width={plotW / Math.max(coords.length, 1)}
                height={plotH}
                fill="transparent"
                onMouseEnter={() => setHovered(i)}
              />
            ))}
            {active && (
              <circle cx={active.x} cy={active.yAc} r={4} className="fill-primary" />
            )}
          </svg>
        </div>
      )}

      {submissions.length > 0 && (
        <div className="grid grid-cols-1 gap-2 sm:grid-cols-2 lg:grid-cols-3">
          {submissions.map((s) => (
            <div
              key={s.alphaId}
              className="flex flex-col gap-1 rounded-lg border border-hairline bg-surface-2/60 p-3 text-caption"
            >
              <div className="flex items-center justify-between gap-2">
                <span className="num font-semibold text-ink">{s.alphaId}</span>
                <span className="text-ink-subtle">
                  {s.region} · {s.universe}
                </span>
              </div>
              <div className="flex flex-wrap items-center gap-x-3 gap-y-0.5 text-ink-muted">
                <span>
                  After-Cost: <strong className="num text-primary">{fmt.pct(s.afterCostReturn)}</strong>
                </span>
                <span>
                  Sharpe: <strong className="num text-ink">{fmt.ratio(s.sharpe)}</strong>
                </span>
                <span>
                  Fitness: <strong className="num text-ink">{fmt.ratio(s.fitness)}</strong>
                </span>
                <span>
                  TO: <strong className="num text-ink">{fmt.pct(s.turnover)}</strong>
                </span>
              </div>
            </div>
          ))}
        </div>
      )}
    </Panel>
  )
}
