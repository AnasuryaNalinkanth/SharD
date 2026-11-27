import { Check, Folder, Play, Star } from 'lucide-react'
import type { DragEvent, MouseEvent } from 'react'
import { api, formatBytes, type FileInfo, type FolderInfo } from '../api'
import { DRAG_TYPE, fileKey, folderKey, useDropTarget } from '../selection'
import { FileIcon } from './FileIcon'

interface Props {
  files: FileInfo[]
  layout: 'grid' | 'list'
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
      } ${visible || on ? 'opacity-100' : 'opacity-0 group-hover:opacity-100 group-focus-visible:opacity-100'}`}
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
      className={`group flex items-center gap-3 rounded-xl border px-3.5 py-3 text-left transition-colors ${
        target.over ? 'border-accent bg-accent-soft' : isSel ? 'border-accent bg-accent-soft' : 'border-line bg-surface hover:border-accent'
      }`}
    >
      <Folder size={20} strokeWidth={1.7} className="shrink-0 text-fg-2" aria-hidden />
      <span className="min-w-0 flex-1">
        <span className="block truncate text-sm">{f.name}</span>
        {showPath && <span className="block truncate text-xs text-fg-2">{where(parentPath(f))}</span>}
      </span>
      <Tick on={isSel} visible={selecting} onClick={onTick} label={`Select ${f.name}`} />
    </button>
  )
}

export function FileGrid({
  files,
  layout,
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
  const ordered = [...folders.map(folderKey), ...files.map(fileKey)]
  const selecting = selected.size > 0
  // with something selected, a plain click adds/removes (like Google Photos)
  const click = (key: string, open: () => void) => (e: MouseEvent) => {
    if (onSelect && (selecting || e.ctrlKey || e.metaKey || e.shiftKey)) onSelect(key, e, ordered)
    else open()
  }
  const tick = (key: string) => (e: MouseEvent) => onSelect?.(key, e, ordered)
  const drag = (key: string) => (dragFor ? dragFor(key) : undefined)

  const folderList = folders.length > 0 && (
    <div role="list" aria-label="Folders" className="mb-4 grid grid-cols-[repeat(auto-fill,minmax(200px,1fr))] gap-3">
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
          <div role="list" className="divide-y divide-line rounded-xl border border-line bg-surface">
            {files.map((f) => {
              const isSel = selected.has(fileKey(f))
              return (
                <button
                  key={f.id}
                  role="listitem"
                  aria-selected={isSel}
                  onClick={click(fileKey(f), () => onOpen(f))}
                  onContextMenu={(e) => menuFrom(e, f, onMenu)}
                  {...dragProps(fileKey(f))}
                  className={`group flex w-full items-center gap-3 px-4 py-2.5 text-left focus-visible:bg-surface-2 ${
                    isSel ? 'bg-accent-soft' : 'hover:bg-surface-2'
                  }`}
                >
                  {onSelect && <Tick on={isSel} visible={selecting} onClick={tick(fileKey(f))} label={`Select ${f.name}`} />}
                  <span className="flex size-9 shrink-0 items-center justify-center overflow-hidden rounded-lg bg-surface-2 text-fg-2">
                    {f.has_thumbnail ? (
                      <img src={api.thumbnailUrl(f.id)} alt="" loading="lazy" draggable={false} className="size-full object-cover" />
                    ) : (
                      <FileIcon kind={f.kind} size={18} />
                    )}
                  </span>
                  <span className="min-w-0 flex-1">
                    <span className="flex items-center gap-1.5">
                      <span className="truncate text-sm">{f.name}</span>
                      {f.starred && <Star size={13} className="shrink-0 fill-warning text-warning" aria-label="Starred" />}
                    </span>
                    {showPath && <span className="block truncate text-xs text-fg-2">{where(f.path)}</span>}
                  </span>
                  <span className="w-24 text-right text-xs tabular-nums text-fg-2">{formatBytes(f.size)}</span>
                  <span className="hidden w-28 text-right text-xs text-fg-2 sm:block">
                    {new Date(f.created_at).toLocaleDateString()}
                  </span>
                </button>
              )
            })}
          </div>
        )}
      </>
    )
  }

  return (
    <>
      {folderList}
      <div role="list" className="grid grid-cols-[repeat(auto-fill,minmax(160px,1fr))] gap-3">
        {files.map((f) => {
          const isSel = selected.has(fileKey(f))
          return (
            <button
              key={f.id}
              role="listitem"
              aria-selected={isSel}
              onClick={click(fileKey(f), () => onOpen(f))}
              onContextMenu={(e) => menuFrom(e, f, onMenu)}
              {...dragProps(fileKey(f))}
              title={f.name}
              className={`group overflow-hidden rounded-xl border text-left transition-colors ${
                isSel ? 'border-accent bg-accent-soft' : 'border-line bg-surface hover:border-accent'
              }`}
            >
              <div className={`relative flex aspect-square items-center justify-center bg-surface-2 text-fg-2 transition-[padding] ${isSel ? 'p-2' : ''}`}>
                {f.has_thumbnail ? (
                  <img src={api.thumbnailUrl(f.id)} alt="" loading="lazy" draggable={false} className={`size-full object-cover ${isSel ? 'rounded-lg' : ''}`} />
                ) : (
                  <FileIcon kind={f.kind} size={40} />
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
              <div className="px-3 py-2">
                <div className="truncate text-sm">{f.name}</div>
                <div className="truncate text-xs text-fg-2">{showPath ? where(f.path) : formatBytes(f.size)}</div>
              </div>
            </button>
          )
        })}
      </div>
    </>
  )
}
