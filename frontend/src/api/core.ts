import type { components } from './generated'
import { http, qs } from './http'
import {
  type BarStatus,
  type EngineStatus,
  type Scope,
  type Session,
  type SimulationRow,
  scopeQs,
  type TasksSummary,
  type Today,
} from './types'

type Schemas = components['schemas']

export type SettingsField = Omit<Schemas['SettingsField'], 'choices'> & {
  choices: { value: string | number; label: string }[] | null
}

export type SettingsOptions = Omit<Schemas['SettingsOptions'], 'fields'> & {
  fields: Record<string, SettingsField>
}

export type Preferences = Schemas['Preferences']

export const preferences = {
  get: () => http.get<Preferences>('/api/preferences'),
  put: (body: Preferences) => http.put<Preferences>('/api/preferences', body),
}

export type Competition = Schemas['Competition'] & { leaderboard?: Record<string, unknown> | null }

export const competitions = {
  list: () => http.get<{ competitions: Competition[] }>('/api/competitions'),
}

export const today = {
  get: (scope?: Partial<Scope>) => http.get<Today>(`/api/today${scopeQs(scope)}`),
  bar: () => http.get<BarStatus>('/api/today/bar'),
  run: (simulations: number) => http.post<Schemas['TodayRun']>('/api/today/run', { simulations }),
}

export const diagnostics = {
  export: () => http.post<Schemas['Exported']>('/api/diagnostics/export'),
  openLogs: () => http.post<void>('/api/diagnostics/open-logs'),
}

export const auth = {
  login: (email?: string, password?: string, remember?: boolean) =>
    http.post<Session>('/api/auth/login', {
      email: email || null,
      password: password || null,
      remember: remember ?? null,
    }),
  verify: (inquiry: string) => http.post<Session>('/api/auth/verify', { inquiry }),
  newCheck: () => http.post<Session>('/api/auth/new-check'),
  logout: (forget = false) =>
    http.post<Session>(`/api/auth/logout${qs({ forget: forget || null })}`),
  settingsOptions: (settings: Record<string, unknown>) =>
    http.post<SettingsOptions>('/api/auth/settings-options', { settings }),
}

export const simulations = {
  active: () => http.get<SimulationRow[]>('/api/simulations/active'),
  engine: () => http.get<EngineStatus>('/api/simulations/engine'),
  cancel: (recordId: number, force = false) =>
    http.post<{ acknowledged: boolean; simulation: SimulationRow | null }>(
      `/api/simulations/${recordId}/cancel${force ? '?force=true' : ''}`,
    ),
  dropQueue: (task?: string) =>
    http.del<{ dropped: number }>(`/api/simulations/queue${qs({ task })}`),
}

export const tasks = {
  list: () => http.get<TasksSummary>('/api/tasks'),
}

export type UpdateStatus = Schemas['UpdateStatus']
export type UpdateStarted = Schemas['UpdateStarted']

export const update = {
  status: (refresh = false) =>
    http.get<UpdateStatus>(`/api/update${qs({ refresh: refresh || null })}`),
  stage: () => http.post<UpdateStarted>(`/api/update${qs({ stage: true })}`),
  apply: () => http.post<UpdateStarted>('/api/update'),
  quit: () => http.post<Schemas['Quitting']>('/api/quit'),
}
