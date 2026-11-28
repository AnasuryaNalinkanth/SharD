import type { FileInfo } from './api'

/** The date a photo belongs to: when it was taken if known, else uploaded. */
export const photoDate = (f: FileInfo) => f.taken_at ?? f.created_at

function monthId(iso: string) {
  const d = new Date(iso)
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}`
}

export interface Month {
  id: string
  label: string
  /** the month alone, e.g. "November" */
  name: string
  year: number
  files: FileInfo[]
}

/** Newest first, one group per month of the date taken. */
export function byMonth(files: FileInfo[]): Month[] {
  const sorted = [...files].sort((a, b) => photoDate(b).localeCompare(photoDate(a)))
  const out: Month[] = []
  for (const f of sorted) {
    const id = monthId(photoDate(f))
    let m = out[out.length - 1]
    if (!m || m.id !== id) {
      const d = new Date(photoDate(f))
      m = {
        id,
        label: d.toLocaleDateString(undefined, { year: 'numeric', month: 'long' }),
        name: d.toLocaleDateString(undefined, { month: 'long' }),
        year: d.getFullYear(),
        files: [],
      }
      out.push(m)
    }
    m.files.push(f)
  }
  return out
}

