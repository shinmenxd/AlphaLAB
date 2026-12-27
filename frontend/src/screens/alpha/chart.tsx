import { useQuery } from '@tanstack/react-query'
import { useMemo, useState } from 'react'
import { isNum } from '@/lib/format'
import { ActivityRibbon, sampleRibbonPoints } from '@/ui/activity-ribbon'
import AILoader from '@/ui/ai-loader'
import { ErrorNotice, Notice } from '@/ui/kit'
import { alpha as api, type Recordset, type RecordsetName } from './api'

const COMPACT = new Intl.NumberFormat('en-US', { notation: 'compact', maximumFractionDigits: 2 })
const compact = (v: number) => COMPACT.format(v)

const AXIS: Record<string, (value: number) => string> = {
  amount: compact,
  decimal: (value) => value.toFixed(2),
  percent: (value) => `${value.toFixed(2)}%`,
}

function byDay(records: unknown[][], at: number): unknown[][] {
  const kept = new Map(records.map((r) => [String(r[at]), r]))
  return [...kept.keys()].sort().map((date) => kept.get(date) ?? [])
}

export function AlphaChart({
  alphaId,
  name,
  testStart,
  testShown,
}: {
  alphaId: string
  name: RecordsetName
  testStart: string | null
  osStart?: string | null | undefined
  testShown: boolean
}) {
  const set = useQuery({
    queryKey: ['alpha', alphaId, 'recordset', name],
    queryFn: () => api.recordset(alphaId, name),
    staleTime: Number.POSITIVE_INFINITY,
    retry: false,
  })
  const [selectedSeries, setSelectedSeries] = useState<string | null>(null)

  const properties = set.data?.schema?.properties ?? []
  const lines = useMemo(() => properties.filter((p) => p.name !== 'date'), [properties])
  const activeKey =
    selectedSeries && lines.some((l) => l.name === selectedSeries)
      ? selectedSeries
      : (lines.find((l) => l.name === name)?.name ?? lines[0]?.name ?? name)

  const activeProp = lines.find((l) => l.name === activeKey) ?? lines[0]

  const ribbonData = useMemo(() => {
    const at = properties.findIndex((p) => p.name === 'date')
    if (at < 0) return []
    const valIdx = properties.findIndex((p) => p.name === activeKey)
    if (valIdx < 0) return []
    const colType = properties[valIdx]?.type
    const cut = testShown ? null : testStart
    const rows = byDay(
      (set.data?.records ?? []).filter((r) => cut === null || String(r[at]) < cut),
      at,
    )
    const pts: { label: string; value: number }[] = []
    for (const r of rows) {
      const raw = r[valIdx]
      if (isNum(raw)) {
        pts.push({
          label: String(r[at]),
          value: colType === 'percent' ? raw * 100 : raw,
        })
      }
    }
    return sampleRibbonPoints(pts, 64).map(({ item }) => item)
  }, [set.data, properties, activeKey, testStart, testShown])

  if (set.isPending) {
    return (
      <div className="flex h-64 items-center justify-center rounded-xl border border-hairline bg-surface-2/40">
        <AILoader variant="bar" label="Loading chart from BRAIN" showElapsed />
      </div>
    )
  }
  if (set.isError) return <ErrorNotice error={set.error} title="The chart did not load" />
  if (!set.data.records?.length || ribbonData.length === 0)
    return (
      <p className="py-10 text-center text-body text-ink-subtle">
        Chart not available, please clone this alpha and re-simulate.
      </p>
    )

  const title = activeProp?.title ?? set.data.schema?.title ?? name
  const formatter = AXIS[activeProp?.type ?? 'amount'] ?? compact

  return (
    <div className="flex flex-col gap-3">
      {set.data.problem && <Notice tone="warn">{set.data.problem}</Notice>}
      {lines.length > 1 && (
        <div className="flex flex-wrap items-center gap-1.5">
          {lines.map((p) => (
            <button
              key={p.name}
              type="button"
              onClick={() => setSelectedSeries(p.name)}
              className={`h-7 cursor-pointer rounded-full border px-3 text-caption font-medium transition-colors ${
                p.name === activeKey
                  ? 'border-primary bg-primary/15 text-ink'
                  : 'border-hairline bg-surface-2 text-ink-subtle hover:text-ink'
              }`}
            >
              {p.title ?? p.name}
            </button>
          ))}
        </div>
      )}
      <ActivityRibbon
        flat
        label={`${title} (${alphaId})`}
        color="var(--spec-primary)"
        height={210}
        data={ribbonData}
        formatValue={formatter}
      />
    </div>
  )
}

export function PairChart({ set, label }: { set: Recordset; label: string }) {
  const [selectedIdx, setSelectedIdx] = useState(0)
  const properties = set.schema?.properties ?? []
  const lines = useMemo(() => properties.filter((p) => p.name !== 'date'), [properties])
  const at = properties.findIndex((p) => p.name === 'date')
  const activeProp = lines[selectedIdx] ?? lines[0]

  const ribbonData = useMemo(() => {
    if (at < 0 || !activeProp) return []
    const colIdx = properties.indexOf(activeProp)
    if (colIdx < 0) return []
    const pts: { label: string; value: number }[] = []
    for (const r of byDay(set.records ?? [], at)) {
      const value = r[colIdx]
      if (isNum(value)) pts.push({ label: String(r[at]), value })
    }
    return sampleRibbonPoints(pts, 64).map(({ item }) => item)
  }, [set.records, properties, at, activeProp])

  if (!ribbonData.length) return null

  return (
    <div className="flex flex-col gap-3">
      {lines.length > 1 && (
        <div className="flex flex-wrap items-center gap-1.5">
          {lines.map((p, i) => (
            <button
              key={p.name}
              type="button"
              onClick={() => setSelectedIdx(i)}
              className={`h-7 cursor-pointer rounded-full border px-3 text-caption font-medium transition-colors ${
                i === selectedIdx
                  ? 'border-primary bg-primary/15 text-ink'
                  : 'border-hairline bg-surface-2 text-ink-subtle hover:text-ink'
              }`}
            >
              {p.title ?? p.name}
            </button>
          ))}
        </div>
      )}
      <ActivityRibbon
        flat
        label={activeProp?.title ?? label}
        color={selectedIdx === 0 ? 'var(--spec-primary)' : 'var(--spec-pnl-positive)'}
        height={185}
        data={ribbonData}
        formatValue={compact}
      />
    </div>
  )
}
