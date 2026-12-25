import { FolderOpen, Inbox, KeyRound, LoaderCircle, Lock, Power, RefreshCw, TriangleAlert } from 'lucide-react'
import { useCallback, useEffect, useRef, useState } from 'react'
import { formatBytes, receive, type FolderInfo, type ReceiveLink, type ReceiveState } from '../api'
import { QUICKSHARDS } from '../menus'
import { treeOrder } from '../menus'
import { ask } from './Ask'
import { Modal } from './Dialogs'
import { SharedByLine } from './SharedByLine'
import { btn, CopyButton, daysLeft, primary, when } from './LinkBits'

/** What the feature is called; the backend has its own copy (receive.rs). */
const NAME = 'QuickSharDs'
const GB = 1_000_000_000
const DAYS = [1, 3, 7, 14, 30]
const LIMITS = [1, 5, 20, 100, 0]
const field = 'w-full rounded-lg border border-line bg-surface-2 px-3 py-1.5 outline-none focus:border-accent'

type Notify = (text: string, error?: boolean) => void

/** Says so when files came in, whatever screen is open. */
export function useReceiveNews(notify: Notify, onFiles: () => void) {
  const seen = useRef<Map<string, number> | null>(null)
  useEffect(() => {
    if (!QUICKSHARDS) return
    const look = async () => {
      const { links } = await receive.list()
      const before = seen.current
      seen.current = new Map(links.map((l) => [l.id, l.count]))
      if (!before) return
      for (const l of links) {
        const n = l.count - (before.get(l.id) ?? 0)
        if (n <= 0) continue
        notify(n === 1 && l.items[0] ? `Received ${l.items.find((i) => !i.problem)?.name ?? 'a file'} in "${l.title}"` : `Received ${n} files in "${l.title}"`)
        onFiles()
      }
    }
    const quiet = () => void look().catch(() => undefined)
    quiet()
    const t = window.setInterval(quiet, 10_000)
    return () => window.clearInterval(t)
  }, [notify, onFiles])
}

function Choices({ legend, name, options, value, onChange }: { legend: string; name: string; options: { value: number; label: string }[]; value: number; onChange: (v: number) => void }) {
  return (
    <fieldset>
      <legend className="mb-2 text-fg-2">{legend}</legend>
      <div className="flex flex-wrap gap-1.5">
        {options.map((o) => (
          <label
            key={o.value}
            className={`cursor-pointer rounded-lg border px-2.5 py-1 has-focus-visible:ring-2 has-focus-visible:ring-accent ${value === o.value ? 'border-accent bg-accent-soft text-accent' : 'border-line hover:bg-surface-2'}`}
          >
            <input type="radio" name={name} checked={value === o.value} onChange={() => onChange(o.value)} className="sr-only" />
            {o.label}
          </label>
        ))}
      </div>
    </fieldset>
  )
}

/** Name, folder, how long, how much, password; then the link. */
function CreateDialog({ folders, into, onMade, onClose }: { folders: FolderInfo[]; into: string | null; onMade: () => void; onClose: () => void }) {
  const [title, setTitle] = useState(() => folders.find((f) => f.id === into)?.name ?? '')
  const [folder, setFolder] = useState(into ?? 'new')
  const [days, setDays] = useState(7)
  const [limit, setLimit] = useState(20)
  const [locked, setLocked] = useState(false)
  const [password, setPassword] = useState('')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const [made, setMade] = useState<ReceiveLink | null>(null)
  const ready = title.trim() !== '' && (!locked || password.length >= 8)

  const create = async () => {
    setBusy(true)
    setError('')
    try {
      setMade(await receive.create({ title: title.trim(), folder_id: folder === 'new' ? undefined : folder, days, password: locked ? password : undefined, max_bytes: limit * GB }))
      onMade()
    } catch (e) {
      setError((e as Error).message)
    } finally {
      setBusy(false)
    }
  }

  if (made)
    return (
      <Modal title={`"${made.title}" is ready`} onClose={onClose}>
        <div className="space-y-3 text-sm">
          <p className="text-fg-2">
            Send this link to anyone who should give you files. It opens in their browser; they don't need SharD.
            {made.has_password && ' Tell them the password another way than the link.'} Files land in <span className="text-fg">{made.folder || 'Drive'}</span> while SharD is
            running, until <span className="text-fg">{when(made.expires_at)}</span>.
          </p>
          <input readOnly value={made.link} onFocus={(e) => e.currentTarget.select()} aria-label={`${NAME} link`} className={`${field} font-mono text-xs`} />
          <CopyButton text={made.link} />
        </div>
        <div className="mt-4 flex justify-end">
          <button className={btn} onClick={onClose}>Close</button>
        </div>
      </Modal>
    )
  return (
    <Modal title={`New ${NAME} link`} onClose={onClose}>
      <form
        className="space-y-4 text-sm"
        onSubmit={(e) => {
          e.preventDefault()
          if (ready && !busy) void create()
        }}
      >
        <label className="block space-y-1">
          <span className="text-fg-2">What are you collecting? Senders see this.</span>
          <input value={title} onChange={(e) => setTitle(e.target.value)} maxLength={80} placeholder="Trip photos" aria-label="Name" autoFocus className={field} />
        </label>
        <label className="block space-y-1">
          <span className="text-fg-2">Put the files in</span>
          <select value={folder} onChange={(e) => setFolder(e.target.value)} aria-label="Folder" className={field}>
            <option value="new">A folder named {title.trim() ? `"${title.trim()}"` : 'after it'}</option>
            <option value="">Drive (no folder)</option>
            {treeOrder(folders.filter((f) => !f.in_trash)).map(({ folder: f, depth }) => (
              <option key={f.id} value={f.id}>
                {'\u00a0\u00a0'.repeat(depth)}
                {f.name}
              </option>
            ))}
          </select>
        </label>
        <Choices legend="Open for" name="receive-days" value={days} onChange={setDays} options={DAYS.map((d) => ({ value: d, label: d === 1 ? '1 day' : `${d} days` }))} />
        <Choices legend="Take at most" name="receive-limit" value={limit} onChange={setLimit} options={LIMITS.map((g) => ({ value: g, label: g ? `${g} GB` : 'No limit' }))} />
        <div className="space-y-2">
          <label className="flex cursor-pointer items-center gap-2">
            <input type="checkbox" checked={locked} onChange={(e) => setLocked(e.target.checked)} /> <KeyRound size={14} aria-hidden /> Ask for a password
          </label>
          {locked && (
            <input type="password" value={password} onChange={(e) => setPassword(e.target.value)} placeholder="At least 8 characters" aria-label="Link password" autoComplete="new-password" className={field} />
          )}
        </div>
        {error && <p role="alert" className="text-danger">{error}</p>}
        <div className="flex justify-end gap-2">
          <button type="button" className={btn} onClick={onClose}>Cancel</button>
          <button className={primary} disabled={!ready || busy}>
            {busy && <LoaderCircle size={14} className="animate-spin" aria-hidden />} Create link
          </button>
        </div>
      </form>
    </Modal>
  )
}

/** The QuickSharDs part of the Sharing screen. */
export function QuickShards({
  notify,
  folders,
  into,
  onIntoOpened,
  onOpenFolder,
}: {
  notify: Notify
  folders: FolderInfo[]
  /** open the dialog for this folder ("Receive files here") */
  into: string | null
  onIntoOpened: () => void
  onOpenFolder: (id: string) => void
}) {
  const [state, setState] = useState<ReceiveState | null>(null)
  const [creating, setCreating] = useState<{ into: string | null } | null>(null)
  const [busy, setBusy] = useState<string | null>(null)

  const load = useCallback(() => receive.list().then(setState, () => undefined), [])
  useEffect(() => {
    void load()
    const t = window.setInterval(() => void load(), 3000)
    return () => window.clearInterval(t)
  }, [load])
  useEffect(() => {
    if (into === null) return
    setCreating({ into })
    onIntoOpened()
  }, [into, onIntoOpened])

  const act = async (key: string, fn: () => Promise<unknown>) => {
    setBusy(key)
    try {
      await fn()
    } catch (e) {
      notify((e as Error).message, true)
    } finally {
      setBusy(null)
      void load()
    }
  }

  const turnOff = async (l: ReceiveLink) => {
    if (!(await ask(`Turn off "${l.title}"? Nobody can send files with this link any more. Files you already received stay in your SharD.`, 'Turn off', true))) return
    await act(`off-${l.id}`, async () => {
      try {
        await receive.close(l.id)
      } catch (e) {
        if (!(await ask(`Turn it off anyway? ${(e as Error).message}. Turning it off now deletes what wasn't collected.`, 'Turn off anyway', true))) return
        await receive.close(l.id, true)
      }
      notify(`"${l.title}" is turned off`)
    })
  }

  const links = state?.links ?? []
  return (
    <section className="space-y-2" aria-label={NAME}>
      <div className="flex flex-wrap items-center gap-2">
        <h2 className="mr-auto font-semibold">{NAME}</h2>
        {links.length > 0 && (
          <button className={btn} disabled={busy !== null} onClick={() => void act('check', async () => setState(await receive.check()))}>
            <RefreshCw size={14} aria-hidden className={busy === 'check' ? 'animate-spin' : ''} /> Check now
          </button>
        )}
        <button className={primary} onClick={() => setCreating({ into: null })}>
          <Inbox size={14} aria-hidden /> Receive files
        </button>
      </div>
      <p className="text-sm text-fg-2">
        Get files from anyone with a link. They open it in a browser and drop their files in, without needing SharD and without seeing anything you have.
      </p>
      {links.length > 0 && (
        <ul className="divide-y divide-line rounded-xl border border-line">
          {links.map((l) => (
            <li key={l.id} className="space-y-2 px-3 py-2.5">
              <div className="flex flex-wrap items-center gap-x-3 gap-y-2">
                <div className="min-w-0 flex-1 basis-52">
                  <div className="flex items-center gap-1.5 text-sm font-medium">
                    {l.has_password && <Lock size={12} className="shrink-0 text-fg-2" aria-label="Has a password" />}
                    <span className="truncate">{l.title}</span>
                  </div>
                  <div className="text-xs text-fg-2">
                    {l.count === 0 ? 'Nothing yet' : `${l.count} ${l.count === 1 ? 'file' : 'files'}, ${formatBytes(l.bytes)}`}
                    {l.max_bytes > 0 && ` of ${formatBytes(l.max_bytes)}`} · {daysLeft(l.expires_at)} (until {when(l.expires_at)})
                  </div>
                </div>
                <CopyButton text={l.link} />
                <button className={btn} onClick={() => onOpenFolder(l.folder_id)} title={l.folder || 'Drive'}>
                  <FolderOpen size={14} aria-hidden /> Open folder
                </button>
                <button className={`${btn} text-danger`} disabled={busy !== null} onClick={() => void turnOff(l)} aria-label={`Turn off ${l.title}`}>
                  {busy === `off-${l.id}` ? <LoaderCircle size={14} className="animate-spin" aria-hidden /> : <Power size={14} aria-hidden />} Turn off
                </button>
              </div>
              {l.receiving && (
                <p role="status" className="flex items-center gap-2 text-xs text-fg-2">
                  <LoaderCircle size={12} className="shrink-0 animate-spin" aria-hidden />
                  <span className="truncate">
                    Receiving {l.receiving.name}, {formatBytes(l.receiving.done)} of {formatBytes(l.receiving.size)}
                  </span>
                </p>
              )}
              {l.problem && (
                <p role="alert" className="flex items-start gap-2 text-xs text-danger">
                  <TriangleAlert size={12} className="mt-0.5 shrink-0" aria-hidden /> {l.problem}
                </p>
              )}
              {l.items.length > 0 && (
                <details className="text-xs">
                  <summary className="cursor-pointer text-fg-2 hover:text-fg">
                    What came in
                    {l.items.some((i) => i.problem) && ` (${l.items.filter((i) => i.problem).length} not taken)`}
                  </summary>
                  <ul className="mt-1.5 max-h-56 space-y-1 overflow-y-auto">
                    {l.items.map((i) => (
                      <li key={i.message_id} className="flex gap-2">
                        <span className="min-w-0 flex-1 truncate" title={i.name}>{i.name}</span>
                        <span className={i.problem ? 'text-danger' : 'text-fg-2'}>{i.problem ? `Not taken: ${i.problem}` : formatBytes(i.size)}</span>
                        <SharedByLine by={{ name: i.sender, account: false }} className="max-w-52 text-fg-2" />
                      </li>
                    ))}
                  </ul>
                </details>
              )}
            </li>
          ))}
        </ul>
      )}
      {creating && <CreateDialog folders={folders} into={creating.into} onMade={() => void load()} onClose={() => setCreating(null)} />}
    </section>
  )
}
