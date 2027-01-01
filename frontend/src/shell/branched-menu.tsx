import { Link, useRouterState } from '@tanstack/react-router'
import { ChevronDownIcon, type LucideIcon } from 'lucide-react'
import { useLayoutEffect, useRef, useState } from 'react'
import { cn } from '@/lib/cn'

export interface BranchedNavItem {
  to: string
  label: string
  icon: LucideIcon
  needsAttention?: boolean
}

export interface BranchedNavSection {
  name: string
  items: BranchedNavItem[]
}

const PAD = 6
const ROW_H = 34
const INDENT = 34
const TRUNK = 12
const RADIUS = 9

type MenuEntry =
  | { kind: 'leaf'; item: BranchedNavItem }
  | { kind: 'group'; name: string; items: BranchedNavItem[] }

export function BranchedMenu({ sections }: { sections: BranchedNavSection[] }) {
  const pathname = useRouterState({ select: (s) => s.location.pathname })

  // Flatten Core items as top-level leaf entries; other groups as collapsible branched sections
  const entries: MenuEntry[] = sections.flatMap<MenuEntry>((section) =>
    section.name === 'Core'
      ? section.items.map((item) => ({ kind: 'leaf', item }))
      : [{ kind: 'group', name: section.name, items: section.items }],
  )

  const activeEntryIdx = entries.findIndex((entry) =>
    entry.kind === 'leaf'
      ? pathname === entry.item.to || pathname.startsWith(`${entry.item.to}/`)
      : entry.items.some((it) => pathname === it.to || pathname.startsWith(`${it.to}/`)),
  )

  const [open, setOpen] = useState<Set<number>>(() => {
    const initial = new Set<number>()
    entries.forEach((entry, idx) => {
      if (entry.kind === 'group') {
        if (idx === activeEntryIdx || entry.name === 'Laboratory' || entry.name === 'Results') {
          initial.add(idx)
        }
      }
    })
    return initial
  })

  // Auto-open section when route changes into it
  useLayoutEffect(() => {
    if (activeEntryIdx >= 0 && entries[activeEntryIdx]?.kind === 'group') {
      setOpen((prev) => {
        if (prev.has(activeEntryIdx)) return prev
        const next = new Set(prev)
        next.add(activeEntryIdx)
        return next
      })
    }
  }, [activeEntryIdx])

  const navRef = useRef<HTMLDivElement>(null)
  const headRefs = useRef<(HTMLElement | null)[]>([])
  const [markerTop, setMarkerTop] = useState<number | null>(null)
  const [resizing, setResizing] = useState(false)

  const showMarker =
    activeEntryIdx >= 0 &&
    (entries[activeEntryIdx]?.kind === 'leaf' || open.has(activeEntryIdx))

  useLayoutEffect(() => {
    const measure = () => {
      const headEl = headRefs.current[activeEntryIdx]
      if (!headEl) {
        setMarkerTop(null)
        return
      }
      setMarkerTop(headEl.offsetTop + (headEl.offsetHeight - 16) / 2)
    }
    measure()

    const nav = navRef.current
    if (!nav) return
    const ro = new ResizeObserver(() => {
      setResizing(true)
      measure()
      requestAnimationFrame(() => setResizing(false))
    })
    ro.observe(nav)
    return () => ro.disconnect()
  }, [activeEntryIdx, open])

  const toggleGroup = (idx: number) => {
    setOpen((prev) => {
      const next = new Set(prev)
      if (next.has(idx)) next.delete(idx)
      else next.add(idx)
      return next
    })
  }

  const endX = Math.max(TRUNK, INDENT - 8)
  const r = Math.max(0, Math.min(RADIUS, ROW_H / 2 - 2, INDENT - TRUNK - 6))
  const rowY = (k: number) => PAD + k * ROW_H + ROW_H / 2

  return (
    <div ref={navRef} className="branched-menu">
      <span
        aria-hidden="true"
        className={cn(
          'branched-menu__marker',
          showMarker && markerTop !== null && 'opacity-100',
          resizing && 'transition-none',
        )}
        style={{ top: markerTop ?? 0 }}
      />

      {entries.map((entry, idx) => {
        if (entry.kind === 'leaf') {
          const isActive =
            pathname === entry.item.to || pathname.startsWith(`${entry.item.to}/`)
          return (
            <div key={entry.item.to} className="branched-menu__section">
              <Link
                ref={(el) => {
                  headRefs.current[idx] = el
                }}
                to={entry.item.to}
                data-active={isActive || undefined}
                className="branched-menu__head"
              >
                <span className="flex min-w-0 items-center gap-2">
                  <entry.item.icon className="size-4 shrink-0" aria-hidden />
                  <span className="truncate">{entry.item.label}</span>
                </span>
              </Link>
            </div>
          )
        }

        const isOpen = open.has(idx)
        const kids = entry.items
        const bodyH = PAD * 2 + kids.length * ROW_H
        const lastY = rowY(kids.length - 1)

        return (
          <div
            key={entry.name}
            className="branched-menu__section"
            data-open={isOpen || undefined}
          >
            <button
              ref={(el) => {
                headRefs.current[idx] = el
              }}
              type="button"
              aria-expanded={isOpen}
              onClick={() => toggleGroup(idx)}
              className="branched-menu__head"
            >
              <span className="truncate">{entry.name}</span>
              <ChevronDownIcon
                className={cn(
                  'size-3.5 shrink-0 opacity-60 transition-transform duration-200',
                  isOpen && 'rotate-180',
                )}
                aria-hidden
              />
            </button>

            <div className="branched-menu__body" aria-hidden={!isOpen}>
              <div className="branched-menu__fold">
                <div className="branched-menu__tree" style={{ height: bodyH }}>
                  <svg
                    className="branched-menu__lines"
                    width={INDENT}
                    height={bodyH}
                    aria-hidden="true"
                  >
                    <path
                      className="branched-menu__base"
                      d={`M ${TRUNK} 0 V ${lastY - r}`}
                    />
                    {kids.map((kid, k) => {
                      const y = rowY(k)
                      const isActive =
                        pathname === kid.to || pathname.startsWith(`${kid.to}/`)
                      const d = `M ${TRUNK} 0 V ${y - r} A ${r} ${r} 0 0 0 ${TRUNK + r} ${y} H ${endX}`
                      const branchD = `M ${TRUNK} ${y - r} A ${r} ${r} 0 0 0 ${TRUNK + r} ${y} H ${endX}`
                      const len = y - r + (Math.PI * r) / 2 + (endX - TRUNK - r)
                      return (
                        <g key={kid.to}>
                          <path className="branched-menu__base" d={branchD} />
                          <path
                            className="branched-menu__reach"
                            d={d}
                            strokeDasharray={len}
                            strokeDashoffset={isActive ? 0 : len}
                          />
                        </g>
                      )
                    })}
                  </svg>

                  {kids.map((kid) => {
                    const isActive =
                      pathname === kid.to || pathname.startsWith(`${kid.to}/`)
                    return (
                      <Link
                        key={kid.to}
                        to={kid.to}
                        tabIndex={isOpen ? 0 : -1}
                        aria-current={isActive ? 'page' : undefined}
                        data-active={isActive || undefined}
                        className="branched-menu__item"
                      >
                        <span className="flex min-w-0 flex-1 items-center justify-between gap-2">
                          <span className="flex min-w-0 items-center gap-2">
                            <kid.icon className="size-3.5 shrink-0" aria-hidden />
                            <span className="truncate">{kid.label}</span>
                          </span>
                          {kid.needsAttention && (
                            <span
                              aria-hidden
                              className="size-1.5 shrink-0 rounded-full bg-status-warning"
                            />
                          )}
                        </span>
                      </Link>
                    )
                  })}
                </div>
              </div>
            </div>
          </div>
        )
      })}
    </div>
  )
}
