import { useMemo, useState } from 'react'
import { compact } from '@/screens/pool/pnl-chart'
import { ActivityRibbon, sampleRibbonPoints } from '@/ui/activity-ribbon'

export const TRAIN_COLOR = 'color-primary'
export const TEST_COLOR = 'color-status-warning'

function underwater(points: { date: string; value: number }[], bookSize: number) {
  let peak = Number.NEGATIVE_INFINITY
  return points.map((p) => {
    peak = Math.max(peak, p.value)
    return { label: p.date, value: ((p.value - peak) / (bookSize / 2)) * 100 }
  })
}

const BOOK = 20_000_000

export function PortfolioChart({
  dates,
  curve,
  label,
}: {
  dates: string[]
  curve: number[]
  testStart?: string | null | undefined
  label: string
}) {
  const [view, setView] = useState<'pnl' | 'drawdown'>('pnl')

  const pnlData = useMemo(() => {
    const zipped = dates.map((date, i) => ({ label: date, value: curve[i] ?? 0 }))
    return sampleRibbonPoints(zipped, 64).map(({ item }) => item)
  }, [dates, curve])

  const ddData = useMemo(() => {
    const raw = underwater(
      dates.map((date, i) => ({ date, value: curve[i] ?? 0 })),
      BOOK,
    )
    return sampleRibbonPoints(raw, 64).map(({ item }) => item)
  }, [dates, curve])

  if (curve.length < 2) return null

  return (
    <div className="flex flex-col gap-3">
      <div className="flex items-center justify-end">
        <div className="inline-flex h-8 items-center rounded-full bg-surface-2 p-[3px] ring-1 ring-hairline">
          <button
            type="button"
            onClick={() => setView('pnl')}
            className={`h-full cursor-pointer rounded-full px-3 text-caption font-medium transition-colors ${
              view === 'pnl' ? 'bg-surface-1 text-ink shadow-xs' : 'text-ink-subtle hover:text-ink'
            }`}
          >
            PnL
          </button>
          <button
            type="button"
            onClick={() => setView('drawdown')}
            className={`h-full cursor-pointer rounded-full px-3 text-caption font-medium transition-colors ${
              view === 'drawdown'
                ? 'bg-surface-1 text-ink shadow-xs'
                : 'text-ink-subtle hover:text-ink'
            }`}
          >
            Drawdown %
          </button>
        </div>
      </div>

      {view === 'pnl' ? (
        <ActivityRibbon
          flat
          label={label}
          height={210}
          color="var(--spec-primary)"
          data={pnlData}
          formatValue={compact}
        />
      ) : (
        <ActivityRibbon
          flat
          label="Underwater Drawdown"
          height={210}
          color="var(--spec-pnl-negative)"
          showDelta={false}
          data={ddData}
          formatValue={(v) => `${v.toFixed(2)}%`}
        />
      )}
    </div>
  )
}

export function ChartLegend({ testStart }: { testStart: string | null }) {
  const swatch = (name: string, text: string) => (
    <span className="flex items-center gap-1.5">
      <span
        className="h-0.5 w-4 rounded-full"
        style={{ background: `var(--${name})` }}
        aria-hidden
      />
      {text}
    </span>
  )
  return (
    <p className="flex flex-wrap items-center gap-4 text-body-compact text-ink-subtle">
      {swatch(TRAIN_COLOR, testStart ? 'Train Period' : 'Combined PnL')}
      {testStart && swatch(TEST_COLOR, 'Test Period')}
      {swatch('color-pnl-negative', 'Drawdown')}
    </p>
  )
}
