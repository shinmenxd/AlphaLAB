import {
  BarChart3Icon,
  BotMessageSquareIcon,
  BrainCircuitIcon,
  BriefcaseBusinessIcon,
  CandlestickChartIcon,
  DatabaseIcon,
  FlaskConicalIcon,
  Grid3x3Icon,
  LayoutDashboardIcon,
  ListChecksIcon,
  RefreshCwIcon,
  SparklesIcon,
  TargetIcon,
  TrophyIcon,
  WrenchIcon,
} from 'lucide-react'

export const POOL_TABS = [
  { tab: 'stored', label: 'Stored' },
  { tab: 'submittable', label: 'Submittable' },
] as const

export const AI_TABS = [
  { tab: 'providers', label: 'Providers' },
  { tab: 'keys', label: 'Keys' },
  { tab: 'models', label: 'Models' },
  { tab: 'budget', label: 'Budget' },
  { tab: 'prompts', label: 'Prompts' },
  { tab: 'assistant', label: 'Assistant' },
] as const

export const LAB_TABS = [
  { tab: 'search', label: 'Search Lab', to: '/labs/search' },
  { tab: 'template', label: 'Template Lab', to: '/labs/template' },
  { tab: 'evolution', label: 'Evolution Lab', to: '/labs/evolution' },
  { tab: 'power-pool', label: 'LLM Power Pool Lab', to: '/labs/power-pool' },
  { tab: 'remix', label: 'LLM Remix Lab', to: '/labs/remix' },
  { tab: 'super-alpha', label: 'Super Alpha Lab', to: '/labs/super-alpha' },
] as const

export const TOOL_TABS = [
  { tab: 'settings-sampler', label: 'Settings Sampler', to: '/tools/settings-sampler' },
  { tab: 'correlation-breaker', label: 'Correlation Breaker', to: '/tools/correlation-breaker' },
  { tab: 'fields-sampler', label: 'Fields Sampler', to: '/tools/fields-sampler' },
  { tab: 'paste-alphas', label: 'Paste Alphas', to: '/tools/paste-alphas' },
] as const

export const NAV = [
  {
    to: '/dashboard',
    group: 'Overview',
    label: 'Dashboard',
    icon: LayoutDashboardIcon,
  },
  {
    to: '/overview',
    group: 'Overview',
    label: 'Overview',
    icon: BarChart3Icon,
  },
  {
    to: '/matrix',
    group: 'Overview',
    label: 'Simulation Matrix',
    icon: Grid3x3Icon,
  },
  {
    to: '/data',
    group: 'Laboratory',
    label: 'Data Explorer',
    icon: DatabaseIcon,
  },
  {
    to: '/labs',
    group: 'Laboratory',
    label: 'Laboratory',
    icon: FlaskConicalIcon,
    tabs: LAB_TABS,
  },
  {
    to: '/tools',
    group: 'Laboratory',
    label: 'Tools',
    icon: WrenchIcon,
    tabs: TOOL_TABS,
  },
  {
    to: '/spc',
    group: 'Laboratory',
    label: 'SPC',
    icon: SparklesIcon,
  },
  {
    to: '/sandbox',
    group: 'Laboratory',
    label: 'Chatbox',
    icon: BotMessageSquareIcon,
  },
  {
    to: '/tasks',
    group: 'Results',
    label: 'Tasks',
    icon: ListChecksIcon,
  },
  {
    to: '/pool',
    group: 'Results',
    label: 'Alphas',
    icon: CandlestickChartIcon,
    tabs: POOL_TABS,
  },
  {
    to: '/decision-maker',
    group: 'Results',
    label: 'Analysis',
    icon: TargetIcon,
  },
  {
    to: '/portfolio',
    group: 'Results',
    label: 'Portfolio',
    icon: BriefcaseBusinessIcon,
  },
  {
    to: '/competitions',
    group: 'BRAIN',
    label: 'Competitions',
    icon: TrophyIcon,
  },
  {
    to: '/goals',
    group: 'BRAIN',
    label: 'Research Goals',
    icon: TargetIcon,
  },
  {
    to: '/sync',
    group: 'BRAIN',
    label: 'Market',
    icon: RefreshCwIcon,
  },
  {
    to: '/ai',
    group: 'Setup',
    label: 'LLM Integration',
    icon: BrainCircuitIcon,
    tabs: AI_TABS,
  },
] as const
