import { useMutation } from '@tanstack/react-query'
import { ExternalLinkIcon, PlugZapIcon, PlusIcon, RefreshCwIcon, ServerIcon } from 'lucide-react'
import { useEffect, useState } from 'react'
import { toast } from 'sonner'
import { http } from '@/api/http'
import { fmt } from '@/lib/format'
import { type LLMKey, type LLMProvider, llm } from '@/screens/ai/api'
import { Badge, Button, Empty, ErrorNotice, Field, Input, Notice, Panel, Skeleton } from '@/ui/kit'
import { Dialog } from '@/ui/overlay'
import { ModelSetupForm } from './models'
import { useInvalidateKeys, useKeys, useModels, useProviders } from './shared'

const DEFAULT_CAP = '250'

export function Providers() {
  const providers = useProviders()
  const models = useModels()
  const keys = useKeys()
  const [adding, setAdding] = useState<LLMProvider | null>(null)

  if (providers.isError)
    return <ErrorNotice title="Could not load the providers" error={providers.error} />
  if (!providers.data) return <Skeleton className="h-64" />

  const { data } = providers
  if (data.providers.length === 0) {
    return (
      <Panel>
        <Empty title="The backend lists no providers" />
      </Panel>
    )
  }

  const free = data.providers.filter((p) => !p.paid)
  const paid = data.providers.filter((p) => p.paid)

  const card = (p: LLMProvider) => {
    const keyCount = keys.data?.keys.filter((k) => k.provider === p.id).length ?? 0
    const modelCount = (models.data?.models ?? []).filter((m) => m.provider === p.id).length
    return (
      <button
        key={p.id}
        type="button"
        onClick={() => setAdding(p)}
        className="group flex min-h-32 flex-col justify-between gap-4 rounded-lg border border-hairline bg-surface-1 p-4 text-left transition-colors hover:border-hairline-strong hover:bg-surface-2"
      >
        <div className="flex items-start justify-between gap-2">
          <div className="flex min-w-0 flex-col gap-1.5">
            <span className="text-title text-ink">{p.label}</span>
            {p.id === data.default && <Badge className="w-fit">Recommended</Badge>}
            {!p.requiresKey && <Badge className="w-fit">No key needed</Badge>}
            {p.paid && (
              <Badge tone="outline" className="w-fit">
                Billed to you
              </Badge>
            )}
          </div>
          <span className="flex size-7 shrink-0 items-center justify-center rounded-md border border-hairline text-ink-subtle transition-colors group-hover:border-hairline-strong group-hover:text-ink">
            <PlusIcon className="size-4" />
          </span>
        </div>
        <div className="flex flex-wrap items-center gap-2 text-body-compact">
          {p.defaultTokensPerDay != null ? (
            <Badge tone="outline">~{fmt.compact(p.defaultTokensPerDay)} tok/day</Badge>
          ) : p.defaultRpd > 0 ? (
            <Badge tone="outline">{fmt.int(p.defaultRpd)} req/day</Badge>
          ) : null}
          {keys.isPending ? null : keyCount > 0 ? (
            <Badge>
              {p.requiresKey ? (
                <>
                  <span className="num">{fmt.int(keyCount)}</span> {keyCount === 1 ? 'Key' : 'Keys'}
                </>
              ) : (
                'Connected'
              )}
            </Badge>
          ) : (
            <span className="text-ink-subtle">
              {p.requiresKey ? 'No key yet' : 'Not connected'}
            </span>
          )}
          {modelCount > 0 ? (
            <span className="text-ink-subtle">
              <span className="num">{fmt.int(modelCount)}</span>{' '}
              {modelCount === 1 ? 'model' : 'models'} set up
            </span>
          ) : (
            keyCount > 0 && models.isSuccess && <Badge tone="warn">No model set up</Badge>
          )}
        </div>
      </button>
    )
  }

  return (
    <>
      <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 xl:grid-cols-4">{free.map(card)}</div>
      {paid.length > 0 && (
        <section className="flex flex-col gap-3 border-hairline border-t pt-5">
          <div className="flex flex-col gap-1">
            <h3 className="text-title text-ink">Bring Your Own Key</h3>
            <p className="text-body-compact text-pretty text-ink-subtle">{data.paidNote}</p>
          </div>
          <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 xl:grid-cols-4">
            {paid.map(card)}
          </div>
        </section>
      )}
      <LocalThirdPartyConnect />
      <AddKeyDialog provider={adding} onClose={() => setAdding(null)} />
    </>
  )
}

const PRESET_ENDPOINTS = [
  {
    id: 'ollama',
    label: 'Ollama (Local)',
    baseUrl: 'http://127.0.0.1:11434/v1',
    model: 'qwen2.5-coder:14b',
  },
  {
    id: 'lmstudio',
    label: 'LM Studio (Local)',
    baseUrl: 'http://localhost:1234/v1',
    model: 'local-model',
  },
  {
    id: 'custom',
    label: 'Custom Local / 3rd-Party API',
    baseUrl: '',
    model: '',
  },
] as const

function LocalThirdPartyConnect() {
  const invalidate = useInvalidateKeys()
  // Only non-secret connection details may live in localStorage. The API
  // key itself is stored server-side, encrypted at rest; older versions
  // kept it in localStorage, so a legacy value is migrated to the server
  // once and then stripped from localStorage.
  const saved = (() => {
    try {
      return JSON.parse(localStorage.getItem('alpha-lab-custom-llm') ?? 'null') as {
        preset?: string
        baseUrl?: string
        model?: string
        apiKey?: string
        connected?: boolean
      } | null
    } catch {
      return null
    }
  })()

  const initialPreset = saved?.preset && saved.preset !== 'freemodel' ? saved.preset : 'ollama'
  const initialBaseUrl =
    saved?.baseUrl && !saved.baseUrl.includes('freemodel.in')
      ? saved.baseUrl
      : 'http://127.0.0.1:11434/v1'
  const initialModel = saved?.model ?? 'qwen2.5-coder:14b'
  const legacyApiKey = saved?.apiKey ?? ''

  const [preset, setPreset] = useState(initialPreset)
  const [baseUrl, setBaseUrl] = useState(initialBaseUrl)
  const [model, setModel] = useState(initialModel)
  const [apiKey, setApiKey] = useState('')
  const [hasSavedKey, setHasSavedKey] = useState(false)
  const [connected, setConnected] = useState(saved?.connected ?? false)
  const [fetchedModels, setFetchedModels] = useState<string[]>([])

  useEffect(() => {
    let cancelled = false
    void (async () => {
      try {
        if (legacyApiKey) {
          await http.post('/api/llm/custom-connect', {
            preset: initialPreset,
            baseUrl: initialBaseUrl,
            model: initialModel,
            apiKey: legacyApiKey,
          })
          localStorage.setItem(
            'alpha-lab-custom-llm',
            JSON.stringify({
              preset: initialPreset,
              baseUrl: initialBaseUrl,
              model: initialModel,
              connected: true,
            }),
          )
        }
        const status = await http.get<{
          connected: boolean
          preset?: string | null
          baseUrl?: string | null
          model?: string | null
          hasApiKey: boolean
        }>('/api/llm/custom-connect')
        if (cancelled || !status.connected) return
        if (status.preset) setPreset(status.preset)
        if (status.baseUrl) setBaseUrl(status.baseUrl)
        if (status.model) setModel(status.model)
        setHasSavedKey(status.hasApiKey)
        setConnected(true)
      } catch {
        // Server unreachable: keep the locally remembered non-secret
        // details; the key field simply starts empty.
      }
    })()
    return () => {
      cancelled = true
    }
    // Initial (legacy) values are stable strings read from localStorage;
    // after a legacy key is migrated and stripped this re-runs once and
    // simply re-reads the server-side connection status.
  }, [initialPreset, initialBaseUrl, initialModel, legacyApiKey])

  const fetchModels = useMutation({
    mutationFn: () =>
      llm.offered('custom', {
        baseUrl: baseUrl.trim(),
        ...(apiKey.trim() ? { key: apiKey.trim() } : {}),
      }),
    onSuccess: (res) => {
      setFetchedModels(res.models)
      if (!model.trim() && res.models[0]) {
        setModel(res.models[0])
      }
      if (res.models.length > 0) {
        toast.success(`Fetched ${res.models.length} models`)
      } else {
        toast.info('Endpoint responded with no model list; type a model ID manually.')
      }
    },
    onError: () => {
      toast.error('Could not fetch models from endpoint')
    },
  })

  const connect = useMutation({
    mutationFn: () =>
      http.post<{ ok: boolean; models?: string[] }>('/api/llm/custom-connect', {
        preset,
        baseUrl,
        model,
        apiKey,
      }),
    onSuccess: (res) => {
      if (Array.isArray(res.models) && res.models.length > 0) {
        setFetchedModels(res.models)
      }
      localStorage.setItem(
        'alpha-lab-custom-llm',
        JSON.stringify({ preset, baseUrl, model, connected: true }),
      )
      if (apiKey) setHasSavedKey(true)
      setApiKey('')
      setConnected(true)
      invalidate()
      toast.success('Connected Third-Party Provider', {
        description: `${baseUrl} (${model || 'auto'})`,
      })
    },
    onError: () => {
      toast.error('Could not connect provider')
    },
  })

  return (
    <Panel className="mt-5 flex flex-col gap-4 p-4">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex items-center gap-2.5">
          <span className="flex size-8 items-center justify-center rounded-lg border border-hairline bg-surface-2 text-primary">
            <ServerIcon className="size-4" aria-hidden />
          </span>
          <div>
            <div className="flex items-center gap-2">
              <h3 className="text-body font-semibold text-ink">Configure Third-Party Provider</h3>
              {connected && <Badge>Connected</Badge>}
            </div>
            <p className="text-caption text-ink-subtle">
              Enter any OpenAI-compatible Base URL and API Key to fetch available models
              automatically.
            </p>
          </div>
        </div>
      </div>

      <div className="flex flex-wrap gap-1.5">
        {PRESET_ENDPOINTS.map((p) => (
          <Button
            key={p.id}
            size="sm"
            variant={preset === p.id ? 'primary' : 'secondary'}
            onClick={() => {
              setPreset(p.id)
              if (p.baseUrl) setBaseUrl(p.baseUrl)
              if (p.model) setModel(p.model)
            }}
          >
            {p.label}
          </Button>
        ))}
      </div>

      <div className="grid grid-cols-1 gap-3 md:grid-cols-3">
        <Field label="Base URL">
          <Input
            placeholder="https://api.example.com/v1"
            value={baseUrl}
            onChange={(e) => setBaseUrl(e.target.value)}
          />
        </Field>
        <Field label="API Key (optional for local)">
          <Input
            type="password"
            placeholder={hasSavedKey ? 'Saved on server — leave blank to keep' : 'sk-...'}
            value={apiKey}
            onChange={(e) => setApiKey(e.target.value)}
          />
        </Field>
        <Field label="Model ID">
          <div className="flex items-center gap-2">
            <Input
              list="custom-provider-models"
              placeholder="Fetch or enter model ID"
              value={model}
              onChange={(e) => setModel(e.target.value)}
            />
            <datalist id="custom-provider-models">
              {fetchedModels.map((m) => (
                <option key={m} value={m} />
              ))}
            </datalist>
          </div>
        </Field>
      </div>

      {fetchedModels.length > 0 && (
        <div className="flex flex-wrap gap-1.5">
          {fetchedModels.slice(0, 12).map((m) => (
            <button
              key={m}
              type="button"
              onClick={() => setModel(m)}
              className={
                model === m
                  ? 'rounded-pill border border-primary bg-primary-subtle px-2.5 py-0.5 font-mono text-caption text-ink'
                  : 'rounded-pill border border-hairline bg-surface-2 px-2.5 py-0.5 font-mono text-caption text-ink-muted hover:border-hairline-strong hover:text-ink'
              }
            >
              {m}
            </button>
          ))}
        </div>
      )}

      <div className="flex items-center justify-end gap-2">
        <Button
          size="sm"
          variant="secondary"
          loading={fetchModels.isPending}
          disabled={!baseUrl.trim()}
          onClick={() => fetchModels.mutate()}
        >
          {!fetchModels.isPending && <RefreshCwIcon className="size-3.5" aria-hidden />}
          Fetch Models
        </Button>
        <Button
          size="sm"
          variant="primary"
          loading={connect.isPending}
          disabled={!baseUrl.trim()}
          onClick={() => connect.mutate()}
        >
          <PlugZapIcon className="size-3.5" aria-hidden />
          Save &amp; Connect
        </Button>
      </div>
    </Panel>
  )
}

function AddKeyDialog({
  provider,
  onClose,
}: {
  provider: LLMProvider | null
  onClose: () => void
}) {
  const invalidate = useInvalidateKeys()
  const models = useModels()
  const [key, setKey] = useState('')
  const [label, setLabel] = useState('')
  const [baseUrl, setBaseUrl] = useState('')
  const [cap, setCap] = useState(DEFAULT_CAP)
  const [added, setAdded] = useState<LLMKey | null>(null)
  const [saves, setSaves] = useState(0)
  const setUp = (models.data?.models ?? []).filter((m) => m.provider === provider?.id)

  useEffect(() => {
    setBaseUrl(provider?.baseUrl ?? '')
  }, [provider?.baseUrl])

  const paid = provider?.paid ?? false
  const keyless = provider !== null && !provider.requiresKey
  const keyReady = keyless || key.trim().length > 0
  const baseReady = provider?.id !== 'custom' || baseUrl.trim().length > 0
  const capped = Number.parseInt(cap, 10)
  const capReady = !paid || (Number.isFinite(capped) && capped >= 1)

  const add = useMutation({
    mutationFn: (p: LLMProvider) =>
      llm.addKey({
        key: key.trim(),
        label: label.trim() || null,
        provider: p.id,
        daily_limit: p.paid ? capped : null,
        base_url: baseUrl.trim() && baseUrl.trim() !== p.baseUrl ? baseUrl.trim() : null,
        model: !p.requiresKey && p.models.length > 0 ? (p.models[0] ?? null) : null,
      }),
    onSuccess: (result, p) => {
      setAdded(result)
      setKey('')
      setLabel('')
      toast.success(p.requiresKey ? `Added ${p.label} Key ${result.hint}` : `Connected ${p.label}`)
      invalidate()
    },
  })

  const reset = () => {
    setKey('')
    setLabel('')
    setBaseUrl(provider?.baseUrl ?? '')
    setCap(DEFAULT_CAP)
    setAdded(null)
    setSaves(0)
    add.reset()
  }
  const close = () => {
    reset()
    onClose()
  }

  return (
    <Dialog
      open={provider !== null}
      onOpenChange={(open) => !open && close()}
      className="max-w-2xl"
      title={
        provider
          ? provider.requiresKey
            ? `Add a ${provider.label} Key`
            : `Connect ${provider.label}`
          : 'Add a Key'
      }
      footer={
        added ? (
          <>
            <Button variant="ghost" onClick={reset}>
              Add another Key
            </Button>
            <Button variant={setUp.length > 0 ? 'primary' : 'ghost'} onClick={close}>
              {setUp.length > 0 ? 'Done' : 'Set up later'}
            </Button>
          </>
        ) : (
          <>
            <Button variant="ghost" onClick={close}>
              Cancel
            </Button>
            <Button
              variant="primary"
              type="submit"
              form="llm-add-key"
              loading={add.isPending}
              disabled={!keyReady || !baseReady || !capReady}
            >
              {keyless ? 'Connect' : 'Add Key'}
            </Button>
          </>
        )
      }
    >
      {provider &&
        (added ? (
          <div className="flex flex-col gap-4">
            <Notice title={provider.requiresKey ? 'Key added' : 'Connected'}>
              {provider.requiresKey ? (
                <>
                  {provider.label} Key <span className="num text-ink">{added.hint}</span>
                  {added.label && <> labelled “{added.label}”</>} is in the pool.{' '}
                </>
              ) : (
                <>{provider.label} is connected. </>
              )}
              {setUp.length > 0 ? (
                <>
                  Set up for {provider.label}:{' '}
                  <span className="num text-ink">{setUp.map((m) => m.id).join(', ')}</span>. This
                  Key gets the same limits. Add another model below, or you are done.
                </>
              ) : (
                'Next, set up a model for it: the assistant cannot use the Key without one.'
              )}
            </Notice>
            <h3 className="text-title text-ink">Set up a model</h3>
            <ModelSetupForm
              key={saves}
              provider={provider}
              onSaved={() => setSaves((n) => n + 1)}
            />
          </div>
        ) : (
          <form
            id="llm-add-key"
            className="flex flex-col gap-4"
            onSubmit={(e) => {
              e.preventDefault()
              if (keyReady && baseReady) add.mutate(provider)
            }}
          >
            {(provider.paid || keyless) && (
              <Notice tone={provider.paid ? 'warn' : 'info'}>{provider.tierNote}</Notice>
            )}
            {provider.onboardingUrl && (
              <Button
                variant="secondary"
                className="w-fit"
                render={
                  <a href={provider.onboardingUrl} target="_blank" rel="noopener noreferrer" />
                }
              >
                {keyless
                  ? `Get ${provider.label}`
                  : provider.paid
                    ? `Get a ${provider.label} Key`
                    : `Get a free ${provider.label} Key`}
                <ExternalLinkIcon />
              </Button>
            )}
            <Field
              label="Base URL"
              hint="The provider's endpoint. Change it only for a proxy or a self-hosted server."
            >
              <Input
                className="num"
                autoComplete="off"
                spellCheck={false}
                placeholder={provider.baseUrl || 'https://…/v1'}
                value={baseUrl}
                onChange={(e) => setBaseUrl(e.target.value)}
              />
            </Field>
            <Field label={keyless ? 'API Key (optional)' : 'API Key'}>
              <Input
                type="password"
                autoComplete="off"
                spellCheck={false}
                className="num"
                placeholder={provider.keyHint}
                value={key}
                onChange={(e) => setKey(e.target.value)}
              />
            </Field>
            <Field label="Label (optional)">
              <Input
                value={label}
                onChange={(e) => setLabel(e.target.value)}
                placeholder="e.g. personal account"
                autoComplete="off"
              />
            </Field>
            {provider.paid && (
              <Field
                label="Daily request cap"
                hint="AlphaLAB stops at this many requests a day on this key, and starts again when each model's day resets. You can change it later."
              >
                <Input
                  type="number"
                  min={1}
                  step={1}
                  value={cap}
                  onChange={(e) => setCap(e.target.value)}
                  aria-invalid={!capReady}
                />
              </Field>
            )}
          </form>
        ))}
    </Dialog>
  )
}
