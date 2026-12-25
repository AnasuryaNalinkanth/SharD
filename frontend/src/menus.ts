import { CircleCheck, Download, Eye, FileArchive, History, Link2, FolderInput, FolderOpen, PencilLine, RotateCcw, ShieldCheck, Star, StarOff, Trash2, X } from 'lucide-react'
import type { FileInfo, FolderInfo } from './api'
import { isAndroid } from './platform'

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

export interface MenuItem {
  action: MenuAction
  label: string
  Icon: typeof Eye
  danger?: boolean
}

/** With a mouse, the check mark on each item (or Ctrl-click) starts a selection. */
const SELECT: MenuItem[] = isAndroid ? [{ action: 'select', label: 'Select', Icon: CircleCheck }] : []

export function fileMenu(f: FileInfo): MenuItem[] {
  return [
    { action: 'open', label: 'Open', Icon: Eye },
    ...SELECT,
    { action: 'save', label: 'Download', Icon: Download },
    { action: 'share', label: 'Share link', Icon: Link2 },
    f.starred
      ? { action: 'star', label: 'Remove star', Icon: StarOff }
      : { action: 'star', label: 'Add star', Icon: Star },
    { action: 'rename', label: 'Rename', Icon: PencilLine },
    { action: 'move', label: 'Move to…', Icon: FolderInput },
    { action: 'versions', label: f.versions ? `Version history (${f.versions})` : 'Version history', Icon: History },
    { action: 'check', label: 'Check integrity', Icon: ShieldCheck },
    { action: 'trash', label: 'Move to trash', Icon: Trash2, danger: true },
  ]
}

export const FOLDER_MENU: MenuItem[] = [
  { action: 'open', label: 'Open', Icon: FolderOpen },
  ...SELECT,
  { action: 'save', label: 'Download as .zip', Icon: FileArchive },
  { action: 'share', label: 'Share link', Icon: Link2 },
  { action: 'rename', label: 'Rename', Icon: PencilLine },
  { action: 'move', label: 'Move to…', Icon: FolderInput },
  { action: 'trash', label: 'Move to trash', Icon: Trash2, danger: true },
]

export const TRASH_MENU: MenuItem[] = [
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
