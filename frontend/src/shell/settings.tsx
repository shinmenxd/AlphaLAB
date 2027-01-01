import { Dialog as BDialog } from '@base-ui/react/dialog'
import { useQuery, useQueryClient } from '@tanstack/react-query'
import {
  CheckIcon,
  CpuIcon,
  DownloadIcon,
  LayersIcon,
  ListChecksIcon,
  LoaderCircleIcon,
  type LucideIcon,
  RefreshCwIcon,
  TypeIcon,
  XIcon,
} from 'lucide-react'
import { type CSSProperties, type ReactNode, useEffect, useId, useRef, useState } from 'react'
import { toast } from 'sonner'
import { create } from 'zustand'
import { type Preferences, simulations, today, update } from '@/api/core'
import type { components } from '@/api/generated'
import { errorMessage } from '@/api/http'
import { REGION_AGNOSTIC_REGION, SIMULATION_SLOTS } from '@/api/platform'
import { fmt } from '@/lib/format'
import { usePreferences, useSavePreferences } from '@/lib/preferences'
import { DEFAULT_SCOPE, regionLabel, useScopeOptions } from '@/lib/scope'
import { useProviderLabel, useRunnableModels } from '@/screens/ai/shared'
import { Button, Chips, ErrorNotice, Input, Segmented, Skeleton, Switch } from '@/ui/kit'
import { BACKDROP, Select } from '@/ui/overlay'
import { MOD } from './desktop'
import { HeaderCores } from './header'
import { useUiScale } from './theme'
import { useApplyUpdate, useUpdateStatus } from './update'

export const useSettings = create<{
  open: boolean
  setOpen: (open: boolean) => void
}>((set) => ({
  open: false,
  setOpen: (open) => set({ open }),
}))

export const SETTINGS_SHORTCUT = `${MOD},`

type SectionId = 'simulations' | 'tasks' | 'alphas' | 'appearance' | 'updates'

const SECTIONS: { id: SectionId; label: string; icon: LucideIcon }[] = [
  { id: 'simulations', label: 'Simulations', icon: CpuIcon },
  { id: 'tasks', label: 'Tasks', icon: ListChecksIcon },
  { id: 'alphas', label: 'Alphas', icon: LayersIcon },
  { id: 'appearance', label: 'Text & UI Scale', icon: TypeIcon },
  { id: 'updates', label: 'Updates', icon: RefreshCwIcon },
]

export function SettingsDialog() {
  const { open, setOpen } = useSettings()
  const youQuery = useQuery({ queryKey: ['today'], queryFn: () => today.get(), enabled: open })
  const userId = youQuery.data?.you.userId
  const fullName = youQuery.data?.you.fullName
  const [section, setSection] = useState<SectionId>('simulations')
  const content = useRef<HTMLDivElement>(null)

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if ((event.metaKey || event.ctrlKey) && event.key === ',') {
        event.preventDefault()
        setOpen(!useSettings.getState().open)
      }
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [setOpen])

  return (
    <BDialog.Root open={open} onOpenChange={(next) => setOpen(next)}>
      <BDialog.Portal>
        <BDialog.Backdrop className={BACKDROP} />
        <BDialog.Popup
          initialFocus={content}
          className="fixed top-1/2 left-1/2 z-50 flex h-[min(614px,calc(100dvh-32px))] w-[min(871px,calc(100vw-32px))] -translate-x-1/2 -translate-y-1/2 flex-col overflow-clip rounded-3xl border border-hairline-strong bg-canvas shadow-float outline-none sm:flex-row"
        >
          <nav
            aria-label="Settings sections"
            className="flex shrink-0 flex-col gap-4 overflow-y-auto border-b border-hairline bg-surface-1 p-3 sm:w-56 lg:w-60 sm:border-e sm:border-b-0"
          >
            <BDialog.Title className="px-2 pt-1 text-caption font-medium text-ink-subtle">
              Settings
            </BDialog.Title>
            <div className="flex flex-col gap-1">
              {SECTIONS.slice(0, 3).map((s) => (
                <button
                  key={s.id}
                  type="button"
                  aria-current={s.id === section ? 'page' : undefined}
                  onClick={() => setSection(s.id)}
                  className="flex w-full items-center gap-2.5 rounded-xl p-2 text-start text-body font-medium text-ink-subtle transition-colors hover:bg-surface-2 hover:text-ink aria-[current=page]:bg-surface-3 aria-[current=page]:text-ink"
                >
                  <s.icon className="size-4 shrink-0" aria-hidden />
                  <span className="truncate">{s.label}</span>
                </button>
              ))}
            </div>
            <div className="flex flex-col gap-1">
              <span className="px-2 text-[11px] font-medium text-ink-tertiary">Preferences</span>
              {SECTIONS.slice(3).map((s) => (
                <button
                  key={s.id}
                  type="button"
                  aria-current={s.id === section ? 'page' : undefined}
                  onClick={() => setSection(s.id)}
                  className="flex w-full items-center gap-2.5 rounded-xl p-2 text-start text-body font-medium text-ink-subtle transition-colors hover:bg-surface-2 hover:text-ink aria-[current=page]:bg-surface-3 aria-[current=page]:text-ink"
                >
                  <s.icon className="size-4 shrink-0" aria-hidden />
                  <span className="truncate">{s.label}</span>
                </button>
              ))}
            </div>
            {userId && (
              <div className="mt-auto rounded-2xl border border-hairline bg-surface-2 p-2.5">
                <div className="text-[11px] font-medium text-ink-subtle">BRAIN User ID</div>
                <button
                  type="button"
                  onClick={() => {
                    void navigator.clipboard.writeText(userId)
                    toast.success(`Copied ${userId}`)
                  }}
                  title="Click to copy User ID"
                  className="mt-1 flex w-full items-center justify-between rounded-lg border border-hairline bg-surface-1 px-2.5 py-1 text-left font-mono text-caption font-medium text-ink transition-colors hover:border-hairline-strong"
                >
                  <span>{userId}</span>
                  <span className="text-[10px] text-ink-subtle">Copy</span>
                </button>
                {fullName && (
                  <div className="mt-1 truncate text-[11px] text-ink-subtle">{fullName}</div>
                )}
              </div>
            )}
          </nav>
          <div className="flex min-w-0 flex-1 flex-col">
            <div className="flex shrink-0 items-center justify-between px-8 pt-7 pb-3">
              <div>
                <h2 className="text-lg font-medium text-ink">
                  {SECTIONS.find((s) => s.id === section)?.label}
                </h2>
                <p className="text-body-compact text-ink-subtle">{ABOUT[section]}</p>
              </div>
              <BDialog.Close
                render={
                  <button
                    type="button"
                    aria-label="Close settings"
                    className="flex size-7 shrink-0 cursor-pointer items-center justify-center rounded-full bg-surface-2 text-ink-muted transition-colors hover:bg-surface-3 hover:text-ink"
                  />
                }
              >
                <XIcon className="size-4" />
              </BDialog.Close>
            </div>
            <div
              ref={content}
              tabIndex={-1}
              className="min-h-0 flex-1 overflow-y-auto px-8 pb-8 outline-none"
            >
              <Section id={section} />
            </div>
          </div>
        </BDialog.Popup>
      </BDialog.Portal>
    </BDialog.Root>
  )
}

const ABOUT: Record<SectionId, string> = {
  simulations: 'How simulations run, share the eight cores, and keep going through the day.',
  tasks: 'What a new task in any lab or tool starts with.',
  alphas:
    'What is kept on this computer as Alphas come back from BRAIN, and which model writes their descriptions.',
  appearance: 'Adjust text size and interface density across AlphaLAB with a live preview.',
  updates: 'How AlphaLAB finds and installs new versions.',
}

function Section({ id }: { id: SectionId }) {
  const saved = usePreferences()
  const save = useSavePreferences()
  const current = saved.data
  const change = (patch: Partial<Preferences>) => current && save.mutate({ ...current, ...patch })

  return (
    <section className="rounded-2xl border border-hairline bg-surface-1 px-4">
      {id === 'appearance' ? (
        <AppearanceRows />
      ) : saved.isError ? (
        <div className="py-4">
          <ErrorNotice error={saved.error} title="Settings could not load" />
        </div>
      ) : !current ? (
        <div className="py-4">
          <Skeleton className="h-14" label="Loading settings" />
        </div>
      ) : id === 'simulations' ? (
        <SimulationRows current={current} change={change} />
      ) : id === 'tasks' ? (
        <TaskRows current={current} change={change} />
      ) : id === 'alphas' ? (
        <AlphaRows current={current} change={change} />
      ) : (
        <UpdateRows current={current} change={change} />
      )}
    </section>
  )
}

function AppearanceRows() {
  const textScale = useUiScale((s) => s.textScale)
  const uiScale = useUiScale((s) => s.uiScale)
  const setTextScale = useUiScale((s) => s.setTextScale)
  const setUiScale = useUiScale((s) => s.setUiScale)
  const reset = useUiScale((s) => s.reset)
  const presets = [
    { label: 'Compact', text: 0.9, ui: 0.9 },
    { label: 'Default', text: 1, ui: 1 },
    { label: 'Comfortable', text: 1.1, ui: 1.05 },
    { label: 'Large', text: 1.2, ui: 1.1 },
  ]

  return (
    <>
      <SettingRow
        title="Presets"
        description="Quickly switch text size and spacing density, or fine-tune with the sliders below."
        control={() => (
          <div className="flex flex-wrap items-center gap-1.5">
            {presets.map((p) => {
              const active = Math.abs(textScale - p.text) < 0.02 && Math.abs(uiScale - p.ui) < 0.02
              return (
                <Button
                  key={p.label}
                  size="sm"
                  variant={active ? 'primary' : 'secondary'}
                  onClick={() => {
                    setTextScale(p.text)
                    setUiScale(p.ui)
                  }}
                >
                  {p.label}
                </Button>
              )
            })}
            <Button size="sm" variant="ghost" onClick={reset}>
              Reset
            </Button>
          </div>
        )}
      />
      <SettingRow
        title={`Text Size (${Math.round(textScale * 100)}%)`}
        description="Controls font sizes across tables, sidebars, formulas, and KPI cards."
        control={() => (
          <div className="flex items-center gap-3">
            <span className="num text-caption text-ink-subtle">85%</span>
            <input
              type="range"
              aria-label="Text Size"
              min={0.85}
              max={1.25}
              step={0.05}
              value={textScale}
              onChange={(e) => setTextScale(Number(e.currentTarget.value))}
              className="w-40 cursor-pointer"
            />
            <span className="num text-caption text-ink-subtle">125%</span>
          </div>
        )}
      />
      <SettingRow
        title={`UI Scale (${Math.round(uiScale * 100)}%)`}
        description="Controls overall layout spacing, panel padding, and button density."
        control={() => (
          <div className="flex items-center gap-3">
            <span className="num text-caption text-ink-subtle">85%</span>
            <input
              type="range"
              aria-label="UI Scale"
              min={0.85}
              max={1.2}
              step={0.05}
              value={uiScale}
              onChange={(e) => setUiScale(Number(e.currentTarget.value))}
              className="w-40 cursor-pointer"
            />
            <span className="num text-caption text-ink-subtle">120%</span>
          </div>
        )}
      />
      <SettingRow
        stacked
        title="Live Preview"
        description="Reflects your chosen Text Size and UI Scale immediately."
        control={() => null}
      >
        <div
          className="rounded-xl border border-hairline bg-canvas p-4"
          style={
            {
              '--text-scale': String(textScale),
              fontSize: `${13 * textScale * uiScale}px`,
            } as CSSProperties
          }
        >
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div>
              <div
                className="font-semibold text-ink"
                style={{ fontSize: `${15 * textScale * uiScale}px` }}
              >
                rank(ts_delta(close, 5))
              </div>
              <div
                className="text-ink-subtle"
                style={{ fontSize: `${12 * textScale * uiScale}px` }}
              >
                USA · Delay 1 · TOP3000 · Power Pool Candidate
              </div>
            </div>
            <div className="flex items-center gap-3">
              <div className="rounded-lg border border-hairline bg-surface-1 px-3 py-1.5 text-right">
                <div className="text-[11px] text-ink-subtle">After-Cost Sharpe</div>
                <div className="num font-semibold text-pnl-positive-text">2.14</div>
              </div>
              <div className="rounded-lg border border-hairline bg-surface-1 px-3 py-1.5 text-right">
                <div className="text-[11px] text-ink-subtle">Margin</div>
                <div className="num font-semibold text-ink">16.4 bps</div>
              </div>
            </div>
          </div>
        </div>
      </SettingRow>
    </>
  )
}

interface Rows {
  current: Preferences
  change: (patch: Partial<Preferences>) => void
}

const AWAKE: Record<components['schemas']['EngineStatus']['awake'], string> = {
  held: 'Holding it awake now: simulations are pending.',
  idle: 'Nothing is pending right now, so it may sleep.',
  unavailable:
    'This system does not let an app keep it awake (WSL, for one). Keep it on yourself while simulations run.',
}

const LIST_FORMAT = new Intl.ListFormat('en', { type: 'conjunction' })

function SimulationRows({ current, change }: Rows) {
  const engine = useQuery({ queryKey: ['simulations', 'engine'], queryFn: simulations.engine })
  const awake = engine.data?.awake
  const offered = useScopeOptions(DEFAULT_SCOPE).regions
  const regions = [
    ...offered.filter((r) => r.value !== REGION_AGNOSTIC_REGION),
    ...(offered.some((r) => r.value === REGION_AGNOSTIC_REGION)
      ? [{ value: REGION_AGNOSTIC_REGION, label: regionLabel(REGION_AGNOSTIC_REGION) }]
      : []),
  ]
  const quick = current.quickRegions ?? []
  const quickAllowed = engine.data?.quickAllowed ?? true
  return (
    <>
      <SettingRow
        title="Simulation cores"
        description="Live execution status across the eight simulation slots."
        control={() => <HeaderCores />}
        stacked
      />
      <SettingRow
        title="Quick mode"
        description="Simulates with only the checks that score an Alpha, leaving out correlation, Theme and Competition. The figures are the same as in full, and a GLB batch finished 30% sooner. A Quick Alpha cannot be submitted, so each one that passes every check is simulated again in full, which costs one more simulation. All Regions is the region-agnostic Alphas, whose re-run in full costs four simulations, as every region-agnostic run does."
        control={() => (
          <Chips
            label="Regions that simulate in Quick mode"
            items={ticked(regions, quick)}
            value={quick}
            disabled={!quickAllowed}
            onChange={(next) => change({ quickRegions: next })}
          />
        )}
        stacked
      >
        <Status>
          {!quickAllowed
            ? 'Your BRAIN account does not have Quick mode, so every simulation runs in full.'
            : quick.length === 0
              ? 'Off: every simulation runs in full.'
              : `Quick in ${LIST_FORMAT.format(quick.map(regionLabel))}. Every other region runs in full.`}
        </Status>
      </SettingRow>
      <SettingRow
        title="Lend idle cores"
        description="Running tasks borrow the cores no task holds, so a one-core task can use all eight while nothing else is queued. A task you start later gets its own cores first, once the borrowed batches come back: a few minutes at most. Off, every task stays within its own cores."
        control={(labels) => (
          <Switch
            checked={current.lendIdleCores}
            onChange={(on) => change({ lendIdleCores: on })}
            {...labels}
          />
        )}
      />
      <SettingRow
        title="Keep the computer awake"
        description="While simulations are pending, asks the computer not to go to sleep: a sleeping computer sends nothing, and quota left unspent at the daily reset is lost. Closing a laptop's lid still puts it to sleep."
        control={(labels) => (
          <Switch
            checked={current.keepAwake}
            onChange={(on) => change({ keepAwake: on })}
            {...labels}
          />
        )}
      >
        <Status>
          {!current.keepAwake
            ? 'Off: the computer may sleep, and simulations wait until it wakes.'
            : awake
              ? AWAKE[awake]
              : 'Reading what the computer allows…'}
        </Status>
      </SettingRow>
    </>
  )
}

const CORES = Array.from({ length: SIMULATION_SLOTS }, (_, i) => ({
  value: i + 1,
  label: String(i + 1),
}))

function TaskRows({ current, change }: Rows) {
  return (
    <SettingRow
      title="Default cores for new tasks"
      description="Every lab and tool starts a new task with this many cores. Change the cores in a lab's own form to use a different number there; that form then keeps its own choice."
      control={() => (
        <Segmented
          label="Default cores for new tasks"
          items={CORES}
          value={current.defaultCores}
          onChange={(cores) => change({ defaultCores: cores })}
        />
      )}
      stacked
    />
  )
}

type CheckResult = components['schemas']['CheckResult']

const RESULTS: { value: CheckResult; label: string; title: string }[] = [
  { value: 'PASS', label: 'Pass', title: 'The Alpha met the check.' },
  {
    value: 'WARNING',
    label: 'Warning',
    title: 'Missed a bar the Alpha can still be submitted without, or is waiting on other checks.',
  },
  { value: 'PENDING', label: 'Pending', title: 'Not decided yet: BRAIN has not run it.' },
  { value: 'ERROR', label: 'Error', title: 'BRAIN could not run the check.' },
  { value: 'FAIL', label: 'Fail', title: 'Refused: the Alpha cannot be submitted as it is.' },
]

const DEFAULT_RESULTS: CheckResult[] = ['PASS', 'WARNING', 'PENDING']

function describeResults(chosen: CheckResult[]): string {
  const names = RESULTS.filter((r) => chosen.includes(r.value)).map((r) => r.label.toLowerCase())
  if (names.length === RESULTS.length) return 'Every Alpha, whatever its checks say.'
  if (names.length === 1 && chosen[0] === 'PASS') return 'Only Alphas that passed every check.'
  const same =
    chosen.length === DEFAULT_RESULTS.length && DEFAULT_RESULTS.every((r) => chosen.includes(r))
  if (same)
    return 'The Alphas nothing has refused: every check passed, warned or is still pending. This is the default.'
  const list = names.length === 1 ? names[0] : `${names.slice(0, -1).join(', ')} or ${names.at(-1)}`
  return `Alphas whose every check is ${list}.`
}

function AlphaRows({ current, change }: Rows) {
  return (
    <>
      <PnlRow current={current} change={change} />
      <AutoTagRow current={current} change={change} />
      <DescriptionModelRow current={current} change={change} />
    </>
  )
}

function PnlRow({ current, change }: Rows) {
  const chosen = current.pnlCheckResults ?? DEFAULT_RESULTS
  return (
    <SettingRow
      title="Download PnL as Alphas land"
      description="Saves each new Alpha's daily PnL on this computer as soon as its simulation finishes, so charts and correlations never wait for it. Each costs about three BRAIN requests. PnL a screen needs is still downloaded when you open it, whatever you choose here."
      control={(labels) => (
        <Switch
          checked={current.pnlDownload}
          onChange={(on) => change({ pnlDownload: on })}
          {...labels}
        />
      )}
    >
      <div className="flex flex-col gap-2 rounded-md border border-hairline bg-surface-1 p-3">
        <span className="text-body-compact font-medium text-ink-muted">
          Only when every check is
        </span>
        <Chips
          label="Check results that allow the download"
          items={ticked(RESULTS, chosen)}
          value={chosen}
          disabled={!current.pnlDownload}
          onChange={(next) => next.length > 0 && change({ pnlCheckResults: next })}
        />
        <Status>
          {current.pnlDownload ? describeResults(chosen) : 'Off: nothing downloads by itself.'}{' '}
          Checks that only label an Alpha, such as Pyramid, Theme or Competition matches, do not
          count.
        </Status>
      </div>
    </SettingRow>
  )
}

const TAG = /^[A-Za-z0-9_-]{1,40}$/

function AutoTagRow({ current, change }: Rows) {
  const [draft, setDraft] = useState(current.autoTagName)
  const valid = TAG.test(draft)
  const save = () => valid && draft !== current.autoTagName && change({ autoTagName: draft })
  return (
    <SettingRow
      title="Tag Alphas on BRAIN"
      description={`Tags every Alpha a lab makes, as ACE's notebooks do, so you can find them on BRAIN's Alphas page or pick them in a SuperAlpha with in(tags, "${current.autoTagName}"). Each also gets its lab's tag, such as ${current.autoTagName}_search. Each tag is one more BRAIN request, sent behind your simulations.`}
      control={(labels) => (
        <Switch checked={current.autoTag} onChange={(on) => change({ autoTag: on })} {...labels} />
      )}
    >
      <div className="flex flex-col gap-2 rounded-md border border-hairline bg-surface-1 p-3">
        <label className="flex flex-wrap items-center gap-2 text-body-compact font-medium text-ink-muted">
          Tag
          <Input
            value={draft}
            maxLength={40}
            spellCheck={false}
            disabled={!current.autoTag}
            className="num w-48"
            onChange={(e) => setDraft(e.target.value.trim())}
            onBlur={save}
            onKeyDown={(e) => e.key === 'Enter' && save()}
          />
        </label>
        <Status>
          {!valid
            ? 'Letters, digits, _ and - only, up to 40 characters.'
            : current.autoTag
              ? `New Alphas get ${draft} and ${draft}_<lab>. Alphas made before this was on keep their tags as they are.`
              : 'Off: Alphas are not tagged.'}
        </Status>
      </div>
    </SettingRow>
  )
}

const AUTOMATIC = 'automatic'

function DescriptionModelRow({ current, change }: Rows) {
  const { runnable, all, ready } = useRunnableModels()
  const providerLabel = useProviderLabel()
  const named = (m: { id: string; provider: string }) => `${m.id} · ${providerLabel(m.provider)}`
  const chosen = current.descriptionModel ?? AUTOMATIC
  const kept = all.find((m) => m.ref === chosen)
  const runs = chosen === AUTOMATIC || runnable.some((m) => m.ref === chosen)
  const items = [
    { value: AUTOMATIC, label: 'Automatic' },
    ...runnable.map((m) => ({ value: m.ref, label: named(m) })),
    ...(runs
      ? []
      : [
          {
            value: chosen,
            label: kept ? `${named(kept)} (no enabled Key)` : `${chosen} (no longer set up)`,
          },
        ]),
  ]
  const [busiest] = runnable
  const status = !ready
    ? null
    : !busiest
      ? 'Off: none of your Keys can run a model. Add a Key and a model under LLM Integration.'
      : !runs
        ? kept
          ? 'It has no enabled Key, so Write with AI is off. Enable one under LLM Integration.'
          : 'It is no longer set up, so Write with AI is off. Choose another model.'
        : chosen === AUTOMATIC
          ? `Automatic uses ${named(busiest)}: most requests left today.`
          : null
  return (
    <SettingRow
      title="Power Pool Alpha Descriptions"
      description={
        <>
          <span className="block">
            Writes a Power Pool Alpha's description when you press Write with AI on its page.
          </span>
          <span className="block">
            It sees only that Alpha's expression and the fields and operators it uses.
          </span>
        </>
      }
      control={() => (
        <Select
          label="Model for Power Pool Alpha Descriptions"
          items={items}
          value={chosen}
          className="w-96"
          disabled={ready && !busiest}
          onChange={(next) => change({ descriptionModel: next === AUTOMATIC ? null : next })}
        />
      )}
      stacked
    >
      {status && <Status>{status}</Status>}
    </SettingRow>
  )
}

const CHECK_EVERY: { value: string; label: string }[] = [
  { value: '1', label: 'Every hour' },
  { value: '6', label: 'Every 6 hours' },
  { value: '24', label: 'Once a day' },
  { value: '0', label: 'Only when I ask' },
]

function UpdateRows({ current, change }: Rows) {
  const queryClient = useQueryClient()
  const status = useUpdateStatus()
  const apply = useApplyUpdate()
  const [checking, setChecking] = useState(false)
  const data = status.data

  const checkNow = async () => {
    setChecking(true)
    try {
      queryClient.setQueryData(['update'], await update.status(true))
    } catch (error) {
      toast.error('Could not check for updates', { description: errorMessage(error) })
    } finally {
      setChecking(false)
    }
  }

  return (
    <>
      <div className="flex flex-col gap-3 border-t border-hairline py-4">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="flex min-w-0 flex-col gap-0.5">
            <span className="text-body font-medium text-ink">
              {data?.isRelease ? `AlphaLAB ${data.current}` : 'Development build'}
            </span>
            <Status>
              {!data
                ? 'Reading the version…'
                : !data.isRelease
                  ? 'Updates apply to installed releases only.'
                  : data.available
                    ? `${data.latest} is out.`
                    : data.checkedAt
                      ? `Up to date. Checked ${fmt.ago(data.checkedAt)}.`
                      : 'Not checked yet.'}
            </Status>
          </div>
          <div className="flex flex-wrap items-center gap-2">
            <Button size="sm" onClick={checkNow} disabled={checking}>
              {checking ? (
                <LoaderCircleIcon className="animate-spin" aria-hidden />
              ) : (
                <RefreshCwIcon aria-hidden />
              )}
              Check now
            </Button>
            {data?.available &&
              (data.canInstall ? (
                <Button
                  size="sm"
                  variant="primary"
                  loading={apply.isPending}
                  disabled={data.pending !== null}
                  onClick={() => apply.mutate()}
                >
                  <DownloadIcon aria-hidden />
                  {data.pending ? `${data.pending} is installing` : `Update to ${data.latest}`}
                </Button>
              ) : (
                <Button
                  size="sm"
                  variant="primary"
                  render={<a href={data.url} target="_blank" rel="noopener noreferrer" />}
                >
                  Open the release
                </Button>
              ))}
          </div>
        </div>
        {data?.problem && (
          <ErrorNotice error={new Error(data.problem)} title="The last check or update failed" />
        )}
        {apply.isError && <ErrorNotice error={apply.error} title="The update did not start" />}
      </div>
      <SettingRow
        title="Check for updates"
        description="Asks GitHub whether a newer version is out. The answer is kept, so restarting the app does not ask again."
        control={() => (
          <Select
            label="Check for updates"
            items={CHECK_EVERY}
            value={String(current.updateCheckHours)}
            className="w-40"
            onChange={(hours) =>
              change({ updateCheckHours: Number(hours) as Preferences['updateCheckHours'] })
            }
          />
        )}
      />
      <SettingRow
        title="Install updates automatically"
        description="When a newer version is out, AlphaLAB installs it and restarts by itself, but only once no simulations are running, so a run is never cut short. Off, the Update button in the sidebar waits for you."
        control={(labels) => (
          <Switch
            checked={current.autoUpdate}
            onChange={(on) => change({ autoUpdate: on })}
            {...labels}
          />
        )}
      >
        {data && !data.canInstall && data.isRelease && (
          <Status>
            This copy was not started by the AlphaLAB launcher, so it cannot install updates itself.
          </Status>
        )}
        {current.autoUpdate && current.updateCheckHours === 0 && (
          <Status>It only learns of a new version when you press Check now.</Status>
        )}
      </SettingRow>
    </>
  )
}

function ticked<V extends string, T extends { value: V; label: string }>(items: T[], chosen: V[]) {
  return items.map((item) => ({
    ...item,
    label: chosen.includes(item.value) ? (
      <span className="flex items-center gap-1">
        <CheckIcon className="size-3.5" aria-hidden />
        {item.label}
      </span>
    ) : (
      item.label
    ),
  }))
}

function Status({ children }: { children: ReactNode }) {
  return <p className="text-body-compact text-ink-subtle">{children}</p>
}

function SettingRow({
  title,
  description,
  control,
  children,
  stacked,
}: {
  title: ReactNode
  description: ReactNode
  control: (labels: { 'aria-labelledby': string; 'aria-describedby': string }) => ReactNode
  children?: ReactNode
  stacked?: boolean
}) {
  const id = useId()
  const labels = { 'aria-labelledby': `${id}-title`, 'aria-describedby': `${id}-about` }
  return (
    <div className="flex flex-col gap-3 border-t border-hairline py-4 first:border-t-0">
      <div className={stacked ? 'flex flex-col gap-3' : 'flex items-start justify-between gap-6'}>
        <div className="flex min-w-0 flex-col gap-0.5">
          <span id={`${id}-title`} className="text-body font-medium text-ink">
            {title}
          </span>
          <p id={`${id}-about`} className="max-w-2xl text-body-compact text-ink-subtle">
            {description}
          </p>
        </div>
        <div className={stacked ? undefined : 'shrink-0 pt-0.5'}>{control(labels)}</div>
      </div>
      {children}
    </div>
  )
}
