/**
 * The window the retro themes draw around SharD: a period title bar with
 * caption buttons, a menu bar, and a status bar. In the desktop app the
 * Windows frame is hidden while a retro theme is on, so this frame is the
 * real one: it drags, resizes, minimises, maximises and closes the window.
 */
import { createContext, useContext, useEffect, useRef, useState, type ReactNode } from 'react'
import { isAndroid } from '../platform'
import type { Theme } from './Appearance'
import { RetroIcon, RetroIconDefs } from './RetroIcons'

/** looks that draw their own window (every one but the three defaults) */
export type Framed = 'classic' | 'luna' | 'aero' | 'minimal' | 'apple' | 'mono' | 'discord'
export type Retro = 'classic' | 'luna' | 'aero'
const FRAMED: readonly Theme[] = ['classic', 'luna', 'aero', 'minimal', 'apple', 'mono', 'discord']
const RETRO: readonly Theme[] = ['classic', 'luna', 'aero']
export const isFramed = (t: Theme): t is Framed => FRAMED.includes(t)
/** the period looks, which also swap in period icons */
export const isRetro = (t: Theme): t is Retro => RETRO.includes(t)
/** a menu bar and a status bar are period furniture; Apple keeps a dock instead */
const MENUBAR: readonly Framed[] = ['classic', 'luna', 'aero']
const BOTTOM: readonly Framed[] = ['classic', 'luna', 'aero', 'apple']

export const ThemeContext = createContext<Theme>('system')
/** The period theme in use (for icons), or null. */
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

function Caption({ retro }: { retro: Framed }) {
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

type Control = { label: string; icon: ReactNode; onClick: () => void }

function SmallControl({ c }: { c: Control }) {
  return (
    <button type="button" className="retro-side" onClick={c.onClick} aria-label={c.label} title={c.label}>
      {c.icon}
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
  retro: Framed
  title: string
  menus: Menu[]
  status: ReactNode[]
  /** the big round control in the bottom bar (Aero, Skeuo) */
  center?: Control
  /** smaller controls either side of it */
  side?: [Control, Control]
  children: ReactNode
}) {
  const desktop = !!bridge()
  // a phone has no windows: only the look inside the frame
  if (isAndroid)
    return (
      <div className={`retro-window retro-${retro}`}>
        {(retro === 'luna' || retro === 'aero') && <RetroIconDefs />}
        <div className="retro-client">{children}</div>
      </div>
    )
  return (
    <div className={`retro-window retro-${retro}`}>
      {(retro === 'luna' || retro === 'aero') && <RetroIconDefs />}
      {desktop &&
        EDGES.map((d) => (
          <div key={d} className={`retro-edge retro-edge-${d}`} onMouseDown={(e) => e.button === 0 && win('window_resize', d)} aria-hidden />
        ))}
      <div
        className="retro-titlebar"
        onMouseDown={(e) => e.button === 0 && e.detail === 1 && win('window_drag')}
        onDoubleClick={() => win('window_max')}
      >
        {isRetro(retro) ? <RetroIcon name="app" size={16} className="retro-title-icon" /> : <img src="/favicon.svg" alt="" className="retro-title-icon size-4" />}
        <span className="retro-title-text">{title}</span>
        <Caption retro={retro} />
      </div>
      {MENUBAR.includes(retro) && <MenuBar menus={menus} />}
      <div className="retro-client">{children}</div>
      {BOTTOM.includes(retro) && (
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
              {center.icon}
            </button>
            {side && <SmallControl c={side[1]} />}
          </div>
        )}
      </div>
      )}
    </div>
  )
}
