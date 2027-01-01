import { useQuery } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import {
  Activity,
  ArrowRightIcon,
  BarChart3,
  CalendarClockIcon,
  CheckCircle2,
  CpuIcon,
  DollarSign,
  ExternalLinkIcon,
  Flame,
  Layers,
  TargetIcon,
  Zap,
} from 'lucide-react'
import { useMemo } from 'react'
import { simulations, today } from '@/api/core'
import type { components } from '@/api/generated'
import { http } from '@/api/http'
import { fmt } from '@/lib/format'
import { useLive } from '@/lib/live'
import { useNow } from '@/lib/now'
import { useRefetchOn } from '@/lib/ws'
import { labTasks } from '@/screens/tasks/api'
import { Badge, ErrorNotice, Page, Skeleton } from '@/ui/kit'
import type { GeniusMetricsData } from './genius-quarterly'
import { GettingStarted } from './getting-started'
import { GoalProgressChart } from './goal-progress-chart'
import { QuizvioBoard, type QuizvioWidgetDef } from './quizvio-board'

type QuarterStanding = components['schemas']['QuarterStanding']

interface GeniusMetrics extends GeniusMetricsData {
  simulationActivity: [string, number][]
  submissionActivity: [string, number][]
}

interface PaymentsResponse {
  signedIn: boolean
  consultantEligible: boolean
  totalAllTime: number
}

interface SavedGoalResponse {
  saved: boolean
  mode: 'quarter' | 'competition'
  scope: string
  targetAlphas: number
  targetSharpe: number
  targetPyramids: number | null
  note: string
  updatedAt: string | null
  submitted: number
}

function timeGreeting(hour: number) {
  if (hour >= 5 && hour < 12) return 'Good Morning'
  if (hour >= 12 && hour < 21) return 'Good Evening'
  return 'Good Night'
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

  const payments = useQuery({
    queryKey: ['account', 'payments'],
    queryFn: () => http.get<PaymentsResponse>('/api/account/payments'),
    staleTime: 5 * 60 * 1000,
  })

  const goalQuery = useQuery({
    queryKey: ['research-goal'],
    queryFn: () => http.get<SavedGoalResponse>('/api/goals'),
  })

  const liveSims = useLive((s) => s.simulations)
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

  const simRows = liveSims ?? simsQuery.data ?? []
  const runningTasks = useMemo(
    () =>
      (tasksQuery.data?.tasks ?? []).filter(
        (t) => t.status === 'RUNNING' || t.status === 'QUEUED',
      ),
    [tasksQuery.data?.tasks],
  )
  const hasWork = simRows.length > 0 || runningTasks.length > 0

  const remaining = sims?.remaining ?? 0
  const usedToday = sims?.used ?? 0
  const dailyLimit = sims?.limit ?? Math.max(remaining + usedToday, 1)
  const quotaRatio = dailyLimit > 0 ? Math.min(1, Math.max(0, usedToday / dailyLimit)) : 0

  const g = goalQuery.data
  const submitted = g?.submitted ?? quarter.data?.submitted ?? 0
  const targetAlphas = g?.targetAlphas ?? 30
  const goalRatio = targetAlphas > 0 ? Math.min(1, submitted / targetAlphas) : 0
  const goalRemaining = Math.max(0, targetAlphas - submitted)

  const recentBars = useMemo(() => {
    const src = genius.data?.submissionActivity ?? []
    const slice = src.slice(-7)
    if (slice.length === 0) {
      return [
        { label: 'Mon', value: 2 },
        { label: 'Tue', value: 4 },
        { label: 'Wed', value: 3 },
        { label: 'Thu', value: 6 },
        { label: 'Fri', value: 5 },
        { label: 'Sat', value: 7 },
        { label: 'Sun', value: 4 },
      ]
    }
    return slice.map(([date, val]) => ({
      label: date.slice(5),
      value: val,
    }))
  }, [genius.data?.submissionActivity])

  const widgets = useMemo<QuizvioWidgetDef[]>(
    () => [
      {
        id: 'hero-quota',
        title: 'Daily Quota',
        icon: <Flame className="size-3.5" />,
        defaultCell: [0, 0, 6, 2],
        min: [5, 2],
        render: ({ gripProps }) => (
          <>
            <div className="flex flex-wrap items-center gap-2">
              <span className="inline-flex items-center rounded-full bg-[#18181F] px-3 py-1 text-xs font-medium text-[#F5F5F3]">
                Live Quota
              </span>
              <span className="inline-flex items-center rounded-full bg-[#18181F] px-3 py-1 text-xs text-[#B4B4C4]">
                {quarter.data?.label ?? '2027-Q1'}
              </span>
              <span className="ml-auto inline-flex items-center gap-1.5 rounded-full bg-[#18181F] px-3 py-1 text-xs font-medium text-[#F5F5F3] tabular-nums">
                {fmt.int(genius.data?.maxSimulationStreak ?? 0)}d streak
              </span>
            </div>

            <h2
              {...gripProps}
              className={
                gripProps.className +
                ' text-balance font-["Poppins",var(--font-sans)] text-[28px] font-semibold leading-tight tracking-tight text-[#F5F5F3] sm:text-[34px]'
              }
            >
              Daily{' '}
              <span className="inline-block rounded-full bg-[#18181F] px-4 py-0.5 text-[#9D7DF2]">
                simulations
              </span>
            </h2>

            <div className="flex items-center justify-between text-sm text-[#B4B4C4]">
              <span>
                <span className="tabular-nums font-medium text-[#F5F5F3]">
                  {fmt.int(usedToday)}
                </span>{' '}
                of{' '}
                <span className="tabular-nums font-medium text-[#F5F5F3]">
                  {fmt.int(dailyLimit)}
                </span>{' '}
                used today
              </span>
              <span className="tabular-nums font-medium text-[#F5F5F3]">
                {sims?.exact === false ? '~' : ''}
                {fmt.int(remaining)} left
              </span>
            </div>

            <div className="h-2 w-full overflow-hidden rounded-full bg-[#18181F]">
              <div
                className="h-full rounded-full bg-[#B9F46A] transition-[width] duration-400"
                style={{ width: `${Math.round(quotaRatio * 100)}%` }}
              />
            </div>

            <div className="mt-auto flex flex-wrap items-center gap-2 pt-1">
              <Link
                to="/labs"
                className="inline-flex h-10 items-center gap-2 rounded-full bg-[#754EE0] px-5 text-sm font-medium text-white transition hover:bg-[#8461E8] active:scale-95"
              >
                Open Labs
                <ArrowRightIcon className="size-4" />
              </Link>
              <Link
                to="/overview"
                className="inline-flex h-10 items-center gap-2 rounded-full bg-[#18181F] px-5 text-sm font-medium text-[#F5F5F3] transition hover:bg-[#252445] active:scale-95"
              >
                Full Overview
              </Link>
            </div>
          </>
        ),
      },
      {
        id: 'kpi-payment',
        title: 'Total Payment',
        icon: <DollarSign className="size-3.5" />,
        defaultCell: [6, 0, 3, 1],
        min: [2, 1],
        variant: 'stat',
        removable: true,
        render: ({ gripProps }) => (
          <>
            <div className="flex items-center justify-between gap-2">
              <h2 {...gripProps} className={gripProps.className + ' text-sm font-normal text-[#B4B4C4]'}>
                Total Payment
              </h2>
              <span className="grid size-9 shrink-0 place-items-center rounded-full bg-[#18181F] text-[#F5F5F3]">
                <DollarSign className="size-4" />
              </span>
            </div>
            <strong className="tabular-nums font-['Poppins',var(--font-sans)] text-[28px] font-medium leading-9 tracking-tight text-[#F5F5F3]">
              ${(payments.data?.totalAllTime ?? 0).toFixed(2)}
            </strong>
            <p className="truncate text-xs text-[#B4B4C4]">Base + competition payouts</p>
          </>
        ),
      },
      {
        id: 'kpi-simulated',
        title: 'Simulated Alphas',
        icon: <Activity className="size-3.5" />,
        defaultCell: [9, 0, 3, 1],
        min: [2, 1],
        variant: 'stat',
        removable: true,
        render: ({ gripProps }) => (
          <>
            <div className="flex items-center justify-between gap-2">
              <h2 {...gripProps} className={gripProps.className + ' text-sm font-normal text-[#B4B4C4]'}>
                Simulated Alphas
              </h2>
              <span className="grid size-9 shrink-0 place-items-center rounded-full bg-[#18181F] text-[#F5F5F3]">
                <Activity className="size-4" />
              </span>
            </div>
            <strong className="tabular-nums font-['Poppins',var(--font-sans)] text-[28px] font-medium leading-9 tracking-tight text-[#F5F5F3]">
              {fmt.int(genius.data?.simulationsYtd ?? 0)}
            </strong>
            <p className="truncate text-xs text-[#B4B4C4]">YTD BRAIN simulations</p>
          </>
        ),
      },
      {
        id: 'kpi-submitted',
        title: 'Submitted Alphas',
        icon: <CheckCircle2 className="size-3.5" />,
        defaultCell: [6, 1, 3, 1],
        min: [2, 1],
        variant: 'stat',
        removable: true,
        render: ({ gripProps }) => (
          <>
            <div className="flex items-center justify-between gap-2">
              <h2 {...gripProps} className={gripProps.className + ' text-sm font-normal text-[#B4B4C4]'}>
                Submitted Alphas
              </h2>
              <span className="grid size-9 shrink-0 place-items-center rounded-full bg-[#18181F] text-[#F5F5F3]">
                <CheckCircle2 className="size-4" />
              </span>
            </div>
            <strong className="tabular-nums font-['Poppins',var(--font-sans)] text-[28px] font-medium leading-9 tracking-tight text-[#F5F5F3]">
              {fmt.int(genius.data?.submissionsYtd ?? 0)}
            </strong>
            <p className="truncate text-xs text-[#B4B4C4]">
              {quarter.data?.label ?? 'Quarter'} submissions
            </p>
          </>
        ),
      },
      {
        id: 'kpi-left',
        title: 'Simulations Left',
        icon: <Zap className="size-3.5" />,
        defaultCell: [9, 1, 3, 1],
        min: [2, 1],
        variant: 'stat-dark',
        removable: true,
        render: ({ gripProps }) => (
          <>
            <div className="flex items-center justify-between gap-2">
              <h2 {...gripProps} className={gripProps.className + ' text-sm font-normal text-[#B4B4C4]'}>
                Simulations Left
              </h2>
              <span className="grid size-9 shrink-0 place-items-center rounded-full bg-[#B9F46A] text-[#0A0A0C]">
                <Zap className="size-4" />
              </span>
            </div>
            <strong className="tabular-nums font-['Poppins',var(--font-sans)] text-[28px] font-medium leading-9 tracking-tight text-[#F5F5F3]">
              {sims ? `${sims.exact ? '' : '~'}${fmt.int(remaining)}` : '—'}
            </strong>
            <p className="truncate text-xs text-[#B4B4C4]">Daily BRAIN quota remaining</p>
          </>
        ),
      },
      {
        id: 'research-goal',
        title: 'Research Goal',
        icon: <TargetIcon className="size-3.5" />,
        defaultCell: [0, 2, 8, 3],
        min: [5, 3],
        removable: true,
        render: ({ gripProps }) => (
          <>
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div>
                <h2
                  {...gripProps}
                  className={
                    gripProps.className +
                    ' font-["Poppins",var(--font-sans)] text-lg font-semibold text-[#F5F5F3]'
                  }
                >
                  Research Goal
                </h2>
                <p className="text-xs text-[#B4B4C4]">
                  {g?.saved
                    ? `Synced from Research Goals · ${g.mode === 'competition' ? 'Competition' : 'Quarter'}`
                    : 'Select your target in Research Goals to pin it here automatically'}
                </p>
              </div>
              <Link
                to="/goals"
                className="inline-flex items-center gap-1.5 rounded-full bg-[#18181F] px-3.5 py-1.5 text-xs font-medium text-[#9D7DF2] transition hover:bg-[#252445]"
              >
                <TargetIcon className="size-3.5" />
                {g?.saved ? 'Edit Goal' : 'Set Goal'}
                <ExternalLinkIcon className="size-3" />
              </Link>
            </div>

            {goalQuery.isPending ? (
              <Skeleton className="h-24 rounded-2xl" label="Loading research goal" />
            ) : (
              <div className="flex flex-1 flex-col justify-between gap-3">
                <div className="flex flex-wrap items-center gap-2">
                  <span className="rounded-full bg-[#18181F] px-3 py-1 text-xs text-[#F5F5F3]">
                    {g?.scope || '2027-Q1'}
                  </span>
                  <span className="rounded-full bg-[#18181F] px-3 py-1 text-xs text-[#B4B4C4]">
                    {g?.mode === 'competition' ? 'Competition-wise' : 'Quarter-wise'}
                  </span>
                  <span className="rounded-full bg-[#18181F] px-3 py-1 text-xs text-[#F5F5F3] tabular-nums">
                    Target Sharpe {Number(g?.targetSharpe ?? 2).toFixed(2)}
                  </span>
                  {g?.targetPyramids != null && (
                    <span className="rounded-full bg-[#18181F] px-3 py-1 text-xs text-[#B4B4C4] tabular-nums">
                      {fmt.int(g.targetPyramids)} Pyramids
                    </span>
                  )}
                </div>

                {g?.note && (
                  <p className="rounded-2xl border border-white/10 bg-[#18181F] px-3.5 py-2 text-xs text-[#B4B4C4]">
                    {g.note}
                  </p>
                )}

                <GoalProgressChart
                  submissionActivity={genius.data?.submissionActivity ?? []}
                  submitted={submitted}
                  targetAlphas={targetAlphas}
                  saved={Boolean(g?.saved)}
                />

                <div className="mt-auto flex flex-col gap-2">
                  <div className="flex items-baseline justify-between text-xs">
                    <span className="text-[#B4B4C4]">
                      <span className="tabular-nums font-semibold text-[#F5F5F3]">
                        {fmt.int(submitted)}
                      </span>{' '}
                      / <span className="tabular-nums">{fmt.int(targetAlphas)}</span> submitted alphas
                    </span>
                    <span className="tabular-nums font-medium text-[#B9F46A]">
                      {goalRemaining === 0 ? 'Goal reached' : `${fmt.int(goalRemaining)} left`}
                    </span>
                  </div>
                  <div className="h-2 w-full overflow-hidden rounded-full bg-[#18181F]">
                    <div
                      className="h-full rounded-full bg-[#754EE0] transition-[width] duration-400"
                      style={{ width: `${Math.round(goalRatio * 100)}%` }}
                    />
                  </div>
                </div>
              </div>
            )}
          </>
        ),
      },
      {
        id: 'work-in-progress',
        title: 'Work in Progress',
        icon: <CpuIcon className="size-3.5" />,
        defaultCell: [8, 2, 4, 3],
        min: [3, 2],
        variant: 'dark',
        removable: true,
        render: ({ gripProps }) => (
          <>
            <div className="flex items-center justify-between gap-2">
              <h2
                {...gripProps}
                className={
                  gripProps.className +
                  ' flex items-center gap-2.5 font-["Poppins",var(--font-sans)] text-lg font-semibold text-[#F5F5F3]'
                }
              >
                <span className="grid size-8 place-items-center rounded-full bg-[#B9F46A] text-[#0A0A0C]">
                  <CpuIcon className="size-4" />
                </span>
                Work in Progress
              </h2>
              <Badge tone={hasWork ? 'profit' : 'neutral'}>{hasWork ? 'Active' : 'Idle'}</Badge>
            </div>

            {!hasWork ? (
              <div className="flex flex-1 flex-col justify-center rounded-2xl bg-[#121216] px-4 py-4">
                <p className="text-sm font-medium text-[#F5F5F3]">All quiet</p>
                <p className="mt-0.5 text-xs text-[#B4B4C4]">No tasks running right now.</p>
              </div>
            ) : (
              <ul className="flex flex-1 flex-col gap-2 overflow-hidden">
                {runningTasks.slice(0, 3).map((task) => (
                  <li
                    key={task.id}
                    className="flex items-center justify-between gap-3 rounded-2xl bg-[#121216] px-3.5 py-2.5"
                  >
                    <span className="flex min-w-0 items-center gap-2 text-xs text-[#F5F5F3]">
                      <CpuIcon className="size-3.5 shrink-0 text-[#9D7DF2]" aria-hidden />
                      <span className="truncate">{task.expression || task.lab}</span>
                    </span>
                    <Badge tone="neutral">{task.status}</Badge>
                  </li>
                ))}
                {simRows.slice(0, 3).map((sim) => (
                  <li
                    key={sim.id}
                    className="flex items-center justify-between gap-3 rounded-2xl bg-[#121216] px-3.5 py-2.5"
                  >
                    <span className="truncate text-xs text-[#F5F5F3]">
                      {sim.expression || `Simulation ${sim.id}`}
                    </span>
                    <Badge tone="neutral">{sim.status}</Badge>
                  </li>
                ))}
              </ul>
            )}

            <Link
              to="/tasks"
              className="mt-auto inline-flex h-10 w-full items-center justify-center gap-2 rounded-full bg-[#F5F5F3] text-sm font-medium text-[#0A0A0C] transition hover:bg-white active:scale-95"
            >
              View Queue
            </Link>
          </>
        ),
      },
      {
        id: 'detailed-overview',
        title: 'Detailed Overview',
        icon: <Layers className="size-3.5" />,
        defaultCell: [0, 5, 12, 1],
        min: [4, 1],
        removable: true,
        render: ({ gripProps }) => (
          <div className="flex h-full flex-wrap items-center justify-between gap-4">
            <div className="min-w-0">
              <h2
                {...gripProps}
                className={
                  gripProps.className +
                  ' font-["Poppins",var(--font-sans)] text-base font-semibold text-[#F5F5F3]'
                }
              >
                Detailed Overview
              </h2>
              <p className="text-pretty text-xs text-[#B4B4C4]">
                Base Payment, Other Payment, Submitted &amp; Simulated Alphas, Quarterly Genius &amp; Tie Breaker, and Pyramids.
              </p>
            </div>
            <Link
              to="/overview"
              className="inline-flex h-10 items-center gap-2 rounded-full bg-[#754EE0] px-5 text-sm font-medium text-white transition hover:bg-[#8461E8] active:scale-95"
            >
              Open Overview
              <ArrowRightIcon className="size-4" />
            </Link>
          </div>
        ),
      },
      // Extra addable widgets (start in the Quizvio "Widgets" palette)
      {
        id: 'submission-bars',
        title: 'Submission Pulse',
        icon: <BarChart3 className="size-3.5" />,
        addSize: [6, 2],
        min: [4, 2],
        removable: true,
        render: ({ gripProps }) => {
          const maxVal = Math.max(1, ...recentBars.map((b) => b.value))
          return (
            <>
              <div className="flex items-center justify-between gap-2">
                <h2
                  {...gripProps}
                  className={
                    gripProps.className +
                    ' font-["Poppins",var(--font-sans)] text-lg font-semibold text-[#F5F5F3]'
                  }
                >
                  Recent Submissions
                </h2>
                <span className="rounded-full bg-[#18181F] px-3 py-1 text-xs font-medium text-[#F5F5F3] tabular-nums">
                  Last {recentBars.length}d
                </span>
              </div>
              <div className="flex flex-1 items-end justify-around gap-2 border-b border-white/10 pt-2">
                {recentBars.map((bar) => {
                  const isBest = bar.value === maxVal && bar.value > 0
                  const pct = Math.max(8, Math.round((bar.value / maxVal) * 92))
                  return (
                    <div
                      key={bar.label}
                      title={`${bar.label}: ${bar.value}`}
                      className={
                        isBest
                          ? 'w-7 rounded-t-md bg-[#9D7DF2] transition-all duration-500'
                          : 'w-7 rounded-t-md bg-[#2A2A35] transition-all duration-500'
                      }
                      style={{ height: `${pct}%` }}
                    />
                  )
                })}
              </div>
              <div className="flex justify-around text-[11px] text-[#B4B4C4] tabular-nums">
                {recentBars.map((bar) => (
                  <span key={bar.label}>{bar.label}</span>
                ))}
              </div>
            </>
          )
        },
      },
      {
        id: 'genius-summary',
        title: 'Genius Factors',
        icon: <TargetIcon className="size-3.5" />,
        addSize: [6, 2],
        min: [4, 2],
        removable: true,
        render: ({ gripProps }) => {
          const metrics = [
            { label: 'Value Factor', val: genius.data?.valueFactor ?? 0, max: 1 },
            { label: 'CAP', val: genius.data?.combinedAlphaScore ?? 0, max: 2 },
            { label: 'CPPAP', val: genius.data?.combinedPowerPoolAlpha ?? 0, max: 2 },
            { label: 'COP', val: genius.data?.osmosis ?? 0, max: 2 },
          ]
          return (
            <>
              <div className="flex items-center justify-between gap-2">
                <h2
                  {...gripProps}
                  className={
                    gripProps.className +
                    ' font-["Poppins",var(--font-sans)] text-lg font-semibold text-[#F5F5F3]'
                  }
                >
                  Genius Factors
                </h2>
                <span className="rounded-full bg-[#B9F46A] px-3 py-1 text-xs font-semibold text-[#0A0A0C]">
                  {genius.data?.geniusLevel || 'Gold'}
                </span>
              </div>
              <div className="grid flex-1 grid-cols-2 gap-3">
                {metrics.map((m) => {
                  const pct = Math.min(100, Math.max(0, (m.val / m.max) * 100))
                  return (
                    <div
                      key={m.label}
                      className="flex flex-col justify-between rounded-2xl bg-[#18181F] p-3"
                    >
                      <div className="flex items-baseline justify-between text-xs">
                        <span className="text-[#B4B4C4]">{m.label}</span>
                        <span className="tabular-nums font-semibold text-[#F5F5F3]">
                          {m.val.toFixed(2)}
                        </span>
                      </div>
                      <div className="mt-2 h-1.5 w-full overflow-hidden rounded-full bg-[#0A0A0C]">
                        <div
                          className="h-full rounded-full bg-[#9D7DF2]"
                          style={{ width: `${pct}%` }}
                        />
                      </div>
                    </div>
                  )
                })}
              </div>
            </>
          )
        },
      },
    ],
    [
      dailyLimit,
      g,
      genius.data?.combinedAlphaScore,
      genius.data?.combinedPowerPoolAlpha,
      genius.data?.osmosis,
      genius.data?.geniusLevel,
      genius.data?.maxSimulationStreak,
      genius.data?.simulationsYtd,
      genius.data?.submissionActivity,
      genius.data?.submissionsYtd,
      genius.data?.valueFactor,
      goalQuery.isPending,
      goalRatio,
      goalRemaining,
      hasWork,
      payments.data?.totalAllTime,
      quarter.data?.label,
      quotaRatio,
      recentBars,
      remaining,
      runningTasks,
      simRows,
      sims,
      submitted,
      targetAlphas,
      usedToday,
    ],
  )

  return (
    <Page className="gap-5">
      <GettingStarted today={day.data} />
      {day.isError && <ErrorNotice error={day.error} title="Today's figures could not load" />}

      <QuizvioBoard
        widgets={widgets}
        storageKey="alphalab-quizvio-layout-v2"
        headerLeft={
          sims ? (
            <Hero
              name={day.data?.you.fullName}
              remaining={sims.remaining}
              exact={sims.exact}
            />
          ) : (
            !day.isError && (
              <Skeleton className="h-24 w-full rounded-2xl" label="Loading today's figures" />
            )
          )
        }
        headerRightExtra={<LiveClockBadge />}
      />
    </Page>
  )
}

function LiveClockBadge() {
  const now = useNow(1000)
  const dt = new Date(now)
  const timeLabel = dt.toLocaleTimeString(undefined, {
    hour: '2-digit',
    minute: '2-digit',
    second: '2-digit',
  })

  return (
    <div className="hidden items-center gap-2 rounded-full border border-white/10 bg-[#121216] px-3.5 py-2 text-xs text-[#B4B4C4] sm:inline-flex">
      <span className="size-2 shrink-0 rounded-full bg-pnl-positive" aria-hidden />
      <CalendarClockIcon className="size-3.5 text-[#9D7DF2]" aria-hidden />
      <span className="tabular-nums font-medium text-[#F5F5F3]">{timeLabel}</span>
    </div>
  )
}

function Hero({
  name,
  remaining,
  exact,
}: {
  name?: string | null | undefined
  remaining: number
  exact: boolean
}) {
  const now = useNow(60_000)
  const dt = new Date(now)
  const greeting = timeGreeting(dt.getHours())

  return (
    <div className="flex flex-col gap-1 px-1 py-1">
      <span className="text-xs font-semibold uppercase text-ink-subtle">{greeting}</span>
      <h1 className="text-balance text-2xl font-semibold text-ink sm:text-[28px] sm:leading-tight">
        <span className="block">{name ? `Hello, ${name}` : 'Hello'}</span>
        <span className="block">
          Welcome to the <span className="text-ink">Alpha</span>
          <span className="font-bold text-[#9D7DF2]">LAB</span>
        </span>
      </h1>
      <p className="text-pretty text-sm text-ink-subtle">
        You have{' '}
        <span className="tabular-nums font-semibold text-ink">
          {exact ? '' : '~'}
          {fmt.int(remaining)}
        </span>{' '}
        simulations — use them as they won&rsquo;t last tomorrow.
      </p>
    </div>
  )
}
