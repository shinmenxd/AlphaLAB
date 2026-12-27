import { AwardIcon } from 'lucide-react'
import { cn } from '@/lib/cn'
import { Panel, Skeleton } from '@/ui/kit'

const LEVEL_TIERS = [
  {
    id: 'GOLD',
    label: 'Gold',
    signals: '20',
    pyramids: '0',
    cap: null,
    subtitle: '20 Signals · 0 Pyramids',
    textColor: 'var(--tier-gold, #f59e0b)',
    activeBorder: 'color-mix(in oklab, var(--tier-gold, #f59e0b) 55%, transparent)',
    activeBg: 'color-mix(in oklab, var(--tier-gold, #f59e0b) 11%, transparent)',
  },
  {
    id: 'EXPERT',
    label: 'Expert',
    signals: '20',
    pyramids: '10',
    cap: '0.5 CAP',
    subtitle: '20 Signals · 10 Pyramids · 0.5 CAP',
    textColor: 'var(--tier-expert, #22c55e)',
    activeBorder: 'color-mix(in oklab, var(--tier-expert, #22c55e) 55%, transparent)',
    activeBg: 'color-mix(in oklab, var(--tier-expert, #22c55e) 11%, transparent)',
  },
  {
    id: 'MASTER',
    label: 'Master',
    signals: '120',
    pyramids: '30',
    cap: '1.0 CAP',
    subtitle: '120 Signals · 30 Pyramids · 1.0 CAP',
    textColor: 'var(--tier-master, #38bdf8)',
    activeBorder: 'color-mix(in oklab, var(--tier-master, #38bdf8) 55%, transparent)',
    activeBg: 'color-mix(in oklab, var(--tier-master, #38bdf8) 11%, transparent)',
  },
  {
    id: 'GRANDMASTER',
    label: 'Grandmaster',
    signals: '220',
    pyramids: '60',
    cap: '2.0 CAP',
    subtitle: '220 Signals · 60 Pyramids · 2.0 CAP',
    textColor: 'var(--tier-grandmaster, #f97316)',
    activeBorder: 'color-mix(in oklab, var(--tier-grandmaster, #f97316) 55%, transparent)',
    activeBg: 'color-mix(in oklab, var(--tier-grandmaster, #f97316) 11%, transparent)',
  },
] as const

export function LevelSection({
  level,
  loading,
}: {
  level?: string | null | undefined
  loading?: boolean | undefined
}) {
  const normalized = (level ?? '').trim().toUpperCase()
  const matched = LEVEL_TIERS.find((t) => normalized.includes(t.id))
  const description = matched
    ? `Active BRAIN Genius Tier: ${matched.label}`
    : level
      ? `Current account level: ${level}`
      : 'WorldQuant BRAIN Genius progression tiers for your logged-in account.'

  return (
    <Panel
      title="Level"
      description={description}
      className="rounded-2xl"
      bodyClassName="p-4 sm:p-5"
    >
      {loading ? (
        <Skeleton className="h-24 rounded-xl" label="Loading Genius level" />
      ) : (
        <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 xl:grid-cols-4">
          {LEVEL_TIERS.map((tier) => {
            const active = matched?.id === tier.id
            return (
              <div
                key={tier.id}
                data-active={active || undefined}
                style={{
                  borderColor: active ? tier.activeBorder : undefined,
                  backgroundColor: active ? tier.activeBg : undefined,
                }}
                className={cn(
                  'group relative flex flex-col justify-between gap-2.5 rounded-xl border border-hairline bg-surface-2 px-4 py-3.5 transition-all',
                  active ? 'shadow-xs' : 'hover:border-hairline-strong hover:bg-surface-3/65',
                )}
              >
                <div className="flex items-center justify-between gap-2">
                  <span
                    className="flex items-center gap-2 text-[15px] font-semibold tracking-tight"
                    style={{ color: tier.textColor }}
                  >
                    <AwardIcon className="size-4 shrink-0" aria-hidden />
                    {tier.label}
                  </span>
                  {active && (
                    <span
                      className="inline-flex items-center gap-1.5 rounded-full px-2.5 py-0.5 text-[11px] font-semibold tracking-wide uppercase"
                      style={{
                        color: tier.textColor,
                        border: `1px solid ${tier.activeBorder}`,
                        backgroundColor: tier.activeBg,
                      }}
                    >
                      <span
                        className="size-1.5 rounded-full"
                        style={{ backgroundColor: tier.textColor }}
                      />
                      Current
                    </span>
                  )}
                </div>

                <div className="flex flex-wrap items-center gap-x-1.5 gap-y-0.5 text-[11px] whitespace-nowrap text-ink-subtle tabular-nums">
                  <span>
                    <strong className="font-medium text-ink-muted">{tier.signals}</strong> Signals
                  </span>
                  <span className="text-ink-tertiary">·</span>
                  <span>
                    <strong className="font-medium text-ink-muted">{tier.pyramids}</strong> Pyramids
                  </span>
                  {tier.cap && (
                    <>
                      <span className="text-ink-tertiary">·</span>
                      <span className="font-medium text-ink-muted">{tier.cap}</span>
                    </>
                  )}
                </div>
              </div>
            )
          })}
        </div>
      )}
    </Panel>
  )
}
