import { CloudDownload, CloudUpload, FolderSync, KeyRound, Link2, LogIn, RefreshCw, Search, ShieldCheck, Trash2, type LucideIcon } from 'lucide-react'
import { useCallback, useEffect, useMemo, useState } from 'react'
import { security, type ActivityCategory, type ActivityEntry } from '../api'
import { PC } from '../platform'

const CATEGORIES: { id: ActivityCategory; label: string }[] = [
  { id: 'files', label: 'Files' },
  { id: 'sharing', label: 'Sharing' },
  { id: 'security', label: 'Security' },
  { id: 'account', label: 'Sign-in and bot' },
  { id: 'sync', label: 'Folder sync' },
  { id: 'app', label: 'Updates' },
]

const RANGES = [
  { id: '', label: 'Any time' },
  { id: '1', label: 'Today' },
  { id: '7', label: 'Past 7 days' },
  { id: '30', label: 'Past 30 days' },
]

function iconFor(e: ActivityEntry): LucideIcon {
  if (e.type === 'upload' || e.type === 'link_saved') return CloudUpload
  if (e.type === 'download') return CloudDownload
  if (['trash', 'delete', 'empty_trash', 'restore'].includes(e.type)) return Trash2
  if (e.category === 'sharing') return Link2
  if (e.category === 'sync') return FolderSync
  if (e.type.startsWith('key') || e.type.startsWith('recovery') || e.type === 'files_reencrypted') return KeyRound
  if (e.category === 'security') return ShieldCheck
  if (e.category === 'account') return LogIn
  return RefreshCw
}

const localDay = (d: Date) => `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`

function dayLabel(key: string): string {
  const today = localDay(new Date())
  const y = new Date()
  y.setDate(y.getDate() - 1)
  if (key === today) return 'Today'
  if (key === localDay(y)) return 'Yesterday'
  const [yy, mm, dd] = key.split('-').map(Number)
  const d = new Date(yy, mm - 1, dd)
  return d.toLocaleDateString(undefined, {
    weekday: 'long',
    month: 'long',
    day: 'numeric',
    ...(yy !== new Date().getFullYear() ? { year: 'numeric' } : {}),
  })
}

/** Security > Activity: what happened in this library, newest first, by day. */
export function ActivityView() {
  const [cats, setCats] = useState<Set<ActivityCategory>>(new Set())
  const [range, setRange] = useState('')
  const [q, setQ] = useState('')
  const [entries, setEntries] = useState<ActivityEntry[] | null>(null)
  const [more, setMore] = useState(false)
  const [unreadable, setUnreadable] = useState(0)
  const [error, setError] = useState<string | null>(null)

  const params = useMemo(() => {
    let since: string | undefined
    if (range) {
      const d = new Date()
      d.setDate(d.getDate() - (Number(range) - 1))
      since = localDay(d)
    }
    return { category: [...cats].join(','), since, q: q.trim() }
  }, [cats, range, q])

  const load = useCallback(
    async (before?: number) => {
      try {
        const page = await security.activity({ ...params, before, limit: 200 })
        setEntries((cur) => (before && cur ? [...cur, ...page.entries] : page.entries))
        setMore(page.more)
        setUnreadable(page.unreadable)
        setError(null)
      } catch (e) {
        setError((e as Error).message)
      }
    },
    [params],
  )

  useEffect(() => {
    const t = window.setTimeout(() => void load(), q ? 200 : 0)
    return () => window.clearTimeout(t)
  }, [load, q])

  const days = useMemo(() => {
    const out: { key: string; items: ActivityEntry[] }[] = []
    for (const e of entries ?? []) {
      const key = localDay(new Date(e.at * 1000))
      if (out.at(-1)?.key !== key) out.push({ key, items: [] })
      out.at(-1)!.items.push(e)
    }
    return out
  }, [entries])

  const toggle = (c: ActivityCategory) =>
    setCats((cur) => {
      const next = new Set(cur)
      if (next.has(c)) next.delete(c)
      else next.add(c)
      return next
    })

  return (
    <div className="mx-auto max-w-3xl">
      <p className="mb-5 max-w-prose text-fg-2">
        Sign-ins, uploads, downloads, deletions, share links and key changes on this library. It is kept on this {PC},
        encrypted with your key, and backed up with your file list. SharD can't see when someone opens a link you shared.
      </p>

      <div className="mb-3 flex flex-wrap items-center gap-2">
        <div role="group" aria-label="Show only" className="flex flex-wrap gap-1.5">
          {CATEGORIES.map((c) => (
            <button
              key={c.id}
              aria-pressed={cats.has(c.id)}
              onClick={() => toggle(c.id)}
              className={`rounded-full border px-3 py-1 ${
                cats.has(c.id) ? 'border-accent bg-accent-soft text-accent' : 'border-line text-fg-2 hover:text-fg'
              }`}
            >
              {c.label}
            </button>
          ))}
        </div>
      </div>
      <div className="mb-6 flex flex-wrap items-center gap-2">
        <select
          aria-label="When"
          value={range}
          onChange={(e) => setRange(e.target.value)}
          className="rounded-lg border border-line bg-surface px-2 py-1 text-fg outline-none focus:border-accent"
        >
          {RANGES.map((r) => (
            <option key={r.id} value={r.id}>
              {r.label}
            </option>
          ))}
        </select>
        <label className="flex w-48 items-center gap-2 rounded-lg border border-line bg-surface px-2.5 py-1 focus-within:border-accent">
          <Search size={14} className="text-fg-2" aria-hidden />
          <input value={q} onChange={(e) => setQ(e.target.value)} placeholder="Find a name" aria-label="Find in activity" className="w-full bg-transparent outline-none placeholder:text-fg-2" />
        </label>
      </div>

      {error ? (
        <div role="alert" className="py-10 text-center">
          <p className="text-danger">Couldn't load the activity log: {error}</p>
          <button onClick={() => void load()} className="mt-3 rounded-lg border border-line px-3 py-1.5 hover:bg-surface-2">
            Try again
          </button>
        </div>
      ) : entries === null ? (
        <div aria-hidden className="space-y-3">
          {Array.from({ length: 6 }, (_, i) => (
            <div key={i} className="skeleton h-5 rounded" style={{ width: `${70 - i * 6}%` }} />
          ))}
        </div>
      ) : entries.length === 0 ? (
        <p className="py-16 text-center text-fg-2">
          {cats.size || range || q ? 'Nothing matches these filters.' : 'Nothing has happened yet. Activity appears here as you use SharD.'}
        </p>
      ) : (
        <ol className="space-y-8">
          {days.map((d) => (
            <li key={d.key}>
              <h2 className="sticky top-0 z-[1] -mx-1 mb-2 bg-bg px-1 py-1 text-base font-semibold">{dayLabel(d.key)}</h2>
              <ul className="border-l border-line">
                {d.items.map((e) => {
                  const Icon = iconFor(e)
                  return (
                    <li key={e.id} className="relative flex gap-3 py-2 pl-5">
                      <span className="absolute -left-[9px] top-2.5 flex size-[17px] items-center justify-center rounded-full bg-bg text-fg-2">
                        <Icon size={14} strokeWidth={1.8} aria-hidden />
                      </span>
                      <span className="num w-[4.5rem] shrink-0 whitespace-nowrap pt-px text-xs text-fg-2">
                        {new Date(e.at * 1000).toLocaleTimeString(undefined, { hour: '2-digit', minute: '2-digit' })}
                      </span>
                      <span className={`min-w-0 flex-1 ${e.category === 'security' ? 'font-medium' : ''}`}>{e.text}</span>
                    </li>
                  )
                })}
              </ul>
            </li>
          ))}
        </ol>
      )}
      {more && entries && (
        <button onClick={() => void load(entries.at(-1)!.at)} className="mt-6 rounded-lg border border-line px-3 py-1.5 hover:bg-surface-2">
          Show older activity
        </button>
      )}
      {unreadable > 0 && (
        <p className="mt-6 text-xs text-fg-2">
          {unreadable} older {unreadable === 1 ? 'entry was' : 'entries were'} sealed with a key this {PC} doesn't have, so {unreadable === 1 ? "it isn't" : "they aren't"} shown.
        </p>
      )}
    </div>
  )
}
