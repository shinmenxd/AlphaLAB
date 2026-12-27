import { useId } from 'react'
import { cn } from '@/lib/cn'

export function AlphaLabMark({ className }: { className?: string }) {
  const gradId = useId()
  return (
    <svg viewBox="2 5 55 36" fill="none" aria-hidden="true" className={cn('shrink-0', className)}>
      <defs>
        <linearGradient id={gradId} x1="0%" y1="0%" x2="100%" y2="0%">
          <stop offset="0%" stopColor="#7c3aed" />
          <stop offset="55%" stopColor="#9280ff" />
          <stop offset="100%" stopColor="#a855f7" />
        </linearGradient>
      </defs>
      {/* Left ascending chevron peak */}
      <path d="M3 40L22 6L30.5 18.5L25.2 22.8L21.5 17L10.5 40H3Z" fill="currentColor" />
      {/* Four rising violet spectrum bars */}
      <path d="M21 40H27.5V32.2L21 35V40Z" fill={`url(#${gradId})`} />
      <path d="M30.5 40H37V26.5L30.5 29.4V40Z" fill={`url(#${gradId})`} />
      <path d="M40 40H46.5V20.8L40 23.7V40Z" fill={`url(#${gradId})`} />
      <path d="M49.5 40H56V15L49.5 18V40Z" fill={`url(#${gradId})`} />
    </svg>
  )
}

export function AlphaLabLogo({
  className,
  markClassName = 'h-[19px] w-[25px]',
  textClassName = 'text-[16px]',
}: {
  className?: string
  markClassName?: string
  textClassName?: string
}) {
  return (
    <span className={cn('inline-flex items-center gap-1 select-none', className)}>
      <AlphaLabMark className={cn('text-ink', markClassName)} />
      <span
        className={cn('inline-flex items-baseline font-semibold tracking-tight', textClassName)}
      >
        <span className="text-ink">Alpha</span>
        <span className="inline-flex items-baseline bg-linear-to-r from-[#8b5cf6] via-[#9280ff] to-[#a855f7] bg-clip-text font-bold text-transparent">
          L
          <svg
            viewBox="0 0 14 14"
            fill="none"
            aria-hidden="true"
            className="mx-[0.5px] inline-block h-[0.72em] w-[0.78em] translate-y-[0.02em]"
          >
            <path
              d="M1.5 12.5L7 2L12.5 12.5"
              stroke="#9280ff"
              strokeWidth="2.2"
              strokeLinecap="round"
              strokeLinejoin="round"
            />
          </svg>
          B
        </span>
      </span>
    </span>
  )
}
