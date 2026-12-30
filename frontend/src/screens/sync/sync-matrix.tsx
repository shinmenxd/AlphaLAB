import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { useNavigate } from '@tanstack/react-router'
import { RefreshCwIcon, XIcon } from 'lucide-react'
import { type CSSProperties, type ReactNode, useEffect, useMemo, useRef, useState } from 'react'
import { toast } from 'sonner'
import { catalog } from '@/api/catalog'
import { http } from '@/api/http'
import { REGION_AGNOSTIC_REGION } from '@/api/platform'
import type { CatalogSyncProgress, Scope, SyncMarket, SyncRun } from '@/api/types'
import { cn } from '@/lib/cn'
import { DASH, fmt } from '@/lib/format'
import { useLive } from '@/lib/live'
import { useNow } from '@/lib/now'
import { STAT } from '@/screens/data/state'
import AILoader from '@/ui/ai-loader'
import { Button, Empty, ErrorNotice, Metric, Notice, Panel, Progress, Skeleton } from '@/ui/kit'
import { Confirm } from '@/ui/overlay'

type TileState = SyncMarket['state']

const HALF: Record<TileState, string> = {
  waiting: 'bg-surface-3',
  fetching:
    'animate-sweep bg-[length:200%_100%] bg-[linear-gradient(90deg,color-mix(in_srgb,var(--color-ink)_15%,transparent),color-mix(in_srgb,var(--color-ink)_70%,transparent),color-mix(in_srgb,var(--color-ink)_15%,transparent))]',
  fields: 'bg-ink-disabled',
  details: 'animate-pulse bg-ink-disabled ring-1 ring-ink ring-inset',
  done: 'bg-ink',
  failed: 'bg-pnl-negative-dim',
}

const LEGEND: [TileState, string][] = [
  ['waiting', 'Not Synced'],
  ['fetching', 'Fetching Fields'],
  ['fields', 'Partial / cached'],
  ['details', 'Filling Details'],
  ['done', 'Synced'],
  ['failed', 'Failed'],
]
const LABEL = Object.fromEntries(LEGEND) as Record<TileState, string>

const NO_DELAY =
  'bg-[repeating-linear-gradient(135deg,var(--color-hairline-strong)_0_1px,transparent_1px_5px)]'

const keyOf = (region: string, delay: number, universe: string) => `${region}|${delay}|${universe}`

function seconds(from: string | null | undefined, to: string | null | undefined): number | null {
  if (!from || !to) return null
  const span = (Date.parse(to) - Date.parse(from)) / 1000
  return Number.isFinite(span) && span >= 0 ? span : null
}

function Elapsed({ since }: { since: string }) {
  const now = useNow(1000)
  return <span className="num text-ink">{fmt.duration((now - Date.parse(since)) / 1000)}</span>
}

function ownRun(run: SyncRun | null | undefined, regionAgnostic: boolean) {
  const markets = run?.markets ?? []
  const mine =
    markets.length === 0
      ? (run?.region === REGION_AGNOSTIC_REGION) === regionAgnostic
      : markets.every((m) => (m.region === REGION_AGNOSTIC_REGION) === regionAgnostic)
  const full = run?.all && mine ? run : null
  return { full, running: full?.status === 'RUNNING' ? full : null }
}

function syncLabel(progress: CatalogSyncProgress) {
  if (!progress.currentMarket) return 'Discovering available markets'
  if (progress.currentDataset) return `Fetching ${progress.currentDataset}`
  if (progress.phase === 'saving') return `Saving ${progress.currentMarket}`
  if (progress.phase === 'datasets') return `Listing datasets for ${progress.currentMarket}`
  return `Fetching fields for ${progress.currentMarket}`
}

function useSyncProgress() {
  const live = useLive((s) => s.sync) as CatalogSyncProgress | null
  const snapshot = useQuery({
    queryKey: ['catalog', 'sync-progress'],
    queryFn: () => http.get<CatalogSyncProgress | { status: 'IDLE' }>('/api/catalog/sync-progress'),
    refetchInterval: (query) =>
      query.state.data?.status === 'RUNNING' || live?.status === 'RUNNING' ? 1500 : 8000,
  })
  const current = snapshot.data?.status === 'IDLE' ? undefined : snapshot.data
  const run =
    current && (!live || current.id > live.id || (current.id === live.id && current.finishedAt))
      ? current
      : (live ?? current ?? null)
  return {
    run,
    liveProgress: run?.status === 'RUNNING' && run.region !== REGION_AGNOSTIC_REGION ? run : null,
  }
}

export function SyncHero({
  scope,
  onPick,
}: {
  scope: Scope
  onPick: (change: Partial<Scope>) => void
}) {
  const queryClient = useQueryClient()
  const markets = useQuery({
    queryKey: ['catalog', 'markets'],
    queryFn: catalog.markets,
    staleTime: 60 * 60 * 1000,
  })
  const scopes = useQuery({
    queryKey: ['catalog', 'scopes'],
    queryFn: catalog.scopes,
  })
  const catalogStatus = useQuery({
    queryKey: ['catalog', 'status'],
    queryFn: catalog.status,
  })
  const size = useQuery({
    queryKey: ['catalog', 'size'],
    queryFn: catalog.size,
  })
  const { run, liveProgress } = useSyncProgress()
  const { full, running } = ownRun(run, false)
  const settled = run && run.status !== 'RUNNING' ? `${run.id}:${run.status}` : null
  const seen = useRef<string | null>(null)
  useEffect(() => {
    if (settled && seen.current !== settled) {
      seen.current = settled
      void queryClient.invalidateQueries({ queryKey: ['catalog'] })
    }
  }, [settled, queryClient])

  const [cancelId, setCancelId] = useState<number | null>(null)
  const cancel = useMutation({
    mutationFn: catalog.cancel,
    onSuccess: (result) => {
      toast.success(result.cancelled ? 'Sync cancelled' : 'The sync had already finished')
      void queryClient.invalidateQueries({ queryKey: ['catalog'] })
    },
    onSettled: () => setCancelId(null),
  })

  const layout = useMemo(() => {
    const list = markets.data ?? []
    const delays = [...new Set(list.map((m) => m.delay))].sort((a, b) => a - b)
    const universes = new Map<string, string[]>()
    for (const m of list) {
      const column = universes.get(m.region) ?? []
      if (!column.includes(m.universe)) column.push(m.universe)
      universes.set(m.region, column)
    }
    const ordinary = [...universes.keys()]
      .filter((r) => r !== REGION_AGNOSTIC_REGION)
      .sort(
        (a, b) =>
          (universes.get(b)?.length ?? 0) - (universes.get(a)?.length ?? 0) || a.localeCompare(b),
      )
    const ordinaryMarkets = list.filter((m) => m.region !== REGION_AGNOSTIC_REGION)
    const exists = new Set(list.map((m) => keyOf(m.region, m.delay, m.universe)))
    return { total: ordinaryMarkets.length, regions: ordinary, delays, universes, exists }
  }, [markets.data])

  const states = useMemo(() => {
    const map = new Map<string, { state: TileState; fields: number | null }>()
    const verified = new Set(
      (catalogStatus.data?.markets ?? [])
        .filter((market) => market.complete)
        .map((market) => keyOf(market.region, market.delay, market.universe)),
    )
    for (const r of scopes.data ?? []) {
      const key = keyOf(r.region, r.delay, r.universe)
      map.set(key, { state: verified.has(key) ? 'done' : 'fields', fields: r.fields })
    }
    for (const m of full?.markets ?? []) {
      const key = keyOf(m.region, m.delay, m.universe)
      if (running || m.state === 'failed' || m.state === 'fields')
        map.set(key, {
          state: m.state,
          fields: m.fields ?? map.get(key)?.fields ?? null,
        })
    }
    return map
  }, [scopes.data, catalogStatus.data, full, running])

  const held = (scopes.data ?? []).filter(
    (r) =>
      r.region !== REGION_AGNOSTIC_REGION &&
      layout.exists.has(keyOf(r.region, r.delay, r.universe)),
  )
  const syncedMarkets = held.filter(
    (market) => states.get(keyOf(market.region, market.delay, market.universe))?.state === 'done',
  ).length
  const syncedFields = held.reduce((sum, r) => sum + r.fields, 0)
  const finished = seconds(full?.startedAt, full?.finishedAt)
  const regionsSynced = new Set(held.map((r) => r.region)).size

  return (
    <Panel
      title="BRAIN Datasets"
      description={
        <span className="mt-1.5 flex flex-wrap items-center gap-2">
          {liveProgress ? (
            <>
              <span className={STAT}>{syncLabel(liveProgress)}</span>
              <span className={STAT}>
                <span className="num text-ink">
                  {fmt.int(liveProgress.doneMarkets)}/{fmt.int(liveProgress.totalMarkets)}
                </span>
                markets
              </span>
              <span className={STAT}>
                <span className="num text-ink">{liveProgress.percent}%</span>
              </span>
              {Boolean(liveProgress.marketDatasetsTotal) && (
                <span className={STAT}>
                  {fmt.int(liveProgress.marketDatasetsDone ?? 0)}/
                  {fmt.int(liveProgress.marketDatasetsTotal ?? 0)} datasets in current market
                  {' · '}
                  {fmt.int(liveProgress.marketFieldsFetched ?? 0)} fields fetched
                </span>
              )}
              <span className={STAT}>
                Elapsed{' '}
                <span className="num text-ink">
                  {liveProgress.startedAt ? (
                    <Elapsed since={liveProgress.startedAt} />
                  ) : (
                    fmt.duration(liveProgress.elapsedSeconds)
                  )}
                </span>
              </span>
              {liveProgress.etaSeconds != null && liveProgress.etaSeconds > 0 && (
                <span className={STAT}>
                  ETA <span className="num text-ink">~{fmt.duration(liveProgress.etaSeconds)}</span>
                </span>
              )}
            </>
          ) : running ? (
            <>
              <span className={STAT}>
                {running.stage === 'details' ? 'Filling in Dataset Details' : 'Syncing Data Fields'}
              </span>
              <span className={STAT}>
                <span className="num text-ink">
                  {fmt.int(running.scopesDone)}/{fmt.int(running.scopesTotal)}
                </span>
                markets
              </span>
              <span className={STAT}>
                <span className="num text-ink">{fmt.pct(running.fraction, 0)}</span>
              </span>
              {running.startedAt && (
                <span className={STAT}>
                  <Elapsed since={running.startedAt} />
                </span>
              )}
            </>
          ) : (
            <>
              <span className={STAT}>
                <span className="num text-ink">{fmt.int(syncedMarkets)}</span>of
                <span className="num text-ink">{fmt.int(layout.total)}</span>
                markets synced
              </span>
              <span className={STAT}>
                <span className="num text-ink">{fmt.int(syncedFields)}</span>
                fields
              </span>
            </>
          )}
        </span>
      }
      actions={
        running ? (
          <Button
            variant="danger"
            size="sm"
            loading={cancel.isPending}
            onClick={() => setCancelId(running.id)}
          >
            {!cancel.isPending && <XIcon />}
            Cancel Sync
          </Button>
        ) : (
          <SyncButton variant="primary" disabled={run?.status === 'RUNNING'}>
            Sync
          </SyncButton>
        )
      }
      bodyClassName="flex flex-col gap-4"
    >
      {(liveProgress || running) && (
        <div className="flex flex-wrap items-center justify-between gap-2 rounded-md border border-hairline bg-surface-2 px-3 py-2">
          <AILoader
            variant="bar"
            label={
              liveProgress
                ? syncLabel(liveProgress)
                : running?.stage === 'details'
                  ? 'Filling dataset details'
                  : 'Syncing data fields'
            }
            showElapsed
          />
          <span className="num text-body-compact tabular-nums text-ink-muted">
            {liveProgress
              ? `${fmt.int(liveProgress.doneMarkets)}/${fmt.int(liveProgress.totalMarkets)} (${liveProgress.percent}%)`
              : running
                ? `${fmt.int(running.scopesDone)}/${fmt.int(running.scopesTotal)} (${fmt.pct(running.fraction, 0)})`
                : null}
          </span>
        </div>
      )}
      {liveProgress && (
        <Progress
          value={
            liveProgress.totalMarkets > 0 ? liveProgress.doneMarkets / liveProgress.totalMarkets : 0
          }
        />
      )}
      {markets.isError && (
        <ErrorNotice error={markets.error} title="Could not list BRAIN's markets" />
      )}
      {scopes.isError && (
        <ErrorNotice error={scopes.error} title="Could not read which markets are synced" />
      )}
      {full && !running && full.error && (
        <Notice
          tone={full.status === 'FAILED' ? 'error' : 'warn'}
          title={
            full.status === 'FAILED'
              ? 'The sync failed'
              : full.status === 'CANCELLED'
                ? 'The sync was cancelled'
                : 'Some markets still need syncing'
          }
        >
          {full.error}
        </Notice>
      )}

      {markets.isPending ? (
        <div className="flex flex-col gap-3">
          <AILoader variant="grid" label="Loading BRAIN markets" showElapsed />
          <Skeleton className="h-64" />
        </div>
      ) : layout.total === 0 ? (
        !markets.isError && <Empty title="BRAIN offered no markets" />
      ) : (
        <div className="-m-1 overflow-x-auto p-1">
          <div
            role="group"
            aria-label="Sync matrix: Region by Universe, each split into Delay 0 and Delay 1"
            className="grid grid-cols-2 gap-3 min-[520px]:grid-cols-3 md:min-w-max md:grid-cols-(--sync-region-columns) md:gap-2"
            style={
              {
                '--sync-region-columns': `repeat(${layout.regions.length}, minmax(112px, 1fr))`,
              } as CSSProperties
            }
          >
            {layout.regions.map((region) => (
              <div key={region} className="flex flex-col gap-1.5">
                <div className="flex min-w-0 items-baseline justify-between gap-2 px-1">
                  <span className="num min-w-0 truncate text-body font-medium text-ink">
                    {region}
                  </span>
                  <span className="num shrink-0 text-caption text-ink-subtle">
                    {layout.delays.map((d) => `D${d}`).join(' · ')}
                  </span>
                </div>
                {(layout.universes.get(region) ?? []).map((universe) => (
                  <div
                    key={universe}
                    className="flex flex-col gap-1 rounded-md border border-hairline bg-surface-2 p-1.5"
                  >
                    <span
                      className="num truncate px-0.5 text-caption text-ink-subtle"
                      title={universe}
                    >
                      {universe}
                    </span>
                    <div
                      className="grid gap-1"
                      style={{
                        gridTemplateColumns: `repeat(${layout.delays.length}, minmax(0, 1fr))`,
                      }}
                    >
                      {layout.delays.map((delay) => {
                        const key = keyOf(region, delay, universe)
                        if (!layout.exists.has(key)) {
                          return (
                            <span
                              key={delay}
                              title={`${region} · ${universe} has no Delay ${delay}`}
                              className={cn(
                                'flex min-h-11 items-center justify-center rounded-xs text-caption text-ink-subtle md:min-h-5',
                                NO_DELAY,
                              )}
                            >
                              <span className="md:hidden">D{delay}</span>
                            </span>
                          )
                        }
                        const tile = states.get(key) ?? {
                          state: 'waiting' as const,
                          fields: null,
                        }
                        const selected =
                          scope.region === region &&
                          scope.delay === delay &&
                          scope.universe === universe
                        const label = `${region} · Delay ${delay} · ${universe}: ${LABEL[tile.state]}${tile.fields != null ? ` · ${fmt.int(tile.fields)} fields` : ''}${selected ? ' · shown in the Data Explorer' : ''}`
                        return (
                          <button
                            key={delay}
                            type="button"
                            title={label}
                            aria-label={label}
                            onClick={() => onPick({ region, delay, universe })}
                            className={cn(
                              'flex min-h-11 items-center justify-center rounded-xs text-caption font-medium transition-colors hover:brightness-125 md:min-h-5',
                              tile.state === 'done' ? 'text-canvas' : 'text-ink',
                              HALF[tile.state],
                              selected && 'ring-2 ring-link ring-offset-1 ring-offset-surface-2',
                            )}
                          >
                            <span className="md:hidden">D{delay}</span>
                          </button>
                        )
                      })}
                    </div>
                  </div>
                ))}
              </div>
            ))}
          </div>
        </div>
      )}

      {running && <Progress value={running.fraction} label="Sync progress" />}

      {!running && finished !== null && full?.status === 'COMPLETE' && (
        <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-4">
          <Metric boxed label="Synced In" value={fmt.duration(finished)} />
          <Metric boxed label="Regions" value={fmt.int(regionsSynced || layout.regions.length)} />
          <Metric boxed label="Datasets" value={fmt.int(full.datasetsSynced)} />
          <Metric
            boxed
            label="Size"
            value={size.data ? `${fmt.int(size.data.used_bytes / 1e6)} MB` : DASH}
          />
        </div>
      )}

      <div className="flex flex-wrap items-center justify-between gap-3 text-body-compact text-ink-subtle">
        <div className="flex flex-wrap items-center gap-3">
          {LEGEND.map(([state, text]) => (
            <span key={state} className="flex items-center gap-1.5">
              <span className={cn('h-3 w-5 shrink-0 rounded-xs', HALF[state])} />
              {text}
            </span>
          ))}
          <span className="flex items-center gap-1.5">
            <span className={cn('h-3 w-5 shrink-0 rounded-xs', NO_DELAY)} />
            Not Offered
          </span>
        </div>
      </div>

      <Confirm
        open={cancelId !== null}
        onOpenChange={(open) => !open && setCancelId(null)}
        title="Cancel this sync?"
        confirmLabel="Cancel sync"
        cancelLabel="Keep syncing"
        danger
        pending={cancel.isPending}
        onConfirm={() => cancelId !== null && cancel.mutate(cancelId)}
      >
        Stops the sync. Markets that already arrived stay in the catalog; press Sync again to finish
        the rest.
      </Confirm>
    </Panel>
  )
}

export function RegionAgnosticHero({
  scope,
  onPick,
}: {
  scope: Scope
  onPick: (change: Partial<Scope>) => void
}) {
  const markets = useQuery({
    queryKey: ['catalog', 'markets'],
    queryFn: catalog.markets,
    staleTime: 60 * 60 * 1000,
  })
  const scopes = useQuery({ queryKey: ['catalog', 'scopes'], queryFn: catalog.scopes })
  const { run } = useSyncProgress()
  const { full, running } = ownRun(run, true)
  const busy = run?.status === 'RUNNING'

  const [cancelId, setCancelId] = useState<number | null>(null)
  const cancel = useMutation({
    mutationFn: catalog.cancel,
    onSuccess: (result) =>
      toast.success(result.cancelled ? 'Sync cancelled' : 'The sync had already finished'),
    onSettled: () => setCancelId(null),
  })

  const universes = useMemo(
    () => [
      ...new Set(
        (markets.data ?? [])
          .filter((m) => m.region === REGION_AGNOSTIC_REGION)
          .map((m) => m.universe),
      ),
    ],
    [markets.data],
  )
  const held = useMemo(
    () =>
      new Map(
        (scopes.data ?? [])
          .filter((r) => r.region === REGION_AGNOSTIC_REGION)
          .map((r) => [r.universe, r.fields]),
      ),
    [scopes.data],
  )
  const live = useMemo(
    () =>
      new Map<string, SyncMarket>(
        (full?.markets ?? [])
          .filter((m) => m.region === REGION_AGNOSTIC_REGION)
          .map((m) => [m.universe, m] as const),
      ),
    [full],
  )

  if (universes.length === 0) return null

  const syncedFields = [...held.values()].reduce((sum, n) => sum + n, 0)

  return (
    <Panel
      title="All Regions Catalog"
      description={
        <span className="mt-1.5 flex flex-wrap items-center gap-2">
          <span className={STAT}>
            <span className="num text-ink">{fmt.int(held.size)}</span>of
            <span className="num text-ink">{fmt.int(universes.length)}</span>
            universes synced
          </span>
          <span className={STAT}>
            <span className="num text-ink">{fmt.int(syncedFields)}</span>
            fields
          </span>
          {running?.startedAt && (
            <span className={STAT}>
              <Elapsed since={running.startedAt} />
            </span>
          )}
        </span>
      }
      actions={
        running ? (
          <Button
            variant="danger"
            size="sm"
            loading={cancel.isPending}
            onClick={() => setCancelId(running.id)}
          >
            {!cancel.isPending && <XIcon />}
            Cancel Sync
          </Button>
        ) : (
          <SyncButton regionAgnostic disabled={busy}>
            Sync All Regions
          </SyncButton>
        )
      }
      bodyClassName="flex flex-col gap-4"
    >
      <div className="grid gap-2 sm:grid-cols-3">
        {universes.map((universe) => {
          const state: TileState =
            live.get(universe)?.state ?? (held.has(universe) ? 'done' : 'waiting')
          const fields = live.get(universe)?.fields ?? held.get(universe) ?? null
          const selected = scope.region === REGION_AGNOSTIC_REGION && scope.universe === universe
          const label = `All Regions · Delay 1 · ${universe}: ${LABEL[state]}${fields != null ? ` · ${fmt.int(fields)} fields` : ''}${selected ? ' · shown in the Data Explorer' : ''}`
          return (
            <button
              key={universe}
              type="button"
              title={label}
              aria-label={label}
              onClick={() => onPick({ region: REGION_AGNOSTIC_REGION, delay: 1, universe })}
              className={cn(
                'flex flex-col gap-1.5 rounded-md border border-hairline bg-surface-2 p-2 text-left transition-colors hover:border-hairline-strong',
                selected && 'ring-2 ring-link ring-offset-1 ring-offset-surface-1',
              )}
            >
              <span className="flex items-baseline justify-between gap-2">
                <span className="num truncate text-body text-ink">{universe}</span>
                <span className="num shrink-0 text-caption text-ink-subtle">
                  {fields != null ? fmt.int(fields) : DASH}
                </span>
              </span>
              <span className={cn('h-5 rounded-xs', HALF[state])} />
            </button>
          )
        })}
      </div>

      {running && (
        <div className="flex flex-col gap-2">
          <AILoader variant="bar" label="Syncing region-agnostic fields" showElapsed />
          <Progress value={running.fraction} label="Region-agnostic sync progress" />
        </div>
      )}

      {full && !running && full.error && (
        <Notice
          tone={full.status === 'FAILED' ? 'error' : 'warn'}
          title={full.status === 'CANCELLED' ? 'The sync was cancelled' : 'The sync did not finish'}
        >
          {full.error}
        </Notice>
      )}

      <Confirm
        open={cancelId !== null}
        onOpenChange={(open) => !open && setCancelId(null)}
        title="Cancel this sync?"
        confirmLabel="Cancel sync"
        cancelLabel="Keep syncing"
        danger
        pending={cancel.isPending}
        onConfirm={() => cancelId !== null && cancel.mutate(cancelId)}
      >
        Stops the download. Universes that already arrived stay in the catalog.
      </Confirm>
    </Panel>
  )
}

interface SyncSelection {
  market: Scope
  datasetId?: string | undefined
}

function useDownload(regionAgnostic: boolean, selection?: SyncSelection) {
  const navigate = useNavigate()
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: () =>
      selection
        ? catalog.syncAll({
            region: selection.market.region,
            delay: selection.market.delay,
            universe: selection.market.universe,
            ...(selection.datasetId ? { datasetId: selection.datasetId } : {}),
          })
        : regionAgnostic
          ? catalog.syncRegionAgnostic()
          : catalog.syncAll(),
    onError: (error) => toast.error('Unable to start sync', { description: error.message }),
    onSuccess: () => {
      toast.success(
        selection?.datasetId
          ? 'Refreshing dataset fields'
          : selection
            ? 'Syncing the selected market'
            : regionAgnostic
              ? 'Syncing the all-regions market'
              : 'Syncing BRAIN datasets',
      )
      void queryClient.invalidateQueries({ queryKey: ['catalog'] })
      if (selection) void navigate({ to: '/sync' })
    },
  })
}

export function SyncButton({
  children,
  variant = 'secondary',
  size = 'sm',
  regionAgnostic = false,
  disabled = false,
  selection,
}: {
  children: ReactNode
  variant?: 'primary' | 'secondary'
  size?: 'sm' | 'md'
  regionAgnostic?: boolean
  disabled?: boolean
  selection?: SyncSelection
}) {
  const [open, setOpen] = useState(false)
  const sync = useDownload(regionAgnostic, selection)
  return (
    <>
      <Button
        variant={variant}
        size={size}
        disabled={disabled}
        loading={sync.isPending}
        onClick={() => setOpen(true)}
      >
        {!sync.isPending && <RefreshCwIcon />}
        {children}
      </Button>
      <Confirm
        open={open}
        onOpenChange={setOpen}
        title={
          selection?.datasetId
            ? 'Refresh dataset fields?'
            : selection
              ? 'Sync this market?'
              : regionAgnostic
                ? 'Sync Region Agnostic Data'
                : 'Sync BRAIN Datasets'
        }
        confirmLabel="Sync"
        onConfirm={() => {
          setOpen(false)
          sync.mutate()
        }}
      >
        {selection?.datasetId
          ? 'Download the latest fields for this dataset and market.'
          : selection
            ? 'Download the latest datasets and fields for this market.'
            : regionAgnostic
              ? 'Download the datasets and fields available to your account for All Regions. You can browse completed markets while the sync runs.'
              : 'Download datasets and fields for the markets BRAIN offers your account. Each completed market becomes available in Data Explorer.'}
      </Confirm>
    </>
  )
}
