import { CircleCheck, Download, Eye, FileArchive, History, Link2, FolderInput, FolderOpen, Inbox, Minimize2, PencilLine, RotateCcw, ShieldCheck, Star, StarOff, Trash2, X } from 'lucide-react'
import type { FileInfo, FolderInfo } from './api'
import { isPhone } from './platform'

export type MenuAction =
  | 'open'
  | 'save'
  | 'share'
  | 'rename'
  | 'move'
  | 'check'
  | 'trash'
  | 'restore'
  | 'delete'
  | 'star'
  | 'versions'
  | 'select'
  | 'receive'
  | 'shrink'

export interface MenuItem<A extends string = MenuAction> {
  action: A
  label: string
  Icon: typeof Eye
  danger?: boolean
  /** one of a set of choices: whether it is the one in use */
  checked?: boolean
}
/** '-' is a thin line between the parts of a menu */
export type MenuItems<A extends string = MenuAction> = (MenuItem<A> | '-')[]

/** With a mouse, the check mark on each item (or Ctrl-click) starts a selection. */
const SELECT: MenuItem[] = isPhone ? [{ action: 'select', label: 'Select', Icon: CircleCheck }] : []

/** Phones have no FFmpeg to do it with. */
export const canShrink = (f: FileInfo) => !isPhone && f.kind === 'video' && !f.version_of

export function fileMenu(f: FileInfo): MenuItems {
  return [
    { action: 'open', label: 'Open', Icon: Eye },
    ...SELECT,
    { action: 'save', label: 'Download', Icon: Download },
    { action: 'share', label: 'Share link', Icon: Link2 },
    ...(canShrink(f) ? [{ action: 'shrink', label: 'Shrink video…', Icon: Minimize2 } as const] : []),
    '-',
    f.starred
      ? { action: 'star', label: 'Remove star', Icon: StarOff }
      : { action: 'star', label: 'Add star', Icon: Star },
    { action: 'rename', label: 'Rename', Icon: PencilLine },
    { action: 'move', label: 'Move to…', Icon: FolderInput },
    '-',
    { action: 'versions', label: f.versions ? `Version history (${f.versions})` : 'Version history', Icon: History },
    { action: 'check', label: 'Check integrity', Icon: ShieldCheck },
    '-',
    { action: 'trash', label: 'Move to trash', Icon: Trash2, danger: true },
  ]
}

/** QuickSharDs (people send you files through a link) is finished but switched off
    for now: this one line brings its screens back. See docs/QUICKSHARDS.md. */
export const QUICKSHARDS: boolean = false

export const FOLDER_MENU: MenuItems = [
  { action: 'open', label: 'Open', Icon: FolderOpen },
  ...SELECT,
  { action: 'save', label: 'Download as .zip', Icon: FileArchive },
  { action: 'share', label: 'Share link', Icon: Link2 },
  ...(QUICKSHARDS ? [{ action: 'receive', label: 'Receive files here', Icon: Inbox } as const] : []),
  '-',
  { action: 'rename', label: 'Rename', Icon: PencilLine },
  { action: 'move', label: 'Move to…', Icon: FolderInput },
  '-',
  { action: 'trash', label: 'Move to trash', Icon: Trash2, danger: true },
]

export const TRASH_MENU: MenuItems = [
  ...SELECT,
  { action: 'restore', label: 'Restore', Icon: RotateCcw },
  { action: 'delete', label: 'Delete forever', Icon: X, danger: true },
]

/** Folders in tree order (each folder followed by its subfolders), with depth. */
export function treeOrder(folders: FolderInfo[]): { folder: FolderInfo; depth: number }[] {
  const kids = new Map<string, FolderInfo[]>()
  for (const f of folders) kids.set(f.parent, [...(kids.get(f.parent) ?? []), f])
  const out: { folder: FolderInfo; depth: number }[] = []
  const walk = (parent: string, depth: number) => {
    for (const f of (kids.get(parent) ?? []).sort((a, b) => a.name.localeCompare(b.name))) {
      out.push({ folder: f, depth })
      walk(f.id, depth + 1)
    }
  }
  walk('', 1)
  return out
}
