import { useQueries, useQuery } from '@tanstack/react-query'
import { useState } from 'react'
import type { AlphaCheck, Scope } from '@/api/types'
import { fmt, isNum } from '@/lib/format'
import { alpha } from '@/screens/alpha/api'
import {
  Button,
  ErrorNotice,
  Input,
  Metric,
  Notice,
  Page,
  PageHeader,
  Panel,
  Skeleton,
} from '@/ui/kit'
import { pool } from './api'
import { useDetailSheet } from './detail'
import { PnlChart } from './pnl-chart'

function passed(checks: AlphaCheck[]) {
  return checks.length > 0 && checks.every((check) => check.result === 'PASS')
}

export function DecisionMakerScreen() {
  const detail = useDetailSheet()
  return (
    <Page>
      <PageHeader title="Decision Maker" />
      <DecisionMaker onOpen={detail.open} />
      {detail.sheet}
    </Page>
  )
}

function DecisionMaker({ onOpen }: { onOpen: (id: string) => void }) {
  const [input, setInput] = useState('')
  const [id, setId] = useState('')
  const valid = /^[A-Za-z0-9_-]+$/.test(input.trim())

  return (
    <Panel
      title="Signal review"
      description="Check a signal against BRAIN and compare it with alternatives in the same market."
    >
      <form
        className="flex flex-wrap items-end gap-2"
        onSubmit={(event) => {
          event.preventDefault()
          if (valid) setId(input.trim())
        }}
      >
        <label className="grid gap-1 text-body">
          Signal ID
          <Input value={input} onChange={(event) => setInput(event.target.value)} />
        </label>
        <Button type="submit" disabled={!valid}>
          Analyze signal
        </Button>
      </form>
      {id && <DecisionResult key={id} id={id} onOpen={onOpen} />}
    </Panel>
  )
}

function DecisionResult({ id, onOpen }: { id: string; onOpen: (id: string) => void }) {
  const info = useQuery({ queryKey: ['alpha', id, 'page'], queryFn: () => alpha.page(id) })
  const signal = info.data?.alpha
  const [checks, pnl] = useQueries({
    queries: [
      {
        queryKey: ['decision-maker', id, 'checks'],
        queryFn: () => pool.check(id),
        enabled: signal?.status === 'UNSUBMITTED',
        retry: false,
      },
      {
        queryKey: ['pool', 'pnl', id],
        queryFn: () => pool.pnl(id),
        retry: false,
      },
    ],
  })
  const settings = signal?.settings
  const region = settings?.['region']
  const universe = settings?.['universe']
  const delay = settings?.['delay']
  const instrument = settings?.['instrumentType']
  const scope: Scope | null =
    typeof region === 'string' && typeof universe === 'string' && isNum(delay)
      ? {
          region,
          universe,
          delay,
          instrumentType: typeof instrument === 'string' ? instrument : 'EQUITY',
        }
      : null
  const peers = useQuery({
    queryKey: ['decision-maker', 'peers', scope],
    queryFn: () => {
      if (!scope) throw new Error('Market settings are unavailable')
      return pool.submittable(scope, 200)
    },
    enabled: scope !== null,
  })

  if (info.isPending) return <Skeleton className="mt-4 h-24" label="Loading signal" />
  if (info.isError) return <ErrorNotice error={info.error} title="Could not load the signal" />

  const figures = info.data.alpha.periods.is
  const testSharpe = info.data.alpha.periods.test?.['sharpe']
  const sharpe = figures?.['sharpe']
  const fitness = figures?.['fitness']
  const turnover = figures?.['turnover']
  const brainChecks = checks.data?.is?.checks ?? []
  const failed = brainChecks.filter((check) => check.result === 'FAIL' || check.result === 'ERROR')
  const ready =
    passed(brainChecks) && isNum(testSharpe) && testSharpe > 0 && (pnl.data?.days ?? 0) > 1
  const status = info.data.alpha.status
  const verdict =
    status && status !== 'UNSUBMITTED'
      ? ['No submission needed', `BRAIN lists this signal as ${status}.`]
      : failed.length
        ? ['Hold', 'BRAIN reported failed submission checks.']
        : ready
          ? [
              'Ready for submission review',
              'BRAIN checks passed, reported test Sharpe is positive, and daily PnL is available.',
            ]
          : ['Review needed', 'Verify BRAIN checks, test Sharpe, and daily PnL before submitting.']

  const stronger =
    scope &&
    info.data.alpha.type &&
    isNum(testSharpe) &&
    isNum(sharpe) &&
    isNum(fitness) &&
    isNum(turnover)
      ? (peers.data?.alphas ?? [])
          .filter(
            (candidate) =>
              candidate.alphaId !== id &&
              candidate.type === info.data.alpha.type &&
              candidate.settings.region === scope.region &&
              candidate.settings.universe === scope.universe &&
              candidate.settings.delay === scope.delay &&
              candidate.settings.instrumentType === scope.instrumentType &&
              passed(candidate.checks) &&
              isNum(candidate.testSharpe) &&
              candidate.testSharpe > Math.max(0, testSharpe) &&
              isNum(candidate.sharpe) &&
              candidate.sharpe >= sharpe &&
              isNum(candidate.fitness) &&
              candidate.fitness >= fitness &&
              isNum(candidate.turnover) &&
              candidate.turnover <= turnover,
          )
          .sort((left, right) => (right.testSharpe ?? 0) - (left.testSharpe ?? 0))
          .slice(0, 5)
      : []

  return (
    <div className="mt-4 grid gap-4">
      <div className="flex flex-wrap items-center gap-2">
        <h3 className="text-title">{info.data.alpha.name || id}</h3>
        <Button size="sm" onClick={() => onOpen(id)}>
          Open signal
        </Button>
      </div>
      <Notice tone={failed.length ? 'error' : 'warn'}>
        <strong>{verdict[0]}</strong> {verdict[1]}
      </Notice>
      <div className="grid grid-cols-2 gap-2 md:grid-cols-4">
        <Metric boxed label="IS Sharpe" value={isNum(sharpe) ? fmt.ratio(sharpe) : 'N/A'} />
        <Metric
          boxed
          label="Test Sharpe"
          value={isNum(testSharpe) ? fmt.ratio(testSharpe) : 'N/A'}
        />
        <Metric boxed label="IS Fitness" value={isNum(fitness) ? fmt.ratio(fitness) : 'N/A'} />
        <Metric boxed label="Turnover" value={isNum(turnover) ? fmt.pct(turnover) : 'N/A'} />
      </div>
      {checks.isFetching && (
        <p className="text-ink-subtle">Checking submission eligibility with BRAIN…</p>
      )}
      {checks.isError && <ErrorNotice error={checks.error} title="BRAIN checks unavailable" />}
      {brainChecks.length > 0 && (
        <ul className="grid gap-1 text-body-compact sm:grid-cols-2">
          {brainChecks.map((check, index) => (
            <li key={`${check.name}-${index}`}>
              {check.name} · {check.result ?? 'Unknown'}
            </li>
          ))}
        </ul>
      )}
      {pnl.isError && <ErrorNotice error={pnl.error} title="PnL unavailable" />}
      {pnl.data && pnl.data.pnl.length > 1 && (
        <PnlChart values={pnl.data.pnl} dates={pnl.data.dates} label={`Cumulative PnL for ${id}`} />
      )}
      <section className="grid gap-2">
        <h3 className="text-title">Stronger alternatives</h3>
        <p className="text-body-compact text-ink-subtle">
          Similar market settings, higher reported test Sharpe, at least the same IS Sharpe and
          fitness, and no higher turnover.
        </p>
        {peers.isError ? (
          <ErrorNotice error={peers.error} title="Could not compare alternatives" />
        ) : peers.isFetching ? (
          <Skeleton className="h-12" label="Comparing alternatives" />
        ) : stronger.length ? (
          stronger.map((candidate) => (
            <div
              key={candidate.alphaId}
              className="flex flex-wrap items-center justify-between gap-2 border-b border-hairline py-2"
            >
              <Button size="sm" onClick={() => onOpen(candidate.alphaId)}>
                {candidate.alphaId}
              </Button>
              <span className="text-body-compact">
                Test Sharpe {fmt.ratio(candidate.testSharpe)} · IS Sharpe{' '}
                {fmt.ratio(candidate.sharpe)} · Turnover {fmt.pct(candidate.turnover)}
              </span>
            </div>
          ))
        ) : (
          <p className="text-ink-subtle">
            No comparable signal met those criteria in the local shortlist.
          </p>
        )}
      </section>
    </div>
  )
}
