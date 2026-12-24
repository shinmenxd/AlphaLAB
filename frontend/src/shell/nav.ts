import {
  ActivityIcon,
  ArchiveIcon,
  AtomIcon,
  BarChart3Icon,
  BlocksIcon,
  BotIcon,
  CloudDownloadIcon,
  CompassIcon,
  CpuIcon,
  MedalIcon,
  RadarIcon,
  SlidersHorizontalIcon,
} from 'lucide-react'

export const POOL_TABS = [
  { tab: 'stored', label: 'Vaulted' },
  { tab: 'submittable', label: 'Ready to Submit' },
] as const

export const AI_TABS = [
  { tab: 'providers', label: 'Endpoints' },
  { tab: 'keys', label: 'API Keys' },
  { tab: 'models', label: 'Models' },
  { tab: 'budget', label: 'Token Quota' },
  { tab: 'prompts', label: 'System Prompts' },
  { tab: 'assistant', label: 'Copilot' },
] as const

export const LAB_TABS = [
  { tab: 'search', label: 'Formula Search', to: '/labs/search' },
  { tab: 'template', label: 'Blueprint Builder', to: '/labs/template' },
  { tab: 'evolution', label: 'Genetic Evolve', to: '/labs/evolution' },
  { tab: 'power-pool', label: 'Power Pool AI', to: '/labs/power-pool' },
  { tab: 'remix', label: 'Signal Remix', to: '/labs/remix' },
  { tab: 'super-alpha', label: 'Meta Alpha', to: '/labs/super-alpha' },
] as const

export const TOOL_TABS = [
  { tab: 'settings-sampler', label: 'Param Sweep', to: '/tools/settings-sampler' },
  { tab: 'correlation-breaker', label: 'Decorelate', to: '/tools/correlation-breaker' },
  { tab: 'fields-sampler', label: 'Field Probe', to: '/tools/fields-sampler' },
  { tab: 'paste-alphas', label: 'Batch Import', to: '/tools/paste-alphas' },
] as const

export const NAV = [
  {
    to: '/dashboard',
    group: '',
    label: 'Overview',
    icon: CompassIcon,
  },
  {
    to: '/matrix',
    group: '',
    label: 'Compute Grid',
    icon: CpuIcon,
  },
  {
    to: '/data',
    group: 'Research',
    label: 'Signal Fields',
    icon: RadarIcon,
  },
  {
    to: '/labs',
    group: 'Research',
    label: 'Alpha Studio',
    icon: AtomIcon,
    tabs: LAB_TABS,
  },
  {
    to: '/tools',
    group: 'Research',
    label: 'Quant Utilities',
    icon: SlidersHorizontalIcon,
    tabs: TOOL_TABS,
  },
  {
    to: '/tasks',
    group: 'Results',
    label: 'Run Queue',
    icon: ActivityIcon,
  },
  {
    to: '/pool',
    group: 'Results',
    label: 'Signal Vault',
    icon: ArchiveIcon,
    tabs: POOL_TABS,
  },
  {
    to: '/portfolio',
    group: 'Results',
    label: 'Live Book',
    icon: BarChart3Icon,
  },
  {
    to: '/competitions',
    group: 'BRAIN',
    label: 'Arena',
    icon: MedalIcon,
  },
  {
    to: '/pyramids',
    group: 'BRAIN',
    label: 'Category Map',
    icon: BlocksIcon,
  },
  {
    to: '/sync',
    group: 'BRAIN',
    label: 'Cloud Bridge',
    icon: CloudDownloadIcon,
  },
  {
    to: '/ai',
    group: 'Setup',
    label: 'Kibo AI',
    icon: BotIcon,
    tabs: AI_TABS,
  },
] as const
