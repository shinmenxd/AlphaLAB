import { useQuery } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import {
  ActivityIcon,
  ArrowUpRightIcon,
  AwardIcon,
  CalendarClockIcon,
  CpuIcon,
  LayersIcon,
  SendIcon,
} from 'lucide-react'
import { type ReactNode, useMemo, useState } from 'react'
import { catalog } from '@/api/catalog'
import { simulations, today } from '@/api/core'
import type { components } from '@/api/generated'
import { http } from '@/api/http'
import type { CatalogSyncProgress } from '@/api/types'
import { cn } from '@/lib/cn'
import { fmt } from '@/lib/format'
import { useLive } from '@/lib/live'
import { useNow } from '@/lib/now'
import { useRefetchOn } from '@/lib/ws'
import { PyramidsScreen } from '@/screens/pyramids'
import { labTasks } from '@/screens/tasks/api'
import { ActivityRibbon, type ActivityRibbonPoint } from '@/ui/activity-ribbon'
import AILoader from '@/ui/ai-loader'
import {
  Badge,
  Button,
  ErrorNotice,
  LINK,
  Page,
  Panel,
  Progress,
  Segmented,
  Skeleton,
  TEXT_TONE,
  type Tone,
} from '@/ui/kit'
import { NumberTicker } from '@/ui/number-ticker'
import { GettingStarted } from './getting-started'
import { LevelSection } from './level-section'

type QuarterStanding = components['schemas']['QuarterStanding']

interface GeniusMetrics {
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
  simulationActivity: [string, number][]
  submissionActivity: [string, number][]
  note: string | null
}

const DAY_SECONDS = 24 * 60 * 60
const TILE_LINK = cn(LINK, 'whitespace-nowrap')

function datedSeries(
  records: [string, number][] | undefined,
  endDate: string | undefined,
): ActivityRibbonPoint[] {
  const byDate = new Map<string, number>()
  for (const [date, count] of records ?? []) {
    const day = date.slice(0, 10)
    if (Number.isFinite(Date.parse(day)) && Number.isFinite(count) && count >= 0) {
      byDate.set(day, count)
    }
  }
  if (byDate.size === 0) return []

  const today = new Date().toISOString().slice(0, 10)
  const endDay = endDate && endDate < today ? endDate : today
  const end = Date.parse(endDay)
  if (!Number.isFinite(end)) return []

  return Array.from({ length: 45 }, (_, index) => {
    const label = new Date(end - (44 - index) * 86400_000).toISOString().slice(0, 10)
    return { label, value: byDate.get(label) ?? 0 }
  })
}

function ActivityChart({
  title,
  unit,
  color,
  data,
  loading,
}: {
  title: string
  unit: string
  color: string
  data: ActivityRibbonPoint[]
  loading: boolean
}) {
  const preference = `alphalab.chart.${unit}`
  const [variant, setVariant] = useState<'line' | 'bar'>(() =>
    localStorage.getItem(preference) === 'bar' ? 'bar' : 'line',
  )
  return (
    <Panel
      title={title}
      description="Daily counts · 45 days"
      actions={
        <Segmented
          label={`${title} chart type`}
          value={variant}
          items={[
            { value: 'line', label: 'Line' },
            { value: 'bar', label: 'Bar' },
          ]}
          onChange={(next) => {
            setVariant(next)
            localStorage.setItem(preference, next)
          }}
        />
      }
      className="min-w-0 rounded-xl"
    >
      {loading ? (
        <Skeleton className="h-48" label={`Loading ${title.toLowerCase()}`} />
      ) : data.length > 0 ? (
        <ActivityRibbon
          flat
          variant={variant}
          rounded={false}
          label={title}
          unit={unit}
          color={color}
          height={126}
          data={data}
        />
      ) : (
        <p className="flex min-h-44 items-center justify-center text-sm text-ink-subtle">
          Activity history is unavailable.
        </p>
      )}
    </Panel>
  )
}

export function DashboardScreen() {
  const day = useQuery({ queryKey: ['today'], queryFn: () => today.get() })
  useRefetchOn('simulations', ['today'], 10_000)
  const sims = day.data?.simulations

  const quarter = useQuery({
    queryKey: ['quarter'],
    queryFn: () => http.get<QuarterStanding>('/api/quarter'),
    staleTime: 10 * 60 * 1000,
  })

  const genius = useQuery({
    queryKey: ['account', 'genius'],
    queryFn: () => http.get<GeniusMetrics>('/api/account/genius'),
    staleTime: 5 * 60 * 1000,
  })

  const simActivityRibbon = useMemo(
    () => datedSeries(genius.data?.simulationActivity, quarter.data?.end),
    [genius.data?.simulationActivity, quarter.data?.end],
  )
  const subActivityRibbon = useMemo(
    () => datedSeries(genius.data?.submissionActivity, quarter.data?.end),
    [genius.data?.submissionActivity, quarter.data?.end],
  )

  const submittedCount = quarter.data?.submitted
  const pyramidsFormulated = quarter.data?.pyramidsFormulated
  const quotaPctLeft =
    sims && sims.limit > 0 ? Math.max(0, Math.round((sims.remaining / sims.limit) * 100)) : null
  const quotaPctUsed =
    sims && sims.limit > 0 ? Math.min(100, Math.round((sims.used / sims.limit) * 100)) : null

  return (
    <Page className="gap-4 lg:gap-5">
      {sims ? (
        <Hero name={day.data?.you.fullName} text={sims.headline} />
      ) : (
        !day.isError && (
          <Skeleton className="mx-1 mt-2 h-18 w-2/3 rounded-xl" label="Loading today's figures" />
        )
      )}
      <GettingStarted today={day.data} />
      <section aria-label="BRAIN activity" className="grid gap-4 lg:grid-cols-2">
        <ActivityChart
          title="Simulation activity"
          unit="sims"
          color="var(--spec-primary)"
          data={simActivityRibbon}
          loading={genius.isPending}
        />
        <ActivityChart
          title="Submission activity"
          unit="alphas"
          color="var(--spec-pnl-positive)"
          data={subActivityRibbon}
          loading={genius.isPending}
        />
      </section>
      <LevelSection
        level={genius.data?.geniusLevel ?? genius.data?.level}
        loading={genius.isPending}
      />
      <WorkInFlight />
      {day.isError && <ErrorNotice error={day.error} title="Today's figures could not load" />}

      <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 sm:gap-4 xl:grid-cols-4">
        <StatTile
          icon={<AwardIcon />}
          label="Submitted Alphas"
          loading={quarter.isPending}
          value={
            quarter.isError || submittedCount == null ? (
              '—'
            ) : (
              <NumberTicker value={submittedCount} delay={0.05} />
            )
          }
          tone={submittedCount ? 'profit' : 'neutral'}
          badge={
            !quarter.isError && (
              <DeltaPill
                variant={submittedCount && submittedCount > 0 ? 'positive' : 'neutral'}
                icon={Boolean(submittedCount && submittedCount > 0)}
              >
                {quarter.data?.label ?? 'Quarter'}
              </DeltaPill>
            )
          }
          hint={
            <>
              {quarter.isError
                ? 'The count could not load.'
                : `Submitted in ${quarter.data?.label ?? 'this quarter'}`}
              {' · '}
              <Link
                to="/tasks"
                search={{ view: 'submittable' }}
                hash="submission-order"
                className={TILE_LINK}
              >
                Submission Order
              </Link>
            </>
          }
        />

        <StatTile
          icon={<CpuIcon />}
          label="Simulations Left Today"
          loading={!sims}
          value={
            sims && (
              <span className="inline-flex items-baseline gap-1">
                <span>
                  {sims.exact ? '' : '~'}
                  <NumberTicker value={sims.remaining} delay={0.08} />
                </span>
                <span className="text-sm font-normal text-ink-subtle">/ {fmt.int(sims.limit)}</span>
              </span>
            )
          }
          badge={
            quotaPctLeft != null && (
              <DeltaPill variant={quotaPctLeft > 25 ? 'positive' : 'warn'}>
                {quotaPctLeft}% left
              </DeltaPill>
            )
          }
          extra={
            sims && (
              <div className="pt-1">
                <Progress
                  value={sims.limit ? sims.used / sims.limit : 0}
                  label="Simulation quota depletion"
                  mark={{
                    at: 1 - sims.resetsInSeconds / DAY_SECONDS,
                    label: `${fmt.pct(1 - sims.resetsInSeconds / DAY_SECONDS, 0)} of the quota day gone`,
                  }}
                />
              </div>
            )
          }
          hint={
            sims && (
              <>
                Resets in{' '}
                <ResetCountdown seconds={sims.resetsInSeconds} since={day.dataUpdatedAt} />
                {sims.exact ? '' : ' · estimate until the first result today'}
              </>
            )
          }
        />

        <StatTile
          icon={<SendIcon />}
          label="Sent Today"
          loading={!sims}
          value={sims && <NumberTicker value={sims.used} delay={0.11} />}
          badge={
            quotaPctUsed != null && (
              <DeltaPill variant={quotaPctUsed > 0 ? 'accent' : 'neutral'}>
                {quotaPctUsed}% used
              </DeltaPill>
            )
          }
          hint={
            sims && (
              <>
                <span className="num">
                  {fmt.pct(sims.limit ? sims.used / sims.limit : null, 0)}
                </span>{' '}
                of the 5,000 daily allowance
              </>
            )
          }
        />

        <StatTile
          icon={<LayersIcon />}
          label="Pyramids Completed"
          loading={quarter.isPending}
          value={
            quarter.isError || pyramidsFormulated == null ? (
              '—'
            ) : (
              <NumberTicker value={pyramidsFormulated} delay={0.14} />
            )
          }
          tone={pyramidsFormulated && pyramidsFormulated > 0 ? 'profit' : 'neutral'}
          badge={
            !quarter.isError &&
            quarter.data && (
              <DeltaPill variant={quarter.data.pyramidsStarted > 0 ? 'positive' : 'neutral'}>
                {fmt.int(quarter.data.pyramidsStarted)} started
              </DeltaPill>
            )
          }
          hint={
            <>
              {quarter.isError ? (
                'The count could not load.'
              ) : (
                <>
                  <span className="num">{fmt.int(quarter.data?.alphasPerPyramid)}</span> submitted
                  Alphas complete one
                  {quarter.data?.pyramidsStarted ? (
                    <>
                      {' · '}
                      <span className="num">{fmt.int(quarter.data.pyramidsStarted)}</span> started
                    </>
                  ) : null}
                </>
              )}
              {' · '}
              <Link to="/pyramids" className={TILE_LINK}>
                Pyramids
              </Link>
            </>
          }
        />
      </div>

      <Panel
        title={`BRAIN Genius & Performance${genius.data?.geniusLevel ? ` · ${genius.data.geniusLevel}` : genius.data?.level ? ` · ${genius.data.level}` : ''}`}
        description={
          genius.data?.note ??
          'Live WorldQuant BRAIN Value Factor, Osmosis, Combined Scores, and Community Points for the logged-in account.'
        }
        className="rounded-2xl"
        bodyClassName="flex flex-col gap-5 p-4 sm:p-5"
      >
        {genius.isPending ? (
          <Skeleton className="h-32 rounded-xl" label="Loading account metrics" />
        ) : genius.isError ? (
          <ErrorNotice error={genius.error} title="Could not load BRAIN performance metrics" />
        ) : (
          <>
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-3 2xl:grid-cols-6">
              <GeniusKpiCard
                label="Value Factor"
                value={genius.data?.valueFactor}
                decimals={2}
                hint={
                  genius.data?.consultantEligible
                    ? 'Live BRAIN Value Factor'
                    : `Level: ${genius.data?.level ?? 'BRONZE'}`
                }
              />
              <GeniusKpiCard
                label="Osmosis"
                value={genius.data?.osmosis}
                decimals={2}
                hint="Combined Osmosis Performance"
              />
              <GeniusKpiCard
                label="Combined Alpha Score"
                value={genius.data?.combinedAlphaScore}
                decimals={2}
                hint="Combined Alpha Performance"
              />
              <GeniusKpiCard
                label="Combined Selected Alpha"
                value={genius.data?.combinedSelectedAlpha}
                decimals={2}
                hint="Refreshed monthly"
              />
              <GeniusKpiCard
                label="Combined Power Pool Alpha"
                value={genius.data?.combinedPowerPoolAlpha}
                decimals={2}
                hint="Combined Power Pool Performance"
              />
              <GeniusKpiCard
                label="Community Points"
                value={genius.data?.communityPoints}
                decimals={2}
                hint={
                  genius.data?.simulationsYtd != null
                    ? `${fmt.int(genius.data.simulationsYtd)} sims · ${fmt.int(genius.data.submissionsYtd ?? 0)} submitted`
                    : 'Community activity'
                }
              />
            </div>

            <div>
              <h3 className="mb-2.5 text-xs font-medium tracking-wider text-ink-subtle uppercase">
                Tie Breaker Criteria
              </h3>
              <div className="grid grid-cols-2 gap-3 sm:grid-cols-3 lg:grid-cols-6">
                <GeniusKpiCard
                  label="Operators per Alpha"
                  value={genius.data?.operatorsPerAlpha}
                  decimals={2}
                />
                <GeniusKpiCard
                  label="Operators used"
                  value={genius.data?.operatorsUsed}
                  decimals={0}
                />
                <GeniusKpiCard
                  label="Fields per Alpha"
                  value={genius.data?.fieldsPerAlpha}
                  decimals={2}
                />
                <GeniusKpiCard label="Fields used" value={genius.data?.fieldsUsed} decimals={0} />
                <GeniusKpiCard
                  label="Community activity"
                  value={genius.data?.communityPoints}
                  decimals={2}
                />
                <GeniusKpiCard
                  label="Max simulation streak"
                  value={genius.data?.maxSimulationStreak}
                  decimals={0}
                />
              </div>
            </div>
          </>
        )}
      </Panel>

      <PyramidsScreen />
    </Page>
  )
}

function WorkInFlight() {
  const [showDetails, setShowDetails] = useState(false)
  const liveSims = useLive((s) => s.simulations)
  const liveSync = useLive((s) => s.sync)
  const simsQuery = useQuery({
    queryKey: ['simulations', 'active'],
    queryFn: () => simulations.active(),
    enabled: liveSims === null,
    refetchInterval: 4000,
  })
  const tasksQuery = useQuery({
    queryKey: ['lab-tasks'],
    queryFn: labTasks.list,
    refetchInterval: 5000,
  })
  const syncProgress = useQuery({
    queryKey: ['catalog', 'sync-progress'],
    queryFn: () => http.get<CatalogSyncProgress | { status: 'IDLE' }>('/api/catalog/sync-progress'),
    refetchInterval: 2500,
  })
  const scopes = useQuery({ queryKey: ['catalog', 'scopes'], queryFn: catalog.scopes })

  const simRows = liveSims ?? simsQuery.data ?? []
  const runningSlots = simRows.filter((s) => s.status === 'RUNNING').length
  const queuedSims = simRows.filter((s) => s.status !== 'RUNNING').length
  const runningTasks = (tasksQuery.data?.tasks ?? []).filter(
    (t) => t.status === 'RUNNING' || t.status === 'QUEUED',
  )
  const sp = syncProgress.data?.status === 'IDLE' ? undefined : syncProgress.data
  const syncing = sp?.status === 'RUNNING' || liveSync?.status === 'RUNNING'
  const syncedMarketsCount = scopes.data?.length ?? 0

  return (
    <Panel
      title="Work in Flight"
      description="Live simulations, background research tasks, and catalog syncs currently active."
      className="rounded-2xl"
      actions={
        <div className="flex flex-wrap items-center gap-2">
          <Badge
            tone={runningSlots > 0 || runningTasks.length > 0 || syncing ? 'profit' : 'neutral'}
          >
            {runningSlots > 0 || runningTasks.length > 0 || syncing ? 'Active' : 'Idle'}
          </Badge>
          <Button
            size="sm"
            variant="secondary"
            aria-expanded={showDetails}
            aria-controls="work-in-flight-details"
            onClick={() => setShowDetails((open) => !open)}
          >
            {showDetails ? 'Less details' : 'More details'}
          </Button>
        </div>
      }
      bodyClassName="grid grid-cols-1 gap-3 p-4 sm:grid-cols-3 sm:p-5"
    >
      <div className="flex flex-col justify-between gap-2 rounded-xl border border-hairline bg-surface-2 px-3.5 py-3">
        <div className="flex items-center justify-between gap-2 text-caption font-medium text-ink-subtle">
          <span>BRAIN Simulations</span>
          <ActivityIcon className="size-3.5 text-primary" aria-hidden />
        </div>
        <div className="flex items-baseline gap-2">
          <span className="num text-xl font-semibold text-ink">{fmt.int(runningSlots)}</span>
          <span className="text-caption text-ink-subtle">
            running · <span className="num text-ink">{fmt.int(queuedSims)}</span> queued
          </span>
        </div>
        <Link to="/matrix" className={cn(TILE_LINK, 'w-fit text-[11px]')}>
          Inspect slots
        </Link>
      </div>

      <div className="flex flex-col justify-between gap-2 rounded-xl border border-hairline bg-surface-2 px-3.5 py-3">
        <div className="flex items-center justify-between gap-2 text-caption font-medium text-ink-subtle">
          <span>Lab Tasks</span>
          <CpuIcon className="size-3.5 text-primary" aria-hidden />
        </div>
        {runningTasks.length > 0 ? (
          <div className="flex flex-col gap-1">
            <AILoader
              variant="dots"
              label={`${runningTasks.length} ${runningTasks.length === 1 ? 'task' : 'tasks'} in queue`}
              showElapsed
            />
            <span className="truncate text-[11px] text-ink-subtle">
              {runningTasks[0]?.expression ?? runningTasks[0]?.lab ?? 'Running task'}
            </span>
          </div>
        ) : (
          <div className="flex items-baseline gap-2">
            <span className="num text-xl font-semibold text-ink">0</span>
            <span className="text-caption text-ink-subtle">tasks running</span>
          </div>
        )}
        <Link to="/tasks" className={cn(TILE_LINK, 'w-fit text-[11px]')}>
          Open Tasks
        </Link>
      </div>

      <div className="flex flex-col justify-between gap-2 rounded-xl border border-hairline bg-surface-2 px-3.5 py-3">
        <div className="flex items-center justify-between gap-2 text-caption font-medium text-ink-subtle">
          <span>Catalog &amp; Alpha Sync</span>
          <LayersIcon className="size-3.5 text-primary" aria-hidden />
        </div>
        {syncing && sp ? (
          <div className="flex flex-col gap-1.5">
            <AILoader
              variant="bar"
              label={`Syncing ${sp.currentMarket ?? 'catalog'}`}
              showElapsed
            />
            <span className="num text-[11px] text-ink-subtle">
              {sp.doneMarkets}/{sp.totalMarkets} markets · {sp.percent}%
              {sp.etaSeconds != null ? ` · ETA ~${fmt.duration(sp.etaSeconds)}` : ''}
            </span>
          </div>
        ) : (
          <div className="flex items-baseline gap-2">
            <span className="num text-xl font-semibold text-ink">
              {fmt.int(syncedMarketsCount)}
            </span>
            <span className="text-caption text-ink-subtle">markets synced</span>
          </div>
        )}
        <Link to="/sync" className={cn(TILE_LINK, 'w-fit text-[11px]')}>
          Open Sync
        </Link>
      </div>
      {showDetails && (
        <div
          id="work-in-flight-details"
          className="grid gap-3 rounded-xl border border-hairline p-3 sm:col-span-3 sm:grid-cols-3"
        >
          <section className="min-w-0">
            <h3 className="font-medium text-ink">Simulation queue</h3>
            <p className="text-caption text-ink-subtle">
              {runningSlots} running · {queuedSims} queued
            </p>
            {simRows.length > 0 && (
              <ul className="mt-1 max-h-40 space-y-1 overflow-y-auto text-caption text-ink-subtle">
                {simRows.map((simulation) => (
                  <li key={simulation.id} className="break-words">
                    {simulation.status} · {simulation.expression || `Simulation ${simulation.id}`}
                  </li>
                ))}
              </ul>
            )}
          </section>
          <section className="min-w-0">
            <h3 className="font-medium text-ink">Laboratory tasks</h3>
            {runningTasks.length ? (
              <ul className="space-y-1 text-caption text-ink-subtle">
                {runningTasks.map((task) => (
                  <li key={task.id} className="break-words">
                    {task.status} · {task.expression || task.lab}
                  </li>
                ))}
              </ul>
            ) : (
              <p className="text-caption text-ink-subtle">No running or queued tasks</p>
            )}
          </section>
          <section className="min-w-0 text-caption text-ink-subtle">
            <h3 className="font-medium text-ink">Catalog sync</h3>
            {sp ? (
              <>
                <p>
                  {sp.status} · {sp.doneMarkets}/{sp.totalMarkets} markets
                  {sp.currentMarket ? ` · ${sp.currentMarket}` : ''}
                </p>
                {sp.currentDataset && <p className="break-words">Dataset {sp.currentDataset}</p>}
                {Boolean(sp.marketDatasetsTotal) && (
                  <p>
                    {sp.marketDatasetsDone ?? 0}/{sp.marketDatasetsTotal} datasets ·{' '}
                    {fmt.int(sp.marketFieldsFetched ?? 0)} fields fetched
                  </p>
                )}
                {sp.error && <p className="break-words text-pnl-negative-text">{sp.error}</p>}
              </>
            ) : (
              <p>No catalog sync in this session</p>
            )}
          </section>
        </div>
      )}
    </Panel>
  )
}

function Hero({ name, text }: { name?: string | null | undefined; text?: string }) {
  const now = useNow(1000)
  const dt = new Date(now)
  const dateLabel = dt.toLocaleDateString(undefined, {
    weekday: 'short',
    month: 'short',
    day: 'numeric',
    year: 'numeric',
  })
  const timeLabel = dt.toLocaleTimeString(undefined, {
    hour: '2-digit',
    minute: '2-digit',
    second: '2-digit',
  })
  const cleanText = (text ?? '')
    .replace(/\s*on the pure[- ]?rust engine\.?/gi, '')
    .replace(/\s*Pure[- ]?Rust Axum backend active\.?/gi, '')
    .trim()

  return (
    <header className="flex flex-wrap items-center justify-between gap-4 rounded-xl border border-hairline bg-surface-1 px-5 py-4">
      <div className="flex flex-col gap-1">
        <h1 className="text-balance text-2xl font-semibold text-ink sm:text-[28px] sm:leading-tight">
          {name ? `Welcome, ${name}` : 'Welcome'}
        </h1>
        <p className="text-pretty text-sm text-ink-subtle">
          {cleanText ||
            'WorldQuant BRAIN quarter standing · Live simulation quota & Genius metrics'}
        </p>
      </div>
      <div className="flex items-center gap-2.5 rounded-full border border-hairline bg-surface-1 px-3.5 py-1.5 text-caption text-ink-muted shadow-xs">
        <span className="size-2 shrink-0 rounded-full bg-pnl-positive" aria-hidden />
        <CalendarClockIcon className="size-3.5 text-primary" aria-hidden />
        <span>{dateLabel}</span>
        <span className="text-ink-tertiary">·</span>
        <span className="num font-medium text-ink">{timeLabel}</span>
      </div>
    </header>
  )
}

function DeltaPill({
  children,
  variant = 'neutral',
  icon = false,
}: {
  children: ReactNode
  variant?: 'positive' | 'warn' | 'accent' | 'neutral'
  icon?: boolean
}) {
  const styles: Record<'positive' | 'warn' | 'accent' | 'neutral', string> = {
    positive: 'border-pnl-positive-edge bg-pnl-positive-tint text-pnl-positive-text',
    warn: 'border-status-warning-edge bg-status-warning-tint text-status-warning',
    accent: 'border-primary/35 bg-primary-subtle text-ink',
    neutral: 'border-hairline bg-surface-2 text-ink-subtle',
  }
  return (
    <span
      className={cn(
        'inline-flex shrink-0 items-center gap-1 rounded-full border px-2 py-0.5 text-[11px] font-medium tabular-nums',
        styles[variant],
      )}
    >
      {icon && <ArrowUpRightIcon className="size-3 shrink-0" aria-hidden />}
      {children}
    </span>
  )
}

function StatTile({
  icon,
  label,
  value,
  badge,
  hint,
  tone = 'neutral',
  loading,
  extra,
  className = '',
}: {
  icon?: ReactNode
  label: string
  value: ReactNode
  badge?: ReactNode
  hint?: ReactNode
  tone?: Tone
  loading: boolean
  extra?: ReactNode
  className?: string
}) {
  return (
    <Panel
      className={cn('rounded-2xl transition-colors hover:border-hairline-strong', className)}
      bodyClassName="flex h-full flex-col justify-between gap-3 p-4 sm:p-5"
    >
      <div className="flex min-h-5 items-center justify-between gap-2">
        <span className="text-[13px] font-medium text-ink-subtle">{label}</span>
        {icon && <span className="text-ink-subtle [&_svg]:size-3.5">{icon}</span>}
      </div>
      {loading ? (
        <div className="flex flex-col gap-2.5">
          <Skeleton className="h-7 w-28 rounded-md" />
          <Skeleton className="h-8 w-full rounded-md" />
          <Skeleton className="h-3.5 w-36 rounded-md" />
        </div>
      ) : (
        <div className="flex flex-col gap-2.5">
          <div className="flex flex-wrap items-center justify-between gap-x-2 gap-y-1.5">
            <span
              className={cn(
                'num text-2xl font-semibold tracking-tight leading-none',
                TEXT_TONE[tone],
              )}
            >
              {value}
            </span>
            {badge}
          </div>
          {extra}
          {hint && <span className="text-caption leading-snug text-ink-subtle">{hint}</span>}
        </div>
      )}
    </Panel>
  )
}

function GeniusKpiCard({
  label,
  value,
  decimals,
  hint,
}: {
  label: string
  value: number | null | undefined
  decimals: number
  hint?: ReactNode
}) {
  const hasValue = value != null && Number.isFinite(value)

  return (
    <div className="flex min-w-0 flex-col justify-between gap-1.5 rounded-xl border border-hairline bg-surface-2 px-3.5 py-3 transition-colors hover:border-hairline-strong hover:bg-surface-3/65">
      <span className="truncate text-caption font-medium text-ink-subtle">{label}</span>
      <span className="num text-xl font-semibold tracking-tight leading-none text-ink">
        {hasValue ? <NumberTicker value={value} decimalPlaces={decimals} /> : '—'}
      </span>
      {hint && <span className="truncate text-[11px] text-ink-subtle">{hint}</span>}
    </div>
  )
}

function ResetCountdown({ seconds, since }: { seconds: number; since: number }) {
  const now = useNow(1000)
  return <span className="num">{fmt.countdown(seconds - Math.max(0, (now - since) / 1000))}</span>
}
