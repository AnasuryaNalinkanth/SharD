/**
 * The window the retro themes draw around SharD: a period title bar with
 * caption buttons, a menu bar, and a status bar. In the desktop app the
 * Windows frame is hidden while a retro theme is on, so this frame is the
 * real one: it drags, resizes, minimises, maximises and closes the window.
 */
import { createContext, useContext, useEffect, useRef, useState, type ReactNode } from 'react'
import type { Theme } from './Appearance'
import { RetroIcon, RetroIconDefs, type RetroIconName } from './RetroIcons'

export type Retro = 'classic' | 'luna' | 'aero' | 'skeuo'
export const RETRO: readonly Theme[] = ['classic', 'luna', 'aero', 'skeuo']
export const isRetro = (t: Theme): t is Retro => RETRO.includes(t)

export const ThemeContext = createContext<Theme>('system')
/** The retro theme in use, or null for the modern looks. */
export function useRetro(): Retro | null {
  const t = useContext(ThemeContext)
  return isRetro(t) ? t : null
}

type Bridge = Record<string, ((...a: unknown[]) => Promise<unknown>) | undefined>
const bridge = (): Bridge | undefined => (window as unknown as { pywebview?: { api: Bridge } }).pywebview?.api
const win = (m: string, arg?: unknown) => void bridge()?.[m]?.(arg)

/** Hide the Windows frame while a retro frame is drawn (desktop app only). */
export function useNativeFrame(retro: boolean) {
  useEffect(() => {
    const set = () => win('window_frame', !retro)
    if (bridge()) set()
    window.addEventListener('pywebviewready', set)
    return () => window.removeEventListener('pywebviewready', set)
  }, [retro])
  // signed out (or anything else unmounting the app): give the Windows frame back
  useEffect(() => () => win('window_frame', true), [])
}

export type MenuItem = { label: string; onSelect: () => void; disabled?: boolean; checked?: boolean } | '-'
export type Menu = { label: string; items: MenuItem[] }

function MenuBar({ menus }: { menus: Menu[] }) {
  const [open, setOpen] = useState<number | null>(null)
  const ref = useRef<HTMLDivElement>(null)
  useEffect(() => {
    if (open === null) return
    const away = (e: Event) => !ref.current?.contains(e.target as Node) && setOpen(null)
    const key = (e: KeyboardEvent) => e.key === 'Escape' && setOpen(null)
    document.addEventListener('mousedown', away)
    document.addEventListener('keydown', key)
    return () => {
      document.removeEventListener('mousedown', away)
      document.removeEventListener('keydown', key)
    }
  }, [open])
  return (
    <div ref={ref} role="menubar" className="retro-menubar">
      {menus.map((m, i) => (
        <div key={m.label} className="relative">
          <button
            role="menuitem"
            aria-haspopup="menu"
            aria-expanded={open === i}
            className="retro-menu-title"
            onClick={() => setOpen(open === i ? null : i)}
            onMouseEnter={() => open !== null && setOpen(i)}
          >
            <u>{m.label[0]}</u>
            {m.label.slice(1)}
          </button>
          {open === i && (
            <div role="menu" className="retro-menu">
              {m.items.map((it, j) =>
                it === '-' ? (
                  <div key={j} role="separator" className="retro-menu-sep" />
                ) : (
                  <button
                    key={it.label}
                    role={it.checked === undefined ? 'menuitem' : 'menuitemradio'}
                    aria-checked={it.checked}
                    disabled={it.disabled}
                    className="retro-menu-item"
                    onClick={() => {
                      setOpen(null)
                      it.onSelect()
                    }}
                  >
                    <span className="retro-check">{it.checked ? '•' : ''}</span>
                    {it.label}
                  </button>
                ),
              )}
            </div>
          )}
        </div>
      ))}
    </div>
  )
}

const EDGES = ['n', 's', 'e', 'w', 'ne', 'nw', 'se', 'sw'] as const

function Caption({ retro }: { retro: Retro }) {
  const btn = (kind: 'min' | 'max' | 'close', label: string) => (
    <button
      type="button"
      className={`retro-cap retro-cap-${kind}`}
      aria-label={label}
      title={label}
      onMouseDown={(e) => e.stopPropagation()}
      onClick={() => win(kind === 'min' ? 'window_min' : kind === 'max' ? 'window_max' : 'window_close')}
    >
      <i aria-hidden />
    </button>
  )
  return (
    <div className={`retro-caps retro-caps-${retro}`}>
      {btn('min', 'Minimize')}
      {btn('max', 'Maximize')}
      {btn('close', 'Close')}
    </div>
  )
}

type Control = { label: string; icon: RetroIconName; onClick: () => void }

function SmallControl({ c }: { c: Control }) {
  return (
    <button type="button" className="retro-side" onClick={c.onClick} aria-label={c.label} title={c.label}>
      <RetroIcon name={c.icon} size={18} />
    </button>
  )
}

export function RetroFrame({
  retro,
  title,
  menus,
  status,
  center,
  side,
  children,
}: {
  retro: Retro
  title: string
  menus: Menu[]
  status: ReactNode[]
  /** the big round control in the bottom bar (Aero, Skeuo) */
  center?: { label: string; icon: RetroIconName; onClick: () => void }
  /** smaller controls either side of it */
  side?: [Control, Control]
  children: ReactNode
}) {
  const desktop = !!bridge()
  return (
    <div className={`retro-window retro-${retro}`}>
      {retro !== 'classic' && <RetroIconDefs />}
      {desktop &&
        EDGES.map((d) => (
          <div key={d} className={`retro-edge retro-edge-${d}`} onMouseDown={(e) => e.button === 0 && win('window_resize', d)} aria-hidden />
        ))}
      <div
        className="retro-titlebar"
        onMouseDown={(e) => e.button === 0 && e.detail === 1 && win('window_drag')}
        onDoubleClick={() => win('window_max')}
      >
        <RetroIcon name="app" size={16} className="retro-title-icon" />
        <span className="retro-title-text">{title}</span>
        <Caption retro={retro} />
      </div>
      {retro !== 'skeuo' && <MenuBar menus={menus} />}
      <div className="retro-client">{children}</div>
      <div className="retro-statusbar" role="status">
        {status.map((s, i) => (
          <span key={i} className="retro-status-cell">
            {s}
          </span>
        ))}
        {center && (
          <div className="retro-transport">
            {side && <SmallControl c={side[0]} />}
            <button type="button" className="retro-play" onClick={center.onClick} aria-label={center.label} title={center.label}>
              <RetroIcon name={center.icon} size={22} />
            </button>
            {side && <SmallControl c={side[1]} />}
          </div>
        )}
      </div>
    </div>
  )
}
