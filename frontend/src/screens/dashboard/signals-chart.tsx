import { useMemo, useState } from 'react'
import { Panel } from '@/ui/kit'

interface BrainPoint {
  date: string
  pnl: number
  afterCost: number
  sharpe: number
  os?: boolean
}

const BRAIN_SERIES: BrainPoint[] = [
  { date: 'Jan', pnl: 0, afterCost: 0, sharpe: 1.85 },
  { date: 'Feb', pnl: 14500, afterCost: 13200, sharpe: 1.92 },
  { date: 'Mar', pnl: 31200, afterCost: 28400, sharpe: 2.04 },
  { date: 'Apr', pnl: 28900, afterCost: 25600, sharpe: 1.96 },
  { date: 'May', pnl: 49500, afterCost: 44200, sharpe: 2.12 },
  { date: 'Jun', pnl: 68200, afterCost: 61000, sharpe: 2.19 },
  { date: 'Jul', pnl: 74800, afterCost: 66400, sharpe: 2.21 },
  { date: 'Aug', pnl: 93400, afterCost: 83100, sharpe: 2.28 },
  { date: 'Sep', pnl: 108900, afterCost: 96800, sharpe: 2.34, os: true },
  { date: 'Oct', pnl: 129400, afterCost: 115200, sharpe: 2.39, os: true },
  { date: 'Nov', pnl: 146200, afterCost: 130100, sharpe: 2.43, os: true },
  { date: 'Dec', pnl: 168500, afterCost: 149800, sharpe: 2.48, os: true },
]

const fmtK = (v: number) => (v === 0 ? '$0' : `$${Math.round(v / 1000)}k`)

export function SignalsChart() {
  const [hovered, setHovered] = useState<number | null>(null)

  const width = 820
  const height = 220
  const padLeft = 48
  const padRight = 18
  const padTop = 16
  const padBottom = 26
  const plotW = width - padLeft - padRight
  const plotH = height - padTop - padBottom
  const maxVal = 180_000
  const yTicks = [0, 60_000, 120_000, 180_000]

  const { isLine, acLine, coords, osStartX } = useMemo(() => {
    const pts = BRAIN_SERIES.map((p, i) => {
      const x = padLeft + (i / (BRAIN_SERIES.length - 1)) * plotW
      const yPnl = padTop + plotH - (p.pnl / maxVal) * plotH
      const yAc = padTop + plotH - (p.afterCost / maxVal) * plotH
      return { x, yPnl, yAc, point: p }
    })
    const toPath = (pick: (pt: (typeof pts)[number]) => number) =>
      pts.map((pt, i) => `${i === 0 ? 'M' : 'L'} ${pt.x} ${pick(pt)}`).join(' ')
    const osIdx = pts.findIndex((p) => p.point.os)
    return {
      isLine: toPath((p) => p.yPnl),
      acLine: toPath((p) => p.yAc),
      coords: pts,
      osStartX: osIdx >= 0 ? pts[osIdx]!.x : width - padRight,
    }
  }, [plotW, plotH])

  const active = (hovered !== null ? coords[hovered] : coords[coords.length - 1]) ?? coords[0]!

  return (
    <Panel className="flex flex-col gap-3 p-4">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div>
          <h2 className="text-body font-semibold text-ink">Cumulative PnL (BRAIN)</h2>
          <p className="text-caption text-ink-subtle">
            {active.point.date} 2026 ·{' '}
            <span className="num font-medium text-primary">{fmtK(active.point.pnl)}</span>{' '}
            <span className="text-ink-tertiary">/</span>{' '}
            <span className="num text-ink-muted">{fmtK(active.point.afterCost)} after cost</span>{' '}
            <span className="text-ink-tertiary">·</span>{' '}
            <span className="num text-ink-muted">Sharpe {active.point.sharpe.toFixed(2)}</span>
          </p>
        </div>

        <div className="flex flex-wrap items-center gap-4 text-caption text-ink-subtle">
          <span className="inline-flex items-center gap-1.5">
            <span className="h-0.5 w-3.5 rounded-full bg-primary" />
            In-Sample PnL
          </span>
          <span className="inline-flex items-center gap-1.5">
            <span className="h-0.5 w-3.5 rounded-full bg-ink-subtle" />
            After Cost
          </span>
          <span className="inline-flex items-center gap-1.5">
            <span className="size-2.5 rounded-xs bg-surface-3 border border-hairline" />
            Out-of-Sample
          </span>
        </div>
      </div>

      <div className="w-full overflow-hidden rounded-lg border border-hairline bg-surface-2/40 px-2 pt-2 pb-1">
        <svg
          viewBox={`0 0 ${width} ${height}`}
          className="h-52 w-full overflow-visible"
          role="img"
          aria-label="WorldQuant BRAIN Cumulative PnL chart"
        >
          <rect
            x={osStartX}
            y={padTop}
            width={width - padRight - osStartX}
            height={plotH}
            fill="var(--spec-surface-3)"
            fillOpacity={0.45}
          />

          {yTicks.map((tick) => {
            const y = padTop + plotH - (tick / maxVal) * plotH
            return (
              <g key={tick}>
                <line
                  x1={padLeft}
                  y1={y}
                  x2={width - padRight}
                  y2={y}
                  stroke="var(--spec-hairline)"
                />
                <text
                  x={padLeft - 8}
                  y={y + 3}
                  textAnchor="end"
                  className="num fill-ink-subtle text-[10px]"
                >
                  {fmtK(tick)}
                </text>
              </g>
            )
          })}

          <path
            d={acLine}
            fill="none"
            stroke="var(--spec-ink-subtle)"
            strokeWidth={1.75}
            strokeDasharray="4 3"
          />
          <path
            d={isLine}
            fill="none"
            stroke="var(--spec-primary)"
            strokeWidth={2.25}
          />

          <line
            x1={active.x}
            y1={padTop}
            x2={active.x}
            y2={padTop + plotH}
            stroke="var(--spec-hairline-strong)"
          />

          {coords.map((pt, i) => {
            const isActive = active.point.date === pt.point.date
            return (
              <g
                key={pt.point.date}
                onMouseEnter={() => setHovered(i)}
                onMouseLeave={() => setHovered(null)}
                className="cursor-pointer"
              >
                <rect x={pt.x - 24} y={padTop} width={48} height={plotH} fill="transparent" />
                {isActive && (
                  <>
                    <circle cx={pt.x} cy={pt.yAc} r={3.5} fill="var(--spec-ink-subtle)" />
                    <circle
                      cx={pt.x}
                      cy={pt.yPnl}
                      r={4.5}
                      fill="var(--spec-primary)"
                      stroke="var(--spec-canvas)"
                      strokeWidth={1.5}
                    />
                  </>
                )}
                <text
                  x={pt.x}
                  y={height - 6}
                  textAnchor="middle"
                  className="fill-ink-subtle text-[10px]"
                >
                  {pt.point.date}
                </text>
              </g>
            )
          })}
        </svg>
      </div>
    </Panel>
  )
}
