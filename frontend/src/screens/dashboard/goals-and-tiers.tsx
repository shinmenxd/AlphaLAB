import { useQuery } from '@tanstack/react-query'
import { TargetIcon } from 'lucide-react'
import { create } from 'zustand'
import { persist } from 'zustand/middleware'
import { http } from '@/api/http'
import { cn } from '@/lib/cn'
import { fmt } from '@/lib/format'
import { Input, Panel, Progress, Segmented } from '@/ui/kit'

type GoalMode = 'quarter' | 'competition'

interface CompetitionItem {
  id: string
  name: string
  status?: string
  ongoing?: boolean
}

const QUARTERS = ['Q1', 'Q2', 'Q3', 'Q4'] as const
const DEFAULT_COMPETITIONS = ['Power Pool', 'GAC', 'SPC', 'IQC'] as const

const useGoalStore = create<{
  mode: GoalMode
  scope: string
  targetAlphas: number
  targetSharpe: string
  setMode: (mode: GoalMode) => void
  setScope: (scope: string) => void
  setTargetAlphas: (targetAlphas: number) => void
  setTargetSharpe: (targetSharpe: string) => void
}>()(
  persist(
    (set) => ({
      mode: 'quarter',
      scope: 'Q4',
      targetAlphas: 30,
      targetSharpe: '2.00',
      setMode: (mode) =>
        set({
          mode,
          scope: mode === 'quarter' ? 'Q4' : 'Power Pool',
        }),
      setScope: (scope) => set({ scope }),
      setTargetAlphas: (targetAlphas) => set({ targetAlphas: Math.max(1, targetAlphas) }),
      setTargetSharpe: (targetSharpe) => set({ targetSharpe }),
    }),
    { name: 'alpha-labs-dashboard-goal' },
  ),
)

export function GoalsAndTiers({
  submitted,
  quarterLabel,
}: {
  submitted: number
  quarterLabel?: string | undefined
}) {
  const {
    mode,
    scope,
    targetAlphas,
    targetSharpe,
    setMode,
    setScope,
    setTargetAlphas,
    setTargetSharpe,
  } = useGoalStore()

  const comps = useQuery({
    queryKey: ['competitions'],
    queryFn: () => http.get<{ competitions: CompetitionItem[] }>('/api/competitions'),
    staleTime: 10 * 60 * 1000,
  })

  const liveCompNames = (comps.data?.competitions ?? []).slice(0, 4).map((c) => c.id)
  const choices =
    mode === 'quarter'
      ? [...QUARTERS]
      : Array.from(new Set([...DEFAULT_COMPETITIONS, ...liveCompNames]))

  const ratio = targetAlphas > 0 ? Math.min(1, submitted / targetAlphas) : 0
  const remaining = Math.max(0, targetAlphas - submitted)

  return (
    <div className="grid grid-cols-1 gap-3">
      <Panel className="flex flex-col gap-3 p-4">
        <div className="flex items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            <TargetIcon className="size-4 text-primary" aria-hidden />
            <h2 className="text-body font-semibold text-ink">Research Goal</h2>
          </div>
          <Segmented
            label="Goal type"
            items={[
              { value: 'quarter', label: 'Quarter-wise' },
              { value: 'competition', label: 'Competition-wise' },
            ]}
            value={mode}
            onChange={(next) => setMode(next as GoalMode)}
          />
        </div>

        <div className="flex flex-wrap gap-1.5">
          {choices.map((item) => (
            <button
              key={item}
              type="button"
              onClick={() => setScope(item)}
              className={cn(
                'rounded-pill border px-2.5 py-1 text-caption font-medium transition-colors',
                scope === item
                  ? 'border-primary bg-primary text-on-primary'
                  : 'border-hairline bg-surface-2 text-ink-muted hover:border-hairline-strong hover:text-ink',
              )}
            >
              {item}
            </button>
          ))}
        </div>

        <div className="grid grid-cols-2 gap-2.5">
          <label className="flex flex-col gap-1 text-caption text-ink-subtle">
            <span>Target Alphas ({scope})</span>
            <Input
              type="number"
              min={1}
              max={500}
              value={targetAlphas}
              onChange={(e) => setTargetAlphas(Number(e.target.value) || 1)}
            />
          </label>
          <label className="flex flex-col gap-1 text-caption text-ink-subtle">
            <span>Target Sharpe</span>
            <Input
              type="text"
              value={targetSharpe}
              onChange={(e) => setTargetSharpe(e.target.value)}
            />
          </label>
        </div>

        <div className="mt-auto flex flex-col gap-1.5 pt-1">
          <div className="flex items-baseline justify-between text-caption">
            <span className="text-ink-muted">
              <span className="num font-semibold text-ink">{fmt.int(submitted)}</span> /{' '}
              <span className="num">{fmt.int(targetAlphas)}</span> alphas ({scope}
              {mode === 'quarter' && quarterLabel ? ` · ${quarterLabel}` : ''})
            </span>
            <span className="num text-ink-subtle">
              {remaining === 0 ? 'Goal reached' : `${fmt.int(remaining)} left`}
            </span>
          </div>
          <Progress value={ratio} label="Research goal progress" />
        </div>
      </Panel>
    </div>
  )
}
