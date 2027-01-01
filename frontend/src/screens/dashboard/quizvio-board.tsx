import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from 'react'
import { Check, Plus, RotateCcw, Save, X } from 'lucide-react'
import { cn } from '@/lib/cn'

export const QUIZVIO_COLS = 12
export const QUIZVIO_GAP = 16
export const QUIZVIO_ROW = 125
const STEP = QUIZVIO_ROW + QUIZVIO_GAP
const SPRING = 'cubic-bezier(.22, 1.3, .36, 1)'

export interface WidgetLayoutItem {
  id: string
  x: number
  y: number
  w: number
  h: number
}

export interface QuizvioWidgetDef {
  id: string
  title: string
  subtitle?: string
  icon?: ReactNode
  /** [x, y, w, h] on the 12-column grid when present by default. */
  defaultCell?: [number, number, number, number]
  /** [w, h] when added from the widget palette. */
  addSize?: [number, number]
  /** Smallest [w, h] allowed when resizing. */
  min: [number, number]
  /** Visual card variant adapted from Quizvio to AlphaLAB's dark palette. */
  variant?: 'default' | 'dark' | 'stat' | 'stat-dark'
  /** Optional className override for the card container. */
  className?: string
  /** Whether the user can remove this widget from the board and re-add it from the palette. */
  removable?: boolean
  render: (ctx: { gripProps: GripProps }) => ReactNode
}

export interface GripProps {
  className: string
  tabIndex: number
  'data-grip': string
}

const clamp = (v: number, min: number, max: number) => Math.min(max, Math.max(min, v))

const hits = (a: WidgetLayoutItem, b: WidgetLayoutItem) =>
  a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h

/**
 * Quizvio grid compaction:
 * Neighbours move aside for the held widget, then everything closes upward.
 */
export function compactLayout(items: WidgetLayoutItem[], heldId?: string): WidgetLayoutItem[] {
  const held = heldId ? items.find((i) => i.id === heldId) : undefined
  const done: WidgetLayoutItem[] = held ? [{ ...held }] : []
  const rest = items
    .filter((i) => i.id !== heldId)
    .sort((a, b) => a.y - b.y || a.x - b.x)

  for (const item of rest) {
    const n = { ...item }
    const free = (x: number, y: number) => !done.some((d) => hits({ ...n, x, y }, d))
    if (!free(n.x, n.y)) {
      const side = Array.from({ length: QUIZVIO_COLS + 1 - n.w }, (_, idx) => idx)
        .sort((a, b) => Math.abs(a - n.x) - Math.abs(b - n.x))
        .find((x) => free(x, n.y))
      if (side !== undefined) n.x = side
    }
    while (!free(n.x, n.y)) n.y++
    while (n.y > 0 && free(n.x, n.y - 1)) n.y--
    done.push(n)
  }
  return done
}

function isValidItem(item: unknown, defs: Map<string, QuizvioWidgetDef>): item is WidgetLayoutItem {
  if (!item || typeof item !== 'object') return false
  const candidate = item as Record<string, unknown>
  return (
    typeof candidate['id'] === 'string' &&
    defs.has(candidate['id']) &&
    Number.isInteger(candidate['x']) &&
    Number.isInteger(candidate['y']) &&
    Number.isInteger(candidate['w']) &&
    Number.isInteger(candidate['h'])
  )
}

export function loadSavedLayout(
  storageKey: string,
  defs: QuizvioWidgetDef[],
): WidgetLayoutItem[] {
  const defMap = new Map(defs.map((d) => [d.id, d]))
  const defaults: WidgetLayoutItem[] = defs
    .filter((d): d is QuizvioWidgetDef & { defaultCell: [number, number, number, number] } =>
      Array.isArray(d.defaultCell),
    )
    .map((d) => ({
      id: d.id,
      x: d.defaultCell[0],
      y: d.defaultCell[1],
      w: d.defaultCell[2],
      h: d.defaultCell[3],
    }))

  try {
    const raw = localStorage.getItem(storageKey)
    if (!raw) return defaults
    const parsed = JSON.parse(raw)
    if (Array.isArray(parsed) && parsed.length > 0 && parsed.every((i) => isValidItem(i, defMap))) {
      return parsed
    }
  } catch {
    // ignore storage errors
  }
  return defaults
}

interface ActiveDrag {
  id: string
  mode: 'move' | 'size'
  startX: number
  startY: number
  from: WidgetLayoutItem
  base: WidgetLayoutItem[]
  px: number
  py: number
  pw: number
  ph: number
  slot: WidgetLayoutItem
}

interface QuizvioBoardProps {
  widgets: QuizvioWidgetDef[]
  storageKey?: string
  headerLeft: ReactNode
  headerRightExtra?: ReactNode
}

export function QuizvioBoard({
  widgets,
  storageKey = 'alphalab-quizvio-layout-v1',
  headerLeft,
  headerRightExtra,
}: QuizvioBoardProps) {
  const defMap = useMemo(() => new Map(widgets.map((w) => [w.id, w])), [widgets])
  const defaultLayout = useMemo<WidgetLayoutItem[]>(
    () =>
      widgets
        .filter((d): d is QuizvioWidgetDef & { defaultCell: [number, number, number, number] } =>
          Array.isArray(d.defaultCell),
        )
        .map((d) => ({
          id: d.id,
          x: d.defaultCell[0],
          y: d.defaultCell[1],
          w: d.defaultCell[2],
          h: d.defaultCell[3],
        })),
    [widgets],
  )

  const [layout, setLayout] = useState<WidgetLayoutItem[]>(() => loadSavedLayout(storageKey, widgets))
  const [boardWidth, setBoardWidth] = useState(1100)
  const [isWide, setIsWide] = useState(() =>
    typeof window !== 'undefined' ? window.matchMedia('(min-width: 1100px)').matches : true,
  )
  const [noMotion, setNoMotion] = useState(false)
  const [drag, setDrag] = useState<ActiveDrag | null>(null)
  const [savedFlash, setSavedFlash] = useState(false)
  const [paletteOpen, setPaletteOpen] = useState(false)

  const boardRef = useRef<HTMLDivElement>(null)
  const dragRef = useRef<ActiveDrag | null>(null)
  dragRef.current = drag

  // Track board width & desktop breakpoint (>= 1100px like Quizvio)
  useEffect(() => {
    const mq = window.matchMedia('(min-width: 1100px)')
    const syncMq = () => setIsWide(mq.matches)
    syncMq()
    mq.addEventListener('change', syncMq)

    let settleTimer: number | undefined
    const ro = new ResizeObserver((entries) => {
      const entry = entries[0]
      if (!entry) return
      setNoMotion(true)
      setBoardWidth(entry.contentRect.width)
      window.clearTimeout(settleTimer)
      settleTimer = window.setTimeout(() => setNoMotion(false), 150)
    })
    if (boardRef.current) {
      setBoardWidth(boardRef.current.clientWidth)
      ro.observe(boardRef.current)
    }

    return () => {
      mq.removeEventListener('change', syncMq)
      ro.disconnect()
      window.clearTimeout(settleTimer)
    }
  }, [])

  const colWidth = (boardWidth + QUIZVIO_GAP) / QUIZVIO_COLS
  const rows = useMemo(
    () => Math.max(6, ...layout.map((i) => i.y + i.h)),
    [layout],
  )

  const startHold = useCallback(
    (e: React.PointerEvent, item: WidgetLayoutItem, mode: 'move' | 'size') => {
      if (e.button !== 0 || !isWide) return
      e.preventDefault()
      const def = defMap.get(item.id)
      if (!def) return
      const [minW, minH] = def.min
      const base = layout
      const startPx = item.x * colWidth
      const startPy = item.y * STEP
      const startPw = item.w * colWidth - QUIZVIO_GAP
      const startPh = item.h * STEP - QUIZVIO_GAP

      const initial: ActiveDrag = {
        id: item.id,
        mode,
        startX: e.pageX,
        startY: e.pageY,
        from: item,
        base,
        px: startPx,
        py: startPy,
        pw: startPw,
        ph: startPh,
        slot: item,
      }
      setDrag(initial)

      const onMove = (ev: PointerEvent) => {
        const cur = dragRef.current
        if (!cur) return
        const dx = ev.pageX - cur.startX
        const dy = ev.pageY - cur.startY
        let to: WidgetLayoutItem
        let nextPx = startPx
        let nextPy = startPy
        let nextPw = startPw
        let nextPh = startPh

        if (mode === 'size') {
          to = {
            id: item.id,
            x: item.x,
            y: item.y,
            w: clamp(item.w + Math.round(dx / colWidth), minW, QUIZVIO_COLS - item.x),
            h: Math.max(minH, item.h + Math.round(dy / STEP)),
          }
          nextPw = Math.max(minW * colWidth, item.w * colWidth + dx) - QUIZVIO_GAP
          nextPh = Math.max(minH * STEP, item.h * STEP + dy) - QUIZVIO_GAP
        } else {
          nextPx = startPx + dx
          nextPy = startPy + dy
          to = {
            id: item.id,
            w: item.w,
            h: item.h,
            x: clamp(Math.round(nextPx / colWidth), 0, QUIZVIO_COLS - item.w),
            y: Math.max(0, Math.round(nextPy / STEP)),
          }
        }

        const nextLayout = compactLayout(
          [...cur.base.filter((i) => i.id !== item.id), to],
          item.id,
        )
        setLayout(nextLayout)
        setDrag({
          ...cur,
          px: nextPx,
          py: nextPy,
          pw: nextPw,
          ph: nextPh,
          slot: to,
        })
      }

      const onEnd = (ev: PointerEvent) => {
        window.removeEventListener('pointermove', onMove)
        window.removeEventListener('pointerup', onEnd)
        window.removeEventListener('pointercancel', onEnd)
        if (ev.type === 'pointercancel') {
          setLayout(base)
        } else {
          setLayout((prev) => compactLayout(prev))
        }
        setDrag(null)
      }

      window.addEventListener('pointermove', onMove)
      window.addEventListener('pointerup', onEnd)
      window.addEventListener('pointercancel', onEnd)
    },
    [colWidth, defMap, isWide, layout],
  )

  const handleKeyDown = useCallback(
    (e: React.KeyboardEvent, item: WidgetLayoutItem) => {
      if (!isWide) return
      const dirMap: Record<string, [number, number]> = {
        ArrowLeft: [-1, 0],
        ArrowRight: [1, 0],
        ArrowUp: [0, -1],
        ArrowDown: [0, 1],
      }
      const dir = dirMap[e.key]
      if (!dir) return
      const target = e.target as HTMLElement | null
      if (!target?.closest('[data-grip]')) return
      e.preventDefault()

      const def = defMap.get(item.id)
      if (!def) return
      const [minW, minH] = def.min
      const next = { ...item }
      if (e.shiftKey) {
        next.w = clamp(next.w + dir[0], minW, QUIZVIO_COLS - next.x)
        next.h = Math.max(minH, next.h + dir[1])
      } else {
        next.x = clamp(next.x + dir[0], 0, QUIZVIO_COLS - next.w)
        next.y = Math.max(0, next.y + dir[1])
      }
      setLayout((prev) =>
        compactLayout(compactLayout([...prev.filter((o) => o.id !== item.id), next], item.id)),
      )
    },
    [defMap, isWide],
  )

  const handleSave = () => {
    try {
      localStorage.setItem(storageKey, JSON.stringify(layout))
    } catch {
      // ignore storage errors
    }
    setSavedFlash(true)
    window.setTimeout(() => setSavedFlash(false), 1600)
  }

  const handleReset = () => {
    try {
      localStorage.removeItem(storageKey)
    } catch {
      // ignore
    }
    setLayout(defaultLayout)
  }

  const addWidget = (id: string) => {
    if (layout.some((i) => i.id === id)) return
    const def = defMap.get(id)
    if (!def) return
    const [w, h]: [number, number] =
      def.addSize ?? (def.defaultCell ? [def.defaultCell[2], def.defaultCell[3]] : [4, 2])
    let x = 0
    let y = 0
    while (layout.some((i) => hits({ id, x, y, w, h }, i))) {
      if (++x > QUIZVIO_COLS - w) {
        x = 0
        y++
      }
    }
    setLayout((prev) => compactLayout([...prev, { id, x, y, w, h }]))
  }

  const removeWidget = (id: string) => {
    setLayout((prev) => compactLayout(prev.filter((i) => i.id !== id)))
  }

  const paletteWidgets = widgets.filter((w) => w.addSize || w.removable)

  return (
    <div className="flex flex-col gap-4">
      {/* Quizvio-style Top Header Bar with Reset & Save layout */}
      <header className="flex flex-wrap items-center justify-between gap-3">
        <div className="min-w-0 flex-1">{headerLeft}</div>

        <div className="flex flex-wrap items-center gap-2">
          {headerRightExtra}
          {isWide && paletteWidgets.length > 0 && (
            <button
              type="button"
              onClick={() => setPaletteOpen((v) => !v)}
              className={cn(
                'inline-flex h-10 items-center gap-2 rounded-full border px-4 text-sm font-medium transition-[background-color,border-color,transform] duration-200 active:scale-95',
                paletteOpen
                  ? 'border-[#754EE0]/60 bg-[#754EE0]/20 text-[#F5F5F3]'
                  : 'border-white/10 bg-[#121216] text-[#B4B4C4] hover:bg-[#18181F] hover:text-[#F5F5F3]',
              )}
            >
              <Plus className="size-4" />
              Widgets
            </button>
          )}
          {isWide && (
            <>
              <button
                type="button"
                onClick={handleReset}
                title="Reset dashboard widget layout"
                className="inline-flex h-10 items-center gap-2 rounded-full border border-white/10 bg-[#121216] px-4 text-sm font-medium text-[#B4B4C4] transition-[background-color,color,transform] duration-200 hover:bg-[#18181F] hover:text-[#F5F5F3] active:scale-95"
              >
                <RotateCcw className="size-3.5" />
                Reset
              </button>
              <button
                type="button"
                onClick={handleSave}
                className={cn(
                  'inline-flex h-10 items-center gap-2 rounded-full px-5 text-sm font-medium transition-[background-color,color,transform] duration-200 active:scale-95',
                  savedFlash
                    ? 'bg-[#B9F46A] text-[#0A0A0C]'
                    : 'bg-[#754EE0] text-white hover:bg-[#8461E8]',
                )}
              >
                {savedFlash ? <Check className="size-4" /> : <Save className="size-3.5" />}
                {savedFlash ? 'Saved' : 'Save layout'}
              </button>
            </>
          )}
        </div>
      </header>

      {/* Collapsible Quizvio Widget Palette */}
      {isWide && paletteOpen && paletteWidgets.length > 0 && (
        <div className="flex flex-wrap items-center gap-2 rounded-[20px] border border-white/10 bg-[#121216] p-3">
          <span className="px-2 text-xs font-medium text-[#B4B4C4]">Add widgets:</span>
          {paletteWidgets.map((w) => {
            const onBoard = layout.some((i) => i.id === w.id)
            const [pw, ph]: [number, number] =
              w.addSize ?? (w.defaultCell ? [w.defaultCell[2], w.defaultCell[3]] : [4, 2])
            return (
              <button
                key={w.id}
                type="button"
                disabled={onBoard}
                onClick={() => addWidget(w.id)}
                className={cn(
                  'inline-flex items-center gap-2 rounded-full border px-3.5 py-1.5 text-xs font-medium transition',
                  onBoard
                    ? 'cursor-default border-white/5 bg-[#18181F]/50 text-[#B4B4C4]/40'
                    : 'border-white/10 bg-[#18181F] text-[#F5F5F3] hover:border-[#754EE0]/50 hover:bg-[#252445]',
                )}
              >
                {w.icon && <span className="text-[#9D7DF2]">{w.icon}</span>}
                <span>{w.title}</span>
                <span className="tabular-nums text-[10px] text-[#B4B4C4]">
                  {pw}×{ph}
                </span>
              </button>
            )
          })}
        </div>
      )}

      {/* 12-Column Widget Board */}
      <div
        ref={boardRef}
        className={cn(
          'relative',
          isWide ? 'block' : 'grid grid-cols-1 gap-4 md:grid-cols-2',
        )}
        style={{
          height: isWide ? `${rows * STEP - QUIZVIO_GAP}px` : undefined,
          transition: isWide ? `height .5s ${SPRING}` : undefined,
        }}
      >
        {/* Background grid cells shown while dragging/resizing */}
        {isWide &&
          Array.from({ length: rows }, (_, y) =>
            Array.from({ length: QUIZVIO_COLS }, (_, x) => (
              <i
                key={`${x}-${y}`}
                aria-hidden="true"
                className={cn(
                  'pointer-events-none absolute rounded-2xl border border-white/[0.04] bg-white/[0.025] transition-opacity duration-300',
                  drag ? 'opacity-100' : 'opacity-0',
                )}
                style={{
                  left: `${x * colWidth}px`,
                  top: `${y * STEP}px`,
                  width: `${colWidth - QUIZVIO_GAP}px`,
                  height: `${QUIZVIO_ROW}px`,
                }}
              />
            )),
          )}

        {/* Dashed drop slot preview */}
        {isWide && drag && (
          <div
            aria-hidden="true"
            className="pointer-events-none absolute left-0 top-0 rounded-[24px] border-2 border-dashed border-[#9D7DF2]/75 bg-[#754EE0]/12"
            style={{
              transform: `translate(${drag.slot.x * colWidth}px, ${drag.slot.y * STEP}px)`,
              width: `${drag.slot.w * colWidth - QUIZVIO_GAP}px`,
              height: `${drag.slot.h * STEP - QUIZVIO_GAP}px`,
              transition: `transform .35s ${SPRING}, width .35s ${SPRING}, height .35s ${SPRING}`,
            }}
          />
        )}

        {/* Mounted Widgets */}
        {layout.map((item) => {
          const def = defMap.get(item.id)
          if (!def) return null
          const isHeld = drag?.id === item.id
          const isSizing = isHeld && drag?.mode === 'size'
          const tx = isHeld ? drag.px : item.x * colWidth
          const ty = isHeld ? drag.py : item.y * STEP
          const wPx = isHeld ? drag.pw : item.w * colWidth - QUIZVIO_GAP
          const hPx = isHeld ? drag.ph : item.h * STEP - QUIZVIO_GAP

          const isStat = def.variant === 'stat' || def.variant === 'stat-dark'
          const isDark = def.variant === 'dark' || def.variant === 'stat-dark'

          return (
            <article
              key={item.id}
              data-widget-id={item.id}
              onPointerDown={(e) => {
                if (!isWide) return
                const target = e.target as HTMLElement
                const handle = target.closest('[data-resize-handle]')
                const grip = target.closest('[data-grip]')
                if (!handle && !grip) return
                startHold(e, item, handle ? 'size' : 'move')
              }}
              onKeyDown={(e) => handleKeyDown(e, item)}
              className={cn(
                'group/widget relative flex flex-col overflow-hidden rounded-[24px] border backdrop-blur-md',
                isWide ? 'absolute left-0 top-0' : '',
                isStat ? 'gap-1 px-5 py-4' : 'gap-3 p-6',
                isDark
                  ? 'border-[#754EE0]/30 bg-[#18181F]/95 text-[#F5F5F3]'
                  : 'border-white/[0.08] bg-[#121216]/95 text-[#F5F5F3]',
                isHeld && 'z-20 shadow-[0_30px_70px_rgba(0,0,0,0.6)]',
                def.className,
              )}
              style={
                isWide
                  ? {
                      transform: `translate(${tx}px, ${ty}px)`,
                      width: `${wPx}px`,
                      height: `${hPx}px`,
                      rotate: isHeld ? (isSizing ? '0deg' : '-1.2deg') : '0deg',
                      transition: noMotion
                        ? 'none'
                        : isHeld
                          ? 'box-shadow .3s, rotate .3s'
                          : `transform .5s ${SPRING}, width .5s ${SPRING}, height .5s ${SPRING}, box-shadow .3s, rotate .3s`,
                    }
                  : undefined
              }
            >
              {/* Optional remove button on hover for removable widgets */}
              {isWide && def.removable && (
                <button
                  type="button"
                  onClick={(e) => {
                    e.stopPropagation()
                    removeWidget(item.id)
                  }}
                  title={`Hide ${def.title}`}
                  aria-label={`Hide ${def.title}`}
                  className="absolute right-3 top-3 z-10 inline-flex size-6 items-center justify-center rounded-full bg-white/5 text-[#B4B4C4] opacity-0 transition hover:bg-white/15 hover:text-white group-hover/widget:opacity-100 focus-visible:opacity-100"
                >
                  <X className="size-3.5" />
                </button>
              )}

              {def.render({
                gripProps: {
                  className: cn(
                    isWide ? 'cursor-grab active:cursor-grabbing' : '',
                    'select-none rounded-lg focus-visible:outline-2 focus-visible:outline-[#754EE0]',
                  ),
                  tabIndex: isWide ? 0 : -1,
                  'data-grip': item.id,
                },
              })}

              {/* Bottom-right Quizvio resize handle */}
              {isWide && (
                <b
                  data-resize-handle={item.id}
                  aria-hidden="true"
                  className="absolute bottom-0 right-0 size-8 cursor-nwse-resize touch-none"
                >
                  <span className="pointer-events-none absolute bottom-2.5 right-2.5 size-2.5 rounded-br-[6px] border-b-[1.5px] border-r-[1.5px] border-white/25 transition-colors group-hover/widget:border-white/55" />
                </b>
              )}
            </article>
          )
        })}
      </div>
    </div>
  )
}
