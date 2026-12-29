import { useNavigate } from '@tanstack/react-router'
import { FlaskConicalIcon } from 'lucide-react'
import { useState } from 'react'
import { DEFAULT_DECAY, DEFAULT_TRUNCATION } from '@/api/platform'
import type { Scope } from '@/api/types'
import { LAB_DEFAULTS } from '@/screens/research-labs/lab-task'
import { POWER_POOL_DEFAULTS, usePowerPoolLab } from '@/screens/research-labs/power-pool/state'
import { useSearchLab } from '@/screens/research-labs/search/state'
import type { VariableDef } from '@/screens/research-labs/template/api'
import { useTemplateLab } from '@/screens/research-labs/template/state'
import { Button, Notice } from '@/ui/kit'
import { Confirm } from '@/ui/overlay'

export interface ChatDraft {
  lab: 'template' | 'search' | 'power-pool'
  scope: Pick<Scope, 'region' | 'delay' | 'universe'>
  datasets: { id: string; name: string; description: string | null; fields: number }[]
  template: string | null
  hypothesis: string | null
  variables: Record<string, VariableDef>
  decay: number | null
  neutralization: string | null
  truncation: number | null
  simulations: number | null
  warnings: string[]
}

export function DraftReview({ draft }: { draft: ChatDraft }) {
  const navigate = useNavigate()
  const [confirm, setConfirm] = useState(false)
  const label = { template: 'Template Lab', search: 'Search Lab', 'power-pool': 'Power Pool Lab' }[
    draft.lab
  ]
  const { region, delay, universe } = draft.scope

  const openLab = () => {
    const neutralizations = draft.neutralization ? [draft.neutralization] : []
    if (draft.lab === 'template' && draft.template) {
      useTemplateLab.getState().importChatDraft({
        region,
        delay,
        universes: [universe],
        text: draft.template,
        variables: draft.variables,
        neutralizations,
        decay: String(draft.decay ?? DEFAULT_DECAY),
        truncation: String(draft.truncation ?? DEFAULT_TRUNCATION),
        simulations: draft.simulations,
      })
      void navigate({ to: '/labs/template' })
    } else if (draft.lab === 'search') {
      useSearchLab.setState({
        ...LAB_DEFAULTS,
        region,
        delay,
        universe,
        datasetIds: draft.datasets.map((dataset) => dataset.id),
        neutralizations,
        simulations: draft.simulations,
        decays: String(draft.decay ?? DEFAULT_DECAY),
      })
      void navigate({ to: '/labs/search' })
    }
    if (draft.lab === 'power-pool') {
      usePowerPoolLab.setState({
        ...POWER_POOL_DEFAULTS,
        region,
        delay,
        universe,
        universes: [universe],
        datasetIds: draft.datasets.map((dataset) => dataset.id),
        neutralizations,
        simulations: draft.simulations,
        hypothesis: draft.hypothesis ?? '',
      })
      void navigate({ to: '/labs/power-pool' })
    }
    setConfirm(false)
  }

  return (
    <section
      aria-label={`${label} draft`}
      className="flex w-full min-w-0 flex-col gap-3 rounded-lg border border-hairline bg-surface-1 p-4"
    >
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="flex flex-col gap-1">
          <h3 className="text-title text-ink">{label} draft</h3>
          <p className="num text-caption text-ink-subtle">
            {region} · D{delay} · {universe}
          </p>
        </div>
        <Button size="sm" variant="primary" onClick={() => setConfirm(true)}>
          <FlaskConicalIcon aria-hidden />
          Review in {label}
        </Button>
      </div>
      {draft.hypothesis && (
        <p className="text-body-compact whitespace-pre-wrap text-ink-muted">{draft.hypothesis}</p>
      )}
      {draft.template && (
        <pre className="num max-h-44 overflow-auto rounded-md border border-hairline bg-surface-2 px-3 py-2 text-body-compact whitespace-pre-wrap break-words text-ink">
          {draft.template}
        </pre>
      )}
      {Object.keys(draft.variables).length > 0 && (
        <dl className="flex flex-wrap gap-x-5 gap-y-1 text-body-compact">
          {Object.entries(draft.variables).map(([name, variable]) => (
            <div key={name} className="flex min-w-0 flex-wrap gap-2">
              <dt className="num text-ink">
                {'$'}
                {name}
              </dt>
              <dd className="break-all text-ink-muted">
                {variable.kind === 'fields' ? variable.dataset_ids.join(', ') : variable.values}
              </dd>
            </div>
          ))}
        </dl>
      )}
      {draft.datasets.length > 0 && (
        <ul className="flex flex-col divide-y divide-hairline text-body-compact">
          {draft.datasets.map((dataset) => (
            <li key={dataset.id} className="flex flex-col gap-1 py-2">
              <p className="text-ink">
                {dataset.name}{' '}
                <span className="num text-caption text-ink-subtle">
                  {dataset.id} · {dataset.fields.toLocaleString()} fields
                </span>
              </p>
              {dataset.description && (
                <p className="line-clamp-3 text-ink-muted" title={dataset.description}>
                  {dataset.description}
                </p>
              )}
            </li>
          ))}
        </ul>
      )}
      {(draft.neutralization ||
        draft.decay != null ||
        draft.truncation != null ||
        draft.simulations != null) && (
        <p className="text-caption text-ink-subtle">
          {[
            draft.neutralization,
            draft.decay == null ? null : `Decay ${draft.decay}`,
            draft.truncation == null ? null : `Truncation ${draft.truncation}`,
            draft.simulations == null ? null : `${draft.simulations.toLocaleString()} simulations`,
          ]
            .filter(Boolean)
            .join(' · ')}
        </p>
      )}
      {draft.warnings.length > 0 && (
        <Notice tone="warn" title="Check these settings in Laboratory">
          {draft.warnings.join(' ')}
        </Notice>
      )}
      <Confirm
        open={confirm}
        onOpenChange={setConfirm}
        title={`Open draft in ${label}?`}
        confirmLabel="Open draft"
        onConfirm={openLab}
      >
        This loads the draft into the lab editor and replaces its current working settings. Review
        or change the settings there, then select Run when you’re ready.
      </Confirm>
    </section>
  )
}
