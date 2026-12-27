import { useQuery } from '@tanstack/react-query'
import { ChevronRightIcon, XIcon } from 'lucide-react'
import { useMemo, useState } from 'react'
import { http, qs } from '@/api/http'
import { cn } from '@/lib/cn'
import { fmt } from '@/lib/format'
import { useDebounced } from '@/lib/use-debounced'
import { Button, Checkbox, Input, Segmented } from '@/ui/kit'

export interface FieldOption {
  name: string
  count?: number
  category?: string
  subcategory?: string
  dataset?: string
}

interface CatalogSearchHit {
  id: string
  description?: string
  alphaCount?: number
}

/** Infer BRAIN dataset category/dataset cleanly when taxonomy metadata is absent. */
export function inferFieldCategory(name: string): { category: string; dataset: string } {
  const lower = name.toLowerCase()
  if (lower.startsWith('fnd') || lower.startsWith('fn_'))
    return { category: 'Fundamental', dataset: lower.split('_')[0] ?? 'fundamental' }
  if (lower.startsWith('anl') || lower.startsWith('est'))
    return { category: 'Analyst', dataset: lower.split('_')[0] ?? 'analyst' }
  if (lower.startsWith('nws') || lower.startsWith('news'))
    return { category: 'News', dataset: lower.split('_')[0] ?? 'news' }
  if (lower.startsWith('opt'))
    return { category: 'Option', dataset: lower.split('_')[0] ?? 'option' }
  if (lower.startsWith('mdl')) return { category: 'Model', dataset: lower.split('_')[0] ?? 'model' }
  if (lower.startsWith('scl') || lower.startsWith('snt') || lower.startsWith('social'))
    return { category: 'Social Media', dataset: lower.split('_')[0] ?? 'social_media' }
  if (
    /^(close|open|high|low|volume|vwap|returns|cap|adv\d*|sharesout|split|dividend)$/.test(lower) ||
    lower.startsWith('pv')
  ) {
    return { category: 'Price Volume', dataset: 'Price Volume Data' }
  }
  if (/^(sector|industry|subindustry|country|exchange|market|currency)$/.test(lower)) {
    return { category: 'Grouping & Universe', dataset: 'GICS & Market Groups' }
  }
  return { category: 'Other Fields', dataset: 'Uncategorized' }
}

/** Extract FastExpr data-field identifiers (skipping operators followed by '(' and named args before '='). */
export function extractExpressionFields(expr: string): string[] {
  const fields: string[] = []
  const re = /\b([A-Za-z_][A-Za-z0-9_]*)\b(\s*[(=])?/g
  let match = re.exec(expr)
  while (match !== null) {
    const raw = match[1]
    const suffix = match[2]
    match = re.exec(expr)
    if (!raw || suffix) continue
    const token = raw.toLowerCase()
    if (
      token === 'true' ||
      token === 'false' ||
      token === 'nan' ||
      token === 'inf' ||
      token === 'null'
    ) {
      continue
    }
    if (!fields.includes(token)) fields.push(token)
  }
  return fields
}

interface DatasetNode {
  key: string
  label: string
  fields: FieldOption[]
  fieldNames: string[]
  totalCount: number
}

interface CategoryNode {
  key: string
  label: string
  datasets: DatasetNode[]
  fieldNames: string[]
  totalCount: number
}

export function FieldFilter({
  options,
  selected,
  every,
  onChange,
}: {
  options: FieldOption[]
  selected: string[]
  every: boolean
  onChange: (fields: string[], every: boolean) => void
}) {
  const [query, setQuery] = useState('')
  const [open, setOpen] = useState<ReadonlySet<string>>(() => new Set())
  const quietQuery = useDebounced(query, 200)
  const trimmed = quietQuery.trim()

  const remoteSearch = useQuery({
    queryKey: ['catalog', 'field-search', trimmed],
    queryFn: () => http.get<CatalogSearchHit[]>(`/api/catalog/field-search${qs({ q: trimmed })}`),
    enabled: trimmed.length >= 2,
    staleTime: 60_000,
  })

  const mergedOptions = useMemo(() => {
    const byName = new Map<string, FieldOption>()
    for (const o of options) {
      const name = o.name.toLowerCase()
      const inferred = inferFieldCategory(name)
      byName.set(name, {
        name,
        ...(o.count !== undefined ? { count: o.count } : {}),
        category: o.category || inferred.category,
        ...(o.subcategory !== undefined ? { subcategory: o.subcategory } : {}),
        dataset: o.dataset || inferred.dataset,
      })
    }
    for (const r of remoteSearch.data ?? []) {
      const name = r.id.toLowerCase()
      if (!byName.has(name)) {
        const inferred = inferFieldCategory(name)
        byName.set(name, {
          name,
          ...(r.alphaCount !== undefined ? { count: r.alphaCount } : {}),
          category: inferred.category,
          dataset: inferred.dataset,
        })
      }
    }
    for (const s of selected) {
      const name = s.toLowerCase()
      if (!byName.has(name)) {
        const inferred = inferFieldCategory(name)
        byName.set(name, {
          name,
          count: 0,
          category: inferred.category,
          dataset: inferred.dataset,
        })
      }
    }
    return [...byName.values()]
  }, [options, remoteSearch.data, selected])

  const term = query.trim().toLowerCase()

  const tree = useMemo<CategoryNode[]>(() => {
    const catMap = new Map<string, Map<string, FieldOption[]>>()
    for (const f of mergedOptions) {
      const cat = f.category || 'Other Fields'
      const ds = f.dataset || 'Uncategorized'
      const dsMap = catMap.get(cat) ?? new Map<string, FieldOption[]>()
      const list = dsMap.get(ds) ?? []
      list.push(f)
      dsMap.set(ds, list)
      catMap.set(cat, dsMap)
    }

    const categories: CategoryNode[] = []
    for (const [catName, dsMap] of catMap) {
      const catMatches = !term || catName.toLowerCase().includes(term)
      const datasets: DatasetNode[] = []
      for (const [dsName, fList] of dsMap) {
        const dsMatches = catMatches || dsName.toLowerCase().includes(term)
        const visibleFields = fList
          .filter(
            (f) => dsMatches || f.name.toLowerCase().includes(term) || selected.includes(f.name),
          )
          .sort((a, b) => (b.count ?? 0) - (a.count ?? 0) || a.name.localeCompare(b.name))
        if (visibleFields.length === 0) continue
        const totalCount = visibleFields.reduce((s, f) => s + (f.count ?? 0), 0)
        datasets.push({
          key: `ds:${catName}:${dsName}`,
          label: dsName,
          fields: visibleFields,
          fieldNames: visibleFields.map((f) => f.name),
          totalCount,
        })
      }
      if (datasets.length === 0) continue
      datasets.sort((a, b) => b.totalCount - a.totalCount || a.label.localeCompare(b.label))
      const fieldNames = datasets.flatMap((d) => d.fieldNames)
      const totalCount = datasets.reduce((s, d) => s + d.totalCount, 0)
      categories.push({
        key: `cat:${catName}`,
        label: catName,
        datasets,
        fieldNames,
        totalCount,
      })
    }
    return categories.sort((a, b) => b.totalCount - a.totalCount || a.label.localeCompare(b.label))
  }, [mergedOptions, term, selected])

  const chosen = useMemo(() => new Set(selected), [selected])

  const toggleIds = (ids: string[], on: boolean) => {
    const next = new Set(selected)
    for (const id of ids) {
      if (on) next.add(id)
      else next.delete(id)
    }
    onChange([...next], every)
  }

  const expand = (key: string) =>
    setOpen((current) => {
      const next = new Set(current)
      if (next.has(key)) next.delete(key)
      else next.add(key)
      return next
    })

  const isOpen = (key: string) => term !== '' || open.has(key)

  return (
    <div className="flex min-w-0 flex-col gap-2">
      <div className="flex min-h-7 flex-wrap items-center justify-between gap-2">
        <span className="text-body-compact text-ink-muted">
          {selected.length === 0 ? (
            'Tick categories, datasets or fields.'
          ) : (
            <>
              <span className="num font-medium text-ink">{fmt.int(selected.length)}</span>{' '}
              {selected.length === 1 ? 'field selected' : 'fields selected'}
            </>
          )}
        </span>
        <div className="flex items-center gap-2">
          {selected.length > 1 && (
            <Segmented
              label="How selected fields combine"
              value={every ? 'all' : 'any'}
              onChange={(v) => onChange(selected, v === 'all')}
              items={[
                { value: 'any', label: 'Any of these' },
                { value: 'all', label: 'All of these' },
              ]}
            />
          )}
          {selected.length > 0 && (
            <Button size="sm" variant="ghost" onClick={() => onChange([], every)}>
              Clear
            </Button>
          )}
        </div>
      </div>

      {selected.length > 0 && (
        <div className="flex flex-wrap gap-1.5">
          {selected.map((name) => (
            <span
              key={name}
              className="inline-flex items-center gap-1 rounded-pill border border-hairline-strong bg-surface-2 px-2 py-0.5 font-mono text-[11px] text-ink"
            >
              <span>{name}</span>
              <button
                type="button"
                aria-label={`Remove ${name}`}
                onClick={() => toggleIds([name], false)}
                className="text-ink-subtle hover:text-ink"
              >
                <XIcon className="size-3" aria-hidden />
              </button>
            </span>
          ))}
        </div>
      )}

      <Input
        placeholder="Search Categories, Datasets and Fields"
        aria-label="Search Categories, Datasets and Fields"
        value={query}
        onChange={(e) => setQuery(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === 'Enter' && term) {
            e.preventDefault()
            toggleIds([term], !chosen.has(term))
          }
        }}
      />

      <div
        role="group"
        aria-label="Fields by category"
        className="flex max-h-80 flex-col overflow-y-auto rounded-md border border-hairline py-1"
      >
        {tree.length === 0 ? (
          <p className="px-3 py-2 text-body-compact text-ink-subtle">
            {mergedOptions.length === 0
              ? 'No fields extracted yet. Sync from BRAIN or search to add.'
              : 'No match.'}
          </p>
        ) : (
          tree.map((cat) => (
            <div key={cat.key} className="flex flex-col">
              <FieldTreeRow
                depth={0}
                label={cat.label}
                ids={cat.fieldNames}
                chosen={chosen}
                count={cat.totalCount > 0 ? cat.totalCount : cat.fieldNames.length}
                open={isOpen(cat.key)}
                onExpand={() => expand(cat.key)}
                onToggle={(on) => toggleIds(cat.fieldNames, on)}
              />
              {isOpen(cat.key) &&
                cat.datasets.map((ds) => (
                  <div key={ds.key} className="flex flex-col">
                    <FieldTreeRow
                      depth={1}
                      label={ds.label}
                      ids={ds.fieldNames}
                      chosen={chosen}
                      count={ds.totalCount > 0 ? ds.totalCount : ds.fieldNames.length}
                      open={isOpen(ds.key)}
                      onExpand={() => expand(ds.key)}
                      onToggle={(on) => toggleIds(ds.fieldNames, on)}
                    />
                    {isOpen(ds.key) &&
                      ds.fields.map((f) => (
                        <FieldTreeRow
                          key={f.name}
                          depth={2}
                          label={f.name}
                          mono
                          ids={[f.name]}
                          chosen={chosen}
                          count={f.count ?? null}
                          onToggle={(on) => toggleIds([f.name], on)}
                        />
                      ))}
                  </div>
                ))}
            </div>
          ))
        )}
      </div>
    </div>
  )
}

function FieldTreeRow({
  depth,
  label,
  mono,
  ids,
  chosen,
  count,
  open,
  onExpand,
  onToggle,
}: {
  depth: 0 | 1 | 2
  label: string
  mono?: boolean
  ids: string[]
  chosen: Set<string>
  count: number | null
  open?: boolean
  onExpand?: () => void
  onToggle: (on: boolean) => void
}) {
  const on = ids.filter((id) => chosen.has(id)).length
  const all = ids.length > 0 && on === ids.length
  const some = on > 0 && !all

  return (
    <div
      className={cn(
        'flex h-7 shrink-0 items-center gap-1 pr-3 text-body-compact transition-colors hover:bg-surface-2',
        depth === 0 ? 'pl-1.5' : depth === 1 ? 'pl-6' : 'pl-10.5',
      )}
    >
      {onExpand ? (
        <button
          type="button"
          aria-label={`${open ? 'Collapse' : 'Expand'} ${label}`}
          aria-expanded={open}
          onClick={onExpand}
          className="shrink-0 rounded-xs p-0.5 text-ink-subtle transition-colors hover:text-ink"
        >
          <ChevronRightIcon
            className={cn('size-3.5 transition-transform', open && 'rotate-90')}
            aria-hidden
          />
        </button>
      ) : (
        <span className="w-4.5 shrink-0" aria-hidden />
      )}
      <Checkbox
        className="min-w-0 flex-1"
        checked={all}
        indeterminate={some}
        onChange={onToggle}
        label={
          <span
            title={label}
            className={cn(
              'truncate text-body-compact',
              depth === 0 && 'font-medium',
              mono && 'font-mono text-xs',
              on > 0 ? 'text-ink' : 'text-ink-muted',
            )}
          >
            {label}
          </span>
        }
      />
      {count != null && <span className="num shrink-0 text-ink-subtle">{fmt.int(count)}</span>}
    </div>
  )
}
