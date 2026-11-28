import { CircleAlert, FolderPlus, FolderSync, LoaderCircle, Pause, Play, RefreshCw, X } from 'lucide-react'
import { useCallback, useEffect, useState } from 'react'
import { api, type SyncedFolder } from '../api'

const btn = 'inline-flex items-center gap-1.5 rounded-lg border border-line px-2.5 py-1 text-sm hover:bg-surface-2 disabled:opacity-50'

function ago(seconds: number | null) {
  if (!seconds) return 'not yet'
  const s = Math.max(0, Date.now() / 1000 - seconds)
  if (s < 60) return 'just now'
  if (s < 3600) return `${Math.round(s / 60)} min ago`
  return new Date(seconds * 1000).toLocaleString()
}

const WHAT = { added: 'Added', updated: 'Updated', trashed: 'Moved to trash' }

/** Folders on this PC that SharD backs up by itself (like a Drive sync client). */
export function SyncView({
  notify,
  onActivity,
  onOpenFolder,
}: {
  notify: (text: string, error?: boolean) => void
  /** new uploads were queued: the app picks the jobs up and refreshes Drive */
  onActivity: () => void
  onOpenFolder: (folderId: string) => void
}) {
  const [list, setList] = useState<SyncedFolder[] | null>(null)
  const [path, setPath] = useState('')
  const [busy, setBusy] = useState<string | null>(null)
  const [allPaused, setAllPaused] = useState(false)
  const [autostart, setAutostart] = useState<boolean | null>(null)
  const desktop = !!window.pywebview?.api?.pick_folder

  useEffect(() => {
    void window.pywebview?.api?.get_autostart?.().then(setAutostart)
  }, [])

  const load = useCallback(async () => {
    try {
      const [l, s] = await Promise.all([api.syncList(), api.syncState()])
      setList(l)
      setAllPaused(s.paused)
      if (l.some((f) => f.pending > 0)) onActivity()
    } catch (e) {
      notify((e as Error).message, true)
    }
  }, [notify, onActivity])

  useEffect(() => {
    void load()
    const t = window.setInterval(() => void load(), 3000)
    return () => window.clearInterval(t)
  }, [load])

  const act = async (key: string, fn: () => Promise<unknown>, done?: string) => {
    setBusy(key)
    try {
      await fn()
      if (done) notify(done)
      onActivity()
    } catch (e) {
      notify((e as Error).message, true)
    } finally {
      setBusy(null)
      void load()
    }
  }

  const add = async (p: string) => {
    if (!p.trim()) return
    await act('add', async () => {
      await api.syncAdd(p.trim())
      setPath('')
    }, 'Syncing that folder. The first backup starts now.')
  }

  return (
    <div className="mx-auto max-w-3xl space-y-6">
      <section className="space-y-2">
        <h2 className="font-semibold">Back up a folder from this PC</h2>
        <p className="text-sm text-fg-2">
          SharD keeps a copy of the folder in Drive and backs up changes a few seconds after you make them, as long as SharD
          is running (closing the window keeps it running in the tray, and it catches up after a restart). New files are
          uploaded, changed files become a new version, and files you delete on the PC go to the SharD trash. It only
          copies one way: changes made in SharD don't touch the folder on your PC.
        </p>
        {autostart !== null && (
          <label className="flex items-center gap-2 text-sm">
            <input
              type="checkbox"
              checked={autostart}
              onChange={(e) => void window.pywebview?.api?.set_autostart?.(e.target.checked).then(setAutostart)}
            />
            Start SharD with Windows (in the tray), so folders stay backed up
          </label>
        )}
        {allPaused && (
          <p role="status" className="flex flex-wrap items-center gap-2 rounded-lg border border-line bg-surface-2 px-3 py-2 text-sm">
            <Pause size={14} aria-hidden /> All folder sync is paused.
            <button className={btn} disabled={busy !== null} onClick={() => void act('resume-all', () => api.syncPauseAll(false), 'Folder sync resumed')}>
              <Play size={14} aria-hidden /> Resume
            </button>
          </p>
        )}
        {desktop ? (
          <button
            className="inline-flex items-center gap-2 rounded-lg bg-accent px-3.5 py-1.5 text-sm font-medium text-on-accent hover:bg-accent-hover disabled:opacity-50"
            disabled={busy !== null}
            onClick={() => void api.pickFolder().then((p) => { if (p) void add(p) })}
          >
            {busy === 'add' ? <LoaderCircle size={16} className="animate-spin" aria-hidden /> : <FolderPlus size={16} aria-hidden />}
            Choose a folder
          </button>
        ) : (
          <form
            className="flex gap-2"
            onSubmit={(e) => {
              e.preventDefault()
              void add(path)
            }}
          >
            <input
              value={path}
              onChange={(e) => setPath(e.target.value)}
              placeholder="C:\Users\you\Pictures"
              aria-label="Folder on this PC"
              className="min-w-0 flex-1 rounded-lg border border-line bg-surface px-3 py-1.5 text-sm outline-none focus:border-accent"
            />
            <button className={btn} disabled={!path.trim() || busy !== null}>
              <FolderPlus size={14} aria-hidden /> Sync
            </button>
          </form>
        )}
      </section>

      {list === null ? (
        <p role="status" className="text-sm text-fg-2">Loading…</p>
      ) : list.length === 0 ? (
        <div className="flex flex-col items-center gap-3 py-12 text-center text-fg-2">
          <FolderSync size={44} strokeWidth={1.4} aria-hidden />
          <p className="text-sm">No folders are synced yet.</p>
        </div>
      ) : (
        <ul className="space-y-3">
          {list.map((f) => (
            <li key={f.id} className="rounded-xl border border-line bg-surface p-4">
              <div className="flex flex-wrap items-center gap-2">
                <FolderSync size={20} className={f.paused ? 'text-fg-2' : 'text-accent'} aria-hidden />
                <div className="min-w-0 flex-1">
                  <button onClick={() => onOpenFolder(f.folder_id)} className="block truncate text-left font-medium hover:underline">
                    {f.name}
                  </button>
                  <div className="truncate text-xs text-fg-2" title={f.path}>{f.path}</div>
                </div>
                <button className={btn} disabled={busy !== null || f.paused} onClick={() => void act(`run-${f.id}`, () => api.syncNow(f.id))}>
                  {busy === `run-${f.id}` ? <LoaderCircle size={14} className="animate-spin" aria-hidden /> : <RefreshCw size={14} aria-hidden />} Sync now
                </button>
                <button className={btn} disabled={busy !== null} onClick={() => void act(`pause-${f.id}`, () => api.syncPause(f.id, !f.paused))}>
                  {f.paused ? <Play size={14} aria-hidden /> : <Pause size={14} aria-hidden />} {f.paused ? 'Resume' : 'Pause'}
                </button>
                <button
                  className={btn}
                  aria-label={`Stop syncing ${f.name}`}
                  disabled={busy !== null}
                  onClick={() =>
                    confirm(`Stop syncing "${f.name}"? What is already backed up stays in SharD.`) &&
                    void act(`remove-${f.id}`, () => api.syncRemove(f.id), 'Stopped syncing that folder')
                  }
                >
                  <X size={14} aria-hidden />
                </button>
              </div>
              <div className="mt-2 text-xs text-fg-2">
                {f.paused || allPaused ? 'Paused' : f.pending ? `Uploading ${f.pending} ${f.pending === 1 ? 'file' : 'files'} (see Transfers)` : 'Up to date'} ·{' '}
                {f.files} {f.files === 1 ? 'file' : 'files'} · last checked {ago(f.last_scan_at)}
              </div>
              {f.error && (
                <p role="alert" className="mt-2 flex items-start gap-1.5 text-sm text-danger">
                  <CircleAlert size={16} className="mt-0.5 shrink-0" aria-hidden /> {f.error}
                </p>
              )}
              {f.events.length > 0 && (
                <ul className="mt-3 max-h-40 space-y-0.5 overflow-y-auto border-t border-line pt-2 text-xs">
                  {f.events.map((e, i) => (
                    <li key={i} className="flex gap-2">
                      <span className="w-28 shrink-0 text-fg-2">{WHAT[e.what]}</span>
                      <span className="min-w-0 flex-1 truncate">{e.name}</span>
                      <span className="shrink-0 text-fg-2">{ago(e.at)}</span>
                    </li>
                  ))}
                </ul>
              )}
            </li>
          ))}
        </ul>
      )}
    </div>
  )
}
