import { useMutation, useQuery } from '@tanstack/react-query'
import { useRef, useState } from 'react'
import { errorMessage, http } from '@/api/http'
import { fmt } from '@/lib/format'
import { useRunnableModels } from '@/screens/ai/shared'
import {
  Button,
  ErrorNotice,
  Input,
  Metric,
  Notice,
  Page,
  PageHeader,
  Panel,
  Textarea,
} from '@/ui/kit'

const TOPICS = [
  'Earnings revisions',
  'Fundamental quality',
  'Valuation',
  'Momentum',
  'Mean reversion',
  'News sentiment',
  'Corporate events',
  'Sector rotation',
  'Macro regimes',
  'Volatility',
  'Supply chains',
  'Regulatory developments',
]
const FREQUENCIES = ['Daily', 'Weekly', 'Monthly', 'Quarterly']
const selectClass = 'rounded-md border border-hairline bg-surface-2 px-2 py-2 text-body'

interface Review {
  valid: boolean
  errors: string[]
  rows: number
  verifiedActive: number
  segments: string[]
}
interface Package {
  name: string
  prompt: string
  model: string
  frequency: string
  proposedWeight: number
  sampleJson: string
  validation: Review
}
interface LibraryRow {
  id: number
  package: Package
}
interface Execution {
  model: string
  text: string
  tokens: number
  durationMs: number
  at: string
}
interface Position {
  isin: string
  mic: string
  confidence_score: number
}

function jsonFile(name: string, value: unknown) {
  const url = URL.createObjectURL(
    new Blob([JSON.stringify(value, null, 2)], { type: 'application/json' }),
  )
  const link = document.createElement('a')
  link.href = url
  link.download = name
  link.click()
  setTimeout(() => URL.revokeObjectURL(url), 1000)
}

function positions(sample: string): Position[] {
  try {
    const rows: unknown = JSON.parse(sample)
    return Array.isArray(rows)
      ? rows.filter(
          (r): r is Position =>
            typeof r?.isin === 'string' &&
            typeof r?.mic === 'string' &&
            typeof r?.confidence_score === 'number' &&
            r.confidence_score !== 0,
        )
      : []
  } catch {
    return []
  }
}

function agreement(left: string, right: string) {
  const a = new Map(
    positions(left).map((r) => [`${r.isin}/${r.mic}`, Math.sign(r.confidence_score)]),
  )
  const b = new Map(
    positions(right).map((r) => [`${r.isin}/${r.mic}`, Math.sign(r.confidence_score)]),
  )
  const union = new Set([...a.keys(), ...b.keys()])
  const shared = [...a.keys()].filter((key) => b.has(key))
  return {
    overlap: union.size ? shared.length / union.size : null,
    direction: shared.length
      ? shared.filter((key) => a.get(key) === b.get(key)).length / shared.length
      : null,
  }
}

export function SpcScreen() {
  const models = useRunnableModels()
  const library = useQuery({
    queryKey: ['spc', 'library'],
    queryFn: () => http.get<LibraryRow[]>('/api/spc/library'),
  })
  const [topic, setTopic] = useState(TOPICS[0]!)
  const [selected, setSelected] = useState<string[]>([])
  const [publicOnly, setPublicOnly] = useState(false)
  const [name, setName] = useState('')
  const [model, setModel] = useState('')
  const [prompt, setPrompt] = useState('')
  const [sample, setSample] = useState('')
  const [frequency, setFrequency] = useState('Weekly')
  const [weight, setWeight] = useState('0.1')
  const [reference, setReference] = useState('')
  const [referenceSource, setReferenceSource] = useState('')
  const [runs, setRuns] = useState<Execution[]>([])
  const [runError, setRunError] = useState('')
  const [progress, setProgress] = useState('')
  const [repeat, setRepeat] = useState(1)
  const [outputTokens, setOutputTokens] = useState(4096)
  const controller = useRef<AbortController | null>(null)
  const sampleRun = runs.find((run) => run.text === sample && run.model === model)
  const payload = {
    name,
    model,
    prompt,
    sample,
    frequency,
    weight: Number(weight),
    reference,
    referenceSource,
    sampleRun: sampleRun && {
      model: sampleRun.model,
      at: sampleRun.at,
      tokens: sampleRun.tokens,
      durationMs: sampleRun.durationMs,
    },
  }
  const signature = JSON.stringify(payload)
  const activeModels = selected.filter((ref) => models.runnable.some((item) => item.ref === ref))
  const validate = useMutation({
    mutationFn: async () => ({
      signature,
      review: await http.post<Review>('/api/spc/validate', payload),
    }),
  })
  const save = useMutation({
    mutationFn: () => http.post<LibraryRow>('/api/spc/library', payload),
    onSuccess: () => void library.refetch(),
  })
  const checked = validate.data?.signature === signature ? validate.data.review : undefined

  async function run(kind: 'generate' | 'test') {
    if (!publicOnly || controller.current || !activeModels.length) return
    const abort = new AbortController()
    controller.current = abort
    setRunError('')
    if (kind === 'test') setRuns([])
    const plan = kind === 'generate' ? activeModels.slice(0, 1) : activeModels
    try {
      for (const ref of plan) {
        for (let index = 0; index < (kind === 'generate' ? 1 : repeat); index++) {
          if (abort.signal.aborted) return
          setProgress(
            `${kind === 'generate' ? 'Generating with' : 'Testing'} ${ref} · run ${index + 1}`,
          )
          const result = await http.post<Execution>(
            '/api/spc/model-run',
            kind === 'generate'
              ? { model: ref, topic, publicResearchOnly: true, outputTokens }
              : { model: ref, prompt, publicResearchOnly: true, outputTokens },
            abort.signal,
          )
          if (kind === 'generate') {
            setPrompt(result.text)
            setModel(result.model)
          } else {
            setRuns((prior) => [...prior, result])
          }
        }
      }
    } catch (error) {
      setRunError(abort.signal.aborted ? 'Stopped requesting runs.' : errorMessage(error))
    } finally {
      controller.current = null
      setProgress('')
    }
  }

  return (
    <Page>
      <PageHeader
        title="Systematic Problem Competition"
        description="Research, validate, and export equity prompts for the Systematic Problem Competition (SPC)."
      />
      <Notice tone="warn">
        Research mode. Official eligibility, rank, and PnL are unavailable here. Verify current
        limits in BRAIN before submission.
      </Notice>
      <Panel title="AI research and testing" bodyClassName="grid gap-3 p-4">
        <div className="flex flex-wrap items-end gap-3">
          <label className="grid gap-1">
            Research topic
            <select
              className={selectClass}
              value={topic}
              onChange={(e) => setTopic(e.target.value)}
            >
              {TOPICS.map((item) => (
                <option key={item}>{item}</option>
              ))}
            </select>
          </label>
          <label className="grid gap-1">
            Runs per model
            <select
              className={selectClass}
              value={repeat}
              onChange={(e) => setRepeat(Number(e.target.value))}
            >
              <option>1</option>
              <option>2</option>
              <option>3</option>
            </select>
          </label>
          <label className="grid gap-1">
            Max output tokens per run
            <Input
              type="number"
              min="256"
              max="8192"
              value={outputTokens}
              onChange={(event) => setOutputTokens(event.target.valueAsNumber)}
            />
          </label>
        </div>
        <fieldset className="flex flex-wrap gap-3">
          <legend>Configured model versions</legend>
          {!models.runnable.length && (
            <p className="text-ink-subtle">Configure a model in LLM Integration to use AI.</p>
          )}
          {models.runnable.map((item) => (
            <label key={item.ref} className="flex items-center gap-2">
              <input
                type="checkbox"
                checked={selected.includes(item.ref)}
                onChange={(e) =>
                  setSelected((refs) =>
                    e.target.checked ? [...refs, item.ref] : refs.filter((ref) => ref !== item.ref),
                  )
                }
              />
              {item.ref}
            </label>
          ))}
        </fieldset>
        <label className="flex items-start gap-2">
          <input
            type="checkbox"
            checked={publicOnly}
            onChange={(e) => setPublicOnly(e.target.checked)}
          />
          Only send permitted public research to the selected models. I’ve removed private BRAIN or
          licensed data from the prompt.
        </label>
        <div className="flex flex-wrap items-center gap-2">
          <Button
            disabled={!publicOnly || !activeModels.length || !!progress}
            onClick={() => void run('generate')}
          >
            Generate prompt
          </Button>
          <Button
            disabled={!publicOnly || !activeModels.length || !prompt.trim() || !!progress}
            onClick={() => void run('test')}
          >
            Test selected models
          </Button>
          {progress && (
            <Button variant="secondary" onClick={() => controller.current?.abort()}>
              Cancel
            </Button>
          )}
          {progress && <span role="status">{progress}</span>}
        </div>
        {runError && <Notice tone="warn">{runError}</Notice>}
        {runs.map((run, index) => {
          const comparison = index > 0 ? agreement(runs[0]!.text, run.text) : null
          return (
            <div
              key={`${run.at}-${index}`}
              className="flex flex-wrap items-center justify-between gap-2 border-t border-hairline py-2"
            >
              <span>
                {run.model} · {fmt.int(run.tokens)} tokens · {fmt.duration(run.durationMs / 1000)}
                {comparison &&
                  ` · overlap ${fmt.pct(comparison.overlap)} · direction agreement ${fmt.pct(comparison.direction)}`}
              </span>
              <Button
                size="sm"
                onClick={() => {
                  setSample(run.text)
                  setModel(run.model)
                }}
              >
                Use this sample
              </Button>
            </div>
          )
        })}
      </Panel>
      <Panel title="Prompt and submission review" bodyClassName="grid gap-3 p-4">
        <div className="grid gap-2 sm:grid-cols-2 lg:grid-cols-4">
          <label className="grid gap-1">
            Prompt name
            <Input value={name} onChange={(e) => setName(e.target.value)} />
          </label>
          <label className="grid gap-1">
            Model and version
            <Input value={model} onChange={(e) => setModel(e.target.value)} />
          </label>
          <label className="grid gap-1">
            Frequency
            <select
              className={selectClass}
              value={frequency}
              onChange={(e) => setFrequency(e.target.value)}
            >
              {FREQUENCIES.map((item) => (
                <option key={item}>{item}</option>
              ))}
            </select>
          </label>
          <label className="grid gap-1">
            Proposed weight
            <Input
              type="number"
              min="0"
              max="1"
              step="0.01"
              value={weight}
              onChange={(e) => setWeight(e.target.value)}
            />
          </label>
        </div>
        <label htmlFor="spc-prompt" className="grid gap-1">
          Prompt text <span className="text-ink-subtle">{[...prompt].length} characters</span>
          <Textarea
            id="spc-prompt"
            rows={7}
            value={prompt}
            onChange={(e) => setPrompt(e.target.value)}
          />
        </label>
        <div className="grid gap-3 lg:grid-cols-2">
          <label htmlFor="spc-predictions" className="grid gap-1">
            Exact prediction JSON
            <Textarea
              id="spc-predictions"
              rows={7}
              value={sample}
              onChange={(e) => setSample(e.target.value)}
            />
          </label>
          <label htmlFor="spc-reference" className="grid gap-1">
            Permitted equity reference JSON
            <Textarea
              id="spc-reference"
              rows={7}
              value={reference}
              onChange={(e) => setReference(e.target.value)}
              placeholder="Array with isin, mic, ticker, equity, region, sector"
            />
          </label>
        </div>
        <label className="grid gap-1">
          Reference source and as-of date
          <Input value={referenceSource} onChange={(e) => setReferenceSource(e.target.value)} />
        </label>
        <div className="flex flex-wrap gap-2">
          <Button loading={validate.isPending} onClick={() => validate.mutate()}>
            Validate sample
          </Button>
          <Button disabled={!checked?.valid} loading={save.isPending} onClick={() => save.mutate()}>
            Save for review
          </Button>
        </div>
        {validate.isError && (
          <ErrorNotice error={validate.error} title="Validation could not run" />
        )}
        {save.isError && <ErrorNotice error={save.error} title="Package could not be saved" />}
        {checked && (
          <Notice tone={checked.valid ? 'info' : 'error'}>
            <p>
              {checked.valid
                ? 'Validated against your imported reference.'
                : 'Resolve these items before export.'}{' '}
              {checked.verifiedActive} active instruments · {checked.segments.length} estimated
              segments
            </p>
            {checked.errors.length > 0 && (
              <ul className="max-h-44 overflow-auto">
                {checked.errors.map((error, index) => (
                  <li key={index}>{error}</li>
                ))}
              </ul>
            )}
          </Notice>
        )}
      </Panel>
      <Library rows={library.data ?? []} />
      {library.isError && (
        <ErrorNotice error={library.error} title="Could not read saved SPC packages" />
      )}
      <Historical />
    </Page>
  )
}

function Library({ rows }: { rows: LibraryRow[] }) {
  const [selected, setSelected] = useState<number[]>([])
  const [maxPrompts, setMaxPrompts] = useState(50)
  const [minInstruments, setMinInstruments] = useState(300)
  const [minSegments, setMinSegments] = useState(5)
  const [maxOverlap, setMaxOverlap] = useState(20)
  const active = rows.filter((r) => selected.includes(r.id) && r.package.proposedWeight > 0)
  const signals = new Map<string, { prompts: number; confidence: number }>()
  const segments = new Set(active.flatMap((r) => r.package.validation.segments))
  for (const row of active) {
    for (const position of positions(row.package.sampleJson)) {
      const key = `${position.isin}/${position.mic}`
      const current = signals.get(key) ?? { prompts: 0, confidence: 0 }
      signals.set(key, {
        prompts: current.prompts + 1,
        confidence: current.confidence + row.package.proposedWeight * position.confidence_score,
      })
    }
  }
  const overlap = Math.max(0, ...[...signals.values()].map((value) => value.prompts))
  return (
    <Panel
      title="Prompt library and coverage"
      description="Select saved packages to estimate coverage using their proposed weights."
      bodyClassName="grid gap-3 p-4"
    >
      <div className="grid grid-cols-2 gap-2 lg:grid-cols-4">
        <Metric boxed label="Active prompts" value={`${active.length} / ${maxPrompts}`} />
        <Metric boxed label="Unique instruments" value={`${signals.size} / ${minInstruments}`} />
        <Metric boxed label="Estimated segments" value={`${segments.size} / ${minSegments}`} />
        <Metric boxed label="Largest overlap" value={`${overlap} / ${maxOverlap}`} />
      </div>
      <details>
        <summary className="cursor-pointer">Research thresholds</summary>
        <div className="grid grid-cols-2 gap-2 py-2 lg:grid-cols-4">
          <label>
            Max prompts
            <Input
              type="number"
              min="1"
              value={maxPrompts}
              onChange={(e) => setMaxPrompts(Number(e.target.value))}
            />
          </label>
          <label>
            Min instruments
            <Input
              type="number"
              min="1"
              value={minInstruments}
              onChange={(e) => setMinInstruments(Number(e.target.value))}
            />
          </label>
          <label>
            Min segments
            <Input
              type="number"
              min="1"
              value={minSegments}
              onChange={(e) => setMinSegments(Number(e.target.value))}
            />
          </label>
          <label>
            Max overlap
            <Input
              type="number"
              min="1"
              value={maxOverlap}
              onChange={(e) => setMaxOverlap(Number(e.target.value))}
            />
          </label>
        </div>
      </details>
      {rows.length === 0 && <p className="text-ink-subtle">No saved packages yet.</p>}
      {rows.map((row) => (
        <div
          key={row.id}
          className="flex flex-wrap items-center justify-between gap-2 border-t border-hairline py-2"
        >
          <label className="flex items-center gap-2">
            <input
              type="checkbox"
              checked={selected.includes(row.id)}
              onChange={(e) =>
                setSelected((ids) =>
                  e.target.checked ? [...ids, row.id] : ids.filter((id) => id !== row.id),
                )
              }
            />
            {row.package.name} · {row.package.model}
          </label>
          <Button size="sm" onClick={() => jsonFile(`spc-package-${row.id}.json`, row.package)}>
            Export package
          </Button>
        </div>
      ))}
      {signals.size > 0 && (
        <Button
          className="w-fit"
          onClick={() => jsonFile('spc-local-combination.json', [...signals])}
        >
          Export combined signals
        </Button>
      )}
    </Panel>
  )
}

interface Metrics {
  totalReturn: number
  maxDrawdown: number
  sharpe: number | null
  sortino: number | null
  hitRate: number
}
interface ReturnsReport {
  start: string
  end: string
  days: number
  candidates: { name: string; metrics: Metrics }[]
  equalWeight: Metrics
  correlation: (number | null)[][]
  holdout: {
    trainingEnd: string
    holdoutStart: string
    holdoutDays: number
    weights: { name: string; weight: number }[]
    inverseVolatility: Metrics
    equalWeight: Metrics
  } | null
}

function Historical() {
  const [raw, setRaw] = useState('')
  const [trainingEnd, setTrainingEnd] = useState('')
  const analysis = useMutation({
    mutationFn: () =>
      http.post<ReturnsReport>('/api/spc/returns', {
        series: JSON.parse(raw),
        trainingEnd: trainingEnd || null,
      }),
  })
  return (
    <Panel
      title="Historical comparison"
      description="Compare imported daily decimal returns on shared dates. This uses your observations and does not simulate SPC."
      bodyClassName="grid gap-3 p-4"
    >
      <Textarea
        aria-label="Historical returns JSON"
        rows={5}
        value={raw}
        onChange={(e) => setRaw(e.target.value)}
        placeholder='[{"name":"Prompt A","observations":[["YYYY-MM-DD",0.01]]}]'
      />
      <label className="grid w-fit gap-1">
        Training end for inverse-volatility comparison
        <Input
          type="date"
          value={trainingEnd}
          onChange={(event) => setTrainingEnd(event.target.value)}
        />
      </label>
      <Button
        className="w-fit"
        disabled={!raw.trim()}
        loading={analysis.isPending}
        onClick={() => analysis.mutate()}
      >
        Compare daily returns
      </Button>
      {analysis.isError && <ErrorNotice error={analysis.error} title="Could not analyze returns" />}
      {analysis.data && (
        <>
          <p>
            {analysis.data.days} shared dates · {analysis.data.start} to {analysis.data.end}
          </p>
          <div className="overflow-x-auto">
            <table className="w-full text-left">
              <thead>
                <tr>
                  <th>Series</th>
                  <th>Return</th>
                  <th>Drawdown</th>
                  <th>Sharpe</th>
                  <th>Sortino</th>
                  <th>Hit rate</th>
                </tr>
              </thead>
              <tbody>
                {[
                  ...analysis.data.candidates,
                  { name: 'Equal-weight baseline', metrics: analysis.data.equalWeight },
                ].map((row, index) => (
                  <tr className="border-t border-hairline" key={index}>
                    <th className="py-2">{row.name}</th>
                    <td>{fmt.pct(row.metrics.totalReturn)}</td>
                    <td>{fmt.pct(row.metrics.maxDrawdown)}</td>
                    <td>{fmt.ratio(row.metrics.sharpe)}</td>
                    <td>{fmt.ratio(row.metrics.sortino)}</td>
                    <td>{fmt.pct(row.metrics.hitRate)}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
          {analysis.data.holdout && (
            <section className="grid gap-2">
              <h3 className="text-title">Holdout comparison</h3>
              <p>
                Weights fitted through {analysis.data.holdout.trainingEnd}. Compared on{' '}
                {analysis.data.holdout.holdoutDays} dates starting{' '}
                {analysis.data.holdout.holdoutStart}.
              </p>
              <div className="grid grid-cols-2 gap-2">
                <Metric
                  boxed
                  label="Inverse-volatility return"
                  value={fmt.pct(analysis.data.holdout.inverseVolatility.totalReturn)}
                />
                <Metric
                  boxed
                  label="Equal-weight return"
                  value={fmt.pct(analysis.data.holdout.equalWeight.totalReturn)}
                />
              </div>
              <ul>
                {analysis.data.holdout.weights.map((item) => (
                  <li key={item.name}>
                    {item.name} · {fmt.pct(item.weight)}
                  </li>
                ))}
              </ul>
            </section>
          )}
          <details>
            <summary className="cursor-pointer">Return correlations</summary>
            <div className="overflow-x-auto">
              <table className="text-left text-body-compact">
                <thead>
                  <tr>
                    <th>Prompt</th>
                    {analysis.data.candidates.map((item) => (
                      <th key={item.name} className="px-2">
                        {item.name}
                      </th>
                    ))}
                  </tr>
                </thead>
                <tbody>
                  {analysis.data.correlation.map((row, index) => (
                    <tr key={index}>
                      <th>{analysis.data?.candidates[index]?.name}</th>
                      {row.map((value, column) => (
                        <td key={column} className="px-2">
                          {fmt.ratio(value)}
                        </td>
                      ))}
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          </details>
          <Button
            className="w-fit"
            onClick={() => jsonFile('spc-historical-comparison.json', analysis.data)}
          >
            Export metrics and correlations
          </Button>
        </>
      )}
    </Panel>
  )
}
