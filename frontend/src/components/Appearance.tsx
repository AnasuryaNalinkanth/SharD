import { Check } from 'lucide-react'

export type Theme = 'system' | 'light' | 'dark' | 'classic' | 'luna' | 'aero' | 'skeuo' | 'neon' | 'hud' | 'holo'

export type ThemeGroup = 'Modern' | 'Retro' | 'Futuristic'

export const THEMES: { id: Theme; label: string; blurb: string; group: ThemeGroup }[] = [
  { id: 'system', label: 'Windows', blurb: 'Light or dark, following Windows', group: 'Modern' },
  { id: 'light', label: 'Light', blurb: 'The everyday SharD look', group: 'Modern' },
  { id: 'dark', label: 'Dark', blurb: 'Easy on the eyes at night', group: 'Modern' },
  { id: 'classic', label: 'Classic', blurb: 'Grey bevels, navy title bar and pixel icons, mid-90s desktop', group: 'Retro' },
  { id: 'luna', label: 'Luna', blurb: 'Blue title bar, task pane and beige toolbars, early-2000s', group: 'Retro' },
  { id: 'aero', label: 'Aero', blurb: 'Light glass frame and a media-player control bar, late-2000s', group: 'Retro' },
  { id: 'skeuo', label: 'Skeuo', blurb: 'Slate, silver buttons and stacked covers, early-2010s tablet', group: 'Retro' },
  { id: 'neon', label: 'Neon', blurb: 'Synthwave night: hot pink and cyan glow over a horizon grid', group: 'Futuristic' },
  { id: 'hud', label: 'HUD', blurb: 'Sci-fi control screen: cyan line work, brackets and scanlines', group: 'Futuristic' },
  { id: 'holo', label: 'Holo', blurb: 'Floating frosted panels on a soft pastel glow', group: 'Futuristic' },
]

export function isTheme(v: string | null): v is Theme {
  return THEMES.some((t) => t.id === v)
}

/** Settings > Appearance: pick a look; the choice is remembered on this PC. */
export function AppearanceSettings({ theme, onChange }: { theme: Theme; onChange: (t: Theme) => void }) {
  return (
    <section className="mx-auto mb-5 max-w-2xl rounded-xl border border-line bg-surface p-5" aria-labelledby="appearance-h">
      <h2 id="appearance-h" className="font-semibold">
        Appearance
      </h2>
      <p className="mt-1 text-sm text-fg-2">Changes only how SharD looks on this PC.</p>
      <div role="radiogroup" aria-labelledby="appearance-h" className="mt-2 space-y-4">
        {(['Modern', 'Retro', 'Futuristic'] as const).map((group) => (
          <div key={group}>
            <h3 className="mb-2 text-xs font-medium text-fg-2">{group}</h3>
            <div className="grid grid-cols-[repeat(auto-fill,minmax(150px,1fr))] gap-3">
              {THEMES.filter((t) => t.group === group).map((t) => {
                const on = theme === t.id
                return (
                  <button
                    key={t.id}
                    role="radio"
                    aria-checked={on}
                    onClick={() => onChange(t.id)}
                    className={`theme-option flex flex-col gap-2 rounded-lg border p-2 text-left ${on ? 'border-accent ring-2 ring-accent' : 'border-line hover:bg-surface-2'}`}
                  >
                    <span className="theme-swatch" data-swatch={t.id} aria-hidden>
                      <i />
                      <b />
                      <u />
                    </span>
                    <span className="flex items-center gap-1.5 text-sm font-medium">
                      {t.label}
                      {on && <Check size={14} className="text-accent" aria-hidden />}
                    </span>
                    <span className="text-xs text-fg-2">{t.blurb}</span>
                  </button>
                )
              })}
            </div>
          </div>
        ))}
      </div>
    </section>
  )
}
