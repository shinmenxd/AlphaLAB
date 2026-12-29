import { cn } from '@/lib/cn'

export function AlphaLabMark({ className }: { className?: string }) {
  return (
    <svg viewBox="0 0 24 24" fill="none" aria-hidden="true" className={cn('shrink-0', className)}>
      <path
        d="M3 20 12 4l9 16"
        stroke="currentColor"
        strokeWidth="2.5"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
      <path
        d="m8 15 3 2 6-5"
        stroke="var(--spec-primary)"
        strokeWidth="2.5"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
    </svg>
  )
}

export function AlphaLabLogo({
  className,
  markClassName = 'size-5',
  textClassName = 'text-base',
}: {
  className?: string
  markClassName?: string
  textClassName?: string
}) {
  return (
    <span className={cn('inline-flex select-none items-center gap-2 text-ink', className)}>
      <AlphaLabMark className={markClassName} />
      <span className={cn('font-semibold tracking-tight', textClassName)}>AlphaLAB</span>
    </span>
  )
}
