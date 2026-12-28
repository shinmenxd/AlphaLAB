import { keepPreviousData, useQuery } from '@tanstack/react-query'
import { Link, useNavigate } from '@tanstack/react-router'
import { ArrowUpDownIcon, ExternalLinkIcon, XIcon } from 'lucide-react'
import { useMemo, useState } from 'react'
import { ALL_TIME, catalog, type PyramidSubmittedAlpha } from '@/api/catalog'
import type { Scope } from '@/api/types'
import { cn } from '@/lib/cn'
import { DASH, fmt } from '@/lib/format'
import { useScope } from '@/lib/scope'
import { useFieldFilter } from '@/screens/data/state'
import {
  Badge,
  Empty,
  ErrorNotice,
  Input,
  LINK,
  Page,
  PageHeader,
  Panel,
  Segmented,
  Skeleton,
} from '@/ui/kit'
import { Select } from '@/ui/overlay'

const REFRESH_MS = 10 * 60 * 1000

const TOP_MULTIPLIER = 2

const TINT = [
  'bg-pyramid-0',
  'bg-pyramid-1',
  'bg-pyramid-2',
  'bg-pyramid-3',
  'bg-pyramid-4',
  'bg-pyramid-5',
  'bg-pyramid-6',
  'bg-pyramid-7',
  'bg-pyramid-8',
  'bg-pyramid-9',
  'bg-pyramid-10',
] as const

function ramp(multipliers: number[]) {
  const ceiling = Math.max(TOP_MULTIPLIER, ...multipliers)
  return (multiplier: number | null) => {
    if (multiplier == null) return TINT[0]
    const ratio = Math.min(1, Math.max(0, (multiplier - 1) / (ceiling - 1)))
    return TINT[Math.round(ratio * (TINT.length - 1))] ?? TINT[0]
  }
}

function peaks(groups: Map<string, number[]>) {
  const best = new Map<string, number>()
  for (const [id, values] of groups) {
    const top = Math.max(...values)
    if (Math.min(...values) !== top) best.set(id, top)
  }
  return best
}

const key = (categoryId: string, region: string, delay: number) =>
  `${categoryId}|${region}|${delay}`
const times = (m: number | null) => (m == null ? DASH : `×${fmt.ratio(m, 1)}`)

const TOTAL_NOTE = 'counts an Alpha once in every pyramid it is in'
const TOTAL_CELL = 'num h-8 text-center font-medium text-ink-muted'

const SWATCH = 'h-4 w-6 shrink-0 rounded-xs border border-hairline-strong bg-pyramid-5'

type View = 'multiplier' | 'alphas'
type AlphaSortKey =
  | 'dateSubmitted'
  | 'sharpe'
  | 'afterCostSharpe'
  | 'fitness'
  | 'turnover'
  | 'returns'
  | 'margin'

const ALPHA_SORTS: { value: AlphaSortKey; label: string }[] = [
  { value: 'dateSubmitted', label: 'Submitted Date' },
  { value: 'sharpe', label: 'Sharpe' },
  { value: 'afterCostSharpe', label: 'After-Cost Sharpe' },
  { value: 'fitness', label: 'Fitness' },
  { value: 'turnover', label: 'Turnover' },
  { value: 'returns', label: 'Returns' },
  { value: 'margin', label: 'Margin' },
]

const VIEWS: { value: View; label: string }[] = [
  { value: 'multiplier', label: 'Multiplier' },
  { value: 'alphas', label: 'Alphas' },
]

function standing(count: number, needed: number, allTime: boolean) {
  if (allTime && count > 0) {
    return {
      face: 'bg-primary-subtle text-ink',
      label: fmt.int(count),
      note: 'formulating counts per quarter',
    }
  }
  if (count >= needed) {
    return {
      face: 'bg-primary font-semibold text-on-primary',
      label: fmt.int(count),
      note: 'formulated',
    }
  }
  if (count > 0) {
    return {
      face: 'bg-primary-subtle text-ink',
      label: `${count}/${needed}`,
      note: `${needed - count} more to formulate`,
    }
  }
  return { face: 'bg-surface-2 text-ink-subtle', label: DASH, note: 'none submitted' }
}

function Legend({ view, needed, allTime }: { view: View; needed: number; allTime: boolean }) {
  if (view === 'alphas' && allTime) {
    return (
      <div className="mt-5 flex flex-wrap items-center gap-x-7 gap-y-3 border-t border-hairline pt-4 text-body-compact text-ink-subtle">
        <span className="flex items-center gap-1.5">
          <span className={cn(SWATCH, 'border-hairline-strong bg-surface-2')} />
          none submitted
        </span>
        <span className="flex items-center gap-1.5">
          <span className={cn(SWATCH, 'bg-primary-subtle')} />
          submitted, counted across every quarter
        </span>
        <span>click a cell to browse that pyramid&rsquo;s Data Fields</span>
      </div>
    )
  }
  if (view === 'alphas') {
    return (
      <div className="mt-5 flex flex-wrap items-center gap-x-7 gap-y-3 border-t border-hairline pt-4 text-body-compact text-ink-subtle">
        <span className="flex items-center gap-1.5">
          <span className={cn(SWATCH, 'border-hairline-strong bg-surface-2')} />
          none submitted
        </span>
        <span className="flex items-center gap-1.5">
          <span className={cn(SWATCH, 'bg-primary-subtle')} />
          started, under <span className="num">{needed}</span>
        </span>
        <span className="flex items-center gap-1.5">
          <span className={cn(SWATCH, 'bg-primary')} />
          formulated &mdash; <span className="num">{needed}</span> or more submitted in the quarter
        </span>
        <span>click a cell to browse that pyramid&rsquo;s Data Fields</span>
      </div>
    )
  }
  return (
    <div className="mt-5 flex flex-wrap items-center gap-x-7 gap-y-3 border-t border-hairline pt-4 text-body-compact text-ink-subtle">
      <span className="flex items-center gap-1.5">
        <span className="flex gap-px">
          {[0, 2, 4, 6, 8, 10].map((step) => (
            <span key={step} className={cn('h-4 w-2 shrink-0', TINT[step])} />
          ))}
        </span>
        lower → higher Multiplier
      </span>
      <span className="flex items-center gap-1.5">
        <span className={cn(SWATCH, 'border-t-2 border-b-2 border-t-ink border-b-ink')} />
        best market for this category
      </span>
      <span className="flex items-center gap-1.5">
        <span className={cn(SWATCH, 'border-l-2 border-r-2 border-l-ink border-r-ink')} />
        best category in this market
      </span>
      <span className="flex items-center gap-1.5">
        <span className={cn(SWATCH, 'border-2 border-ink')} />
        best in both
      </span>
      <span>click a cell to browse that pyramid&rsquo;s Data Fields</span>
    </div>
  )
}

function useSyncedUniverses() {
  const scopes = useQuery({ queryKey: ['catalog', 'scopes'], queryFn: catalog.scopes })
  return useMemo(() => {
    const best = new Map<string, { universe: string; instrumentType: string; fields: number }>()
    for (const s of scopes.data ?? []) {
      const id = `${s.region}-${s.delay}`
      const held = best.get(id)
      if (!held || s.fields > held.fields) {
        best.set(id, { universe: s.universe, instrumentType: s.instrument_type, fields: s.fields })
      }
    }
    return best
  }, [scopes.data])
}

export function PyramidsScreen() {
  const [period, setPeriod] = useState<string | null>(null)
  const query = useQuery({
    queryKey: ['catalog', 'pyramids', period],
    queryFn: () => catalog.pyramids(period),
    refetchInterval: REFRESH_MS,
    staleTime: REFRESH_MS / 2,
    placeholderData: keepPreviousData,
  })
  const data = query.data
  const allTime = data?.period === ALL_TIME
  const during = allTime ? 'across all time' : `in ${data?.period ?? 'this quarter'}`
  const periods = useMemo(
    () => [
      { value: ALL_TIME, label: 'All Time' },
      ...(data?.quarters ?? []).map((q, i) => ({
        value: q.name,
        label: i === 0 ? `${q.name} (Current)` : q.name,
      })),
    ],
    [data?.quarters],
  )
  const { cells, tint, bestInRow, bestInColumn, rowTotals, columnTotals, total } = useMemo(() => {
    const all = data?.cells ?? []
    const byRow = new Map<string, number[]>()
    const byColumn = new Map<string, number[]>()
    const multipliers: number[] = []
    const rowTotals = new Map<string, number>()
    const columnTotals = new Map<string, number>()
    let total = 0
    for (const c of all) {
      const id = `${c.region}-${c.delay}`
      rowTotals.set(c.categoryId, (rowTotals.get(c.categoryId) ?? 0) + c.alphaCount)
      columnTotals.set(id, (columnTotals.get(id) ?? 0) + c.alphaCount)
      total += c.alphaCount
      if (c.multiplier == null) continue
      multipliers.push(c.multiplier)
      const row = byRow.get(c.categoryId) ?? []
      row.push(c.multiplier)
      byRow.set(c.categoryId, row)
      const column = byColumn.get(id) ?? []
      column.push(c.multiplier)
      byColumn.set(id, column)
    }
    return {
      cells: new Map(all.map((c) => [key(c.categoryId, c.region, c.delay), c])),
      tint: ramp(multipliers),
      bestInRow: peaks(byRow),
      bestInColumn: peaks(byColumn),
      rowTotals,
      columnTotals,
      total,
    }
  }, [data?.cells])
  const navigate = useNavigate()
  const [, update] = useScope('data')
  const open = (change: Partial<Scope>) => {
    update(change)
    void navigate({ to: '/data' })
  }
  const universes = useSyncedUniverses()
  const [view, setView] = useState<View>('multiplier')
  const [selectedCell, setSelectedCell] = useState<{
    categoryId: string
    region: string
    delay: number
  } | null>(null)
  const [alphaSearch, setAlphaSearch] = useState('')
  const [regionFilter, setRegionFilter] = useState<string>('ALL')
  const [alphaSortKey, setAlphaSortKey] = useState<AlphaSortKey>('dateSubmitted')
  const [alphaSortDesc, setAlphaSortDesc] = useState(true)
  const totalled = view === 'alphas'
  const needed = data?.alphasPerPyramid ?? 3

  const openPyramid = (categoryId: string, region: string, delay: number) => {
    if (view === 'alphas') {
      setSelectedCell((cur) =>
        cur && cur.categoryId === categoryId && cur.region === region && cur.delay === delay
          ? null
          : { categoryId, region, delay },
      )
      return
    }
    const market = universes.get(`${region}-${delay}`)
    if (!market) return
    useFieldFilter.getState().replace({ category_ids: [categoryId] })
    open({ region, delay, universe: market.universe, instrumentType: market.instrumentType })
  }

  const browsePyramidFields = (categoryId: string, region: string, delay: number) => {
    const market = universes.get(`${region}-${delay}`)
    if (!market) return
    useFieldFilter.getState().replace({ category_ids: [categoryId] })
    open({ region, delay, universe: market.universe, instrumentType: market.instrumentType })
  }

  const regionChoices = useMemo(() => {
    const regions = new Set<string>()
    for (const a of data?.submittedAlphas ?? []) {
      if (a.region) regions.add(a.region)
    }
    return [
      { value: 'ALL', label: 'All Regions' },
      ...[...regions].sort().map((r) => ({ value: r, label: r })),
    ]
  }, [data?.submittedAlphas])

  const visibleSubmittedAlphas = useMemo<PyramidSubmittedAlpha[]>(() => {
    const norm = (s: string) => s.toLowerCase().replace(/[^a-z0-9]/g, '')
    const list = data?.submittedAlphas ?? []
    const q = alphaSearch.trim().toLowerCase()
    const filtered = list.filter((alpha) => {
      if (regionFilter !== 'ALL' && alpha.region.toUpperCase() !== regionFilter.toUpperCase()) {
        return false
      }
      if (selectedCell) {
        const wantedCat = norm(selectedCell.categoryId)
        const wantedTag = `${selectedCell.region.toUpperCase()}/D${selectedCell.delay}`
        const matchesPyramid = (alpha.pyramids ?? []).some((tag) => {
          const upper = tag.toUpperCase()
          const parts = upper.split('/')
          const tagCat = norm(parts[2] ?? tag)
          return (
            upper.startsWith(`${wantedTag}/`) &&
            (tagCat === wantedCat || tagCat.includes(wantedCat) || wantedCat.includes(tagCat))
          )
        })
        const matchesFallbackMarket =
          alpha.region.toUpperCase() === selectedCell.region.toUpperCase() &&
          alpha.delay === selectedCell.delay &&
          (alpha.pyramids ?? []).length === 0
        if (!matchesPyramid && !matchesFallbackMarket) return false
      }
      if (!q) return true
      return (
        alpha.alphaId.toLowerCase().includes(q) ||
        (alpha.name ?? '').toLowerCase().includes(q) ||
        alpha.expression.toLowerCase().includes(q) ||
        alpha.region.toLowerCase().includes(q) ||
        alpha.universe.toLowerCase().includes(q) ||
        (alpha.pyramids ?? []).some((p) => p.toLowerCase().includes(q))
      )
    })
    return [...filtered].sort((a, b) => {
      let cmp = 0
      if (alphaSortKey === 'dateSubmitted') {
        cmp = (a.dateSubmitted ?? '').localeCompare(b.dateSubmitted ?? '')
      } else {
        const va = a[alphaSortKey] ?? Number.NEGATIVE_INFINITY
        const vb = b[alphaSortKey] ?? Number.NEGATIVE_INFINITY
        cmp = va - vb
      }
      return alphaSortDesc ? -cmp : cmp
    })
  }, [data?.submittedAlphas, selectedCell, alphaSearch, regionFilter, alphaSortKey, alphaSortDesc])

  return (
    <Page>
      <PageHeader
        title="Pyramids"
        description="BRAIN's Pyramid Multiplier for every Region, Delay and Dataset Category, and the Alphas you submitted in each."
      />
      <Panel
        title={view === 'alphas' ? 'Pyramid Alpha Distribution' : 'Pyramid Multiplier Map'}
        description={
          view === 'alphas'
            ? `Alphas you submitted in each pyramid ${during}.`
            : 'What BRAIN pays for a submission in each pyramid.'
        }
        actions={
          <div className="flex flex-wrap items-center gap-2">
            {view === 'alphas' && data && (
              <Select
                label="Period"
                mono
                items={periods}
                value={data.period}
                onChange={(next) => {
                  setSelectedCell(null)
                  setPeriod(next)
                }}
              />
            )}
            <Segmented
              label="Cell value"
              value={view}
              onChange={(next) => {
                setView(next)
                if (next === 'multiplier') setSelectedCell(null)
              }}
              items={VIEWS}
            />
          </div>
        }
      >
        {query.isError ? (
          <ErrorNotice error={query.error} title="Could not load pyramids from BRAIN" />
        ) : !data ? (
          <Skeleton className="h-96" />
        ) : data.categories.length === 0 ? (
          <Empty title="No Dataset Categories">BRAIN returned no pyramids to show.</Empty>
        ) : (
          <div className="flex gap-2">
            <div
              aria-hidden
              className="flex shrink-0 flex-col items-center gap-2 pt-9 pb-1 text-caption text-ink-subtle"
            >
              <span className="border-x-4 border-b-5 border-x-transparent border-b-hairline-strong" />
              <span className="w-px flex-1 bg-hairline-strong" />
              <span className="rotate-180 whitespace-nowrap [writing-mode:vertical-rl]">
                richer categories
              </span>
            </div>
            <div className="min-w-0 flex-1 overflow-x-auto">
              <div
                aria-hidden
                className="mb-2 flex items-center gap-2 text-caption text-ink-subtle"
              >
                <span className="border-y-4 border-r-5 border-y-transparent border-r-hairline-strong" />
                <span className="h-px flex-1 bg-hairline-strong" />
                <span className="shrink-0">richer markets</span>
              </div>
              <table className="w-full min-w-256 table-fixed border-separate border-spacing-1 text-body-compact">
                <thead>
                  <tr>
                    <th scope="col" className="w-32 pr-3 text-left font-medium text-ink-subtle">
                      Category
                    </th>
                    {data.columns.map((column) => (
                      <th
                        key={`${column.region}-${column.delay}`}
                        scope="col"
                        className="num px-1 font-medium whitespace-nowrap text-ink-subtle"
                      >
                        {column.region} D{column.delay}
                      </th>
                    ))}
                    {totalled && (
                      <th
                        scope="col"
                        title={TOTAL_NOTE}
                        className="w-16 px-1 font-medium text-ink-subtle"
                      >
                        Total
                      </th>
                    )}
                  </tr>
                </thead>
                <tbody>
                  {data.categories.map((category) => (
                    <tr key={category.id}>
                      <th
                        scope="row"
                        className="truncate pr-3 text-left font-normal text-ink-muted"
                        title={category.name}
                      >
                        {category.name}
                      </th>
                      {data.columns.map((column) => {
                        const id = `${column.region}-${column.delay}`
                        const cell = cells.get(key(category.id, column.region, column.delay))
                        if (!cell) {
                          return (
                            <td key={id} className="num text-center text-ink-subtle">
                              {DASH}
                            </td>
                          )
                        }
                        const ranked = view === 'multiplier'
                        const topOfRow = ranked && cell.multiplier === bestInRow.get(category.id)
                        const topOfColumn = ranked && cell.multiplier === bestInColumn.get(id)
                        const notes = [
                          topOfRow && 'best market for this category',
                          topOfColumn && 'best category in this market',
                        ].filter(Boolean)
                        const quarter = standing(cell.alphaCount, needed, allTime)
                        const reading = `${category.name} · ${column.region} D${column.delay} · Pyramid Multiplier ${times(cell.multiplier)} · ${fmt.int(cell.alphaCount)} of your Alphas ${during}, ${quarter.note}${notes.length ? ` · ${notes.join(' · ')}` : ''}`
                        const openable = view === 'alphas' || (cell.synced && universes.has(id))
                        const isSelected =
                          view === 'alphas' &&
                          selectedCell?.categoryId === category.id &&
                          selectedCell?.region === column.region &&
                          selectedCell?.delay === column.delay
                        const face = cn(
                          'num flex h-8 w-full items-center justify-center rounded-sm border whitespace-nowrap',
                          ranked ? cn('text-ink', tint(cell.multiplier)) : quarter.face,
                          topOfRow
                            ? 'border-t-2 border-b-2 border-t-ink border-b-ink'
                            : 'border-t-hairline-strong border-b-hairline-strong',
                          topOfColumn
                            ? 'border-l-2 border-r-2 border-l-ink border-r-ink'
                            : 'border-l-hairline-strong border-r-hairline-strong',
                        )
                        const shown = ranked ? times(cell.multiplier) : quarter.label
                        return (
                          <td key={id}>
                            {openable ? (
                              <button
                                type="button"
                                title={
                                  view === 'alphas'
                                    ? `${reading} · click to filter submitted Alphas`
                                    : `${reading} · open these Data Fields`
                                }
                                className={cn(
                                  face,
                                  'cursor-pointer hover:brightness-115',
                                  isSelected &&
                                    'ring-2 ring-primary ring-offset-1 ring-offset-surface-1',
                                )}
                                onClick={() =>
                                  openPyramid(category.id, column.region, column.delay)
                                }
                              >
                                {shown}
                              </button>
                            ) : (
                              <span
                                title={`${reading} · not downloaded, sync this market to browse its Data Fields`}
                                className={face}
                              >
                                {shown}
                              </span>
                            )}
                          </td>
                        )
                      })}
                      {totalled && (
                        <td className={TOTAL_CELL} title={`${category.name}: ${TOTAL_NOTE}`}>
                          {fmt.int(rowTotals.get(category.id) ?? 0)}
                        </td>
                      )}
                    </tr>
                  ))}
                </tbody>
                {totalled && (
                  <tfoot>
                    <tr>
                      <th
                        scope="row"
                        title={TOTAL_NOTE}
                        className="pr-3 text-left font-medium text-ink-subtle"
                      >
                        Total
                      </th>
                      {data.columns.map((column) => {
                        const id = `${column.region}-${column.delay}`
                        return (
                          <td
                            key={id}
                            className={TOTAL_CELL}
                            title={`${column.region} D${column.delay}: ${TOTAL_NOTE}`}
                          >
                            {fmt.int(columnTotals.get(id) ?? 0)}
                          </td>
                        )
                      })}
                      <td className={cn(TOTAL_CELL, 'text-ink')} title={TOTAL_NOTE}>
                        {fmt.int(total)}
                      </td>
                    </tr>
                  </tfoot>
                )}
              </table>
            </div>
          </div>
        )}
        {data && data.categories.length > 0 && (
          <Legend view={view} needed={needed} allTime={allTime} />
        )}

        {view === 'alphas' && data && (
          <div className="mt-6 flex flex-col gap-3 border-t border-hairline pt-5">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex flex-wrap items-center gap-2">
                <h3 className="text-body font-semibold text-ink">
                  Submitted Alphas ({fmt.int(visibleSubmittedAlphas.length)}
                  {selectedCell || alphaSearch
                    ? ` of ${fmt.int(data.submittedAlphas?.length ?? 0)}`
                    : ''}
                  )
                </h3>
                <Badge tone="neutral">{allTime ? 'All Time' : data.period}</Badge>
                {selectedCell && (
                  <span className="inline-flex items-center gap-1.5 rounded-pill border border-primary/40 bg-primary-subtle px-2.5 py-0.5 text-caption font-medium text-ink">
                    {selectedCell.categoryId} · {selectedCell.region} D{selectedCell.delay}
                    {universes.has(`${selectedCell.region}-${selectedCell.delay}`) && (
                      <button
                        type="button"
                        onClick={() =>
                          browsePyramidFields(
                            selectedCell.categoryId,
                            selectedCell.region,
                            selectedCell.delay,
                          )
                        }
                        className="inline-flex items-center gap-0.5 text-primary hover:underline"
                      >
                        Fields
                        <ExternalLinkIcon className="size-3" />
                      </button>
                    )}
                    <button
                      type="button"
                      aria-label="Clear pyramid filter"
                      onClick={() => setSelectedCell(null)}
                      className="text-ink-subtle hover:text-ink"
                    >
                      <XIcon className="size-3.5" />
                    </button>
                  </span>
                )}
              </div>
              <div className="flex flex-wrap items-center gap-2">
                {regionChoices.length > 2 && (
                  <Select
                    label="Region"
                    items={regionChoices}
                    value={regionFilter}
                    onChange={setRegionFilter}
                  />
                )}
                <Select
                  label="Sort by"
                  items={ALPHA_SORTS}
                  value={alphaSortKey}
                  onChange={(next) => setAlphaSortKey(next as AlphaSortKey)}
                />
                <button
                  type="button"
                  onClick={() => setAlphaSortDesc((d) => !d)}
                  aria-label={alphaSortDesc ? 'Sort ascending' : 'Sort descending'}
                  title={alphaSortDesc ? 'Descending (high to low)' : 'Ascending (low to high)'}
                  className="inline-flex h-8 cursor-pointer items-center gap-1 rounded-md border border-hairline bg-surface-2 px-2.5 text-caption font-medium text-ink-muted transition-colors hover:border-hairline-strong hover:text-ink"
                >
                  <ArrowUpDownIcon className="size-3.5" aria-hidden />
                  {alphaSortDesc ? 'Desc' : 'Asc'}
                </button>
                <Input
                  type="search"
                  value={alphaSearch}
                  onChange={(e) => setAlphaSearch(e.currentTarget.value)}
                  placeholder="Search ID, expression, region, pyramid..."
                  className="w-full sm:w-64"
                />
              </div>
            </div>

            {visibleSubmittedAlphas.length === 0 ? (
              <Empty title="No submitted Alphas found">
                {selectedCell
                  ? `No submitted Alphas matched ${selectedCell.categoryId} in ${selectedCell.region} D${selectedCell.delay} (${data.period}).`
                  : `No submitted Alphas synced for ${data.period}. Sync your account or pick another quarter.`}
              </Empty>
            ) : (
              <div className="max-h-96 overflow-auto rounded-lg border border-hairline">
                <table className="w-full min-w-180 border-collapse text-left text-body-compact">
                  <thead className="sticky top-0 border-b border-hairline bg-surface-2 text-caption font-medium text-ink-subtle">
                    <tr>
                      <th className="px-3 py-2">Alpha</th>
                      <th className="px-3 py-2">Market</th>
                      <th className="px-3 py-2">Pyramids</th>
                      <th className="px-3 py-2 text-right">Sharpe</th>
                      <th className="px-3 py-2 text-right">After-Cost</th>
                      <th className="px-3 py-2 text-right">Fitness</th>
                      <th className="px-3 py-2 text-right">Turnover</th>
                      <th className="px-3 py-2 text-right">Returns</th>
                      <th className="px-3 py-2 text-right">Margin</th>
                      <th className="px-3 py-2 text-right">Submitted</th>
                    </tr>
                  </thead>
                  <tbody className="divide-y divide-hairline">
                    {visibleSubmittedAlphas.map((a) => (
                      <tr key={a.alphaId} className="hover:bg-surface-2/60">
                        <td className="px-3 py-2 align-top">
                          <Link
                            to="/alpha/$alphaId"
                            params={{ alphaId: a.alphaId }}
                            className={cn(LINK, 'num font-semibold')}
                          >
                            {a.name || a.alphaId}
                          </Link>
                          <p
                            className="mt-0.5 max-w-md truncate font-mono text-[11px] text-ink-subtle"
                            title={a.expression}
                          >
                            {a.expression}
                          </p>
                        </td>
                        <td className="num px-3 py-2 align-top whitespace-nowrap text-ink-muted">
                          {a.region} D{a.delay} · {a.universe}
                        </td>
                        <td className="px-3 py-2 align-top">
                          <div className="flex flex-wrap gap-1">
                            {a.pyramids.length > 0 ? (
                              a.pyramids.map((p) => (
                                <span
                                  key={p}
                                  className="rounded-xs border border-hairline bg-surface-2 px-1.5 py-0.5 text-[11px] text-ink-muted"
                                >
                                  {p}
                                </span>
                              ))
                            ) : (
                              <span className="text-caption text-ink-subtle">{DASH}</span>
                            )}
                          </div>
                        </td>
                        <td className="num px-3 py-2 text-right align-top">
                          {a.sharpe != null ? fmt.ratio(a.sharpe) : DASH}
                        </td>
                        <td className="num px-3 py-2 text-right align-top text-pnl-positive-text">
                          {a.afterCostSharpe != null ? fmt.ratio(a.afterCostSharpe) : DASH}
                        </td>
                        <td className="num px-3 py-2 text-right align-top">
                          {a.fitness != null ? fmt.ratio(a.fitness) : DASH}
                        </td>
                        <td className="num px-3 py-2 text-right align-top">
                          {a.turnover != null ? fmt.pct(a.turnover, 1) : DASH}
                        </td>
                        <td className="num px-3 py-2 text-right align-top">
                          {a.returns != null ? fmt.pct(a.returns, 2) : DASH}
                        </td>
                        <td className="num px-3 py-2 text-right align-top">
                          {a.margin != null ? fmt.bps(a.margin, 1) : DASH}
                        </td>
                        <td className="num px-3 py-2 text-right align-top whitespace-nowrap text-ink-subtle">
                          {a.dateSubmitted ? fmt.date(a.dateSubmitted) : DASH}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}
          </div>
        )}
      </Panel>
    </Page>
  )
}
