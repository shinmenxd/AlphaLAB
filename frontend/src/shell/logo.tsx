import { cn } from '@/lib/cn'

export function AlphaLabMark({ className }: { className?: string }) {
  return (
    <img
      src="/logo-mark.png"
      alt="AlphaLAB"
      className={cn('h-5 w-auto shrink-0 object-contain brightness-110 saturate-125 select-none', className)}
    />
  )
}

export function AlphaLabLogo({
  className,
}: {
  className?: string
  markClassName?: string
  textClassName?: string
}) {
  return (
    <span className={cn('inline-flex items-center gap-2 select-none', className)}>
      <AlphaLabMark className="h-[18px] w-auto" />
      <span className="inline-flex items-baseline font-['Poppins',var(--font-sans)] text-[16px] font-semibold">
        <span className="text-ink">Alpha</span>
        <span className="font-bold text-[#9D7DF2]">LAB</span>
      </span>
    </span>
  )
}
