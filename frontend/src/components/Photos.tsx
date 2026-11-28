import { Copy, ImagePlus, Images, Plus } from 'lucide-react'
import { useEffect, useMemo, useRef, useState, type ReactNode, type RefObject } from 'react'
import { api, type Album, type DuplicateGroup, type FileInfo } from '../api'
import type { Month } from '../photos'
import { Modal } from './Dialogs'

/**
 * Timeline scrubber: a rail along the right edge with the years marked. Drag
 * or click on it to jump to that month; each month gets space in proportion
 * to how many photos it has (like the photo apps on phones).
 */
export function Scrubber({ months, scrollRef }: { months: Month[]; scrollRef: RefObject<HTMLElement | null> }) {
  const rail = useRef<HTMLDivElement>(null)
  const [hover, setHover] = useState<{ y: number; label: string } | null>(null)
  const dragging = useRef(false)
  const total = months.reduce((n, m) => n + m.files.length, 0)
  // where each month starts on the rail (0..1)
  const starts = useMemo(
    () => months.map((_, i) => months.slice(0, i).reduce((n, m) => n + m.files.length, 0) / total),
    [months, total],
  )

  const at = (clientY: number) => {
    const r = rail.current!.getBoundingClientRect()
    const frac = Math.min(0.9999, Math.max(0, (clientY - r.top) / r.height))
    let i = 0
    while (i + 1 < months.length && starts[i + 1] <= frac) i++
    return { i, y: clientY - r.top }
  }
  const jump = (clientY: number) => {
    const { i, y } = at(clientY)
    setHover({ y, label: months[i].label })
    const el = document.getElementById(`month-${months[i].id}`)
    const box = scrollRef.current
    if (el && box) box.scrollTop = el.offsetTop - box.offsetTop - 8
  }

  if (months.length < 2) return null
  const years = months
    .map((m, i) => ({ year: m.year, start: starts[i] }))
    .filter((y, i, all) => i === 0 || all[i - 1].year !== y.year)

  return (
    <div
      ref={rail}
      role="slider"
      aria-label="Timeline"
      aria-valuemin={0}
      aria-valuemax={months.length - 1}
      aria-valuenow={0}
      aria-valuetext={months[0].label}
      tabIndex={0}
      onPointerDown={(e) => {
        dragging.current = true
        e.currentTarget.setPointerCapture(e.pointerId)
        jump(e.clientY)
      }}
      onPointerMove={(e) => {
        if (dragging.current) jump(e.clientY)
        else setHover({ y: at(e.clientY).y, label: months[at(e.clientY).i].label })
      }}
      onPointerUp={() => (dragging.current = false)}
      onPointerLeave={() => !dragging.current && setHover(null)}
      className="absolute bottom-4 right-4 top-4 z-10 w-10 cursor-ns-resize select-none touch-none"
    >
      <div className="absolute bottom-0 right-3 top-0 w-0.5 rounded-full bg-line" aria-hidden />
      {years.map((y) => (
        <span key={y.year} className="num absolute right-4 -translate-y-1/2 text-[11px] text-fg-2" style={{ top: `${y.start * 100}%` }}>
          {y.year}
        </span>
      ))}
      {months.map((m, i) => (
        <span key={m.id} className="absolute right-2.5 h-px w-1.5 bg-fg-2/60" style={{ top: `${starts[i] * 100}%` }} aria-hidden />
      ))}
      {hover && (
        <span
          className="pointer-events-none absolute right-8 -translate-y-1/2 whitespace-nowrap rounded-md bg-fg px-2 py-1 text-xs font-medium text-bg"
          style={{ top: hover.y }}
        >
          {hover.label}
        </span>
      )}
    </div>
  )
}

/**
 * Photos grouped by month: the one loud place in SharD. Big month names
 * that stay pinned while their pictures scroll by, the year in mono beside
 * them, pictures edge to edge. Months off screen aren't laid out.
 */
export function Timeline({ months, grid }: { months: Month[]; grid: (files: FileInfo[]) => ReactNode }) {
  const thisYear = new Date().getFullYear()
  return (
    <div className={months.length > 1 ? 'pr-12' : ''}>
      {months.map((m, i) => (
        <section key={m.id} id={`month-${m.id}`} aria-label={m.label} className={i > 2 ? 'offscreen-skip mb-12' : 'mb-12'}>
          <h2 className="sticky -top-6 z-[2] -mx-6 mb-4 flex items-baseline gap-3 bg-bg px-6 pb-3 pt-6">
            <span className="text-display font-semibold tracking-[-0.03em]">{m.name}</span>
            <span className={`num text-xl ${m.year === thisYear ? 'text-fg-2' : 'text-accent'}`}>{m.year}</span>
            <span className="num ml-auto self-end text-xs text-fg-2">
              {m.files.length} {m.files.length === 1 ? 'item' : 'items'}
            </span>
          </h2>
          {grid(m.files)}
        </section>
      ))}
    </div>
  )
}

export function AlbumCards({ albums, onOpen, onNew }: { albums: Album[]; onOpen: (a: Album) => void; onNew: () => void }) {
  return (
    <div role="list" className="grid grid-cols-[repeat(auto-fill,minmax(180px,1fr))] gap-4">
      <button
        onClick={onNew}
        className="flex aspect-square flex-col items-center justify-center gap-2 rounded-xl border border-dashed border-line text-sm text-fg-2 hover:border-accent hover:text-fg"
      >
        <Plus size={28} strokeWidth={1.5} aria-hidden /> New album
      </button>
      {albums.map((a) => (
        <button key={a.id} role="listitem" onClick={() => onOpen(a)} className="group text-left">
          <div className="flex aspect-square items-center justify-center overflow-hidden rounded-xl border border-line bg-surface-2 text-fg-2 group-hover:border-accent">
            {a.cover ? (
              <img src={api.thumbnailUrl(a.cover)} alt="" loading="lazy" className="size-full object-cover" />
            ) : (
              <Images size={36} strokeWidth={1.4} aria-hidden />
            )}
          </div>
          <div className="mt-2 truncate text-sm font-medium">{a.name}</div>
          <div className="text-xs text-fg-2">
            {a.count} {a.count === 1 ? 'item' : 'items'}
          </div>
        </button>
      ))}
    </div>
  )
}

export function DuplicateList({
  groups,
  grid,
  onKeepNewest,
}: {
  groups: DuplicateGroup[]
  grid: (files: FileInfo[]) => ReactNode
  onKeepNewest: (g: DuplicateGroup) => void
}) {
  return (
    <div className="space-y-6">
      <p className="text-sm text-fg-2">
        <strong className="font-medium text-fg">Identical</strong> means the same bytes.{' '}
        <strong className="font-medium text-fg">Looks the same</strong> means the same picture at another size or quality.
        Check before you trash anything; trashed items can be restored.
      </p>
      {groups.map((g) => (
        <div key={g.files.map((f) => f.id).join()} className="rounded-xl border border-line p-4">
          <div className="mb-3 flex items-center gap-2">
            <Copy size={16} className="text-fg-2" aria-hidden />
            <span className="text-sm font-medium">
              {g.files.length} {g.reason === 'identical' ? 'identical copies' : 'look the same'}
            </span>
            <button onClick={() => onKeepNewest(g)} className="ml-auto rounded-lg border border-line px-3 py-1 text-sm hover:bg-surface-2">
              Keep newest, trash the rest
            </button>
          </div>
          {grid(g.files)}
        </div>
      ))}
    </div>
  )
}

/** Pick an album for the selected photos, or make a new one. */
export function AlbumPicker({
  count,
  onPick,
  onCreate,
  onClose,
}: {
  count: number
  onPick: (a: Album) => void
  onCreate: (name: string) => void
  onClose: () => void
}) {
  const [albums, setAlbums] = useState<Album[] | null>(null)
  const [name, setName] = useState('')
  useEffect(() => {
    api.albums().then(setAlbums, () => setAlbums([]))
  }, [])
  return (
    <Modal title={`Add ${count} ${count === 1 ? 'item' : 'items'} to an album`} onClose={onClose}>
      <form
        className="mb-3 flex gap-2"
        onSubmit={(e) => {
          e.preventDefault()
          if (name.trim()) onCreate(name.trim())
        }}
      >
        <input
          value={name}
          onChange={(e) => setName(e.target.value)}
          placeholder="New album name"
          aria-label="New album name"
          maxLength={200}
          className="min-w-0 flex-1 rounded-lg border border-line bg-surface-2 px-3 py-1.5 text-sm outline-none focus:border-accent"
        />
        <button
          type="submit"
          disabled={!name.trim()}
          className="flex items-center gap-1.5 rounded-lg bg-accent px-3 py-1.5 text-sm font-medium text-on-accent hover:bg-accent-hover disabled:opacity-50"
        >
          <ImagePlus size={16} aria-hidden /> Create
        </button>
      </form>
      <div role="listbox" aria-label="Albums" className="max-h-64 overflow-y-auto rounded-lg border border-line">
        {albums === null ? (
          <p className="px-3 py-2 text-sm text-fg-2">Loading…</p>
        ) : albums.length === 0 ? (
          <p className="px-3 py-2 text-sm text-fg-2">No albums yet. Name one above.</p>
        ) : (
          albums.map((a) => (
            <button
              key={a.id}
              role="option"
              aria-selected={false}
              onClick={() => onPick(a)}
              className="flex w-full items-center gap-3 px-3 py-2 text-left text-sm hover:bg-surface-2"
            >
              <span className="flex size-8 shrink-0 items-center justify-center overflow-hidden rounded-md bg-surface-2 text-fg-2">
                {a.cover ? <img src={api.thumbnailUrl(a.cover)} alt="" className="size-full object-cover" /> : <Images size={16} aria-hidden />}
              </span>
              <span className="min-w-0 flex-1 truncate">{a.name}</span>
              <span className="text-xs text-fg-2">{a.count}</span>
            </button>
          ))
        )}
      </div>
    </Modal>
  )
}
