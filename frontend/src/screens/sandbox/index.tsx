import { AlphaSandbox } from '@/screens/dashboard/alpha-sandbox'
import { Page, PageHeader } from '@/ui/kit'

export function SandboxScreen() {
  return (
    <Page>
      <PageHeader
        title="Alpha Sandbox"
        description="Search themes, test FastExpr expressions, and get Gemini alpha recommendations."
      />
      <AlphaSandbox />
    </Page>
  )
}
