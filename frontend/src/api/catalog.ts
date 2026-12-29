import type { components } from './generated'
import { http, qs } from './http'
import { type Scope, scopeQs } from './types'

type Schemas = components['schemas']

export type Market = Schemas['Market']
export type CatalogScopeRow = Schemas['CatalogScopeRow']
export type CatalogSize = Schemas['CatalogSize']
export type CatalogCounts = Schemas['CatalogCounts']
export type CatalogStats = Schemas['CatalogStats']
export type CatalogFacets = Omit<Schemas['CatalogFacets'], 'availability'> & {
  availability: Schemas['CatalogFacets']['availability'] & { underutilized?: number }
}
export type DataFieldRow = Schemas['DataFieldRow']
export type FieldPage = Schemas['FieldPage']
export type DataFieldDetail = Schemas['DataFieldDetail'] & {
  region_coverage?: number | null
  dataset_name?: string | null
}
export type FieldAvailabilityRow = Schemas['FieldAvailabilityRow']
export type DatasetRow = Schemas['DatasetRow']
export interface PyramidSubmittedAlpha {
  alphaId: string
  name: string | null
  expression: string
  region: string
  delay: number
  universe: string
  type: string
  dateSubmitted: string | null
  sharpe: number | null
  afterCostSharpe?: number | null
  afterCostReturns?: number | null
  fitness: number | null
  turnover: number | null
  returns: number | null
  margin: number | null
  pyramids: string[]
}

export type PyramidGridData = Schemas['PyramidGrid'] & {
  submittedAlphas?: PyramidSubmittedAlpha[]
}
export type FieldOutline = Schemas['FieldOutline']

export type FieldSortKey =
  | 'field_id'
  | 'dataset_id'
  | 'category_id'
  | 'coverage'
  | 'user_count'
  | 'alpha_count'
  | 'pyramid_multiplier'
  | 'field_type'
  | 'date_coverage'
  | 'date_created'
  /** Not a column: how well the row answers the search. */
  | 'relevance'

export type FieldFilter = Omit<Partial<Schemas['FieldFilter']>, 'sort_by'> & {
  sort_by?: FieldSortKey
  /** Theme/tag substrings; every one must match. */
  themes?: string[]
  underutilized?: boolean
}

/** One market in the local catalog: stored rows vs what BRAIN
 * reported at the last sync. Totals are null when BRAIN never
 * reported them, never estimated. */
export interface CatalogMarketStatus {
  region: string
  delay: number
  universe: string
  instrument_type: string
  state: string
  datasetsStored: number
  fieldsStored: number
  brainDatasets: number | null
  brainFields: number | null
  datasetsCompleteness: number | null
  fieldsCompleteness: number | null
  complete: boolean | null
  lastSyncedAt: string | null
}

export interface CatalogStatus {
  synced: boolean
  searchIndex: 'fts5' | 'like'
  markets: CatalogMarketStatus[]
  totals: {
    datasetsStored: number
    fieldsStored: number
    brainDatasets: number | null
    brainFields: number | null
    datasetsCompleteness: number | null
    fieldsCompleteness: number | null
  }
  lastSyncedAt: string | null
  lastSyncRun: {
    id: number
    scope: string
    status: string
    datasetsSynced: number
    fieldsSynced: number
    error: string | null
    startedAt: string
    finishedAt: string | null
  } | null
}

const B = '/api/catalog'

export const ALL_TIME = 'all'

export const catalog = {
  scopes: () => http.get<CatalogScopeRow[]>(`${B}/scopes`),
  size: () => http.get<CatalogSize>(`${B}/size`),
  syncAll: (selection?: Pick<Scope, 'region' | 'delay' | 'universe'> & { datasetId?: string }) =>
    http.post<Schemas['SyncAllRun']>('/api/catalog/sync-all', selection),
  syncRegionAgnostic: () => http.post<Schemas['SyncAllRun']>(`${B}/sync-region-agnostic`),
  markets: () => http.get<Market[]>(`${B}/markets`),
  status: () => http.get<CatalogStatus>(`${B}/status`),
  cancel: (id: number) => http.post<Schemas['Cancelled']>(`${B}/sync/runs/${id}/cancel`),

  counts: (s: Scope) => http.get<CatalogCounts>(`${B}/counts${scopeQs(s)}`),
  stats: (s: Scope) => http.get<CatalogStats>(`${B}/stats${scopeQs(s)}`),
  facets: (s: Scope, filter: FieldFilter, signal?: AbortSignal) =>
    http.post<CatalogFacets>(`${B}/facets${scopeQs(s)}`, filter, signal),
  fields: (s: Scope, filter: FieldFilter, signal?: AbortSignal) =>
    http.post<FieldPage>(`${B}/fields${scopeQs(s)}`, filter, signal),
  field: (s: Scope, id: string) =>
    http.get<DataFieldDetail>(`${B}/fields/${encodeURIComponent(id)}${scopeQs(s)}`),
  fieldAnywhere: (id: string) =>
    http.get<DataFieldDetail>(`${B}/fields/${encodeURIComponent(id)}/anywhere`),
  searchAnywhere: (search: string, limit = 40) =>
    http.get<DataFieldRow[]>(`${B}/field-search${qs({ search, limit })}`),
  availability: (id: string) =>
    http.get<FieldAvailabilityRow[]>(`${B}/fields/${encodeURIComponent(id)}/availability`),
  datasets: (s: Scope) => http.get<DatasetRow[]>(`${B}/datasets${scopeQs(s)}`),
  dataset: (s: Scope, id: string) =>
    http.get<DatasetRow & { fields_stored: number }>(
      `${B}/datasets/${encodeURIComponent(id)}${scopeQs(s)}`,
    ),

  pyramids: (period: string | null) => http.get<PyramidGridData>(`${B}/pyramids${qs({ period })}`),
  outline: (s: Scope, pick: { field_ids: string[] } | { dataset_ids: string[] }) =>
    http.post<FieldOutline>(`${B}/fields/outline${scopeQs(s)}`, pick),
}
