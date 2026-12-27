import { useMemo } from 'react'
import { ActivityRibbon, sampleRibbonPoints } from '@/ui/activity-ribbon'

const COMPACT = new Intl.NumberFormat('en-US', { notation: 'compact', maximumFractionDigits: 2 })

export const compact = (price: number) => COMPACT.format(price)

export function Sparkline({ values, label }: { values: number[]; label: string }) {
  const data = useMemo(() => {
    const raw = values.map((v, i) => ({ label: `Day ${i + 1}`, value: v }))
    return sampleRibbonPoints(raw, 40).map(({ item }) => item)
  }, [values])

  if (data.length < 2) return null

  return (
    <ActivityRibbon
      flat
      label={label}
      height={84}
      showGrid={false}
      showRange={false}
      color="var(--spec-primary)"
      data={data}
      formatValue={compact}
    />
  )
}

export function PnlChart({
  values,
  dates,
  label = 'Cumulative PnL',
}: {
  values: number[]
  dates?: string[]
  label?: string
}) {
  const data = useMemo(() => {
    const raw = values.map((v, i) => ({
      label: dates?.[i] ?? `Day ${i + 1}`,
      value: v,
    }))
    return sampleRibbonPoints(raw, 64).map(({ item }) => item)
  }, [values, dates])

  if (data.length < 2) return null

  return (
    <ActivityRibbon
      flat
      label={label}
      height={190}
      color="var(--spec-primary)"
      data={data}
      formatValue={compact}
    />
  )
}
