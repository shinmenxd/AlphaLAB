import { createPick } from '@/lib/pick'

export const MIN_SEEDS = 2
export const MAX_SEEDS = 100

export const useSeedPick = createPick('alpha-labs-seed-pick', '/labs/evolution')
