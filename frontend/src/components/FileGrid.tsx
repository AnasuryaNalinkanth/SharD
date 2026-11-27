import { Folder, Play } from 'lucide-react'
import type { MouseEvent } from 'react'
import { api, formatBytes, type FileInfo, type FolderInfo } from '../api'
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

function Folders({
  folders,
  onOpenFolder,
  onFolderMenu,
  showPath,
}: Required<Pick<Props, 'folders' | 'onOpenFolder' | 'onFolderMenu'>> & { showPath?: boolean }) {
  if (!folders.length) return null
  return (
    <div role="list" aria-label="Folders" className="mb-4 grid grid-cols-[repeat(auto-fill,minmax(200px,1fr))] gap-3">
      {folders.map((f) => (
        <button
          key={f.id}
          role="listitem"
          onClick={() => onOpenFolder(f)}
          onContextMenu={(e) => menuFrom(e, f, onFolderMenu)}
          title={f.path}
          className="flex items-center gap-3 rounded-xl border border-line bg-surface px-3.5 py-3 text-left transition-colors hover:border-accent"
        >
          <Folder size={20} strokeWidth={1.7} className="shrink-0 text-fg-2" aria-hidden />
          <span className="min-w-0">
            <span className="block truncate text-sm">{f.name}</span>
            {showPath && <span className="block truncate text-xs text-fg-2">{where(parentPath(f))}</span>}
          </span>
        </button>
      ))}
    </div>
  )
}

export function FileGrid({ files, layout, onOpen, onMenu, folders = [], onOpenFolder, onFolderMenu, showPath }: Props) {
  const folderList = (
    <Folders
      folders={folders}
      onOpenFolder={onOpenFolder ?? (() => undefined)}
      onFolderMenu={onFolderMenu ?? (() => undefined)}
      showPath={showPath}
    />
  )
  if (layout === 'list') {
    return (
      <>
        {folderList}
        {files.length > 0 && (
          <div role="list" className="divide-y divide-line rounded-xl border border-line bg-surface">
            {files.map((f) => (
              <button
                key={f.id}
                role="listitem"
                onClick={() => onOpen(f)}
                onContextMenu={(e) => menuFrom(e, f, onMenu)}
                className="flex w-full items-center gap-3 px-4 py-2.5 text-left hover:bg-surface-2 focus-visible:bg-surface-2"
              >
                <span className="flex size-9 shrink-0 items-center justify-center overflow-hidden rounded-lg bg-surface-2 text-fg-2">
                  {f.has_thumbnail ? (
                    <img src={api.thumbnailUrl(f.id)} alt="" loading="lazy" className="size-full object-cover" />
                  ) : (
                    <FileIcon kind={f.kind} size={18} />
                  )}
                </span>
                <span className="min-w-0 flex-1">
                  <span className="block truncate text-sm">{f.name}</span>
                  {showPath && <span className="block truncate text-xs text-fg-2">{where(f.path)}</span>}
                </span>
                <span className="w-24 text-right text-xs tabular-nums text-fg-2">{formatBytes(f.size)}</span>
                <span className="hidden w-28 text-right text-xs text-fg-2 sm:block">
                  {new Date(f.created_at).toLocaleDateString()}
                </span>
              </button>
            ))}
          </div>
        )}
      </>
    )
  }

  return (
    <>
      {folderList}
      <div role="list" className="grid grid-cols-[repeat(auto-fill,minmax(160px,1fr))] gap-3">
        {files.map((f) => (
          <button
            key={f.id}
            role="listitem"
            onClick={() => onOpen(f)}
            onContextMenu={(e) => menuFrom(e, f, onMenu)}
            title={f.name}
            className="group overflow-hidden rounded-xl border border-line bg-surface text-left transition-colors hover:border-accent"
          >
            <div className="relative flex aspect-square items-center justify-center bg-surface-2 text-fg-2">
              {f.has_thumbnail ? (
                <img src={api.thumbnailUrl(f.id)} alt="" loading="lazy" className="size-full object-cover" />
              ) : (
                <FileIcon kind={f.kind} size={40} />
              )}
              {f.has_thumbnail && f.kind === 'video' && (
                <span className="absolute bottom-2 left-2 rounded-full bg-black/60 p-1.5 text-white" aria-hidden>
                  <Play size={14} fill="currentColor" />
                </span>
              )}
            </div>
            <div className="px-3 py-2">
              <div className="truncate text-sm">{f.name}</div>
              <div className="truncate text-xs text-fg-2">{showPath ? where(f.path) : formatBytes(f.size)}</div>
            </div>
          </button>
        ))}
      </div>
    </>
  )
}
