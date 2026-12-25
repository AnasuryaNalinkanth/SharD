import { useEffect, useRef } from 'react'
import type { MenuAction, MenuItem } from '../menus'
import { isAndroid } from '../platform'

interface Props {
  x: number
  y: number
  items: MenuItem[]
  onAction: (a: MenuAction) => void
  onClose: () => void
}

export function ContextMenu({ x, y, items, onAction, onClose }: Props) {
  const ref = useRef<HTMLDivElement>(null)

  useEffect(() => {
    ref.current?.querySelector('button')?.focus()
    const close = (e: Event) => {
      if (e instanceof KeyboardEvent && e.key !== 'Escape') return
      if (e.type === 'mousedown' && ref.current?.contains(e.target as Node)) return
      onClose()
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
  const top = Math.min(y, window.innerHeight - (items.length * (isAndroid ? 44 : 34) + 12))

  return (
    <div
      ref={ref}
      role="menu"
      style={{ left, top }}
      className="fixed z-50 w-56 rounded-lg border border-line bg-surface p-1 shadow-xl"
      onKeyDown={(e) => {
        if (e.key !== 'ArrowDown' && e.key !== 'ArrowUp') return
        e.preventDefault()
        const items = [...(ref.current?.querySelectorAll('button') ?? [])]
        const i = items.indexOf(document.activeElement as HTMLButtonElement)
        items[(i + (e.key === 'ArrowDown' ? 1 : items.length - 1)) % items.length]?.focus()
      }}
    >
      {items.map(({ action, label, Icon, danger }) => (
        <button
          key={action}
          role="menuitem"
          onClick={() => {
            onClose()
            onAction(action)
          }}
          className={`flex w-full items-center gap-2.5 rounded-md px-2.5 ${isAndroid ? 'py-[11px]' : 'py-1.5'} text-sm hover:bg-surface-2 focus-visible:bg-surface-2 focus-visible:outline-none ${danger ? 'text-danger' : ''}`}
        >
          <Icon size={16} strokeWidth={1.8} aria-hidden />
          {label}
        </button>
      ))}
    </div>
  )
}
