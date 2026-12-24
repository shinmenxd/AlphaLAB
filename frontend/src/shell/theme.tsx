import { MoonIcon, SunIcon } from 'lucide-react'
import { useEffect } from 'react'
import { create } from 'zustand'
import { persist } from 'zustand/middleware'

export const THEMES = [
  { id: 'quizvio-dark', label: 'Quizvio Dark' },
  { id: 'quizvio-light', label: 'Quizvio Light' },
  { id: 'dusk', label: 'Hallmark Dusk' },
  { id: 'nothing-dark', label: 'Nothing × Apple Dark' },
  { id: 'nothing-light', label: 'Nothing × Apple Ceramic' },
  { id: 'cupertino', label: 'Cupertino Pro' },
  { id: 'console', label: 'Hallmark Console' },
  { id: 'vantage', label: 'Hallmark Vantage' },
  { id: 'ultraviolet', label: 'Hallmark Ultraviolet' },
  { id: 'daylight', label: 'Daylight Apple' },
  { id: 'copper', label: 'Midnight Copper' },
] as const

export type ThemeId = (typeof THEMES)[number]['id']

const LIGHT_THEMES = new Set<ThemeId>(['quizvio-light', 'nothing-light', 'daylight'])

export const useThemeStore = create<{
  theme: ThemeId
  setTheme: (theme: ThemeId) => void
}>()(
  persist(
    (set) => ({
      theme: 'quizvio-dark',
      setTheme: (theme) => set({ theme }),
    }),
    { name: 'alpha-labs-theme-v2' },
  ),
)

export function ThemePicker() {
  const theme = useThemeStore((s) => s.theme)
  const setTheme = useThemeStore((s) => s.setTheme)
  const isLight = LIGHT_THEMES.has(theme)

  useEffect(() => {
    document.documentElement.dataset['theme'] = theme
  }, [theme])

  return (
    <button
      type="button"
      aria-label={isLight ? 'Switch to Dark Mode' : 'Switch to Light Mode'}
      title={isLight ? 'Switch to Dark Mode' : 'Switch to Light Mode'}
      onClick={() => setTheme(isLight ? 'quizvio-dark' : 'quizvio-light')}
      className="flex size-7 items-center justify-center rounded-md border border-hairline bg-surface-2 text-ink-muted transition-colors hover:border-hairline-strong hover:text-ink"
    >
      {isLight ? (
        <MoonIcon className="size-3.5" aria-hidden />
      ) : (
        <SunIcon className="size-3.5" aria-hidden />
      )}
    </button>
  )
}
