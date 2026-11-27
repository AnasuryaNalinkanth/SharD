import { Folder, HardDrive } from 'lucide-react'
import { useEffect, useRef, useState, type ReactNode } from 'react'
import type { FolderInfo } from '../api'
import { treeOrder } from '../menus'

export function Modal({
  title,
  onClose,
  children,
  wide = false,
}: {
  title: string
  onClose: () => void
  children: ReactNode
  wide?: boolean
}) {
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => e.key === 'Escape' && onClose()
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [onClose])
  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-overlay p-4"
      onMouseDown={(e) => e.target === e.currentTarget && onClose()}
    >
      <div
        role="dialog"
        aria-modal="true"
        aria-label={title}
        className={`w-full ${wide ? 'max-w-lg' : 'max-w-sm'} rounded-xl border border-line bg-surface p-5 shadow-xl`}
      >
        <h2 className="mb-4 font-semibold">{title}</h2>
        {children}
      </div>
    </div>
  )
}

const buttons = 'rounded-lg px-3.5 py-1.5 text-sm'

/** Ask for a name (new folder, rename). The part before the extension is
 * selected so typing replaces just the name. */
export function NameDialog({
  title,
  initial = '',
  confirmLabel,
  onSubmit,
  onClose,
}: {
  title: string
  initial?: string
  confirmLabel: string
  onSubmit: (name: string) => void
  onClose: () => void
}) {
  const [name, setName] = useState(initial)
  const ref = useRef<HTMLInputElement>(null)
  useEffect(() => {
    const el = ref.current
    if (!el) return
    el.focus()
    const dot = initial.lastIndexOf('.')
    el.setSelectionRange(0, dot > 0 ? dot : initial.length)
  }, [initial])
  const value = name.trim()
  return (
    <Modal title={title} onClose={onClose}>
      <form
        onSubmit={(e) => {
          e.preventDefault()
          if (value) onSubmit(value)
        }}
      >
        <input
          ref={ref}
          value={name}
          onChange={(e) => setName(e.target.value)}
          maxLength={200}
          aria-label="Name"
          className="w-full rounded-lg border border-line bg-surface-2 px-3 py-2 text-sm outline-none focus:border-accent"
        />
        <div className="mt-4 flex justify-end gap-2">
          <button type="button" onClick={onClose} className={`${buttons} text-fg-2 hover:bg-surface-2`}>
            Cancel
          </button>
          <button
            type="submit"
            disabled={!value || value === initial}
            className={`${buttons} bg-accent font-medium text-on-accent hover:bg-accent-hover disabled:opacity-50`}
          >
            {confirmLabel}
          </button>
        </div>
      </form>
    </Modal>
  )
}

/** Pick a destination folder. ``exclude`` hides folders that can't take the
 * item (a folder itself and everything inside it). */
export function MoveDialog({
  name,
  folders,
  current,
  exclude,
  onPick,
  onClose,
}: {
  name: string
  folders: FolderInfo[]
  current: string
  exclude: Set<string>
  onPick: (folderId: string) => void
  onClose: () => void
}) {
  const [picked, setPicked] = useState(current)
  const options = [
    { id: '', label: 'Drive', depth: 0 },
    ...treeOrder(folders.filter((f) => !f.in_trash && !exclude.has(f.id))).map(({ folder, depth }) => ({
      id: folder.id,
      label: folder.name,
      depth,
    })),
  ]
  return (
    <Modal title={`Move "${name}"`} onClose={onClose}>
      <div
        role="listbox"
        aria-label="Destination folder"
        className="max-h-72 overflow-y-auto rounded-lg border border-line"
      >
        {options.map((o) => (
          <button
            key={o.id || 'root'}
            role="option"
            aria-selected={picked === o.id}
            onClick={() => setPicked(o.id)}
            onDoubleClick={() => o.id !== current && onPick(o.id)}
            style={{ paddingLeft: 12 + o.depth * 16 }}
            className={`flex w-full items-center gap-2 py-1.5 pr-3 text-left text-sm ${
              picked === o.id ? 'bg-accent-soft text-accent' : 'hover:bg-surface-2'
            }`}
          >
            {o.id ? <Folder size={16} aria-hidden /> : <HardDrive size={16} aria-hidden />}
            <span className="truncate">{o.label}</span>
            {o.id === current && <span className="ml-auto text-xs text-fg-2">current</span>}
          </button>
        ))}
      </div>
      <div className="mt-4 flex justify-end gap-2">
        <button onClick={onClose} className={`${buttons} text-fg-2 hover:bg-surface-2`}>
          Cancel
        </button>
        <button
          disabled={picked === current}
          onClick={() => onPick(picked)}
          className={`${buttons} bg-accent font-medium text-on-accent hover:bg-accent-hover disabled:opacity-50`}
        >
          Move here
        </button>
      </div>
    </Modal>
  )
}
