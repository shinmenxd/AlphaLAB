import { AwardIcon } from 'lucide-react'
import { Badge, Panel, Skeleton } from '@/ui/kit'

const LEVEL_TIERS = [
  { id: 'GOLD', label: 'Gold', requirements: '20 Signals · 0 Pyramids', color: '#f59e0b' },
  {
    id: 'EXPERT',
    label: 'Expert',
    requirements: '20 Signals · 10 Pyramids · 0.5 CAP',
    color: '#22c55e',
  },
  {
    id: 'MASTER',
    label: 'Master',
    requirements: '120 Signals · 30 Pyramids · 1.0 CAP',
    color: '#38bdf8',
  },
  {
    id: 'GRANDMASTER',
    label: 'Grandmaster',
    requirements: '220 Signals · 60 Pyramids · 2.0 CAP',
    color: '#f97316',
  },
] as const

export function LevelSection({
  level,
  loading,
}: {
  level?: string | null | undefined
  loading?: boolean | undefined
}) {
  const normalized = (level ?? '')
    .trim()
    .toUpperCase()
    .replace(/[\s_-]+/g, '')
  const current = LEVEL_TIERS.findLast((tier) => normalized.includes(tier.id))

  return (
    <Panel
      title="Level"
      actions={current || level ? <Badge>{current?.label ?? level}</Badge> : undefined}
      bodyClassName="p-0"
    >
      {loading ? (
        <Skeleton className="m-4 h-10" label="Loading Genius level" />
      ) : (
        <ul className="divide-y divide-hairline">
          {LEVEL_TIERS.map((tier) => (
            <li
              key={tier.id}
              aria-current={current?.id === tier.id ? 'step' : undefined}
              className="flex flex-wrap items-center justify-between gap-x-4 gap-y-1 px-4 py-2.5 aria-[current=step]:bg-surface-2"
            >
              <span className="flex items-center gap-2 text-body font-medium">
                <AwardIcon className="size-4" style={{ color: tier.color }} aria-hidden />
                {tier.label}
              </span>
              <span className="text-body-compact text-ink-subtle">{tier.requirements}</span>
            </li>
          ))}
        </ul>
      )}
    </Panel>
  )
}
