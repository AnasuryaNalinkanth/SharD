import { Check } from 'lucide-react'
import { PC } from '../platform'

export type Theme = 'mono' | 'whitespace' | 'classic' | 'luna' | 'aero' | 'minimal' | 'apple' | 'discord'

export type ThemeGroup = 'Default' | 'Retro' | 'Future' | 'Other'

export const THEMES: { id: Theme; label: string; blurb: string; group: ThemeGroup }[] = [
  { id: 'mono', label: 'Monochrome', blurb: 'True black with white and greys, nothing else', group: 'Default' },
  { id: 'whitespace', label: 'Whitespace', blurb: 'Monochrome turned light: white, black and greys', group: 'Default' },
  { id: 'classic', label: 'Classic', blurb: 'Grey bevels, navy title bar and pixel icons', group: 'Retro' },
  { id: 'luna', label: 'Luna', blurb: 'Blue title bar, task pane and beige toolbars', group: 'Retro' },
  { id: 'aero', label: 'Aero', blurb: 'Light glass frame and a media-player control bar', group: 'Retro' },
  { id: 'minimal', label: 'Minimalistic', blurb: 'Soft graphite cards, one lime accent, smooth motion', group: 'Future' },
  { id: 'apple', label: 'Apple', blurb: 'Liquid-glass buttons and panels that flow and spring', group: 'Future' },
  { id: 'discord', label: 'Discord', blurb: 'Dark greys, blurple and a channel-list sidebar', group: 'Other' },
]

/**
 * The look to start with: the one picked on this computer, else Monochrome.
 * Looks that are gone move over: "Default light" to Whitespace, "Default dark"
 * and "System default" to Monochrome.
 */
export function savedTheme(): Theme {
  const saved = localStorage.getItem('shard-theme')
  if (saved === 'light') return 'whitespace'
  return THEMES.find((t) => t.id === saved)?.id ?? 'mono'
}

/** Settings > Appearance: pick a look; the choice is remembered on this PC. */
export function AppearanceSettings({ theme, onChange }: { theme: Theme; onChange: (t: Theme) => void }) {
  return (
    <section className="mx-auto mb-5 max-w-2xl rounded-xl border border-line bg-surface p-5" aria-labelledby="appearance-h">
      <h2 id="appearance-h" className="font-semibold">
        Appearance
      </h2>
      <p className="mt-1 text-sm text-fg-2">Changes only how SharD looks on this {PC}.</p>
      <div role="radiogroup" aria-labelledby="appearance-h" className="mt-2 space-y-4">
        {(['Default', 'Retro', 'Future', 'Other'] as const).map((group) => (
          <div key={group}>
            <h3 className="mb-2 text-xs font-medium text-fg-2">{group === 'Other' ? 'Inspired by' : group}</h3>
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
