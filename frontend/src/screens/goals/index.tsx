import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { CheckIcon, PencilIcon, SaveIcon, TargetIcon, TrophyIcon } from 'lucide-react'
import { useEffect, useMemo, useRef, useState } from 'react'
import { ALL_TIME, catalog } from '@/api/catalog'
import { competitions } from '@/api/core'
import type { components } from '@/api/generated'
import { http } from '@/api/http'
import { cn } from '@/lib/cn'
import { DASH, fmt } from '@/lib/format'
import {
  Badge,
  Button,
  Empty,
  ErrorNotice,
  Input,
  Metric,
  Page,
  PageHeader,
  Panel,
  Progress,
  Segmented,
  Skeleton,
} from '@/ui/kit'

type QuarterStanding = components['schemas']['QuarterStanding']

type GoalMode = 'quarter' | 'competition'

interface SavedGoalResponse {
  saved: boolean
  mode: GoalMode
  scope: string
  targetAlphas: number
  targetSharpe: number
  targetPyramids: number | null
  note: string
  updatedAt: string | null
  submitted: number
}

const DEFAULT_COMPETITIONS = ['Power Pool', 'GAC', 'SPC', 'IQC'] as const

const DAY_MS = 86_400_000
const daysLeft = (iso: string | null | undefined) =>
  iso ? Math.max(0, Math.ceil((new Date(iso).getTime() - Date.now()) / DAY_MS)) : null

export function ResearchGoalsScreen() {
  const queryClient = useQueryClient()

  const quarter = useQuery({
    queryKey: ['quarter'],
    queryFn: () => http.get<QuarterStanding>('/api/quarter'),
    staleTime: 5 * 60 * 1000,
  })

  const pyramids = useQuery({
    queryKey: ['catalog', 'pyramids', null],
    queryFn: () => catalog.pyramids(null),
    staleTime: 5 * 60 * 1000,
  })

  const comps = useQuery({
    queryKey: ['competitions'],
    queryFn: () => competitions.list(),
    staleTime: 5 * 60 * 1000,
  })

  const goalQuery = useQuery({
    queryKey: ['research-goal'],
    queryFn: () => http.get<SavedGoalResponse>('/api/goals'),
  })

  const [editing, setEditing] = useState(false)
  const [mode, setMode] = useState<GoalMode>('quarter')
  const [scope, setScope] = useState('')
  const [targetAlphas, setTargetAlphas] = useState<number>(30)
  const [targetSharpe, setTargetSharpe] = useState<string>('2.00')
  const [targetPyramids, setTargetPyramids] = useState<string>('10')
  const [note, setNote] = useState<string>('')

  const quarterNames = useMemo(() => {
    const names = (pyramids.data?.quarters ?? [])
      .map((q) => q.name)
      .filter((n) => Boolean(n) && n !== ALL_TIME)
    if (quarter.data?.label && !names.includes(quarter.data.label)) {
      names.unshift(quarter.data.label)
    }
    return names.length > 0 ? names : ['2026-Q4']
  }, [pyramids.data?.quarters, quarter.data?.label])

  const liveCompetitions = comps.data?.competitions ?? []
  const ongoingCompetitions = useMemo(
    () => liveCompetitions.filter((c) => c.ongoing),
    [liveCompetitions],
  )
  const competitionScopes = useMemo(() => {
    const liveIds = ongoingCompetitions.map((c) => c.name || c.id).filter(Boolean)
    return Array.from(new Set([...liveIds, ...DEFAULT_COMPETITIONS]))
  }, [ongoingCompetitions])

  useEffect(() => {
    const g = goalQuery.data
    if (!g) return
    setMode(g.mode === 'competition' ? 'competition' : 'quarter')
    setScope(g.scope || quarter.data?.label || quarterNames[0] || '2026-Q4')
    setTargetAlphas(g.targetAlphas || 30)
    setTargetSharpe(String(g.targetSharpe ?? 2.0))
    setTargetPyramids(g.targetPyramids != null ? String(g.targetPyramids) : '')
    setNote(g.note ?? '')
    if (!g.saved) setEditing(true)
  }, [goalQuery.data, quarter.data?.label, quarterNames])

  const saveMutation = useMutation({
    mutationFn: (payload: {
      mode: GoalMode
      scope: string
      targetAlphas: number
      targetSharpe: number
      targetPyramids: number | null
      note: string
    }) => http.post<SavedGoalResponse>('/api/goals', payload),
    onSuccess: (saved) => {
      queryClient.setQueryData(['research-goal'], saved)
      setEditing(false)
    },
  })

  const choices = mode === 'quarter' ? quarterNames : competitionScopes
  const activeScope = scope || choices[0] || ''
  const savedGoal = goalQuery.data
  const showForm = editing || !savedGoal?.saved

  const selectMode = (nextMode: GoalMode) => {
    setMode(nextMode)
    setScope(
      nextMode === 'quarter'
        ? (quarter.data?.label ?? quarterNames[0] ?? '2026-Q4')
        : (competitionScopes[0] ?? 'Power Pool'),
    )
  }

  const pickCompetitionGoal = (compName: string) => {
    setMode('competition')
    setScope(compName)
    setEditing(true)
    setTimeout(() => {
      goalPanelRef.current?.scrollIntoView({ behavior: 'smooth', block: 'end' })
    }, 60)
  }

  const handleSave = (e: React.FormEvent) => {
    e.preventDefault()
    const sharpeNum = Number.parseFloat(targetSharpe)
    const pyrNum = Number.parseInt(targetPyramids, 10)
    saveMutation.mutate({
      mode,
      scope: activeScope,
      targetAlphas: Math.max(1, targetAlphas || 1),
      targetSharpe: Number.isFinite(sharpeNum) ? sharpeNum : 2.0,
      targetPyramids: Number.isFinite(pyrNum) && pyrNum > 0 ? pyrNum : null,
      note: note.trim(),
    })
  }

  const progressSubmitted = savedGoal?.submitted ?? quarter.data?.submitted ?? 0
  const progressTarget = savedGoal?.targetAlphas ?? targetAlphas
  const progressRatio = progressTarget > 0 ? Math.min(1, progressSubmitted / progressTarget) : 0
  const remainingAlphas = Math.max(0, progressTarget - progressSubmitted)
  const goalPanelRef = useRef<HTMLDivElement>(null)

  return (
    <Page>
      <PageHeader
        title="Research Goals"
        description="Track the active BRAIN quarter and live competitions, then save and edit your research target."
      />

      <div className="grid grid-cols-1 gap-4 lg:grid-cols-2">
        <Panel
          title={`Current Quarter${quarter.data?.label ? ` · ${quarter.data.label}` : ''}`}
          description={
            quarter.data
              ? `${fmt.date(quarter.data.start)} – ${fmt.date(quarter.data.end)}`
              : 'Fetching active quarter from BRAIN...'
          }
          actions={
            quarter.data && (
              <Button
                size="sm"
                variant="secondary"
                onClick={() => {
                  setMode('quarter')
                  setScope(quarter.data.label)
                  setEditing(true)
                }}
              >
                Target {quarter.data.label}
              </Button>
            )
          }
        >
          {quarter.isPending ? (
            <Skeleton className="h-24" label="Loading quarter standing" />
          ) : quarter.isError ? (
            <ErrorNotice error={quarter.error} title="Could not load current quarter" />
          ) : (
            <div className="grid grid-cols-2 gap-3 sm:grid-cols-3">
              <Metric
                boxed
                label="Submitted in Quarter"
                value={fmt.int(quarter.data.submitted)}
                tone={quarter.data.submitted > 0 ? 'profit' : 'neutral'}
              />
              <Metric
                boxed
                label="Pyramids Formulated"
                value={fmt.int(quarter.data.pyramidsFormulated)}
              />
              <Metric
                boxed
                label="Pyramids Started"
                value={fmt.int(quarter.data.pyramidsStarted)}
              />
            </div>
          )}
        </Panel>

        <Panel
          title="Live BRAIN Competitions"
          description="Fetched from your authenticated WorldQuant BRAIN account. Select any competition as your goal."
        >
          {comps.isPending ? (
            <Skeleton className="h-24" label="Fetching competitions from BRAIN" />
          ) : comps.isError ? (
            <ErrorNotice error={comps.error} title="Could not load competitions" />
          ) : liveCompetitions.length === 0 ? (
            <Empty icon={<TrophyIcon />} title="No competitions returned">
              Sign in or sync your BRAIN account to inspect active competitions.
            </Empty>
          ) : (
            <div className="flex max-h-56 flex-col gap-2 overflow-y-auto pr-1">
              {(ongoingCompetitions.length > 0 ? ongoingCompetitions : liveCompetitions).map(
                (c) => {
                  const left = daysLeft(c.endDate)
                  const label = c.name || c.id
                  const selected =
                    savedGoal?.saved &&
                    savedGoal.mode === 'competition' &&
                    savedGoal.scope === label
                  return (
                    <div
                      key={c.id}
                      className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-hairline bg-surface-1 px-3 py-2"
                    >
                      <div className="min-w-0 flex-1">
                        <div className="flex flex-wrap items-center gap-2">
                          <span className="truncate text-body-compact font-medium text-ink">
                            {label}
                          </span>
                          <Badge tone={c.enrolled ? 'profit' : 'neutral'}>
                            {c.enrolled ? 'Enrolled' : c.ongoing ? 'Open' : 'Ended'}
                          </Badge>
                        </div>
                        <p className="mt-0.5 text-caption text-ink-subtle">
                          {left != null ? `${fmt.int(left)} days left` : fmt.date(c.endDate)}
                          {c.standing?.rank ? ` · Rank #${fmt.int(c.standing.rank)}` : ''}
                          {c.standing?.alphas != null
                            ? ` · ${fmt.int(c.standing.alphas)} alphas`
                            : ''}
                        </p>
                      </div>
                      <Button
                        size="sm"
                        variant={selected ? 'primary' : 'ghost'}
                        onClick={() => pickCompetitionGoal(label)}
                      >
                        {selected ? (
                          <>
                            <CheckIcon className="size-3.5" /> Selected
                          </>
                        ) : (
                          'Select Goal'
                        )}
                      </Button>
                    </div>
                  )
                },
              )}
            </div>
          )}
        </Panel>
      </div>

      <div ref={goalPanelRef}>
        <Panel
          title="Research Goal"
          description={
            showForm
              ? 'Choose a Quarter or Competition, set your target metrics, and save your goal.'
              : `Saved goal for ${savedGoal?.scope ?? activeScope}.`
          }
          actions={
            !showForm &&
            savedGoal?.saved && (
              <Button size="sm" variant="secondary" onClick={() => setEditing(true)}>
                <PencilIcon className="size-3.5" />
                Edit Goal
              </Button>
            )
          }
        >
          {goalQuery.isPending ? (
            <Skeleton className="h-40" label="Loading saved research goal" />
          ) : showForm ? (
            <form onSubmit={handleSave} className="flex flex-col gap-4">
              <div className="flex flex-wrap items-center justify-between gap-3">
                <div className="flex items-center gap-2 text-body font-medium text-ink">
                  <TargetIcon className="size-4 text-primary" aria-hidden />
                  <span>Select Goal Scope</span>
                </div>
                <Segmented
                  label="Goal type"
                  items={[
                    { value: 'quarter', label: 'Quarter' },
                    { value: 'competition', label: 'Competition' },
                  ]}
                  value={mode}
                  onChange={(next) => selectMode(next as GoalMode)}
                />
              </div>

              <div className="flex flex-wrap gap-2">
                {choices.map((item) => (
                  <button
                    key={item}
                    type="button"
                    onClick={() => setScope(item)}
                    className={cn(
                      'cursor-pointer rounded-pill border px-3 py-1 text-caption font-medium transition-colors',
                      activeScope === item
                        ? 'border-primary bg-primary text-on-primary'
                        : 'border-hairline bg-surface-2 text-ink-muted hover:border-hairline-strong hover:text-ink',
                    )}
                  >
                    {item}
                  </button>
                ))}
              </div>

              <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
                <label className="flex flex-col gap-1 text-caption text-ink-subtle">
                  <span>Target Alphas ({activeScope})</span>
                  <Input
                    type="number"
                    min={1}
                    max={1000}
                    value={targetAlphas}
                    onChange={(e) => setTargetAlphas(Number(e.currentTarget.value) || 1)}
                  />
                </label>
                <label className="flex flex-col gap-1 text-caption text-ink-subtle">
                  <span>Target Sharpe</span>
                  <Input
                    type="text"
                    value={targetSharpe}
                    onChange={(e) => setTargetSharpe(e.currentTarget.value)}
                  />
                </label>
                <label className="flex flex-col gap-1 text-caption text-ink-subtle">
                  <span>Target Pyramids (optional)</span>
                  <Input
                    type="number"
                    min={0}
                    max={200}
                    placeholder="e.g. 10"
                    value={targetPyramids}
                    onChange={(e) => setTargetPyramids(e.currentTarget.value)}
                  />
                </label>
              </div>

              <label className="flex flex-col gap-1 text-caption text-ink-subtle">
                <span>Research Focus / Notes (optional)</span>
                <Input
                  type="text"
                  placeholder="e.g. Focus on CHN/USA Analyst & Model datasets with Sharpe >= 2.0"
                  value={note}
                  onChange={(e) => setNote(e.currentTarget.value)}
                />
              </label>

              {saveMutation.isError && (
                <ErrorNotice error={saveMutation.error} title="Could not save research goal" />
              )}

              <div className="flex flex-wrap items-center justify-end gap-2">
                {savedGoal?.saved && (
                  <Button type="button" variant="ghost" onClick={() => setEditing(false)}>
                    Cancel
                  </Button>
                )}
                <Button type="submit" variant="primary" loading={saveMutation.isPending}>
                  <SaveIcon className="size-4" />
                  Save Goal
                </Button>
              </div>
            </form>
          ) : (
            <div className="flex flex-col gap-4">
              <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-4">
                <Metric
                  boxed
                  label={savedGoal?.mode === 'competition' ? 'Competition Goal' : 'Quarter Goal'}
                  value={savedGoal?.scope ?? activeScope}
                />
                <Metric
                  boxed
                  label="Submitted / Target Alphas"
                  value={`${fmt.int(progressSubmitted)} / ${fmt.int(progressTarget)}`}
                  tone={remainingAlphas === 0 ? 'profit' : 'neutral'}
                />
                <Metric
                  boxed
                  label="Target Sharpe"
                  value={savedGoal?.targetSharpe != null ? fmt.ratio(savedGoal.targetSharpe) : DASH}
                />
                <Metric
                  boxed
                  label="Target Pyramids"
                  value={
                    savedGoal?.targetPyramids != null
                      ? `${fmt.int(quarter.data?.pyramidsFormulated ?? 0)} / ${fmt.int(savedGoal.targetPyramids)}`
                      : DASH
                  }
                />
              </div>

              <div className="flex flex-col gap-1.5">
                <div className="flex items-baseline justify-between text-caption">
                  <span className="text-ink-muted">
                    <span className="num font-semibold text-ink">{fmt.int(progressSubmitted)}</span>{' '}
                    / <span className="num">{fmt.int(progressTarget)}</span> alphas (
                    {savedGoal?.scope})
                  </span>
                  <span className="num text-ink-subtle">
                    {remainingAlphas === 0
                      ? 'Goal reached'
                      : `${fmt.int(remainingAlphas)} alphas remaining`}
                  </span>
                </div>
                <Progress value={progressRatio} label="Saved research goal progress" />
              </div>

              {savedGoal?.note && (
                <p className="rounded-md border border-hairline bg-surface-1 px-3 py-2 text-body-compact text-ink-muted">
                  {savedGoal.note}
                </p>
              )}

              {savedGoal?.updatedAt && (
                <p className="text-caption text-ink-subtle">
                  Saved {fmt.date(savedGoal.updatedAt)} · Click Edit Goal above to update anytime.
                </p>
              )}
            </div>
          )}
        </Panel>
      </div>
    </Page>
  )
}
