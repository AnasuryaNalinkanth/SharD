import { File, FileArchive, FileAudio, FileText, FileVideo, Image } from 'lucide-react'
import type { FileKind } from '../api'

const ICONS = {
  image: Image,
  video: FileVideo,
  audio: FileAudio,
  document: FileText,
  archive: FileArchive,
  file: File,
} as const

export function FileIcon({ kind, size = 20 }: { kind: FileKind; size?: number }) {
  const Icon = ICONS[kind] ?? File
  return <Icon size={size} strokeWidth={1.6} aria-hidden />
}
