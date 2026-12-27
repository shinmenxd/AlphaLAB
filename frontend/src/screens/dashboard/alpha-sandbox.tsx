import { useMutation } from '@tanstack/react-query'
import {
  CheckCircle2Icon,
  CopyIcon,
  FlaskConicalIcon,
  SearchIcon,
  SparklesIcon,
} from 'lucide-react'
import { useMemo, useState } from 'react'
import { toast } from 'sonner'
import { http } from '@/api/http'
import { Button, Input, Panel } from '@/ui/kit'

interface AlphaIdea {
  id: string
  theme: string
  title: string
  expression: string
  rationale: string
  tags: string[]
}

const ALPHA_IDEAS: AlphaIdea[] = [
  {
    id: 'mom-vol',
    theme: 'Momentum',
    title: 'Risk-Adjusted 5D/21D Momentum',
    expression:
      'group_neutralize(ts_rank(ts_delta(close, 5), 21) / ts_std_dev(returns, 21), subindustry)',
    rationale: 'Normalizes short-term price velocity by realized volatility within subindustries.',
    tags: ['momentum', 'volatility', 'power pool', 'subindustry'],
  },
  {
    id: 'vol-z',
    theme: 'Volume',
    title: 'Volume Surge × Return Z-Score',
    expression: 'rank(ts_mean(volume, 5) / ts_mean(volume, 60)) * ts_zscore(returns, 10)',
    rationale: 'Captures institutional participation when abnormal volume confirms price drift.',
    tags: ['volume', 'liquidity', 'momentum'],
  },
  {
    id: 'rev-vwap',
    theme: 'Mean Reversion',
    title: 'Intraday VWAP Dislocation Reversion',
    expression: 'group_neutralize(-ts_zscore((close - vwap) / close, 10), industry)',
    rationale: 'Fades short-horizon overextension relative to daily VWAP inside each industry.',
    tags: ['reversion', 'vwap', 'mean reversion'],
  },
  {
    id: 'low-vol',
    theme: 'Volatility',
    title: 'Idiosyncratic Low-Volatility Rank',
    expression: 'group_neutralize(-ts_std_dev(returns, 60), sector)',
    rationale: 'Exploits the low-volatility anomaly with sector-neutral exposure.',
    tags: ['volatility', 'defensive', 'sector'],
  },
  {
    id: 'amihud',
    theme: 'Liquidity',
    title: 'Amihud Illiquidity Spread',
    expression: 'rank(ts_mean(abs(returns) / (volume * close + 1e-6), 20))',
    rationale: 'Captures illiquidity premium across liquid universe constituents.',
    tags: ['liquidity', 'microstructure', 'volume'],
  },
  {
    id: 'trend-persist',
    theme: 'Trend',
    title: 'Smoothed Return Persistence',
    expression: 'ts_decay_linear(rank(ts_sum(returns, 20)), 10)',
    rationale: 'Linearly decays medium-horizon return rank to keep turnover low for Power Pool.',
    tags: ['trend', 'momentum', 'low turnover', 'power pool'],
  },
]

const QUICK_TOPICS = ['All', 'Momentum', 'Volatility', 'Volume', 'Mean Reversion', 'Power Pool']

export function AlphaSandbox() {
  const [query, setQuery] = useState('')
  const [selectedExpr, setSelectedExpr] = useState(ALPHA_IDEAS[0]?.expression ?? '')
  const [validationMsg, setValidationMsg] = useState<string | null>(null)
  const [aiReply, setAiReply] = useState<string | null>(null)

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase()
    if (!q || q === 'all') return ALPHA_IDEAS
    return ALPHA_IDEAS.filter(
      (item) =>
        item.title.toLowerCase().includes(q) ||
        item.theme.toLowerCase().includes(q) ||
        item.expression.toLowerCase().includes(q) ||
        item.tags.some((t) => t.includes(q)),
    )
  }, [query])

  const validate = useMutation({
    mutationFn: (expression: string) =>
      http.post<{ valid: boolean; length?: number; error?: string }>('/api/validate', {
        expression,
      }),
    onSuccess: (res) => {
      if (res.valid) {
        setValidationMsg(`Valid FastExpr (${res.length ?? 0} chars)`)
        toast.success('FastExpr syntax is valid')
      } else {
        setValidationMsg(res.error ?? 'Invalid FastExpr')
        toast.error(res.error ?? 'Invalid FastExpr')
      }
    },
  })

  const recommend = useMutation({
    mutationFn: (topic: string) =>
      http.post<{ reply: string }>('/api/chat', {
        text: `Suggest 2 concise WorldQuant BRAIN FastExpr alpha formulas for theme: "${topic || 'momentum & volatility'}". Keep it short.`,
      }),
    onSuccess: (res) => {
      setAiReply(res.reply)
    },
    onError: () => {
      toast.error('Could not fetch AI recommendation')
    },
  })

  return (
    <Panel className="flex flex-col gap-4 p-4">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex items-center gap-2.5">
          <span className="flex size-8 items-center justify-center rounded-lg border border-hairline bg-surface-2 text-primary">
            <FlaskConicalIcon className="size-4" aria-hidden />
          </span>
          <div>
            <h2 className="text-body font-semibold text-ink">Alpha Sandbox</h2>
            <p className="text-caption text-ink-subtle">
              Search themes, test FastExpr ideas, and get Gemini recommendations
            </p>
          </div>
        </div>
        <div className="flex flex-wrap items-center gap-1.5">
          {QUICK_TOPICS.map((t) => (
            <button
              key={t}
              type="button"
              onClick={() => setQuery(t === 'All' ? '' : t)}
              className="rounded-pill border border-hairline bg-surface-2 px-2.5 py-1 text-[11px] text-ink-muted transition-colors hover:border-hairline-strong hover:text-ink"
            >
              {t}
            </button>
          ))}
        </div>
      </div>

      <div className="flex flex-wrap items-center gap-2">
        <div className="relative min-w-60 flex-1">
          <SearchIcon
            className="pointer-events-none absolute top-1/2 left-3 size-3.5 -translate-y-1/2 text-ink-subtle"
            aria-hidden
          />
          <Input
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder="Search alpha ideas (e.g. momentum, volatility, vwap, power pool)..."
            className="pl-8"
          />
        </div>
        <Button
          size="sm"
          variant="primary"
          loading={recommend.isPending}
          onClick={() => recommend.mutate(query.trim() || 'Power Pool low-turnover alpha')}
        >
          <SparklesIcon className="size-3.5" aria-hidden />
          Recommend Idea
        </Button>
      </div>

      <div className="grid grid-cols-1 gap-2 md:grid-cols-2">
        {filtered.map((item) => (
          <button
            type="button"
            key={item.id}
            onClick={() => {
              setSelectedExpr(item.expression)
              setValidationMsg(null)
            }}
            className="w-full cursor-pointer rounded-lg border border-hairline bg-surface-2/60 p-3 text-left transition-all hover:border-hairline-strong hover:bg-surface-2"
          >
            <div className="flex items-center justify-between gap-2">
              <span className="text-body-compact font-semibold text-ink">{item.title}</span>
              <span className="rounded-pill border border-hairline px-2 py-0.5 text-[10px] text-primary">
                {item.theme}
              </span>
            </div>
            <code className="num mt-1.5 block truncate text-[11px] text-ink-muted">
              {item.expression}
            </code>
            <p className="mt-1 text-[11px] text-ink-subtle">{item.rationale}</p>
          </button>
        ))}
      </div>

      <div className="flex flex-col gap-2 rounded-lg border border-hairline bg-surface-2/40 p-3">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <span className="text-caption font-medium text-ink-muted">Sandbox Expression</span>
          <div className="flex items-center gap-2">
            {validationMsg && (
              <span className="inline-flex items-center gap-1 text-caption text-pnl-positive">
                <CheckCircle2Icon className="size-3.5" aria-hidden />
                {validationMsg}
              </span>
            )}
            <Button
              size="sm"
              variant="ghost"
              onClick={() => {
                void navigator.clipboard.writeText(selectedExpr)
                toast.success('Copied expression')
              }}
            >
              <CopyIcon className="size-3.5" aria-hidden />
              Copy
            </Button>
            <Button
              size="sm"
              variant="secondary"
              loading={validate.isPending}
              onClick={() => validate.mutate(selectedExpr)}
            >
              Validate FastExpr
            </Button>
          </div>
        </div>
        <Input
          value={selectedExpr}
          onChange={(e) => {
            setSelectedExpr(e.target.value)
            setValidationMsg(null)
          }}
          className="num text-body-compact"
        />
        {aiReply && (
          <div className="mt-1 rounded-md border border-hairline bg-surface-1 p-2.5 text-caption whitespace-pre-wrap text-ink-muted">
            {aiReply}
          </div>
        )}
      </div>
    </Panel>
  )
}
