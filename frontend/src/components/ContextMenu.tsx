import { useEffect, useRef } from 'react'
import { Check } from 'lucide-react'
import type { MenuItems } from '../menus'
import { isAndroid } from '../platform'

interface Props<A extends string> {
  x: number
  y: number
  /** open upwards: y is where the menu ends */
  up?: boolean
  label?: string
  items: MenuItems<A>
  onAction: (a: A) => void
  onClose: () => void
}

/** A menu at a point in the window: right-click, or under or above a button. */
export function ContextMenu<A extends string>({ x, y, up, label, items, onAction, onClose }: Props<A>) {
  const ref = useRef<HTMLDivElement>(null)

  useEffect(() => {
    const before = document.activeElement as HTMLElement | null
    ref.current?.querySelector('button')?.focus()
    const close = (e: Event) => {
      if (e instanceof KeyboardEvent && e.key !== 'Escape') return
      if (e.type === 'mousedown' && ref.current?.contains(e.target as Node)) return
      onClose()
      if (e instanceof KeyboardEvent) before?.focus()
    }
    window.addEventListener('mousedown', close)
    window.addEventListener('keydown', close)
    window.addEventListener('blur', close)
    window.addEventListener('resize', close)
    return () => {
      window.removeEventListener('mousedown', close)
      window.removeEventListener('keydown', close)
      window.removeEventListener('blur', close)
      window.removeEventListener('resize', close)
    }
  }, [onClose])

  const left = Math.min(x, window.innerWidth - 232)
  const lines = items.filter((i) => i === '-').length
  const height = (items.length - lines) * (isAndroid ? 44 : 34) + lines * 9 + 12
  const at = up ? { left, bottom: window.innerHeight - y } : { left, top: Math.min(y, window.innerHeight - height) }

  return (
    <div
      ref={ref}
      role="menu"
      aria-label={label}
      style={at}
      className="fixed z-50 w-56 rounded-lg border border-line bg-surface p-1 shadow-xl"
      onKeyDown={(e) => {
        if (e.key !== 'ArrowDown' && e.key !== 'ArrowUp') return
        e.preventDefault()
        const buttons = [...(ref.current?.querySelectorAll('button') ?? [])]
        const i = buttons.indexOf(document.activeElement as HTMLButtonElement)
        buttons[(i + (e.key === 'ArrowDown' ? 1 : buttons.length - 1)) % buttons.length]?.focus()
      }}
    >
      {items.map((item, n) => {
        if (item === '-') return <div key={n} role="separator" className="mx-2 my-1 border-t border-line" />
        const { action, label, Icon, danger, checked } = item
        return (
        <button
          key={action}
          role={checked === undefined ? 'menuitem' : 'menuitemradio'}
          aria-checked={checked}
          onClick={() => {
            onClose()
            onAction(action)
          }}
          className={`flex w-full items-center gap-2.5 rounded-md px-2.5 ${isAndroid ? 'py-[11px]' : 'py-1.5'} text-sm hover:bg-surface-2 focus-visible:bg-surface-2 focus-visible:outline-none ${danger ? 'text-danger' : ''}`}
        >
          <Icon size={16} strokeWidth={1.8} aria-hidden />
          <span className="flex-1 text-left">{label}</span>
          {checked && <Check size={14} aria-hidden />}
        </button>
        )
      })}
    </div>
  )
}
