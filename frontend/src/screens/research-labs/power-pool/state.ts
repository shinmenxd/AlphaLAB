import { create } from 'zustand'
import { persist } from 'zustand/middleware'
import { DEFAULT_SCOPE } from '@/lib/scope'
import { followOtherTabs } from '@/lib/tabs'
import type { FieldFilterState } from '@/screens/data/state'

interface PowerPoolDraft {
  region: string
  delay: number
  universe: string
  datasetIds: string[]
  fieldFilter: FieldFilterState | null
  cores: number | null
  simulations: number | null
  model: string | null
  onlyModel: boolean
  neutralizations: string[]
  universes: string[]
  hypothesis: string
  favourUnused: boolean
}

export const POWER_POOL_DEFAULTS: PowerPoolDraft = {
  region: DEFAULT_SCOPE.region,
  delay: DEFAULT_SCOPE.delay,
  universe: DEFAULT_SCOPE.universe,
  datasetIds: [],
  fieldFilter: null,
  cores: null,
  simulations: null,
  model: null,
  onlyModel: false,
  neutralizations: [],
  universes: [],
  hypothesis: '',
  favourUnused: false,
}

export const usePowerPoolLab = create<PowerPoolDraft>()(
  persist(() => POWER_POOL_DEFAULTS, {
    name: 'alpha-labs-power-pool-lab',
    version: 3,
    migrate: (stored, version) => ({
      ...(stored as PowerPoolDraft),
      ...(version < 1 ? { cores: null } : {}),
      ...(version < 2 ? { universes: [] } : {}),
      hypothesis: '',
    }),
  }),
)
followOtherTabs(usePowerPoolLab)
