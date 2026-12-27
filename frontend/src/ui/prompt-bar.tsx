import {
  ArrowUpIcon,
  CheckIcon,
  ChevronDownIcon,
  FileTextIcon,
  GaugeIcon,
  MicIcon,
  PlusIcon,
  SlashIcon,
  SparklesIcon,
  SquareIcon,
  XIcon,
} from 'lucide-react'
import { AnimatePresence, type MotionStyle, motion, useReducedMotion } from 'motion/react'
import { type ReactNode, useEffect, useId, useRef, useState } from 'react'
import { cn } from '@/lib/cn'

export interface PromptSource {
  key: string
  name: string
  description?: string | undefined
  icon?: ReactNode | undefined
  attach?: boolean | undefined
}

export interface PromptCommand {
  key: string
  name: string
  description?: string | undefined
}

export interface PromptModel {
  key: string
  name: string
  tag?: string | undefined
}

export interface PromptAttachment {
  name: string
  mimeType: string
  size: number
  previewUrl?: string | undefined
}

export interface PromptSendMeta {
  attachments: PromptAttachment[]
  model: string
  effort: string
  activeSources: string[]
}

export interface PromptBarProps {
  placeholder?: string | undefined
  sources?: PromptSource[] | undefined
  commands?: PromptCommand[] | undefined
  models?: PromptModel[] | undefined
  efforts?: string[] | undefined
  value?: string | undefined
  onValueChange?: ((value: string) => void) | undefined
  model?: string | undefined
  onModelChange?: ((model: string) => void) | undefined
  effort?: string | undefined
  onEffortChange?: ((effort: string) => void) | undefined
  activeSources?: string[] | undefined
  onActiveSourcesChange?: ((sources: string[]) => void) | undefined
  attachments?: PromptAttachment[] | undefined
  onRemoveAttachment?: ((index: number) => void) | undefined
  busy?: boolean | undefined
  dictating?: boolean | undefined
  onSend?: ((text: string, meta: PromptSendMeta) => void | Promise<void>) | undefined
  onStop?: (() => void) | undefined
  onAttach?: (() => void) | undefined
  onDictate?: (() => void) | undefined
  onCommandSelect?: ((cmd: PromptCommand) => boolean | undefined) | undefined
  background?: string | undefined
  color?: string | undefined
  menuBackground?: string | undefined
  sparkColor?: string | undefined
  sparkBoost?: number | undefined
  width?: number | string | undefined
  radius?: number | undefined
  maxRows?: number | undefined
  morphDuration?: number | undefined
  squash?: number | undefined
  tilt?: number | undefined
  pressScale?: number | undefined
  className?: string | undefined
}

type OpenMenu = 'sources' | 'commands' | 'models' | 'efforts' | null

export function PromptBar({
  placeholder = 'Ask anything…',
  sources = [],
  commands = [],
  models = [],
  efforts = ['Low', 'Medium', 'High', 'Extra', 'Max'],
  value: controlledValue,
  onValueChange,
  model: controlledModel,
  onModelChange,
  effort: controlledEffort,
  onEffortChange,
  activeSources: controlledActiveSources,
  onActiveSourcesChange,
  attachments = [],
  onRemoveAttachment,
  busy = false,
  dictating = false,
  onSend,
  onStop,
  onAttach,
  onDictate,
  onCommandSelect,
  background,
  color,
  menuBackground,
  sparkColor = '#905bff',
  sparkBoost = 1,
  width,
  radius = 22,
  maxRows = 5,
  morphDuration = 240,
  squash = 0.12,
  tilt = 8,
  pressScale = 0.96,
  className,
}: PromptBarProps) {
  const reducedMotion = Boolean(useReducedMotion())
  const containerRef = useRef<HTMLDivElement>(null)
  const textareaRef = useRef<HTMLTextAreaElement>(null)
  const listboxId = useId()

  const [internalValue, setInternalValue] = useState('')
  const [internalModel, setInternalModel] = useState(() => models[0]?.key ?? '')
  const [internalEffort, setInternalEffort] = useState(() => efforts[1] ?? efforts[0] ?? 'Medium')
  const [internalSources, setInternalSources] = useState<string[]>([])
  const [openMenu, setOpenMenu] = useState<OpenMenu>(null)
  const [focused, setFocused] = useState(false)
  const [hovered, setHovered] = useState(false)

  const text = controlledValue !== undefined ? controlledValue : internalValue
  const activeModel = controlledModel !== undefined ? controlledModel : internalModel
  const activeEffort = controlledEffort !== undefined ? controlledEffort : internalEffort
  const activeSources =
    controlledActiveSources !== undefined ? controlledActiveSources : internalSources

  const setText = (next: string) => {
    if (controlledValue === undefined) setInternalValue(next)
    onValueChange?.(next)
  }

  const setModel = (next: string) => {
    if (controlledModel === undefined) setInternalModel(next)
    onModelChange?.(next)
  }

  const setEffort = (next: string) => {
    if (controlledEffort === undefined) setInternalEffort(next)
    onEffortChange?.(next)
  }

  const toggleSource = (sourceKey: string) => {
    const next = activeSources.includes(sourceKey)
      ? activeSources.filter((k) => k !== sourceKey)
      : [...activeSources, sourceKey]
    if (controlledActiveSources === undefined) setInternalSources(next)
    onActiveSourcesChange?.(next)
  }

  // Close popups on outside click or Escape
  useEffect(() => {
    if (!openMenu) return
    const onPointerDown = (e: PointerEvent) => {
      if (containerRef.current && !containerRef.current.contains(e.target as Node)) {
        setOpenMenu(null)
      }
    }
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setOpenMenu(null)
    }
    window.addEventListener('pointerdown', onPointerDown)
    window.addEventListener('keydown', onKeyDown)
    return () => {
      window.removeEventListener('pointerdown', onPointerDown)
      window.removeEventListener('keydown', onKeyDown)
    }
  }, [openMenu])

  // Auto-size textarea up to maxRows
  useEffect(() => {
    const el = textareaRef.current
    if (!el) return
    el.style.height = 'auto'
    const lineHeight = 22
    const maxHeight = maxRows * lineHeight + 4
    el.style.height = text.length === 0 ? '26px' : `${Math.min(el.scrollHeight, maxHeight)}px`
  }, [text, maxRows])

  // Open slash command menu automatically when typing "/" at start
  const slashQuery = text.startsWith('/')
    ? (text.slice(1).split(/\s/)[0]?.toLowerCase() ?? '')
    : null
  const matchingCommands =
    slashQuery !== null && !text.includes(' ')
      ? commands.filter(
          (c) =>
            c.key.toLowerCase().includes(slashQuery) || c.name.toLowerCase().includes(slashQuery),
        )
      : commands

  const showCommandMenu =
    commands.length > 0 &&
    (openMenu === 'commands' || (text.startsWith('/') && !text.includes(' ') && focused))

  const selectedModelObj = models.find((m) => m.key === activeModel) ?? models[0]
  const canSend = (text.trim().length > 0 || attachments.length > 0) && !busy

  const handleSend = () => {
    if (!canSend || !onSend) return
    setOpenMenu(null)
    void onSend(text, {
      attachments,
      model: activeModel,
      effort: activeEffort,
      activeSources,
    })
  }

  const handleSelectCommand = (cmd: PromptCommand) => {
    setOpenMenu(null)
    const handled = onCommandSelect?.(cmd)
    if (handled) return
    const nextText = `/${cmd.key} `
    setText(nextText)
    requestAnimationFrame(() => {
      textareaRef.current?.focus()
    })
  }

  const durationSec = reducedMotion ? 0 : morphDuration / 1000
  const tapProps = reducedMotion
    ? {}
    : {
        whileTap: {
          scale: pressScale,
          scaleY: 1 - squash * 0.5,
          scaleX: 1 + squash * 0.35,
        },
      }
  const hoverPlusProps = reducedMotion
    ? {}
    : {
        whileHover: { rotate: openMenu === 'sources' ? 45 : tilt },
      }
  const sparkAnimateProps = reducedMotion
    ? {}
    : {
        animate: busy
          ? { rotate: 360, scale: [1, 1.12, 1] }
          : hovered || focused
            ? { rotate: tilt, scale: 1.04 }
            : { rotate: 0, scale: 1 },
      }

  const glowIntensity = busy ? 0.32 * sparkBoost : focused ? 0.24 * sparkBoost : hovered ? 0.14 : 0
  const boxStyle: MotionStyle = {
    borderRadius: radius,
    ...(width !== undefined ? { maxWidth: typeof width === 'number' ? `${width}px` : width } : {}),
    ...(background ? { backgroundColor: background } : {}),
    ...(color ? { color } : {}),
    ...(glowIntensity > 0
      ? {
          boxShadow: `0 0 0 1px color-mix(in oklab, ${sparkColor} ${Math.round(glowIntensity * 160)}%, transparent), 0 10px 30px -10px color-mix(in oklab, ${sparkColor} ${Math.round(glowIntensity * 140)}%, transparent)`,
        }
      : {}),
  }

  const popupStyle: MotionStyle | undefined = menuBackground
    ? { backgroundColor: menuBackground, ...(color ? { color } : {}) }
    : undefined
  const popupStyleProps = popupStyle ? { style: popupStyle } : {}

  return (
    <div
      ref={containerRef}
      className={cn('relative mx-auto w-full', className)}
      style={
        width !== undefined
          ? { maxWidth: typeof width === 'number' ? `${width}px` : width }
          : undefined
      }
    >
      <AnimatePresence>
        {openMenu === 'sources' && sources.length > 0 && (
          <motion.div
            key="sources-menu"
            role="menu"
            initial={reducedMotion ? false : { opacity: 0, y: 8, scale: 0.97 }}
            animate={{ opacity: 1, y: 0, scale: 1 }}
            exit={reducedMotion ? { opacity: 0 } : { opacity: 0, y: 6, scale: 0.97 }}
            transition={{ duration: Math.min(0.18, durationSec), ease: [0.23, 1, 0.32, 1] }}
            {...popupStyleProps}
            className="absolute bottom-full left-0 z-50 mb-2 w-72 overflow-hidden rounded-2xl border border-hairline-strong bg-surface-1 p-1.5 shadow-float backdrop-blur-xl"
          >
            <div className="px-2.5 py-1 text-[11px] font-medium tracking-wider text-ink-subtle uppercase">
              Add context
            </div>
            {sources.map((src) => {
              const enabled = activeSources.includes(src.key)
              return (
                <button
                  key={src.key}
                  type="button"
                  role="menuitem"
                  onClick={() => {
                    if (src.attach) {
                      setOpenMenu(null)
                      onAttach?.()
                    } else {
                      toggleSource(src.key)
                      setOpenMenu(null)
                    }
                  }}
                  className="flex w-full items-center gap-2.5 rounded-xl px-2.5 py-2 text-left transition-colors hover:bg-surface-2"
                >
                  <span className="flex size-7 shrink-0 items-center justify-center rounded-lg border border-hairline bg-surface-2 text-ink-muted">
                    {src.icon}
                  </span>
                  <span className="flex min-w-0 flex-1 flex-col">
                    <span className="text-caption font-medium text-ink">{src.name}</span>
                    {src.description && (
                      <span className="truncate text-[11px] text-ink-subtle">
                        {src.description}
                      </span>
                    )}
                  </span>
                  {!src.attach && enabled && (
                    <CheckIcon className="size-3.5 shrink-0 text-primary" aria-hidden />
                  )}
                </button>
              )
            })}
          </motion.div>
        )}

        {showCommandMenu && matchingCommands.length > 0 && (
          <motion.div
            key="commands-menu"
            id={listboxId}
            role="listbox"
            initial={reducedMotion ? false : { opacity: 0, y: 8, scale: 0.97 }}
            animate={{ opacity: 1, y: 0, scale: 1 }}
            exit={reducedMotion ? { opacity: 0 } : { opacity: 0, y: 6, scale: 0.97 }}
            transition={{ duration: Math.min(0.18, durationSec), ease: [0.23, 1, 0.32, 1] }}
            {...popupStyleProps}
            className="absolute bottom-full left-0 z-50 mb-2 w-80 overflow-hidden rounded-2xl border border-hairline-strong bg-surface-1 p-1.5 shadow-float backdrop-blur-xl"
          >
            <div className="px-2.5 py-1 text-[11px] font-medium tracking-wider text-ink-subtle uppercase">
              Commands
            </div>
            {matchingCommands.map((cmd) => (
              <button
                key={cmd.key}
                type="button"
                role="option"
                aria-selected={false}
                onMouseDown={(e) => {
                  e.preventDefault()
                  handleSelectCommand(cmd)
                }}
                className="flex w-full items-center gap-2.5 rounded-xl px-2.5 py-2 text-left transition-colors hover:bg-surface-2"
              >
                <span
                  className="flex size-7 shrink-0 items-center justify-center rounded-lg border border-hairline bg-surface-2 font-mono text-xs font-semibold"
                  style={{ color: sparkColor }}
                >
                  /
                </span>
                <span className="flex min-w-0 flex-1 flex-col">
                  <span className="text-caption font-medium text-ink">/{cmd.name}</span>
                  {cmd.description && (
                    <span className="truncate text-[11px] text-ink-subtle">{cmd.description}</span>
                  )}
                </span>
              </button>
            ))}
          </motion.div>
        )}

        {openMenu === 'models' && models.length > 0 && (
          <motion.div
            key="models-menu"
            role="menu"
            initial={reducedMotion ? false : { opacity: 0, y: 8, scale: 0.97 }}
            animate={{ opacity: 1, y: 0, scale: 1 }}
            exit={reducedMotion ? { opacity: 0 } : { opacity: 0, y: 6, scale: 0.97 }}
            transition={{ duration: Math.min(0.18, durationSec), ease: [0.23, 1, 0.32, 1] }}
            {...popupStyleProps}
            className="absolute bottom-full left-12 z-50 mb-2 w-72 overflow-hidden rounded-2xl border border-hairline-strong bg-surface-1 p-1.5 shadow-float backdrop-blur-xl"
          >
            <div className="px-2.5 py-1 text-[11px] font-medium tracking-wider text-ink-subtle uppercase">
              Model
            </div>
            {models.map((m) => {
              const selected = m.key === activeModel
              return (
                <button
                  key={m.key}
                  type="button"
                  role="menuitem"
                  onClick={() => {
                    setModel(m.key)
                    setOpenMenu(null)
                  }}
                  className={cn(
                    'flex w-full items-center justify-between gap-2 rounded-xl px-2.5 py-2 text-left transition-colors',
                    selected
                      ? 'bg-surface-2 text-ink'
                      : 'text-ink-muted hover:bg-surface-2/70 hover:text-ink',
                  )}
                >
                  <span className="flex min-w-0 items-center gap-2">
                    <CheckIcon
                      className={cn('size-3.5 shrink-0 text-primary', !selected && 'opacity-0')}
                      aria-hidden
                    />
                    <span className="truncate text-caption font-medium">{m.name}</span>
                  </span>
                  {m.tag && (
                    <span className="shrink-0 rounded-full border border-hairline bg-surface-3 px-2 py-0.5 text-[10px] font-medium text-ink-subtle">
                      {m.tag}
                    </span>
                  )}
                </button>
              )
            })}
          </motion.div>
        )}

        {openMenu === 'efforts' && efforts.length > 0 && (
          <motion.div
            key="efforts-menu"
            role="menu"
            initial={reducedMotion ? false : { opacity: 0, y: 8, scale: 0.97 }}
            animate={{ opacity: 1, y: 0, scale: 1 }}
            exit={reducedMotion ? { opacity: 0 } : { opacity: 0, y: 6, scale: 0.97 }}
            transition={{ duration: Math.min(0.18, durationSec), ease: [0.23, 1, 0.32, 1] }}
            {...popupStyleProps}
            className="absolute bottom-full left-36 z-50 mb-2 w-44 overflow-hidden rounded-2xl border border-hairline-strong bg-surface-1 p-1.5 shadow-float backdrop-blur-xl"
          >
            <div className="px-2.5 py-1 text-[11px] font-medium tracking-wider text-ink-subtle uppercase">
              Reasoning effort
            </div>
            {efforts.map((item) => {
              const selected = item === activeEffort
              return (
                <button
                  key={item}
                  type="button"
                  role="menuitem"
                  onClick={() => {
                    setEffort(item)
                    setOpenMenu(null)
                  }}
                  className={cn(
                    'flex w-full items-center gap-2 rounded-xl px-2.5 py-1.5 text-left text-caption transition-colors',
                    selected
                      ? 'bg-surface-2 font-medium text-ink'
                      : 'text-ink-muted hover:bg-surface-2/70 hover:text-ink',
                  )}
                >
                  <CheckIcon
                    className={cn('size-3.5 shrink-0 text-primary', !selected && 'opacity-0')}
                    aria-hidden
                  />
                  <span>{item}</span>
                </button>
              )
            })}
          </motion.div>
        )}
      </AnimatePresence>

      <motion.div
        layout={!reducedMotion}
        transition={{ duration: durationSec, ease: [0.23, 1, 0.32, 1] }}
        onMouseEnter={() => setHovered(true)}
        onMouseLeave={() => setHovered(false)}
        style={boxStyle}
        className={cn(
          'relative flex flex-col gap-2 border border-hairline-strong bg-surface-1 px-3.5 py-2.5 text-ink shadow-sm transition-colors',
          focused && 'border-ink-subtle',
        )}
      >
        {(attachments.length > 0 || activeSources.length > 0) && (
          <div className="flex flex-wrap items-center gap-2 pt-0.5">
            {attachments.map((file, i) => (
              <div key={`${file.name}-${i}`} className="relative">
                {file.previewUrl ? (
                  <img
                    src={file.previewUrl}
                    alt={file.name}
                    className="size-12 rounded-xl border border-hairline object-cover"
                  />
                ) : (
                  <div className="flex h-9 items-center gap-2 rounded-xl border border-hairline bg-surface-2 px-2.5 pr-6 text-xs text-ink">
                    <FileTextIcon className="size-3.5 shrink-0 text-primary" aria-hidden />
                    <div className="flex min-w-0 flex-col leading-tight">
                      <span className="max-w-36 truncate font-medium">{file.name}</span>
                      <span className="text-[10px] text-ink-subtle">
                        {(file.size / 1024).toFixed(0)} KB
                      </span>
                    </div>
                  </div>
                )}
                {onRemoveAttachment && (
                  <button
                    type="button"
                    onClick={() => onRemoveAttachment(i)}
                    aria-label={`Remove ${file.name}`}
                    className="absolute -top-1.5 -right-1.5 flex size-4 items-center justify-center rounded-full bg-surface-3 text-ink shadow hover:bg-surface-4"
                  >
                    <XIcon className="size-3" aria-hidden />
                  </button>
                )}
              </div>
            ))}

            {activeSources.map((sourceKey) => {
              const src = sources.find((s) => s.key === sourceKey)
              return (
                <span
                  key={sourceKey}
                  className="inline-flex items-center gap-1.5 rounded-full border border-hairline-strong bg-surface-2 px-2.5 py-1 text-[11px] font-medium text-ink"
                >
                  {src?.icon && <span className="[&_svg]:size-3">{src.icon}</span>}
                  <span>{src?.name ?? sourceKey}</span>
                  <button
                    type="button"
                    onClick={() => toggleSource(sourceKey)}
                    aria-label={`Disable ${src?.name ?? sourceKey}`}
                    className="text-ink-subtle hover:text-ink"
                  >
                    <XIcon className="size-3" aria-hidden />
                  </button>
                </span>
              )
            })}
          </div>
        )}

        <div className="flex items-start gap-2.5">
          <motion.span
            aria-hidden
            {...sparkAnimateProps}
            transition={
              busy && !reducedMotion
                ? {
                    rotate: { repeat: Number.POSITIVE_INFINITY, duration: 2.2, ease: 'linear' },
                    scale: { repeat: Number.POSITIVE_INFINITY, duration: 1.4 },
                  }
                : { duration: 0.2 }
            }
            className="mt-1 flex size-5 shrink-0 items-center justify-center"
            style={{ color: sparkColor }}
          >
            <SparklesIcon className="size-4" />
          </motion.span>

          <textarea
            ref={textareaRef}
            rows={1}
            value={text}
            onFocus={() => setFocused(true)}
            onBlur={() => setFocused(false)}
            onChange={(e) => setText(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter' && !e.shiftKey) {
                e.preventDefault()
                handleSend()
              }
            }}
            placeholder={placeholder}
            aria-autocomplete={commands.length > 0 ? 'list' : undefined}
            aria-controls={showCommandMenu ? listboxId : undefined}
            className="min-h-[26px] w-full resize-none bg-transparent py-0.5 text-body text-ink placeholder:text-ink-subtle focus:outline-none"
          />
        </div>

        <div className="flex flex-wrap items-center justify-between gap-2 pt-0.5">
          <div className="flex flex-wrap items-center gap-1.5">
            {sources.length > 0 && (
              <motion.button
                type="button"
                {...tapProps}
                {...hoverPlusProps}
                onClick={() => setOpenMenu((cur) => (cur === 'sources' ? null : 'sources'))}
                aria-label="Add context or attachments"
                aria-expanded={openMenu === 'sources'}
                className={cn(
                  'flex size-7 items-center justify-center rounded-full border border-hairline bg-surface-2 text-ink-muted transition-colors hover:border-hairline-strong hover:text-ink',
                  openMenu === 'sources' && 'border-hairline-strong bg-surface-3 text-ink',
                )}
              >
                <PlusIcon
                  className={cn(
                    'size-3.5 transition-transform',
                    openMenu === 'sources' && 'rotate-45',
                  )}
                  aria-hidden
                />
              </motion.button>
            )}

            {commands.length > 0 && (
              <motion.button
                type="button"
                {...tapProps}
                onClick={() => setOpenMenu((cur) => (cur === 'commands' ? null : 'commands'))}
                aria-label="Slash commands"
                aria-expanded={openMenu === 'commands'}
                className={cn(
                  'flex size-7 items-center justify-center rounded-full border border-hairline bg-surface-2 text-ink-muted transition-colors hover:border-hairline-strong hover:text-ink',
                  openMenu === 'commands' && 'border-hairline-strong bg-surface-3 text-ink',
                )}
              >
                <SlashIcon className="size-3.5" aria-hidden />
              </motion.button>
            )}

            {models.length > 0 && (
              <motion.button
                type="button"
                {...tapProps}
                onClick={() => setOpenMenu((cur) => (cur === 'models' ? null : 'models'))}
                aria-label="Select AI Model"
                aria-expanded={openMenu === 'models'}
                className={cn(
                  'inline-flex h-7 items-center gap-1.5 rounded-full border border-hairline bg-surface-2 px-2.5 text-[11px] font-medium text-ink transition-colors hover:border-hairline-strong',
                  openMenu === 'models' && 'border-hairline-strong bg-surface-3',
                )}
              >
                <span className="max-w-36 truncate">{selectedModelObj?.name ?? activeModel}</span>
                {selectedModelObj?.tag && (
                  <span className="hidden rounded-full bg-surface-3 px-1.5 py-px text-[10px] text-ink-subtle sm:inline">
                    {selectedModelObj.tag}
                  </span>
                )}
                <ChevronDownIcon className="size-3 text-ink-subtle" aria-hidden />
              </motion.button>
            )}

            {efforts.length > 0 && (
              <motion.button
                type="button"
                {...tapProps}
                onClick={() => setOpenMenu((cur) => (cur === 'efforts' ? null : 'efforts'))}
                aria-label="Select reasoning effort"
                aria-expanded={openMenu === 'efforts'}
                className={cn(
                  'inline-flex h-7 items-center gap-1 rounded-full border border-hairline bg-surface-2 px-2.5 text-[11px] font-medium text-ink-muted transition-colors hover:border-hairline-strong hover:text-ink',
                  openMenu === 'efforts' && 'border-hairline-strong bg-surface-3 text-ink',
                )}
              >
                <GaugeIcon className="size-3 text-ink-subtle" aria-hidden />
                <span>{activeEffort}</span>
              </motion.button>
            )}
          </div>

          <div className="flex items-center gap-1.5">
            {onDictate && (
              <motion.button
                type="button"
                {...tapProps}
                onClick={onDictate}
                aria-label={dictating ? 'Stop voice dictation' : 'Voice dictation'}
                aria-pressed={dictating}
                className={cn(
                  'flex size-8 items-center justify-center rounded-full border border-hairline bg-surface-2 text-ink-muted transition-colors hover:border-hairline-strong hover:text-ink',
                  dictating && 'animate-pulse border-primary text-primary',
                )}
              >
                <MicIcon className="size-3.5" aria-hidden />
              </motion.button>
            )}

            {busy ? (
              <motion.button
                type="button"
                {...tapProps}
                onClick={() => onStop?.()}
                aria-label="Stop response"
                style={{ borderColor: sparkColor }}
                className="flex size-8 items-center justify-center rounded-full border bg-surface-2 text-ink transition-opacity hover:opacity-90"
              >
                <SquareIcon className="size-3.5 fill-current" aria-hidden />
              </motion.button>
            ) : (
              <motion.button
                type="button"
                {...(canSend ? tapProps : {})}
                onClick={handleSend}
                disabled={!canSend}
                aria-label="Send message"
                className="flex size-8 items-center justify-center rounded-full bg-primary text-on-primary transition-opacity hover:opacity-90 disabled:opacity-35"
              >
                <ArrowUpIcon className="size-4" aria-hidden />
              </motion.button>
            )}
          </div>
        </div>
      </motion.div>
    </div>
  )
}
