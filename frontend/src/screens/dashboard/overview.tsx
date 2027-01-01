import { useQuery } from '@tanstack/react-query'
import { useMemo } from 'react'
import { catalog } from '@/api/catalog'
import type { components } from '@/api/generated'
import { http } from '@/api/http'
import { PyramidsScreen } from '@/screens/pyramids'
import { Page, PageHeader, Panel, Skeleton } from '@/ui/kit'
import { GeniusQuarterly, type GeniusMetricsData } from './genius-quarterly'
import { type BarSeriesPoint, ScrollableBarChart } from './scrollable-bar-chart'

type QuarterStanding = components['schemas']['QuarterStanding']

interface GeniusMetrics extends GeniusMetricsData {
  simulationActivity: [string, number][]
  submissionActivity: [string, number][]
}

interface PaymentsResponse {
  signedIn: boolean
  consultantEligible: boolean
  totalAllTime: number
  basePayments: { date: string; regular: number; super: number }[]
  otherPayments: { title: string; date: string; amount: number }[]
}

export function OverviewScreen() {
  const quarter = useQuery({
    queryKey: ['quarter'],
    queryFn: () => http.get<QuarterStanding>('/api/quarter'),
    staleTime: 10 * 60 * 1000,
  })

  const genius = useQuery({
    queryKey: ['account', 'genius'],
    queryFn: () => http.get<GeniusMetrics>('/api/account/genius'),
    staleTime: 5 * 60 * 1000,
  })

  const payments = useQuery({
    queryKey: ['account', 'payments'],
    queryFn: () => http.get<PaymentsResponse>('/api/account/payments'),
    staleTime: 5 * 60 * 1000,
  })

  const pyramids = useQuery({
    queryKey: ['catalog', 'pyramids', null],
    queryFn: () => catalog.pyramids(null),
    staleTime: 10 * 60 * 1000,
  })

  const basePaymentPoints = useMemo<BarSeriesPoint[]>(
    () =>
      (payments.data?.basePayments ?? []).map((p) => ({
        date: p.date,
        primary: p.regular,
        secondary: p.super,
      })),
    [payments.data?.basePayments],
  )

  const submittedPoints = useMemo<BarSeriesPoint[]>(
    () =>
      (genius.data?.submissionActivity ?? []).map(([date, count]) => ({
        date: date.slice(0, 10),
        primary: count,
      })),
    [genius.data?.submissionActivity],
  )

  const simulatedPoints = useMemo<BarSeriesPoint[]>(
    () =>
      (genius.data?.simulationActivity ?? []).map(([date, count]) => ({
        date: date.slice(0, 10),
        primary: count,
      })),
    [genius.data?.simulationActivity],
  )

  const quarterNames = useMemo(
    () => (pyramids.data?.quarters ?? []).map((q) => q.name).filter(Boolean),
    [pyramids.data?.quarters],
  )

  const otherPayments = payments.data?.otherPayments ?? []
  const otherTotal = useMemo(
    () => otherPayments.reduce((sum, item) => sum + item.amount, 0),
    [otherPayments],
  )

  return (
    <Page className="gap-5">
      <PageHeader
        title="Overview"
        description="Base & other payments, submitted and simulated activity, Genius eligibility, tie-breakers, and Pyramids."
      />

      {/* Payments & Activity Bar Charts */}
      <section aria-label="Payments and Alpha activity" className="grid grid-cols-1 gap-4 xl:grid-cols-2">
        <ScrollableBarChart
          title="Base Payment"
          points={basePaymentPoints}
          primaryLabel="Regular"
          secondaryLabel="Super"
          primaryColor="#3b82f6"
          secondaryColor="#22c55e"
          isCurrency
          emptyMessage="No Base Payment records yet for this account."
        />

        <Panel
          title="Other Payment"
          description="Competitions & quarterly bonuses"
          className="rounded-2xl"
          bodyClassName="flex flex-col justify-between gap-3 p-5"
        >
          {payments.isPending ? (
            <Skeleton className="h-28 rounded-lg" label="Loading other payments" />
          ) : otherPayments.length === 0 ? (
            <div className="flex flex-1 items-center justify-center rounded-xl border border-dashed border-hairline bg-surface-2/40 py-10 text-center text-caption text-ink-subtle">
              No competition or other payment records yet.
            </div>
          ) : (
            <div className="overflow-x-auto">
              <table className="w-full text-left text-[13px]">
                <tbody className="divide-y divide-hairline-subtle">
                  {otherPayments.map((item, idx) => (
                    <tr key={`${item.title}-${item.date}-${idx}`}>
                      <td className="py-2.5 pr-3 text-ink">{item.title}</td>
                      <td className="num py-2.5 pr-3 text-right text-ink-subtle">{item.date}</td>
                      <td className="num py-2.5 text-right font-semibold text-ink">
                        ${item.amount.toFixed(2)}
                      </td>
                    </tr>
                  ))}
                  <tr className="bg-surface-2/60 font-semibold">
                    <td className="py-2.5 pr-3 text-ink">Total</td>
                    <td className="py-2.5 pr-3 text-right text-ink-subtle" />
                    <td className="num py-2.5 text-right text-[#38bdf8]">
                      ${otherTotal.toFixed(2)}
                    </td>
                  </tr>
                </tbody>
              </table>
            </div>
          )}
        </Panel>

        <ScrollableBarChart
          title="Submitted Alphas"
          points={submittedPoints}
          primaryLabel="Submitted"
          primaryColor="#22c55e"
          emptyMessage="No submitted alpha activity recorded yet."
        />

        <ScrollableBarChart
          title="Simulated Alphas"
          points={simulatedPoints}
          primaryLabel="Simulated"
          primaryColor="#f59e0b"
          emptyMessage="No simulated alpha activity recorded yet."
        />
      </section>

      {/* Genius Quarterly-wise + Value Factor + Tie Breakers */}
      <GeniusQuarterly
        genius={genius.data}
        loading={genius.isPending}
        error={genius.error}
        quarter={quarter.data}
        quarterNames={quarterNames}
      />

      {/* Pyramids (Quarterly & Total Overall) */}
      <PyramidsScreen />
    </Page>
  )
}
