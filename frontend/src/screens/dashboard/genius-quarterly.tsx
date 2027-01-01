import { AwardIcon } from 'lucide-react'
import { useMemo, useState } from 'react'
import { ALL_TIME } from '@/api/catalog'
import type { components } from '@/api/generated'
import { fmt } from '@/lib/format'
import { ErrorNotice, Panel, Skeleton } from '@/ui/kit'
import { Select } from '@/ui/overlay'

type QuarterStanding = components['schemas']['QuarterStanding']

export interface GeniusMetricsData {
  signedIn: boolean
  userId: string | null
  fullName: string | null
  level: string | null
  geniusLevel: string | null
  consultantEligible: boolean
  valueFactor: number | null
  osmosis: number | null
  combinedAlphaScore: number | null
  combinedSelectedAlpha: number | null
  combinedPowerPoolAlpha: number | null
  communityPoints: number | null
  simulationsYtd: number | null
  submissionsYtd: number | null
  operatorsPerAlpha: number | null
  operatorsUsed: number | null
  fieldsPerAlpha: number | null
  fieldsUsed: number | null
  maxSimulationStreak: number | null
  note: string | null
}

const TIER_COLORS = [
  { label: 'Gold', active: '#ca8a04', muted: 'rgba(234, 179, 8, 0.16)' },
  { label: 'Expert', active: '#16a34a', muted: 'rgba(34, 197, 94, 0.16)' },
  { label: 'Master', active: '#0284c7', muted: 'rgba(14, 165, 233, 0.16)' },
  { label: 'Grandmaster', active: '#ea580c', muted: 'rgba(234, 88, 12, 0.16)' },
] as const

interface TierBarProps {
  label: string
  value: number | null | undefined
  thresholds: [number, number, number]
  maxScale: number
  decimals?: number
  emptyNote?: string
}

function TierProgressLine({
  label,
  value,
  thresholds,
  maxScale,
  decimals = 2,
  emptyNote,
}: TierBarProps) {
  const hasVal = value != null && Number.isFinite(value)
  const v = hasVal ? value : 0
  const [t1, t2, t3] = thresholds
  const segWidths = [
    (t1 / maxScale) * 100,
    ((t2 - t1) / maxScale) * 100,
    ((t3 - t2) / maxScale) * 100,
    ((maxScale - t3) / maxScale) * 100,
  ]
  const clampedPct = Math.min(100, Math.max(0, (v / maxScale) * 100))

  let statusText = ''
  if (hasVal) {
    if (v >= t3) {
      statusText = 'Reached Grandmaster'
    } else if (v >= t2) {
      statusText = `${(t3 - v).toFixed(decimals === 0 ? 0 : 2)} more to Grandmaster`
    } else if (v >= t1) {
      statusText = `${(t2 - v).toFixed(decimals === 0 ? 0 : 2)} more to Master`
    } else {
      statusText = `${(t1 - v).toFixed(decimals === 0 ? 0 : 2)} more to Expert`
    }
  }

  const isRatioScale = maxScale === 1 || maxScale === 2

  return (
    <div className="flex flex-col gap-1.5 py-2.5">
      <div className="flex flex-wrap items-baseline justify-between gap-2">
        <span className="text-[14px] font-medium text-ink">{label}</span>
        {statusText ? (
          <span className="text-caption text-ink-subtle">{statusText}</span>
        ) : (
          !hasVal && emptyNote && <span className="text-caption text-ink-subtle">{emptyNote}</span>
        )}
      </div>

      <div className="num text-xl font-semibold text-ink">
        {hasVal ? (decimals === 0 ? fmt.int(v) : v.toFixed(decimals)) : '—'}
      </div>
      <div className="relative flex h-2.5 w-full overflow-hidden rounded-full bg-surface-2">
        {segWidths.map((w, idx) => {
          const tier = TIER_COLORS[idx]
          if (!tier) return null
          const segStart = idx === 0 ? 0 : idx === 1 ? t1 : idx === 2 ? t2 : t3
          const isReached = hasVal && v > segStart
          return (
            <div
              key={tier.label}
              className="h-full transition-colors"
              style={{
                width: `${w}%`,
                backgroundColor: isReached ? tier.active : tier.muted,
              }}
            />
          )
        })}
        {hasVal && (
          <div
            className="absolute top-1/2 size-3 -translate-x-1/2 -translate-y-1/2 rounded-full border-2 border-white bg-surface-1 shadow-xs"
            style={{ left: `${clampedPct}%` }}
          />
        )}
      </div>
      <div className="relative h-4 text-[11px] text-ink-subtle tabular-nums">
        {isRatioScale && <span className="absolute left-0">0.00</span>}
        <span
          className="absolute -translate-x-1/2"
          style={{ left: `${(t1 / maxScale) * 100}%` }}
        >
          {isRatioScale ? t1.toFixed(2) : t1}
        </span>
        <span
          className="absolute -translate-x-1/2"
          style={{ left: `${(t2 / maxScale) * 100}%` }}
        >
          {isRatioScale ? t2.toFixed(2) : t2}
        </span>
        <span
          className="absolute -translate-x-1/2"
          style={{ left: `${(t3 / maxScale) * 100}%` }}
        >
          {isRatioScale ? t3.toFixed(2) : t3}
        </span>
        {isRatioScale && <span className="absolute right-0">{maxScale.toFixed(2)}</span>}
      </div>
    </div>
  )
}

export function GeniusQuarterly({
  genius,
  loading,
  error,
  quarter,
  quarterNames,
}: {
  genius: GeniusMetricsData | undefined
  loading: boolean
  error: unknown
  quarter: QuarterStanding | undefined
  quarterNames: string[]
}) {
  const defaultQuarter = quarter?.label ?? quarterNames[0] ?? '2027-Q1'
  const [selectedQuarter, setSelectedQuarter] = useState<string>(defaultQuarter)

  const choices = useMemo(() => {
    const set = new Set<string>([defaultQuarter, ...quarterNames.filter((q) => q !== ALL_TIME)])
    return Array.from(set).map((q) => ({ value: q, label: q }))
  }, [defaultQuarter, quarterNames])

  const isCurrentQuarter = selectedQuarter === defaultQuarter
  const displayLevel = genius?.geniusLevel ?? genius?.level ?? 'BRONZE'

  return (
    <div id="genius" className="flex scroll-mt-4 flex-col gap-4">
      {/* Genius level header */}
      <Panel className="rounded-2xl" bodyClassName="flex flex-wrap items-center justify-between gap-4 p-4 sm:p-5">
        <div className="flex items-center gap-3.5">
          <div className="flex size-12 items-center justify-center rounded-xl border border-hairline bg-surface-2 text-ink">
            <AwardIcon className="size-6" aria-hidden />
          </div>
          <div>
            <h2 className="text-base font-semibold text-ink">Genius level: {displayLevel}</h2>
            <p className="text-caption text-ink-subtle">
              Quarter: <span className="font-medium text-ink">{selectedQuarter}</span>
              {isCurrentQuarter && quarter?.end ? ` · Quarter end: ${fmt.date(quarter.end)}` : ''}
            </p>
          </div>
        </div>

        <div className="flex items-center gap-3">
          <Select
            label="Select Genius quarter"
            value={selectedQuarter}
            onChange={(val) => val && setSelectedQuarter(val)}
            items={choices}
          />
        </div>
      </Panel>

      {/* Eligibility Criteria in same line format + Value Factor */}
      <Panel
        title="Eligibility Criteria"
        description={
          isCurrentQuarter && quarter
            ? `${selectedQuarter}, ${fmt.date(quarter.start)} – ${fmt.date(quarter.end)}`
            : `${selectedQuarter} standing`
        }
        actions={
          <div className="flex flex-wrap items-center gap-3 text-caption text-ink-subtle">
            {TIER_COLORS.map((t) => (
              <span key={t.label} className="inline-flex items-center gap-1.5">
                <span
                  className="inline-block h-2.5 w-4 rounded-xs"
                  style={{ backgroundColor: t.active }}
                />
                <span>{t.label}</span>
              </span>
            ))}
          </div>
        }
        className="rounded-2xl"
        bodyClassName="flex flex-col gap-1 p-4 sm:p-5"
      >
        {loading ? (
          <Skeleton className="h-64 rounded-xl" label="Loading Genius eligibility criteria" />
        ) : error ? (
          <ErrorNotice error={error} title="Could not load BRAIN performance metrics" />
        ) : (
          <div className="flex flex-col divide-y divide-hairline-subtle">
            <TierProgressLine
              label="Signals"
              value={isCurrentQuarter ? (quarter?.submitted ?? 0) : null}
              thresholds={[20, 120, 220]}
              maxScale={300}
              decimals={0}
              emptyNote="Historical quarter signal count unavailable offline."
            />
            <TierProgressLine
              label="Pyramids Completed"
              value={isCurrentQuarter ? (quarter?.pyramidsFormulated ?? 0) : null}
              thresholds={[10, 30, 60]}
              maxScale={80}
              decimals={0}
              emptyNote="Historical quarter pyramid count unavailable offline."
            />
            <TierProgressLine
              label="Value Factor"
              value={genius?.valueFactor}
              thresholds={[0.25, 0.5, 0.75]}
              maxScale={1}
              decimals={2}
              emptyNote={
                genius?.consultantEligible
                  ? 'Value Factor unavailable.'
                  : `Consultant tier required (current level: ${displayLevel}).`
              }
            />
            <TierProgressLine
              label="Combined Alpha Performance"
              value={genius?.combinedAlphaScore}
              thresholds={[0.5, 1, 1.5]}
              maxScale={2}
              decimals={2}
              emptyNote="Consultant tier required."
            />
            <TierProgressLine
              label="Combined Selected Alpha Performance"
              value={genius?.combinedSelectedAlpha}
              thresholds={[0.5, 1, 1.5]}
              maxScale={2}
              decimals={2}
              emptyNote="No matching Alphas, refreshed monthly."
            />
            <TierProgressLine
              label="Combined Power Pool Alpha Performance"
              value={genius?.combinedPowerPoolAlpha}
              thresholds={[0.5, 1, 1.5]}
              maxScale={2}
              decimals={2}
              emptyNote="Consultant tier required."
            />
            <TierProgressLine
              label="Combined Osmosis Performance"
              value={genius?.osmosis}
              thresholds={[0.5, 1, 1.5]}
              maxScale={2}
              decimals={2}
              emptyNote="Consultant tier required."
            />
          </div>
        )}
      </Panel>

      {/* Tie breaker criteria */}
      <div id="tie-breaker" className="scroll-mt-4">
        <Panel
          title="Tie breaker criteria"
          description={
            isCurrentQuarter && quarter
              ? `${selectedQuarter}, ${fmt.date(quarter.start)} – ${fmt.date(quarter.end)}`
              : selectedQuarter
          }
          className="rounded-2xl"
          bodyClassName="p-4 sm:p-5"
        >
          <div className="grid grid-cols-2 gap-3 sm:grid-cols-3 lg:grid-cols-6">
            {[
              { label: 'Operators per Alpha', val: genius?.operatorsPerAlpha, dec: 2 },
              { label: 'Operators used', val: genius?.operatorsUsed, dec: 0 },
              { label: 'Fields per Alpha', val: genius?.fieldsPerAlpha, dec: 2 },
              { label: 'Fields used', val: genius?.fieldsUsed, dec: 0 },
              { label: 'Community activity', val: genius?.communityPoints, dec: 2 },
              { label: 'Max simulation streak', val: genius?.maxSimulationStreak, dec: 0 },
            ].map((item) => (
              <div
                key={item.label}
                className="flex flex-col justify-between gap-2 rounded-xl border border-hairline bg-surface-2 px-3.5 py-3"
              >
                <span className="truncate text-caption text-ink-subtle">{item.label}</span>
                <span className="num text-xl font-semibold text-ink">
                  {item.val != null && Number.isFinite(item.val)
                    ? item.dec === 0
                      ? fmt.int(item.val)
                      : item.val.toFixed(item.dec)
                    : '—'}
                </span>
              </div>
            ))}
          </div>
        </Panel>
      </div>
    </div>
  )
}
