import { Check, Play, Star } from 'lucide-react'
import { useEffect, useLayoutEffect, useRef, useState, type DragEvent, type MouseEvent, type ReactNode } from 'react'
import { api, formatBytes, type FileInfo, type FolderInfo } from '../api'
import { isPhone } from '../platform'
import { DRAG_TYPE, fileKey, folderKey, useDropTarget } from '../selection'
import { FileIcon, FolderIcon } from './FileIcon'
import { SharedByLine, sharedByText } from './SharedByLine'

/** Lists longer than this draw only the rows near the screen. */
const WINDOW_AT = 150
const OVERSCAN = 3
/** narrowest tile, as in the grid classes below: a phone fits three photos or two files across */
const TILE = isPhone ? { photo: 104, file: 140 } : { photo: 150, file: 168 }

function scrollParent(el: HTMLElement | null): HTMLElement | null {
  for (let p = el?.parentElement; p; p = p.parentElement) {
    const o = getComputedStyle(p).overflowY
    if (o === 'auto' || o === 'scroll') return p
  }
  return null
}

/**
 * Windowed rendering for long grids and lists: measures the width (for the
 * column count), follows the scroll position of the nearest scrolling parent,
 * and says which items to draw. No library: rows have a fixed height.
 */
function useRows(count: number, minTile: number, gap: number, caption: number, fixedRow?: number) {
  const ref = useRef<HTMLDivElement>(null)
  const [width, setWidth] = useState(0)
  const [view, setView] = useState({ top: 0, height: 900 })
  const on = count > WINDOW_AT

  useLayoutEffect(() => {
    const el = ref.current
    if (!el) return
    setWidth(el.clientWidth)
    const ro = new ResizeObserver(() => setWidth(el.clientWidth))
    ro.observe(el)
    return () => ro.disconnect()
  }, [])

  useEffect(() => {
    if (!on) return
    const el = ref.current
    const sp = scrollParent(el)
    if (!el || !sp) return
    const update = () => {
      const offset = el.getBoundingClientRect().top - sp.getBoundingClientRect().top + sp.scrollTop
      setView({ top: sp.scrollTop - offset, height: sp.clientHeight })
    }
    update()
    sp.addEventListener('scroll', update, { passive: true })
    window.addEventListener('resize', update)
    return () => {
      sp.removeEventListener('scroll', update)
      window.removeEventListener('resize', update)
    }
  }, [on, count])

  const cols = fixedRow ? 1 : Math.max(1, Math.floor((width + gap) / (minTile + gap)))
  const tile = fixedRow ? 0 : (width - gap * (cols - 1)) / cols
  const rowH = fixedRow ?? tile + caption + gap
  const rows = Math.ceil(count / cols)
  if (!on || !width) return { ref, on: false, first: 0, last: count, pad: 0, height: 0 }
  const firstRow = Math.max(0, Math.floor(view.top / rowH) - OVERSCAN)
  const lastRow = Math.min(rows, Math.ceil((view.top + view.height) / rowH) + OVERSCAN)
  return { ref, on: true, first: firstRow * cols, last: Math.min(count, lastRow * cols), pad: firstRow * rowH, height: rows * rowH }
}

function Windowed({ rows, className, children }: { rows: ReturnType<typeof useRows>; className: string; children: ReactNode }) {
  return (
    <div ref={rows.ref} style={rows.on ? { height: rows.height, overflowAnchor: 'none' } : undefined}>
      <div role="list" className={className} style={rows.on ? { transform: `translateY(${rows.pad}px)` } : undefined}>
        {children}
      </div>
    </div>
  )
}

interface Props {
  files: FileInfo[]
  layout: 'grid' | 'list'
  /** Photos: pictures edge to edge, without names under them */
  mosaic?: boolean
  onOpen: (f: FileInfo) => void
  onMenu: (f: FileInfo, x: number, y: number) => void
  folders?: FolderInfo[]
  onOpenFolder?: (f: FolderInfo) => void
  onFolderMenu?: (f: FolderInfo, x: number, y: number) => void
  /** search results and the trash: say which folder each item is in */
  showPath?: boolean
  selected?: Set<string>
  /** a click with Ctrl/Shift, or on the check mark; ``ordered`` is every key in view order */
  onSelect?: (key: string, e: MouseEvent, ordered: string[]) => void
  /** items dragged onto a folder */
  onDropInto?: (folderId: string, keys: string[]) => void
  /** what a drag of ``key`` carries (the whole selection when it is selected) */
  dragFor?: (key: string) => string[]
}

function menuFrom<T>(e: MouseEvent, item: T, onMenu: (item: T, x: number, y: number) => void) {
  e.preventDefault()
  const rect = (e.currentTarget as HTMLElement).getBoundingClientRect()
  // keyboard-triggered context menus report 0,0
  const x = e.clientX || rect.left + 24
  const y = e.clientY || rect.top + 24
  onMenu(item, x, y)
}

function where(path: string) {
  return path ? path.replaceAll('/', ' › ') : 'Drive'
}

const tip = (f: FileInfo) => (f.shared_by ? `${f.name}\n${sharedByText(f.shared_by)}` : f.name)

function parentPath(f: FolderInfo) {
  return f.path.includes('/') ? f.path.slice(0, f.path.lastIndexOf('/')) : ''
}

function Tick({ on, visible, onClick, label }: { on: boolean; visible: boolean; onClick: (e: MouseEvent) => void; label: string }) {
  return (
    <span
      role="checkbox"
      aria-checked={on}
      aria-label={label}
      tabIndex={-1}
      onClick={(e) => {
        e.stopPropagation()
        onClick(e)
      }}
      className={`flex size-5 shrink-0 items-center justify-center rounded-full border transition-opacity ${
        on ? 'border-accent bg-accent text-on-accent' : 'border-fg-2 bg-surface/80 text-transparent'
      } ${visible || on ? 'opacity-100' : 'opacity-0 group-hover:opacity-100 group-focus-visible:opacity-100 touch:pointer-events-none touch:opacity-0'}`}
    >
      <Check size={13} strokeWidth={3} aria-hidden />
    </span>
  )
}

function FolderCard({
  f,
  showPath,
  isSel,
  selecting,
  onClick,
  onTick,
  onMenu,
  onDropInto,
  drag,
}: {
  f: FolderInfo
  showPath?: boolean
  isSel: boolean
  selecting: boolean
  onClick: (e: MouseEvent) => void
  onTick: (e: MouseEvent) => void
  onMenu: (e: MouseEvent) => void
  onDropInto?: (keys: string[]) => void
  drag?: string[]
}) {
  const target = useDropTarget(onDropInto)
  return (
    <button
      role="listitem"
      onClick={onClick}
      onContextMenu={onMenu}
      title={f.path}
      draggable={!!drag}
      onDragStart={(e) => {
        if (!drag) return
        e.dataTransfer.setData(DRAG_TYPE, JSON.stringify(drag))
        e.dataTransfer.effectAllowed = 'move'
      }}
      {...target.props}
      aria-selected={isSel}
      className={`group flex items-center gap-3 rounded-lg border px-3 py-2.5 text-left transition-colors ${
        target.over || isSel ? 'border-accent bg-accent-soft' : 'border-line hover:bg-surface'
      }`}
    >
      <FolderIcon size={18} />
      <span className="min-w-0 flex-1">
        <span className="block truncate">{f.name}</span>
        {showPath && <span className="block truncate text-xs text-fg-2">{where(parentPath(f))}</span>}
      </span>
      <Tick on={isSel} visible={selecting} onClick={onTick} label={`Select ${f.name}`} />
    </button>
  )
}

export function FileGrid({
  files,
  layout,
  mosaic = false,
  onOpen,
  onMenu,
  folders = [],
  onOpenFolder,
  onFolderMenu,
  showPath,
  selected = new Set(),
  onSelect,
  onDropInto,
  dragFor,
}: Props) {
  // every row of tiles is equally high, so one shared file makes room in all
  const anyShared = files.some((f) => f.shared_by)
  const gridRows = useRows(files.length, mosaic ? TILE.photo : TILE.file, mosaic ? 3 : 12, mosaic ? 0 : anyShared ? 54 : 38)
  const listRows = useRows(files.length, 0, 0, 0, 53)
  const ordered = [...folders.map(folderKey), ...files.map(fileKey)]
  const selecting = selected.size > 0
  // with something selected, a plain click adds/removes (like Google Photos)
  const click = (key: string, open: () => void) => (e: MouseEvent) => {
    if (onSelect && (selecting || e.ctrlKey || e.metaKey || e.shiftKey)) onSelect(key, e, ordered)
    else open()
  }
  const tick = (key: string) => (e: MouseEvent) => onSelect?.(key, e, ordered)
  // touching and holding opens the menu instead
  const drag = (key: string) => (dragFor && !isPhone ? dragFor(key) : undefined)

  const folderList = folders.length > 0 && (
    <div role="list" aria-label="Folders" className="mb-6 grid grid-cols-[repeat(auto-fill,minmax(200px,1fr))] gap-2">
      {folders.map((f) => (
        <FolderCard
          key={f.id}
          f={f}
          showPath={showPath}
          isSel={selected.has(folderKey(f))}
          selecting={selecting}
          onClick={click(folderKey(f), () => onOpenFolder?.(f))}
          onTick={tick(folderKey(f))}
          onMenu={(e) => menuFrom(e, f, onFolderMenu ?? (() => undefined))}
          onDropInto={onDropInto ? (keys) => !keys.includes(folderKey(f)) && onDropInto(f.id, keys) : undefined}
          drag={drag(folderKey(f))}
        />
      ))}
    </div>
  )

  const dragProps = (key: string) => {
    const items = drag(key)
    if (!items) return {}
    return {
      draggable: true,
      onDragStart: (e: DragEvent) => {
        e.dataTransfer.setData(DRAG_TYPE, JSON.stringify(items))
        e.dataTransfer.effectAllowed = 'move'
      },
    }
  }

  if (layout === 'list') {
    return (
      <>
        {folderList}
        {files.length > 0 && (
          <Windowed rows={listRows} className="divide-y divide-line border-y border-line">
            {files.slice(listRows.first, listRows.last).map((f) => {
              const isSel = selected.has(fileKey(f))
              return (
                <button
                  key={f.id}
                  role="listitem"
                  aria-selected={isSel}
                  onClick={click(fileKey(f), () => onOpen(f))}
                  onContextMenu={(e) => menuFrom(e, f, onMenu)}
                  {...dragProps(fileKey(f))}
                  className={`group flex h-[52px] w-full items-center gap-3 px-2 text-left focus-visible:bg-surface-2 ${
                    isSel ? 'bg-accent-soft' : 'hover:bg-surface'
                  }`}
                >
                  {onSelect && <Tick on={isSel} visible={selecting} onClick={tick(fileKey(f))} label={`Select ${f.name}`} />}
                  <span className="flex size-9 shrink-0 items-center justify-center overflow-hidden rounded-md bg-surface-2 text-fg-2">
                    {f.has_thumbnail ? (
                      <img src={api.thumbnailUrl(f.id)} alt="" loading="lazy" decoding="async" draggable={false} className="size-full object-cover" />
                    ) : (
                      <FileIcon kind={f.kind} size={18} />
                    )}
                  </span>
                  <span className="min-w-0 flex-1">
                    <span className="flex items-center gap-1.5">
                      <span className="truncate">{f.name}</span>
                      {f.starred && <Star size={13} className="shrink-0 fill-warning text-warning" aria-label="Starred" />}
                    </span>
                    {(showPath || f.shared_by) && (
                      <span className="flex gap-2 text-xs text-fg-2">
                        {showPath && <span className="truncate">{where(f.path)}</span>}
                        {f.shared_by && <SharedByLine by={f.shared_by} />}
                      </span>
                    )}
                  </span>
                  <span className="num w-20 text-right text-xs text-fg-2">{formatBytes(f.size)}</span>
                  <span className="num hidden w-28 text-right text-xs text-fg-2 sm:block">
                    {new Date(f.created_at).toLocaleDateString()}
                  </span>
                </button>
              )
            })}
          </Windowed>
        )}
      </>
    )
  }

  if (mosaic) {
    return (
      <Windowed rows={gridRows} className={`grid ${isPhone ? 'grid-cols-[repeat(auto-fill,minmax(104px,1fr))]' : 'grid-cols-[repeat(auto-fill,minmax(150px,1fr))]'} gap-[3px]`}>
        {files.slice(gridRows.first, gridRows.last).map((f) => {
          const isSel = selected.has(fileKey(f))
          return (
            <button
              key={f.id}
              role="listitem"
              aria-selected={isSel}
              aria-label={tip(f)}
              title={tip(f)}
              onClick={click(fileKey(f), () => onOpen(f))}
              onContextMenu={(e) => menuFrom(e, f, onMenu)}
              {...dragProps(fileKey(f))}
              className="group relative block aspect-square overflow-hidden bg-surface-2 focus-visible:z-[1]"
            >
              {f.has_thumbnail ? (
                <img
                  src={api.thumbnailUrl(f.id)}
                  alt=""
                  loading="lazy"
                  decoding="async"
                  draggable={false}
                  className={`size-full object-cover transition-transform duration-150 ${isSel ? 'scale-[0.86] rounded-md' : 'group-hover:scale-[1.03]'}`}
                />
              ) : (
                <span className="flex size-full items-center justify-center text-fg-2">
                  <FileIcon kind={f.kind} size={32} />
                </span>
              )}
              {isSel && <span className="pointer-events-none absolute inset-0 ring-2 ring-inset ring-accent" aria-hidden />}
              {f.kind === 'video' && (
                <span className="absolute bottom-1.5 left-1.5 rounded-full bg-black/55 p-1 text-white" aria-hidden>
                  <Play size={12} fill="currentColor" />
                </span>
              )}
              {onSelect && (
                <span className="absolute left-1.5 top-1.5">
                  <Tick on={isSel} visible={selecting} onClick={tick(fileKey(f))} label={`Select ${f.name}`} />
                </span>
              )}
              {f.starred && <Star size={14} className="absolute right-1.5 top-1.5 fill-warning text-warning drop-shadow" aria-label="Favorite" />}
            </button>
          )
        })}
      </Windowed>
    )
  }

  return (
    <>
      {folderList}
      <Windowed rows={gridRows} className={`grid ${isPhone ? 'grid-cols-[repeat(auto-fill,minmax(140px,1fr))]' : 'grid-cols-[repeat(auto-fill,minmax(168px,1fr))]'} gap-3`}>
        {files.slice(gridRows.first, gridRows.last).map((f) => {
          const isSel = selected.has(fileKey(f))
          return (
            <button
              key={f.id}
              role="listitem"
              aria-selected={isSel}
              onClick={click(fileKey(f), () => onOpen(f))}
              onContextMenu={(e) => menuFrom(e, f, onMenu)}
              {...dragProps(fileKey(f))}
              title={tip(f)}
              className="group text-left"
            >
              <div
                className={`relative flex aspect-square items-center justify-center overflow-hidden rounded-lg bg-surface-2 text-fg-2 transition-[padding] ${
                  isSel ? 'p-2 ring-2 ring-accent' : 'group-hover:ring-1 group-hover:ring-fg-2/40'
                }`}
              >
                {f.has_thumbnail ? (
                  <img src={api.thumbnailUrl(f.id)} alt="" loading="lazy" decoding="async" draggable={false} className={`size-full object-cover ${isSel ? 'rounded-md' : ''}`} />
                ) : (
                  <FileIcon kind={f.kind} size={36} />
                )}
                {f.has_thumbnail && f.kind === 'video' && (
                  <span className="absolute bottom-2 left-2 rounded-full bg-black/60 p-1.5 text-white" aria-hidden>
                    <Play size={14} fill="currentColor" />
                  </span>
                )}
                {onSelect && (
                  <span className="absolute left-2 top-2">
                    <Tick on={isSel} visible={selecting} onClick={tick(fileKey(f))} label={`Select ${f.name}`} />
                  </span>
                )}
                {f.starred && (
                  <span className="absolute right-2 top-2 rounded-full bg-black/50 p-1" aria-label="Starred">
                    <Star size={12} className="fill-warning text-warning" aria-hidden />
                  </span>
                )}
              </div>
              <div className={`${anyShared ? 'h-[54px]' : 'h-[38px]'} px-0.5 pt-1.5`}>
                <div className="truncate">{f.name}</div>
                <div className={`truncate text-xs text-fg-2 ${showPath ? '' : 'num'}`}>{showPath ? where(f.path) : formatBytes(f.size)}</div>
                {f.shared_by && <SharedByLine by={f.shared_by} compact className="flex text-xs leading-4 text-fg-2" />}
              </div>
            </button>
          )
        })}
      </Windowed>
    </>
  )
}
