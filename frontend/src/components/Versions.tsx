import { Download, Eye, RotateCcw, X } from 'lucide-react'
import { useCallback, useEffect, useState } from 'react'
import { api, formatBytes, type FileInfo } from '../api'
import { Modal } from './Dialogs'
import { ask } from './Ask'

/** Older copies of a file, kept when a file with the same name is uploaded
 * into the same folder again (up to 10). */
export function VersionDialog({
  file,
  onOpen,
  onSave,
  onChanged,
  onClose,
  notify,
}: {
  file: FileInfo
  onOpen: (f: FileInfo) => void
  onSave: (f: FileInfo) => void
  onChanged: (current: FileInfo) => void
  onClose: () => void
  notify: (text: string, error?: boolean) => void
}) {
  const [current, setCurrent] = useState(file)
  const [list, setList] = useState<FileInfo[] | null>(null)
  const [busy, setBusy] = useState(false)

  const load = useCallback(
    (id: string) =>
      api.versions(id).then(setList, (e) => {
        setList([])
        notify((e as Error).message, true)
      }),
    [notify],
  )
  useEffect(() => void load(file.id), [file.id, load])

  const act = async (fn: () => Promise<FileInfo | void>, done: string) => {
    setBusy(true)
    try {
      const r = await fn()
      const cur = r && !r.version_of ? r : current
      setCurrent(cur)
      onChanged(cur)
      await load(cur.id)
      notify(done)
    } catch (e) {
      notify((e as Error).message, true)
    } finally {
      setBusy(false)
    }
  }

  const btn = 'rounded-md p-1.5 text-fg-2 hover:bg-surface-2 hover:text-fg disabled:opacity-50'
  const row = (f: FileInfo, isCurrent: boolean) => (
    <li key={f.id} className="flex items-center gap-3 px-3 py-2">
      <div className="min-w-0 flex-1">
        <div className="text-sm">
          {new Date(f.created_at).toLocaleString()}
          {isCurrent && <span className="ml-2 rounded-full bg-accent-soft px-2 py-0.5 text-xs text-accent">Current</span>}
        </div>
        <div className="text-xs text-fg-2">{formatBytes(f.size)}</div>
      </div>
      <button className={btn} aria-label="Open" title="Open" onClick={() => onOpen(f)}>
        <Eye size={16} />
      </button>
      <button className={btn} aria-label="Download" title="Download" onClick={() => onSave(f)}>
        <Download size={16} />
      </button>
      {!isCurrent && (
        <>
          <button
            className={btn}
            disabled={busy}
            aria-label="Restore this version"
            title="Restore this version"
            onClick={() => void act(() => api.restoreVersion(f.id), 'Restored that version; the newer one is kept here')}
          >
            <RotateCcw size={16} />
          </button>
          <button
            className={`${btn} hover:text-danger`}
            disabled={busy}
            aria-label="Delete this version"
            title="Delete this version for good"
            onClick={async () => {
              if (await ask('Delete this older version for good? Its stored pieces are removed.', 'Delete version', true))
                void act(() => api.remove(f.id), 'Version deleted')
            }}
          >
            <X size={16} />
          </button>
        </>
      )}
    </li>
  )

  return (
    <Modal title={`Version history: ${current.name}`} onClose={onClose} wide>
      {list === null ? (
        <p role="status" className="py-6 text-center text-sm text-fg-2">Loading…</p>
      ) : (
        <>
          <ul className="max-h-80 divide-y divide-line overflow-y-auto rounded-lg border border-line">
            {row(current, true)}
            {list.map((v) => row(v, false))}
          </ul>
          <p className="mt-3 text-xs text-fg-2">
            {list.length === 0 ? 'No older versions yet. ' : ''}
            Uploading a file with the same name into the same folder keeps the previous copy here (the last 10).
            Older versions count toward your storage.
          </p>
        </>
      )}
      <div className="mt-4 flex justify-end">
        <button onClick={onClose} className="rounded-lg px-3.5 py-1.5 text-sm text-fg-2 hover:bg-surface-2">
          Close
        </button>
      </div>
    </Modal>
  )
}
