import { useEffect } from 'react'
import { create } from 'zustand'
import { persist } from 'zustand/middleware'

export const THEMES = [{ id: 'pure-black', label: 'Pure Black' }] as const

export type ThemeId = (typeof THEMES)[number]['id']

export const useThemeStore = create<{
  theme: ThemeId
  setTheme: (theme: ThemeId) => void
}>()(
  persist(
    (set) => ({
      theme: 'pure-black',
      setTheme: () => set({ theme: 'pure-black' }),
    }),
    { name: 'alpha-labs-theme-v3' },
  ),
)

export const useUiScale = create<{
  textScale: number
  uiScale: number
  setTextScale: (scale: number) => void
  setUiScale: (scale: number) => void
  reset: () => void
}>()(
  persist(
    (set) => ({
      textScale: 1,
      uiScale: 1,
      setTextScale: (textScale) =>
        set({ textScale: Math.min(1.3, Math.max(0.8, Number(textScale.toFixed(2)))) }),
      setUiScale: (uiScale) =>
        set({ uiScale: Math.min(1.25, Math.max(0.8, Number(uiScale.toFixed(2)))) }),
      reset: () => set({ textScale: 1, uiScale: 1 }),
    }),
    { name: 'alpha-labs-ui-scale-v1' },
  ),
)

export function useApplyAppearance() {
  const textScale = useUiScale((s) => s.textScale)
  const uiScale = useUiScale((s) => s.uiScale)

  useEffect(() => {
    const root = document.documentElement
    delete root.dataset['theme']
    root.classList.add('dark')
    root.style.colorScheme = 'dark'
    root.style.setProperty('--text-scale', String(textScale))
    root.style.setProperty('--ui-scale', String(uiScale))
  }, [textScale, uiScale])
}

export function ThemePicker() {
  useApplyAppearance()
  return null
}
