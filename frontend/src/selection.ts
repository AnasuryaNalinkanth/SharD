import { useState, type DragEvent } from 'react'
import type { FileInfo, FolderInfo } from './api'

/** Selection keys: "f:<file id>" and "d:<folder id>". */
export const fileKey = (f: FileInfo) => `f:${f.id}`
export const folderKey = (f: FolderInfo) => `d:${f.id}`

/** Internal drags (moving items) carry this type, so they are never taken for an upload. */
export const DRAG_TYPE = 'application/x-shard-items'

export function dragKeys(e: DragEvent): string[] | null {
  if (![...e.dataTransfer.types].includes(DRAG_TYPE)) return null
  try {
    return JSON.parse(e.dataTransfer.getData(DRAG_TYPE)) as string[]
  } catch {
    return []
  }
}

/** Something that accepts dropped items (a folder card, a breadcrumb, Drive). */
export function useDropTarget(onDrop?: (keys: string[]) => void) {
  const [over, setOver] = useState(false)
  if (!onDrop) return { over: false, props: {} }
  return {
    over,
    props: {
      onDragOver: (e: DragEvent) => {
        if (![...e.dataTransfer.types].includes(DRAG_TYPE)) return
        e.preventDefault()
        e.dataTransfer.dropEffect = 'move'
        setOver(true)
      },
      onDragLeave: () => setOver(false),
      onDrop: (e: DragEvent) => {
        const keys = dragKeys(e)
        setOver(false)
        if (!keys) return
        e.preventDefault()
        e.stopPropagation()
        onDrop(keys)
      },
    },
  }
}

