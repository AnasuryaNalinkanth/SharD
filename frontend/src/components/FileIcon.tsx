import { File, FileArchive, FileAudio, FileText, FileVideo, Folder, Image } from 'lucide-react'
import type { FileKind } from '../api'
import { useRetro } from './RetroFrame'
import { RetroIcon } from './RetroIcons'

const ICONS = {
  image: Image,
  video: FileVideo,
  audio: FileAudio,
  document: FileText,
  archive: FileArchive,
  file: File,
} as const

export function FileIcon({ kind, size = 20 }: { kind: FileKind; size?: number }) {
  const retro = useRetro()
  // period icons read best a little larger than the line icons
  if (retro) return <RetroIcon name={kind in ICONS ? kind : 'file'} size={size >= 30 ? Math.round(size * 1.35) : size} />
  const Icon = ICONS[kind] ?? File
  return <Icon size={size} strokeWidth={1.6} aria-hidden />
}

export function FolderIcon({ size = 18 }: { size?: number }) {
  return useRetro() ? <RetroIcon name="folder" size={size} /> : <Folder size={size} strokeWidth={1.7} className="shrink-0 text-fg-2" aria-hidden />
}
