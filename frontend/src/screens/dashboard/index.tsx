import { useQuery } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import { AwardIcon, CalendarClockIcon, CpuIcon, LayersIcon, SendIcon } from 'lucide-react'
import type { ReactNode } from 'react'
import { today } from '@/api/core'
import type { components } from '@/api/generated'
import { http } from '@/api/http'
import { cn } from '@/lib/cn'
import { fmt } from '@/lib/format'

type QuarterStanding = components['schemas']['QuarterStanding']

import { useNow } from '@/lib/now'
import { useRefetchOn } from '@/lib/ws'
import { ErrorNotice, LINK, Page, Panel, Progress, Skeleton, TEXT_TONE, type Tone } from '@/ui/kit'
import { AlphaSandbox } from './alpha-sandbox'
import { GettingStarted } from './getting-started'
import { GoalsAndTiers } from './goals-and-tiers'
import { RunToday } from './run-today'
import { SignalsChart } from './signals-chart'

const DAY_SECONDS = 24 * 60 * 60
const TILE_LINK = cn(LINK, 'whitespace-nowrap')

export function DashboardScreen() {
  const day = useQuery({ queryKey: ['today'], queryFn: () => today.get() })
  useRefetchOn('simulations', ['today'], 10_000)
  const sims = day.data?.simulations

  const quarter = useQuery({
    queryKey: ['quarter'],
    queryFn: () => http.get<QuarterStanding>('/api/quarter'),
    staleTime: 10 * 60 * 1000,
  })

  return (
    <Page>
      {sims ? (
        <Hero name={day.data?.you.fullName} text={sims.headline} />
      ) : (
        !day.isError && (
          <Skeleton className="mx-1 mt-2 h-18 w-2/3" label="Loading today's figures" />
        )
      )}
      <GettingStarted today={day.data} />
      <RunToday today={day.data} />
      {day.isError && <ErrorNotice error={day.error} title="Today's figures could not load" />}

      <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-3 2xl:grid-cols-5">
        <StatTile
          icon={<AwardIcon />}
          label="Submitted Alphas"
          loading={quarter.isPending}
          value={quarter.isError ? '—' : fmt.int(quarter.data?.submitted)}
          tone={quarter.data?.submitted ? 'profit' : 'neutral'}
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
              <>
                {sims.exact ? '' : '~'}
                {fmt.int(sims.remaining)}
                <span className="text-body text-ink-subtle"> / {fmt.int(sims.limit)}</span>
              </>
            )
          }
          extra={
            sims && (
              <Progress
                value={sims.limit ? sims.used / sims.limit : 0}
                label="Simulation quota depletion"
                mark={{
                  at: 1 - sims.resetsInSeconds / DAY_SECONDS,
                  label: `${fmt.pct(1 - sims.resetsInSeconds / DAY_SECONDS, 0)} of the quota day gone`,
                }}
              />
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
          value={sims && fmt.int(sims.used)}
          hint={
            sims && (
              <>
                <span className="num">
                  {fmt.pct(sims.limit ? sims.used / sims.limit : null, 0)}
                </span>{' '}
                of the allowance
              </>
            )
          }
        />
        <StatTile
          icon={<LayersIcon />}
          label="Pyramids Completed"
          loading={quarter.isPending}
          value={quarter.isError ? '—' : fmt.int(quarter.data?.pyramidsFormulated)}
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

      <AlphaSandbox />

      <SignalsChart />

      <GoalsAndTiers submitted={quarter.data?.submitted ?? 0} quarterLabel={quarter.data?.label} />
    </Page>
  )
}

function Hero({ name }: { name?: string | null | undefined; text?: string }) {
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

  return (
    <header className="flex flex-wrap items-center justify-between gap-3 px-1 pt-2 pb-1">
      <h1
        className="text-ink"
        style={{
          fontFamily: "'Balgin', 'Balgin Display', 'Unbounded', 'Syne', sans-serif",
          fontWeight: 800,
          fontSize: 'clamp(1.75rem, 2.6vw, 2.35rem)',
          lineHeight: 1.08,
          letterSpacing: '-0.035em',
        }}
      >
        {name ? `Welcome, ${name}` : 'Welcome'}
      </h1>
      <div className="flex items-center gap-2 rounded-pill border border-hairline bg-surface-1 px-3.5 py-1.5 text-caption text-ink-muted shadow-xs">
        <CalendarClockIcon className="size-3.5 text-primary" aria-hidden />
        <span>{dateLabel}</span>
        <span className="text-ink-tertiary">·</span>
        <span className="num font-medium text-ink">{timeLabel}</span>
      </div>
    </header>
  )
}

function StatTile({
  icon,
  label,
  value,
  hint,
  tone = 'neutral',
  loading,
  extra,
  className = '',
}: {
  icon?: ReactNode
  label: string
  value: ReactNode
  hint?: ReactNode
  tone?: Tone
  loading: boolean
  extra?: ReactNode
  className?: string
}) {
  return (
    <Panel className={className} bodyClassName="flex h-full flex-col justify-between gap-3">
      <div className="flex min-h-5 items-center gap-2">
        {icon && <span className="text-ink-subtle [&_svg]:size-3.5">{icon}</span>}
        <span className="text-caption font-medium uppercase tracking-wide text-ink-subtle">
          {label}
        </span>
      </div>
      {loading ? (
        <div className="flex flex-col gap-2">
          <Skeleton className="h-6 w-28" />
          <Skeleton className="h-4 w-40" />
        </div>
      ) : (
        <div className="flex flex-col gap-2">
          <span className={cn('num text-headline font-semibold leading-none', TEXT_TONE[tone])}>
            {value}
          </span>
          {extra}
          {hint && <span className="text-body-compact text-ink-subtle">{hint}</span>}
        </div>
      )}
    </Panel>
  )
}

function ResetCountdown({ seconds, since }: { seconds: number; since: number }) {
  const now = useNow(1000)
  return <span className="num">{fmt.countdown(seconds - Math.max(0, (now - since) / 1000))}</span>
}
