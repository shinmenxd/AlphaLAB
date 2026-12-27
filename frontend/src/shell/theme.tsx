import { useEffect } from 'react'
import { create } from 'zustand'
import { persist } from 'zustand/middleware'
import { ThemeToggle } from '@/ui/theme-toggle'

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
    const root = document.documentElement
    root.dataset['theme'] = theme
    root.classList.toggle('dark', !isLight)
    root.style.colorScheme = isLight ? 'light' : 'dark'
  }, [theme, isLight])

  return (
    <ThemeToggle
      variant="sun-moon"
      size="sm"
      showSystem={false}
      value={isLight ? 'light' : 'dark'}
      onChange={(next) => setTheme(next === 'light' ? 'quizvio-light' : 'quizvio-dark')}
      aria-label={isLight ? 'Switch to Dark Mode' : 'Switch to Light Mode'}
    />
  )
}
