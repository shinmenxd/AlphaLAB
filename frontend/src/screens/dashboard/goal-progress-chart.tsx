import { useMemo, useState } from 'react'

interface GoalProgressChartProps {
  submissionActivity: [string, number][]
  submitted: number
  targetAlphas: number
  saved: boolean
}

interface DayPoint {
  date: string
  label: string
  daily: number
  cumulative: number
}

function toIsoDate(d: Date): string {
  const y = d.getFullYear()
  const m = String(d.getMonth() + 1).padStart(2, '0')
  const day = String(d.getDate()).padStart(2, '0')
  return `${y}-${m}-${day}`
}

function formatShortDate(iso: string): string {
  const [, m, d] = iso.split('-')
  return `${m}/${d}`
}

export function GoalProgressChart({
  submissionActivity,
  submitted,
  targetAlphas,
  saved,
}: GoalProgressChartProps) {
  const [hoveredIdx, setHoveredIdx] = useState<number | null>(null)

  const points = useMemo<DayPoint[]>(() => {
    const activityMap = new Map<string, number>()
    for (const [date, count] of submissionActivity) {
      activityMap.set(date, (activityMap.get(date) ?? 0) + count)
    }

    const days = 14
    const today = new Date()
    const dates: string[] = []
    for (let i = days - 1; i >= 0; i--) {
      const d = new Date(today)
      d.setDate(today.getDate() - i)
      dates.push(toIsoDate(d))
    }

    const dailyCounts = dates.map((d) => activityMap.get(d) ?? 0)
    const windowSum = dailyCounts.reduce((acc, v) => acc + v, 0)
    // Align final point with current submitted count so the chart always matches the goal total
    let running = Math.max(0, submitted - windowSum)

    return dates.map((date, idx) => {
      const daily = dailyCounts[idx] ?? 0
      running += daily
      return {
        date,
        label: formatShortDate(date),
        daily,
        cumulative: running,
      }
    })
  }, [submissionActivity, submitted])

  const width = 560
  const height = 132
  const padLeft = 30
  const padRight = 14
  const padTop = 18
  const padBottom = 22
  const plotW = width - padLeft - padRight
  const plotH = height - padTop - padBottom

  const maxY = Math.max(
    targetAlphas,
    ...points.map((p) => p.cumulative),
    1,
  )
  const yScale = (val: number) => padTop + plotH - (val / maxY) * plotH
  const xScale = (idx: number) =>
    points.length <= 1 ? padLeft : padLeft + (idx / (points.length - 1)) * plotW

  const targetY = yScale(targetAlphas)
  const goalReached = submitted >= targetAlphas && targetAlphas > 0

  // Build step-friendly polyline & area path
  const linePoints = points.map((p, i) => `${xScale(i).toFixed(1)},${yScale(p.cumulative).toFixed(1)}`)
  const linePath = `M ${linePoints.join(' L ')}`
  const areaPath =
    points.length > 0
      ? `${linePath} L ${xScale(points.length - 1).toFixed(1)},${(padTop + plotH).toFixed(1)} L ${xScale(0).toFixed(1)},${(padTop + plotH).toFixed(1)} Z`
      : ''

  const hovered = hoveredIdx !== null ? points[hoveredIdx] : null

  return (
    <div className="relative flex flex-col gap-1.5 rounded-2xl border border-white/[0.06] bg-[#0A0A0C]/60 p-3">
      <div className="flex items-center justify-between text-[11px]">
        <span className="font-medium text-[#B4B4C4]">
          {saved ? 'Daily Goal Trajectory (14d)' : 'Daily Progress Preview (14d)'}
        </span>
        {hovered ? (
          <span className="tabular-nums text-[#F5F5F3]">
            {hovered.date} ·{' '}
            <span className="text-[#B9F46A]">+{hovered.daily}</span> · Total{' '}
            <span className="font-semibold">{hovered.cumulative}</span>/{targetAlphas}
          </span>
        ) : (
          <span className="tabular-nums text-[#9D7DF2]">
            Target line: {targetAlphas} alphas
          </span>
        )}
      </div>

      <svg
        viewBox={`0 0 ${width} ${height}`}
        className="h-[132px] w-full overflow-visible select-none"
        role="img"
        aria-label="Daily cumulative research goal progress chart"
        onMouseLeave={() => setHoveredIdx(null)}
      >
        <defs>
          <linearGradient id="goalAreaGrad" x1="0" y1="0" x2="0" y2="1">
            <stop offset="0%" stopColor={goalReached ? '#B9F46A' : '#754EE0'} stopOpacity="0.28" />
            <stop offset="100%" stopColor={goalReached ? '#B9F46A' : '#754EE0'} stopOpacity="0.02" />
          </linearGradient>
        </defs>

        {/* Horizontal grid lines */}
        {[0, 0.5, 1].map((ratio) => {
          const val = Math.round(maxY * ratio)
          const y = yScale(val)
          return (
            <g key={ratio}>
              <line
                x1={padLeft}
                x2={width - padRight}
                y1={y}
                y2={y}
                stroke="rgba(255,255,255,0.06)"
                strokeWidth="1"
              />
              <text
                x={padLeft - 6}
                y={y + 3}
                textAnchor="end"
                className="fill-[#B4B4C4] text-[9px] tabular-nums"
              >
                {val}
              </text>
            </g>
          )
        })}

        {/* Dashed Target Goal line */}
        <line
          x1={padLeft}
          x2={width - padRight}
          y1={targetY}
          y2={targetY}
          stroke={goalReached ? '#B9F46A' : '#9D7DF2'}
          strokeWidth="1.5"
          strokeDasharray="5 4"
        />
        <text
          x={width - padRight}
          y={Math.max(10, targetY - 5)}
          textAnchor="end"
          className={
            goalReached
              ? 'fill-[#B9F46A] text-[9px] font-semibold tabular-nums'
              : 'fill-[#9D7DF2] text-[9px] font-semibold tabular-nums'
          }
        >
          {goalReached ? `Goal Reached (${targetAlphas})` : `Goal ${targetAlphas}`}
        </text>

        {/* Cumulative area + line */}
        {areaPath && <path d={areaPath} fill="url(#goalAreaGrad)" />}
        {linePath && (
          <path
            d={linePath}
            fill="none"
            stroke={goalReached ? '#B9F46A' : '#9D7DF2'}
            strokeWidth="2.25"
            strokeLinejoin="round"
            strokeLinecap="round"
          />
        )}

        {/* Daily points & hover hit targets */}
        {points.map((p, i) => {
          const cx = xScale(i)
          const cy = yScale(p.cumulative)
          const isHovered = hoveredIdx === i
          const hasGain = p.daily > 0

          return (
            <g
              key={p.date}
              onMouseEnter={() => setHoveredIdx(i)}
              className="cursor-pointer"
            >
              {/* Invisible wide hit column */}
              <rect
                x={cx - plotW / (points.length * 2)}
                y={padTop}
                width={plotW / points.length}
                height={plotH}
                fill="transparent"
              />

              {/* Hover vertical guide */}
              {isHovered && (
                <line
                  x1={cx}
                  x2={cx}
                  y1={padTop}
                  y2={padTop + plotH}
                  stroke="rgba(255,255,255,0.16)"
                  strokeWidth="1"
                />
              )}

              {/* Daily node */}
              {(hasGain || isHovered || i === points.length - 1) && (
                <circle
                  cx={cx}
                  cy={cy}
                  r={isHovered ? 4.5 : hasGain ? 3.5 : 2.5}
                  fill={hasGain || goalReached ? '#B9F46A' : '#9D7DF2'}
                  stroke="#0A0A0C"
                  strokeWidth="1.5"
                />
              )}

              {/* X-axis labels every 3 days + last day */}
              {(i % 3 === 0 || i === points.length - 1) && (
                <text
                  x={cx}
                  y={height - 4}
                  textAnchor="middle"
                  className="fill-[#B4B4C4] text-[9px] tabular-nums"
                >
                  {p.label}
                </text>
              )}
            </g>
          )
        })}
      </svg>
    </div>
  )
}
