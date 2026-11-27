import { Check, Copy, Eye, HardDriveDownload, Link2, LoaderCircle, Trash2, X } from 'lucide-react'
import { useCallback, useEffect, useState } from 'react'
import { formatBytes, sharing, type FileKind, type Job, type ReceivedLink, type Share } from '../api'
import { FileIcon } from './FileIcon'
import { Modal } from './Dialogs'

const DAY = 86_400
const btn = 'inline-flex items-center gap-1.5 rounded-lg border border-line px-2.5 py-1 text-sm hover:bg-surface-2 disabled:opacity-50'
const primary =
  'inline-flex items-center gap-1.5 rounded-lg bg-accent px-3 py-1.5 text-sm font-medium text-on-accent hover:bg-accent-hover disabled:opacity-50'

function kindOf(mime: string): FileKind {
  const major = mime.split('/')[0]
  if (major === 'image' || major === 'video' || major === 'audio') return major
  if (mime === 'application/pdf' || major === 'text') return 'document'
  return 'file'
}

function when(seconds: number) {
  return new Date(seconds * 1000).toLocaleDateString(undefined, { day: 'numeric', month: 'short', year: 'numeric' })
}

function daysLeft(expires: number) {
  const d = Math.ceil((expires - Date.now() / 1000) / DAY)
  return d <= 0 ? 'expires today' : d === 1 ? '1 day left' : `${d} days left`
}

function CopyButton({ text }: { text: string }) {
  const [copied, setCopied] = useState(false)
  return (
    <button
      className={btn}
      onClick={() =>
        void navigator.clipboard.writeText(text).then(() => {
          setCopied(true)
          window.setTimeout(() => setCopied(false), 2000)
        })
      }
    >
      {copied ? <Check size={14} aria-hidden /> : <Copy size={14} aria-hidden />} {copied ? 'Copied' : 'Copy link'}
    </button>
  )
}

const EXPIRY_CHOICES = [1, 3, 7, 14, 30]

function inDays(days: number) {
  return when(Date.now() / 1000 + days * DAY)
}

/** Shown after "Share link" in a file's menu: pick how long it lasts, then the link. */
export function ShareDialog({
  name,
  busy,
  share,
  error,
  onCreate,
  onClose,
}: {
  name: string
  busy: boolean
  share: Share | null
  error: string | null
  onCreate: (days: number) => void
  onClose: () => void
}) {
  const [days, setDays] = useState(30)
  return (
    <Modal title={`Share "${name}"`} onClose={onClose}>
      {share ? (
        <div className="space-y-3 text-sm">
          <p className="text-fg-2">
            Anyone with SharD and this link can open the file and add it to their own SharD. Send it only to people you
            trust. It is revoked automatically on <span className="text-fg">{when(share.expires_at)}</span>, or earlier
            from Sharing.
          </p>
          <input
            readOnly
            value={share.link}
            onFocus={(e) => e.currentTarget.select()}
            aria-label="Share link"
            className="w-full rounded-lg border border-line bg-surface-2 px-2 py-1.5 font-mono text-xs text-fg"
          />
          <CopyButton text={share.link} />
        </div>
      ) : (
        <form
          className="space-y-3 text-sm"
          onSubmit={(e) => {
            e.preventDefault()
            if (!busy) onCreate(days)
          }}
        >
          <fieldset disabled={busy} className="space-y-2">
            <legend className="mb-2 text-fg-2">Link stops working after</legend>
            <div className="flex flex-wrap gap-1.5">
              {EXPIRY_CHOICES.map((d) => (
                <label
                  key={d}
                  className={`cursor-pointer rounded-lg border px-2.5 py-1 ${
                    days === d ? 'border-accent bg-accent-soft text-accent' : 'border-line hover:bg-surface-2'
                  }`}
                >
                  <input type="radio" name="expiry" value={d} checked={days === d} onChange={() => setDays(d)} className="sr-only" />
                  {d === 1 ? '1 day' : `${d} days`}
                </label>
              ))}
            </div>
            <label className="flex items-center gap-2 text-fg-2">
              Or
              <input
                type="number"
                min={1}
                max={30}
                value={days}
                onChange={(e) => setDays(Math.min(30, Math.max(1, Math.round(Number(e.target.value) || 1))))}
                aria-label="Days until the link stops working"
                className="w-16 rounded-lg border border-line bg-surface px-2 py-1 text-fg outline-none focus:border-accent"
              />
              <span>days (up to 30)</span>
            </label>
            <p className="text-fg-2">
              Ends on <span className="text-fg">{inDays(days)}</span>.
            </p>
          </fieldset>
          {error && <p role="alert" className="text-danger">{error}</p>}
          {busy ? (
            <p role="status" className="flex items-center gap-2 text-fg-2">
              <LoaderCircle size={16} className="animate-spin" aria-hidden /> Making the link. Large files take as long as an upload.
            </p>
          ) : (
            <button className={primary}>
              <Link2 size={14} aria-hidden /> Create link
            </button>
          )}
        </form>
      )}
      <div className="mt-4 flex justify-end">
        <button className={btn} onClick={onClose}>Close</button>
      </div>
    </Modal>
  )
}

function LinkPreview({ item, onClose }: { item: ReceivedLink; onClose: () => void }) {
  const [failed, setFailed] = useState(false)
  const src = sharing.streamUrl(item.id)
  const kind = kindOf(item.mime)
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => e.key === 'Escape' && onClose()
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [onClose])
  let body
  if (failed) body = <p className="rounded-xl bg-surface p-8 text-sm text-danger">This file couldn't be shown. The link may have been revoked, or the viewer can't play this format.</p>
  else if (kind === 'image') body = <img src={src} alt={item.name} onError={() => setFailed(true)} className="max-h-full max-w-full object-contain" />
  else if (kind === 'video') body = <video src={src} controls autoPlay onError={() => setFailed(true)} className="max-h-full max-w-full" />
  else if (kind === 'audio') body = <audio src={src} controls autoPlay onError={() => setFailed(true)} />
  else if (item.mime === 'application/pdf' || item.mime === 'text/plain' || item.mime === 'text/csv')
    body = <iframe src={src} title={item.name} className="h-full w-full rounded-lg bg-white" />
  else
    body = (
      <div className="flex flex-col items-center gap-3 rounded-xl bg-surface p-10 text-fg-2">
        <FileIcon kind={kind} size={56} />
        <p className="text-sm">No preview for this file type. Add it to your SharD to download it.</p>
      </div>
    )
  return (
    <div role="dialog" aria-modal="true" aria-label={item.name} className="fixed inset-0 z-50 flex flex-col bg-overlay backdrop-blur-sm">
      <div className="flex items-center gap-3 border-b border-line bg-surface px-4 py-3 text-fg">
        <span className="truncate font-medium">{item.name}</span>
        <span className="text-sm text-fg-2">{formatBytes(item.size)}</span>
        <button onClick={onClose} aria-label="Close" className="ml-auto rounded-full p-1.5 hover:bg-surface-2">
          <X size={20} aria-hidden />
        </button>
      </div>
      <div className="flex min-h-0 flex-1 items-center justify-center p-6">{body}</div>
    </div>
  )
}

/** The Sharing screen: open a link, links shared with me, links I made. */
/** ``onSaved`` gets the upload job that stores the copy, so the app can
 * follow it and refresh Drive when it finishes. */
export function SharingView({ notify, onSaved }: { notify: (text: string, error?: boolean) => void; onSaved: (job: Job) => void }) {
  const [shares, setShares] = useState<Share[] | null>(null)
  const [received, setReceived] = useState<ReceivedLink[]>([])
  const [link, setLink] = useState('')
  const [busy, setBusy] = useState<string | null>(null)
  const [previewing, setPreviewing] = useState<ReceivedLink | null>(null)

  const load = useCallback(async () => {
    try {
      const [mine, got] = await Promise.all([sharing.list(), sharing.received()])
      setShares(mine)
      setReceived(got)
    } catch (e) {
      notify((e as Error).message, true)
    }
  }, [notify])

  useEffect(() => void load(), [load])

  const act = async (key: string, fn: () => Promise<unknown>, done?: string) => {
    setBusy(key)
    try {
      await fn()
      if (done) notify(done)
    } catch (e) {
      notify((e as Error).message, true)
    } finally {
      setBusy(null)
      void load()
    }
  }

  const open = () =>
    act('open', async () => {
      const item = await sharing.open(link)
      setLink('')
      setPreviewing(item)
    })

  return (
    <div className="mx-auto max-w-3xl space-y-8">
      <section className="space-y-2">
        <h2 className="font-semibold">Open a link</h2>
        <form
          className="flex gap-2"
          onSubmit={(e) => {
            e.preventDefault()
            if (link.trim()) void open()
          }}
        >
          <input
            value={link}
            onChange={(e) => setLink(e.target.value)}
            placeholder="Paste a shard://link/… someone sent you"
            aria-label="Share link to open"
            className="min-w-0 flex-1 rounded-lg border border-line bg-surface px-3 py-1.5 text-sm outline-none focus:border-accent"
          />
          <button className={primary} disabled={!link.trim() || busy !== null}>
            {busy === 'open' ? <LoaderCircle size={14} className="animate-spin" aria-hidden /> : <Link2 size={14} aria-hidden />} Open
          </button>
        </form>
      </section>

      <section className="space-y-2">
        <h2 className="font-semibold">Shared with me</h2>
        {received.length === 0 ? (
          <p className="text-sm text-fg-2">Links you open show up here. Add a file to your SharD to keep it after the link ends.</p>
        ) : (
          <ul className="divide-y divide-line rounded-xl border border-line">
            {received.map((r) => (
              <li key={r.id} className="flex items-center gap-3 px-3 py-2.5">
                <div className="flex size-10 shrink-0 items-center justify-center overflow-hidden rounded-lg bg-surface-2 text-fg-2">
                  {r.has_thumbnail ? <img src={sharing.thumbnailUrl(r.id)} alt="" className="size-full object-cover" /> : <FileIcon kind={kindOf(r.mime)} />}
                </div>
                <div className="min-w-0 flex-1">
                  <div className="truncate text-sm font-medium">{r.name}</div>
                  <div className="text-xs text-fg-2">
                    {formatBytes(r.size)}
                    {r.from && ` · from ${r.from}`} ·{' '}
                    {r.saved_file_id ? 'In your SharD' : r.expired ? <span className="text-danger">link ended</span> : daysLeft(r.expires_at)}
                  </div>
                </div>
                {!r.expired && (
                  <button className={btn} onClick={() => setPreviewing(r)}>
                    <Eye size={14} aria-hidden /> Preview
                  </button>
                )}
                {!r.expired && !r.saved_file_id && (
                  <button
                    className={btn}
                    disabled={busy !== null}
                    onClick={() =>
                      void act(`save-${r.id}`, async () => {
                        onSaved(await sharing.save(r.id))
                      }, `Adding "${r.name}" to your SharD (see Transfers)`)
                    }
                  >
                    {busy === `save-${r.id}` ? <LoaderCircle size={14} className="animate-spin" aria-hidden /> : <HardDriveDownload size={14} aria-hidden />}
                    Add to my SharD
                  </button>
                )}
                <button className={btn} aria-label={`Remove ${r.name} from this list`} disabled={busy !== null} onClick={() => void act(`forget-${r.id}`, () => sharing.forget(r.id))}>
                  <X size={14} aria-hidden />
                </button>
              </li>
            ))}
          </ul>
        )}
      </section>

      <section className="space-y-2">
        <h2 className="font-semibold">Links you made</h2>
        <p className="text-xs text-fg-2">
          Each link is revoked automatically when its time is up (the days you chose when making it, at most 30, the next time SharD is open). Revoking stops the
          link at once; copies people already added to their own SharD stay theirs.
        </p>
        {shares === null ? (
          <p role="status" className="text-sm text-fg-2">Loading…</p>
        ) : shares.length === 0 ? (
          <p className="text-sm text-fg-2">No active links. Right-click a file and choose Share link.</p>
        ) : (
          <ul className="divide-y divide-line rounded-xl border border-line">
            {shares.map((s) => (
              <li key={s.id} className="flex items-center gap-3 px-3 py-2.5">
                <div className="min-w-0 flex-1">
                  <div className="truncate text-sm font-medium">{s.name}</div>
                  <div className="text-xs text-fg-2">
                    {formatBytes(s.size)} · made {when(s.created_at)} · {daysLeft(s.expires_at)} (until {when(s.expires_at)})
                  </div>
                </div>
                <CopyButton text={s.link} />
                <button
                  className={`${btn} text-danger`}
                  disabled={busy !== null}
                  onClick={() => {
                    if (confirm(`Revoke the link for "${s.name}"? It stops working for everyone right away.`))
                      void act(`revoke-${s.id}`, () => sharing.revoke(s.id), 'Link revoked')
                  }}
                >
                  {busy === `revoke-${s.id}` ? <LoaderCircle size={14} className="animate-spin" aria-hidden /> : <Trash2 size={14} aria-hidden />} Revoke
                </button>
              </li>
            ))}
          </ul>
        )}
      </section>

      {previewing && <LinkPreview item={previewing} onClose={() => setPreviewing(null)} />}
    </div>
  )
}
