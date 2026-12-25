import { ChevronDown, ChevronRight, Eye, Fingerprint, HardDriveDownload, KeyRound, Link2, LoaderCircle, Lock, Trash2, TriangleAlert, UserRound, X } from 'lucide-react'
import { useCallback, useEffect, useState } from 'react'
import { formatBytes, sharing, type Contact, type FileKind, type FolderInfo, type Job, type ReceivedLink, type Share, type ShareOptions } from '../api'
import { MENU_CLICK } from '../platform'
import { FileIcon } from './FileIcon'
import { Modal } from './Dialogs'
import { ask } from './Ask'
import { btn, CopyButton, DAY, daysLeft, primary, when } from './LinkBits'
import { QUICKSHARDS } from '../menus'
import { QuickShards } from './QuickShards'
import { RISK_NAME, riskOf } from '../risk'
import { SharedByLine } from './SharedByLine'

function kindOf(mime: string): FileKind {
  const major = mime.split('/')[0]
  if (major === 'image' || major === 'video' || major === 'audio') return major
  if (mime === 'application/pdf' || major === 'text') return 'document'
  return 'file'
}

const EXPIRY_CHOICES = [1, 3, 7, 14, 30]

function inDays(days: number) {
  return when(Date.now() / 1000 + days * DAY)
}

type Who = 'anyone' | 'password' | 'person'

/** Shown after "Share link": who can open it, how long it lasts, then the link. */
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
  onCreate: (days: number, opts: ShareOptions) => void
  onClose: () => void
}) {
  const [days, setDays] = useState(30)
  const [who, setWho] = useState<Who>('anyone')
  const [password, setPassword] = useState('')
  const [contacts, setContacts] = useState<Contact[]>([])
  const [to, setTo] = useState('')
  useEffect(() => {
    sharing.contacts().then((c) => {
      setContacts(c)
      if (c.length) setTo(c[0].id)
    }, () => undefined)
  }, [])
  const pasted = to.trim()
  const ready = who === 'anyone' || (who === 'password' ? password.length >= 8 : pasted.startsWith('shard://id/'))
  const choice = (w: Who, label: string, Icon: typeof Lock) => (
    <label
      className={`flex cursor-pointer items-center gap-2 rounded-lg border px-2.5 py-1.5 ${
        who === w ? 'border-accent bg-accent-soft text-accent' : 'border-line hover:bg-surface-2'
      }`}
    >
      <input type="radio" name="who" checked={who === w} onChange={() => setWho(w)} className="sr-only" />
      <Icon size={14} aria-hidden /> {label}
    </label>
  )
  return (
    <Modal title={`Share "${name}"`} onClose={onClose}>
      {share ? (
        <div className="space-y-3 text-sm">
          <p className="text-fg-2">
            {share.protection === 'password'
              ? 'People need SharD, this link and the password to open it. Send the password a different way than the link (for example, tell them).'
              : share.protection === 'person'
                ? `Only ${share.recipient || 'that person'}'s SharD can open this link, even if it is forwarded.`
                : 'Anyone with SharD and this link can open it and add it to their own SharD. Send it only to people you trust.'}{' '}
            It is revoked automatically on <span className="text-fg">{when(share.expires_at)}</span>, or earlier from Sharing.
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
            if (!busy && ready) onCreate(days, who === 'password' ? { password } : who === 'person' ? { to: pasted } : {})
          }}
        >
          <fieldset disabled={busy} className="space-y-2">
            <legend className="mb-2 text-fg-2">Who can open it</legend>
            <div className="flex flex-wrap gap-1.5">
              {choice('anyone', 'Anyone with the link', Link2)}
              {choice('password', 'Password', KeyRound)}
              {choice('person', 'One person', UserRound)}
            </div>
            {who === 'password' && (
              <input
                type="password"
                value={password}
                onChange={(e) => setPassword(e.target.value)}
                placeholder="At least 8 characters"
                aria-label="Link password"
                autoComplete="new-password"
                className="w-full rounded-lg border border-line bg-surface-2 px-3 py-1.5 outline-none focus:border-accent"
              />
            )}
            {who === 'person' && (
              <div className="space-y-1.5">
                {contacts.length > 0 && (
                  <select
                    value={contacts.some((c) => c.id === to) ? to : ''}
                    onChange={(e) => setTo(e.target.value)}
                    aria-label="Person"
                    className="w-full rounded-lg border border-line bg-surface px-2 py-1.5 outline-none focus:border-accent"
                  >
                    {contacts.map((c) => (
                      <option key={c.id} value={c.id}>
                        {c.name} ({c.fingerprint})
                      </option>
                    ))}
                    <option value="">Someone else…</option>
                  </select>
                )}
                {!contacts.some((c) => c.id === to) && (
                  <input
                    value={to}
                    onChange={(e) => setTo(e.target.value)}
                    placeholder="Paste their SharD ID (shard://id/…)"
                    aria-label="Their SharD ID"
                    className="w-full rounded-lg border border-line bg-surface-2 px-3 py-1.5 font-mono text-xs outline-none focus:border-accent"
                  />
                )}
                <p className="text-xs text-fg-2">They find their SharD ID under Sharing. Only their SharD can open this link.</p>
              </div>
            )}
          </fieldset>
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
            <button className={primary} disabled={!ready}>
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

/** Says so when a file from someone else can run code. */
function RiskTag({ name }: { name: string }) {
  const risk = riskOf(name)
  if (!risk) return null
  return (
    <span className="flex shrink-0 items-center gap-1 text-xs font-normal text-warning" title={`This is ${RISK_NAME[risk]}. Only open it if you know the sender and were expecting it.`}>
      <TriangleAlert size={12} aria-hidden /> Can run code
    </span>
  )
}

function LinkPreview({ link, index, onClose }: { link: ReceivedLink; index: number; onClose: () => void }) {
  const [failed, setFailed] = useState(false)
  const item = link.files[index] ?? { name: link.name, size: link.size, mime: link.mime }
  const src = sharing.streamUrl(link.id, index)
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
export function SharingView({
  notify,
  onSaved,
  folders,
  receiveInto,
  onReceiveOpened,
  onOpenFolder,
}: {
  notify: (text: string, error?: boolean) => void
  onSaved: (job: Job) => void
  folders: FolderInfo[]
  /** "Receive files here" was chosen on this folder */
  receiveInto: string | null
  onReceiveOpened: () => void
  onOpenFolder: (id: string) => void
}) {
  const [shares, setShares] = useState<Share[] | null>(null)
  const [received, setReceived] = useState<ReceivedLink[]>([])
  const [link, setLink] = useState('')
  const [busy, setBusy] = useState<string | null>(null)
  const [previewing, setPreviewing] = useState<{ link: ReceivedLink; index: number } | null>(null)
  const [needs, setNeeds] = useState<string | null>(null) // the link asked for a password
  const [password, setPassword] = useState('')
  const [open_, setOpen] = useState<Set<string>>(new Set()) // multi-file links shown expanded
  const [me, setMe] = useState<{ id: string; fingerprint: string } | null>(null)
  const [contacts, setContacts] = useState<Contact[]>([])

  const load = useCallback(async () => {
    try {
      const [mine, got] = await Promise.all([sharing.list(), sharing.received()])
      setShares(mine)
      setReceived(got)
      sharing.me().then(setMe, () => undefined)
      sharing.contacts().then(setContacts, () => undefined)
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

  const open = async () => {
    setBusy('open')
    try {
      const item = await sharing.open(link, needs === 'password' ? password : undefined)
      setLink('')
      setPassword('')
      setNeeds(null)
      if (item.count === 1) setPreviewing({ link: item, index: 0 })
      else setOpen((o) => new Set(o).add(item.id))
    } catch (e) {
      const err = e as Error & { needs?: string }
      if (err.needs === 'password') setNeeds('password')
      notify(err.message, true)
    } finally {
      setBusy(null)
      void load()
    }
  }

  const saveCopy = (r: ReceivedLink, index?: number) =>
    void act(`save-${r.id}-${index ?? 'all'}`, async () => {
      const res = await sharing.save(r.id, index)
      for (const job of 'jobs' in res ? res.jobs : [res]) onSaved(job)
    }, index === undefined && r.count > 1 ? `Adding the ${r.count} files of "${r.name}" to a new folder in your SharD (see Transfers)` : `Adding to your SharD (see Transfers)`)

  return (
    <div className="mx-auto max-w-3xl space-y-8">
      {QUICKSHARDS && <QuickShards notify={notify} folders={folders} into={receiveInto} onIntoOpened={onReceiveOpened} onOpenFolder={onOpenFolder} />}

      <section className="space-y-2">
        <h2 className="font-semibold">Open a share link</h2>
        <form
          className="flex gap-2"
          onSubmit={(e) => {
            e.preventDefault()
            if (link.trim()) void open()
          }}
        >
          <input
            value={link}
            onChange={(e) => {
              setLink(e.target.value)
              setNeeds(null)
            }}
            placeholder="Paste a shard://link/… someone sent you"
            aria-label="Share link to open"
            className="min-w-0 flex-1 rounded-lg border border-line bg-surface px-3 py-1.5 text-sm outline-none focus:border-accent"
          />
          {needs === 'password' && (
            <input
              type="password"
              value={password}
              onChange={(e) => setPassword(e.target.value)}
              placeholder="Password"
              aria-label="Link password"
              autoFocus
              className="w-40 rounded-lg border border-accent bg-surface px-3 py-1.5 text-sm outline-none"
            />
          )}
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
            {received.map((r) => {
              const many = r.count > 1
              const expanded = open_.has(r.id)
              return (
                <li key={r.id} className="px-3 py-2.5">
                  <div className="flex items-center gap-3">
                    <div className="flex size-10 shrink-0 items-center justify-center overflow-hidden rounded-lg bg-surface-2 text-fg-2">
                      {r.has_thumbnail ? <img src={sharing.thumbnailUrl(r.id)} alt="" className="size-full object-cover" /> : <FileIcon kind={many ? 'archive' : kindOf(r.mime)} />}
                    </div>
                    <div className="min-w-0 flex-1">
                      <div className="flex items-center gap-1.5 truncate text-sm font-medium">
                        {r.protection !== 'plain' && <Lock size={12} className="shrink-0 text-fg-2" aria-label="Protected link" />}
                        <span className="truncate">{r.name}</span>
                        {!many && <RiskTag name={r.files[0]?.name ?? r.name} />}
                      </div>
                      <div className="text-xs text-fg-2">
                        {many && `${r.count} files · `}
                        {formatBytes(r.size)}
                        {' · '}
                        <SharedByLine by={r.shared_by} className="align-bottom" />
                        {' · '}
                        {r.saved_file_id ? 'In your SharD' : r.expired ? <span className="text-danger">link ended</span> : daysLeft(r.expires_at)}
                      </div>
                    </div>
                    {!r.expired &&
                      (many ? (
                        <button className={btn} onClick={() => setOpen((o) => { const n = new Set(o); if (n.has(r.id)) n.delete(r.id); else n.add(r.id); return n })} aria-expanded={expanded}>
                          {expanded ? <ChevronDown size={14} aria-hidden /> : <ChevronRight size={14} aria-hidden />} Files
                        </button>
                      ) : (
                        <button className={btn} onClick={() => setPreviewing({ link: r, index: 0 })}>
                          <Eye size={14} aria-hidden /> Preview
                        </button>
                      ))}
                    {!r.expired && !r.saved_file_id && (
                      <button className={btn} disabled={busy !== null} onClick={() => saveCopy(r)}>
                        {busy === `save-${r.id}-all` ? <LoaderCircle size={14} className="animate-spin" aria-hidden /> : <HardDriveDownload size={14} aria-hidden />}
                        {many ? 'Add all to my SharD' : 'Add to my SharD'}
                      </button>
                    )}
                    <button className={btn} aria-label={`Remove ${r.name} from this list`} disabled={busy !== null} onClick={() => void act(`forget-${r.id}`, () => sharing.forget(r.id))}>
                      <X size={14} aria-hidden />
                    </button>
                  </div>
                  {many && expanded && !r.expired && (
                    <ul className="ml-12 mt-2 max-h-72 divide-y divide-line overflow-y-auto rounded-lg border border-line">
                      {r.files.map((f) => (
                        <li key={f.index} className="flex items-center gap-2 px-2.5 py-1.5 text-sm">
                          <span className="flex size-7 shrink-0 items-center justify-center overflow-hidden rounded bg-surface-2 text-fg-2">
                            {f.has_thumbnail ? <img src={sharing.thumbnailUrl(r.id, f.index)} alt="" loading="lazy" className="size-full object-cover" /> : <FileIcon kind={kindOf(f.mime)} size={14} />}
                          </span>
                          <span className="min-w-0 flex-1 truncate" title={f.path}>{f.path}</span>
                          <RiskTag name={f.name} />
                          <span className="text-xs text-fg-2">{formatBytes(f.size)}</span>
                          <button className={btn} aria-label={`Preview ${f.name}`} onClick={() => setPreviewing({ link: r, index: f.index })}>
                            <Eye size={14} aria-hidden />
                          </button>
                          <button className={btn} aria-label={`Add ${f.name} to my SharD`} disabled={busy !== null} onClick={() => saveCopy(r, f.index)}>
                            <HardDriveDownload size={14} aria-hidden />
                          </button>
                        </li>
                      ))}
                    </ul>
                  )}
                </li>
              )
            })}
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
          <p className="text-sm text-fg-2">No active links. {MENU_CLICK} a file and choose Share link.</p>
        ) : (
          <ul className="divide-y divide-line rounded-xl border border-line">
            {shares.map((s) => (
              <li key={s.id} className="flex items-center gap-3 px-3 py-2.5">
                <div className="min-w-0 flex-1">
                  <div className="flex items-center gap-1.5 truncate text-sm font-medium">
                    {s.protection !== 'plain' && <Lock size={12} className="shrink-0 text-fg-2" aria-label="Protected link" />}
                    {s.name}
                  </div>
                  <div className="text-xs text-fg-2">
                    {s.count > 1 && `${s.count} files · `}
                    {formatBytes(s.size)} · {s.protection === 'password' ? 'password · ' : s.protection === 'person' ? `only ${s.recipient || 'one person'} · ` : ''}
                    made {when(s.created_at)} · {daysLeft(s.expires_at)} (until {when(s.expires_at)})
                  </div>
                </div>
                <CopyButton text={s.link} />
                <button
                  className={`${btn} text-danger`}
                  disabled={busy !== null}
                  onClick={async () => {
                    if (await ask(`Revoke the link for "${s.name}"? It stops working for everyone right away.`, 'Revoke', true))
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

      <section className="space-y-2">
        <h2 className="font-semibold">Your SharD ID</h2>
        <p className="text-xs text-fg-2">
          Give this to people who want to send you a link only you can open. It holds no secret. It comes from your
          recovery key, so links sent to it also open on a new PC once you add that key there.
        </p>
        {me && (
          <div className="flex flex-wrap items-center gap-2">
            <input readOnly value={me.id} onFocus={(e) => e.currentTarget.select()} aria-label="Your SharD ID" className="min-w-0 flex-1 rounded-lg border border-line bg-surface-2 px-2 py-1.5 font-mono text-xs" />
            <CopyButton text={me.id} label="Copy ID" />
            <span className="flex items-center gap-1 text-xs text-fg-2" title="Compare this with the other person to be sure the ID is yours">
              <Fingerprint size={14} aria-hidden /> {me.fingerprint}
            </span>
          </div>
        )}
        {contacts.length > 0 && (
          <>
            <h3 className="pt-2 text-sm font-medium">People you share with</h3>
            <ul className="divide-y divide-line rounded-xl border border-line">
              {contacts.map((c) => (
                <li key={c.id} className="flex items-center gap-3 px-3 py-2 text-sm">
                  <UserRound size={16} className="text-fg-2" aria-hidden />
                  <span className="flex-1">{c.name}</span>
                  <span className="font-mono text-xs text-fg-2">{c.fingerprint}</span>
                  <button className={btn} aria-label={`Forget ${c.name}`} onClick={() => void act(`contact-${c.id}`, () => sharing.removeContact(c.id))}>
                    <X size={14} aria-hidden />
                  </button>
                </li>
              ))}
            </ul>
          </>
        )}
      </section>

      {previewing && <LinkPreview link={previewing.link} index={previewing.index} onClose={() => setPreviewing(null)} />}
    </div>
  )
}
