import { useQuery } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import { useMemo, useState } from 'react'
import { http } from '@/api/http'
import { fmt } from '@/lib/format'
import { ActivityRibbon, sampleRibbonPoints } from '@/ui/activity-ribbon'
import AILoader from '@/ui/ai-loader'
import { LINK, Panel } from '@/ui/kit'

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

const fmtCompactMoney = (v: number) => {
  const abs = Math.abs(v)
  if (abs >= 1_000_000) return `${v < 0 ? '-' : ''}$${(abs / 1_000_000).toFixed(2)}M`
  if (abs >= 1_000) return `${v < 0 ? '-' : ''}$${Math.round(abs / 1_000)}k`
  return `$${Math.round(v)}`
}

export function SignalsChart() {
  const [mode, setMode] = useState<'afterCost' | 'gross'>('afterCost')
  const q = useQuery({
    queryKey: ['account', 'submission-performance'],
    queryFn: () => http.get<SubmissionPerformanceResponse>('/api/account/submission-performance'),
    staleTime: 5 * 60 * 1000,
    retry: 2,
    retryDelay: 1200,
  })

  const series = q.data?.series ?? []
  const submissions = q.data?.submissions ?? []

  const ribbonData = useMemo(() => {
    const sampled = sampleRibbonPoints(series, 64)
    return sampled.map(({ item }) => ({
      label: item.date,
      value: mode === 'afterCost' ? item.afterCost : item.pnl,
    }))
  }, [series, mode])

  const topAlphas = useMemo(() => submissions.slice(0, 5), [submissions])

  return (
    <div className="grid grid-cols-1 gap-4 xl:grid-cols-3">
      <Panel
        title="5-Year After-Cost Submission Performance"
        description="Submission-wise performance driving Value Factor (VF) & CAP."
        className="rounded-2xl xl:col-span-2"
        actions={
          <div className="inline-flex h-8 items-center rounded-full bg-surface-2 p-[3px] ring-1 ring-hairline">
            <button
              type="button"
              onClick={() => setMode('afterCost')}
              className={`h-full cursor-pointer rounded-full px-3 text-caption font-medium transition-colors ${
                mode === 'afterCost'
                  ? 'bg-surface-1 text-ink shadow-xs'
                  : 'text-ink-subtle hover:text-ink'
              }`}
            >
              After-Cost PnL
            </button>
            <button
              type="button"
              onClick={() => setMode('gross')}
              className={`h-full cursor-pointer rounded-full px-3 text-caption font-medium transition-colors ${
                mode === 'gross'
                  ? 'bg-surface-1 text-ink shadow-xs'
                  : 'text-ink-subtle hover:text-ink'
              }`}
            >
              Gross PnL
            </button>
          </div>
        }
        bodyClassName="p-4 sm:p-5"
      >
        {q.isPending ? (
          <div className="flex h-52 items-center justify-center rounded-xl border border-hairline bg-surface-2/40">
            <AILoader variant="bar" label="Loading submission PnL" showElapsed />
          </div>
        ) : ribbonData.length < 2 ? (
          <div className="rounded-xl border border-hairline bg-surface-2/40 p-6 text-center text-caption text-ink-subtle">
            {submissions.length === 0
              ? 'No submitted alphas yet on this BRAIN account. Submit an alpha to track 5-year after-cost VF & CAP performance.'
              : 'PnL recordset unavailable for submitted alphas.'}
          </div>
        ) : (
          <ActivityRibbon
            flat
            label={mode === 'afterCost' ? '5Y After-Cost PnL' : '5Y Gross PnL'}
            color={mode === 'afterCost' ? 'var(--spec-primary)' : 'var(--spec-pnl-positive)'}
            height={185}
            data={ribbonData}
            formatValue={fmtCompactMoney}
          />
        )}
      </Panel>

      <Panel
        title="Top Submitted Alphas"
        description="Ranked by 5Y after-cost submission return."
        className="rounded-2xl"
        actions={
          <Link to="/portfolio" className={`${LINK} text-caption font-medium`}>
            View all
          </Link>
        }
        bodyClassName="flex flex-col justify-between gap-2 p-4 sm:p-5"
      >
        {q.isPending ? (
          <div className="flex h-52 items-center justify-center">
            <AILoader variant="dots" label="Loading top alphas" />
          </div>
        ) : topAlphas.length === 0 ? (
          <p className="py-12 text-center text-caption text-ink-subtle">
            No submitted alphas available yet.
          </p>
        ) : (
          <div className="flex flex-col divide-y divide-hairline-subtle">
            {topAlphas.map((s, idx) => (
              <Link
                key={s.alphaId}
                to="/alpha/$alphaId"
                params={{ alphaId: s.alphaId }}
                className="flex items-center justify-between gap-3 py-2.5 transition-colors first:pt-0 last:pb-0 hover:text-ink"
              >
                <div className="flex min-w-0 items-center gap-3">
                  <span className="num w-4 shrink-0 text-caption font-medium text-ink-subtle">
                    {idx + 1}
                  </span>
                  <span className="flex size-8 shrink-0 items-center justify-center rounded-full bg-surface-2 text-[11px] font-semibold text-primary ring-1 ring-hairline">
                    {s.region.slice(0, 3)}
                  </span>
                  <div className="min-w-0">
                    <p className="num truncate text-body font-medium text-ink">
                      {s.name || s.alphaId}
                    </p>
                    <p className="truncate text-caption text-ink-subtle">
                      {s.alphaId} · {s.universe} · Sharpe {fmt.ratio(s.sharpe)}
                    </p>
                  </div>
                </div>
                <span className="num shrink-0 text-body font-semibold text-ink">
                  {fmt.pct(s.afterCostReturn)}
                </span>
              </Link>
            ))}
          </div>
        )}
      </Panel>
    </div>
  )
}
