import { Check, ClipboardCopy, Download, Film, FolderPlus, LoaderCircle, Minimize2, Plus, Save, Share2, Square, X } from 'lucide-react'
import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from 'react'
import { api, formatBytes, formatTime, shrink, type FileInfo, type Job, type ShrinkItem, type ShrinkPlan, type ShrinkState, type ShrinkWishes } from '../api'
import { MENU_CLICK, PC, isMac, isPhone, place as shown } from '../platform'
import { Modal } from './Dialogs'
import { btn, primary } from './LinkBits'

const MB = 1_000_000

/** Where people send videos, and what fits there. */
const PLACES = [
  { id: 'discord', label: 'Discord', mb: 20 },
  { id: 'nitro', label: 'Nitro Basic', mb: 50 },
  { id: 'whatsapp', label: 'WhatsApp', mb: 64 },
  { id: 'messenger', label: 'Messenger', mb: 25 },
  { id: 'email', label: 'Email', mb: 18, why: 'Email makes attachments a third larger, so this is what fits in 25 MB' },
  { id: 'small', label: 'Small', mb: 10 },
]
const QUALITIES = [
  { id: 'high', label: 'High' },
  { id: 'medium', label: 'Medium' },
  { id: 'low', label: 'Low' },
] as const
const CODECS = { h264: 'H.264 (plays everywhere)', h265: 'H.265 (sharper, some apps show no preview)', av1: 'AV1 (sharpest, slow to make)' }
const CODEC_NAMES: Record<string, string> = { h264: 'H.264', hevc: 'H.265', av1: 'AV1', vp9: 'VP9' }
const LOOKS = { good: 'looks good', ok: 'a little soft', soft: 'clearly soft', blocky: 'will look blocky' }
const SIDES = [2160, 1440, 1080, 720, 540, 480, 360]
const RATES = [60, 30, 24, 15]

/** The choices that are remembered. */
interface Choice {
  by: 'size' | 'quality'
  place: string
  custom: string
  quality: ShrinkWishes['quality']
  codec: ShrinkWishes['codec']
  gpu: boolean
}
const FIRST: Choice = { by: 'size', place: 'discord', custom: '8', quality: 'medium', codec: 'h264', gpu: true }
function savedChoice(): Choice {
  try {
    return { ...FIRST, ...JSON.parse(localStorage.getItem('shard-shrink') ?? '{}') }
  } catch {
    return FIRST
  }
}

/** "1:23", "83" or "1:02:03.5" in seconds; null when empty, NaN when it isn't a time. */
function seconds(text: string): number | null {
  const t = text.trim().replace(',', '.')
  if (!t) return null
  return /^(\d+:){0,2}\d+(\.\d+)?$/.test(t) ? t.split(':').reduce((all, part) => all * 60 + Number(part), 0) : NaN
}

const side = (v: { width: number; height: number }) => Math.min(v.width, v.height)
const rate = (n: number) => Number(n.toFixed(2))
const smaller = (from: number, to: number) => (to < from ? `${Math.round((1 - to / from) * 100)}% smaller` : 'not smaller')

/** "1080p to 720p, 60 to 30 fps, a little soft" */
function change(s: NonNullable<ShrinkItem['source']>, p: ShrinkPlan): string {
  if (p.copy) return 'Fits already: copied as it is, without location and other tags'
  const [a, b] = [side(s), side(p)]
  return [a === b ? `${b}p` : `${a}p to ${b}p`, p.fps < s.fps - 0.01 ? `${rate(s.fps)} to ${rate(p.fps)} fps` : `${rate(p.fps)} fps`, LOOKS[p.look]].join(', ')
}

function Bar({ part }: { part: number }) {
  return (
    <div className="mt-1.5 h-1.5 overflow-hidden rounded-full bg-surface-2" role="progressbar" aria-valuenow={Math.round(part * 100)}>
      <div className="h-full bg-accent transition-[width]" style={{ width: `${Math.max(2, part * 100)}%` }} />
    </div>
  )
}

function Row({ item, plan, children, onRemove }: { item: ShrinkItem; plan?: { plan?: ShrinkPlan; error?: string }; children?: ReactNode; onRemove: () => void }) {
  const s = item.source
  const facts = s && [formatBytes(s.bytes), `${s.width}×${s.height}`, `${rate(s.fps)} fps`, formatTime(s.duration), CODEC_NAMES[s.codec] ?? s.codec, s.hdr && 'HDR', !s.audio && 'no sound'].filter(Boolean).join(' · ')
  const done = item.smaller
  const p = plan?.plan
  const busy = item.state === 'working' || (item.state === 'preparing' && item.progress > 0)
  return (
    <li className="rounded-xl border border-line bg-surface p-3">
      <div className="flex gap-3">
        <span className="flex h-14 w-24 shrink-0 items-center justify-center overflow-hidden rounded-md bg-black text-white/40">
          {item.picture ? <img src={shrink.pictureUrl(item.id)} alt="" className="size-full object-contain" /> : <Film size={22} aria-hidden />}
        </span>
        <div className="min-w-0 flex-1">
          <div className="truncate text-sm font-medium" title={item.name}>{item.name}</div>
          {facts && <div className="num truncate text-xs text-fg-2">{facts}</div>}
          {done ? (
            <div className="num text-xs text-success">
              {done.plan.copy ? formatBytes(done.bytes) : `${formatBytes(s?.bytes ?? 0)} to ${formatBytes(done.bytes)}, ${smaller(s?.bytes ?? 0, done.bytes)}`}
              <span className="text-fg-2">
                {' · '}
                {s && change(s, done.plan)}
              </span>
            </div>
          ) : item.state === 'failed' || plan?.error ? (
            <div className="text-xs text-danger">{item.state === 'failed' ? item.error : plan?.error}</div>
          ) : item.state === 'ready' ? (
            p && s && (
              <div className={`num text-xs ${p.pointless && !p.copy ? 'text-warning' : 'text-fg-2'}`}>
                {p.pointless && !p.copy ? 'This would not make it smaller. Choose a lower quality or a smaller picture.' : `${p.copy ? '' : `About ${formatBytes(p.estimate)}: `}${change(s, p)}`}
              </div>
            )
          ) : (
            <div className="num text-xs text-fg-2" role="status">
              {item.stage || 'Waiting'}
              {busy && ` · ${Math.round(item.progress * 100)}%`}
              {item.state === 'working' && item.left != null && ` · ${item.left < 60 ? `${Math.max(1, Math.round(item.left))} s` : `${Math.round(item.left / 60)} min`} left`}
            </div>
          )}
          {busy && <Bar part={item.progress} />}
        </div>
        <button onClick={onRemove} aria-label={`Remove ${item.name} from the list`} title="Remove from the list" className="self-start rounded p-1 text-fg-2 hover:bg-surface-2 hover:text-fg">
          <X size={16} />
        </button>
      </div>
      {children && <div className="mt-3 flex flex-wrap gap-2">{children}</div>}
    </li>
  )
}

/** One of a few big buttons, like a radio button. */
function Pick({ on, label, sub, title, onPick }: { on: boolean; label: string; sub?: ReactNode; title?: string; onPick: () => void }) {
  return (
    <button type="button" role="radio" aria-checked={on} title={title} onClick={onPick} className={`theme-option rounded-lg border px-2.5 py-1.5 text-left text-sm ${on ? 'border-accent font-medium ring-1 ring-accent' : 'border-line hover:bg-surface-2'}`}>
      {label}
      {sub && <span className="num block text-xs font-normal text-fg-2">{sub}</span>}
    </button>
  )
}

/**
 * Make smaller copies of videos for places with a size limit. Videos come
 * from SharD (their menu) or from this computer; FFmpeg does the work here,
 * one after another, and the originals are never changed.
 */
export function ShrinkView({ dropped, onTaken, notify, onStored, files }: { dropped: File[]; files: FileInfo[]; onTaken: () => void; notify: (t: string, error?: boolean) => void; onStored: (j: Job) => void }) {
  const [state, setState] = useState<ShrinkState | null>(null)
  const [plans, setPlans] = useState<Record<string, { plan?: ShrinkPlan; error?: string }>>({})
  const [sending, setSending] = useState<{ key: string; name: string; part: number; ctrl: AbortController }[]>([])
  const [choice, setChoice] = useState(savedChoice)
  const [height, setHeight] = useState('')
  const [fps, setFps] = useState('')
  const [sound, setSound] = useState(true)
  const [start, setStart] = useState('')
  const [end, setEnd] = useState('')
  const [chip, setChip] = useState<string | null>(null)
  const [choosing, setChoosing] = useState(false)
  const picker = useRef<HTMLInputElement>(null)
  const closeChoosing = useCallback(() => setChoosing(false), [])
  const pick = (c: Partial<Choice>) => setChoice((old) => ({ ...old, ...c }))
  useEffect(() => localStorage.setItem('shard-shrink', JSON.stringify(choice)), [choice])

  const load = useCallback(async () => {
    try {
      setState(await shrink.state())
    } catch (e) {
      notify((e as Error).message, true)
    }
  }, [notify])
  useEffect(() => void load(), [load])

  const items = useMemo(() => state?.items ?? [], [state])
  const getting = !!state?.fetching && !state.fetching.error
  const live = getting || items.some((i) => ['preparing', 'waiting', 'working'].includes(i.state))
  useEffect(() => {
    if (!live) return
    const t = window.setInterval(() => void load(), 700)
    return () => window.clearInterval(t)
  }, [live, load])

  /** Do something, show what went wrong, and look again. */
  const act = async (what: () => Promise<unknown>) => {
    try {
      await what()
    } catch (e) {
      notify((e as Error).message, true)
    }
    void load()
  }

  // videos from this computer, one after another
  const send = useCallback(
    async (files: File[]) => {
      const batch = files.map((file) => ({ file, key: crypto.randomUUID(), ctrl: new AbortController() }))
      setSending((s) => [...s, ...batch.map(({ file, key, ctrl }) => ({ key, name: file.name, part: 0, ctrl }))])
      for (const { file, key, ctrl } of batch) {
        try {
          if (!ctrl.signal.aborted) await shrink.send(file, (n) => setSending((s) => s.map((x) => (x.key === key ? { ...x, part: n / (file.size || 1) } : x))), ctrl.signal)
        } catch (e) {
          if ((e as Error).name !== 'AbortError') notify(`${file.name}: ${(e as Error).message}`, true)
        }
        setSending((s) => s.filter((x) => x.key !== key))
        void load()
      }
    },
    [load, notify],
  )
  useEffect(() => {
    if (!dropped.length) return
    onTaken()
    void send(dropped)
  }, [dropped, onTaken, send])

  const place = PLACES.find((p) => p.id === choice.place)
  const megabytes = place?.mb ?? Number(choice.custom.replace(',', '.'))
  const one = items.length === 1 && !sending.length ? items[0] : null
  const [from, to] = one ? [seconds(start), seconds(end)] : [null, null]
  const badTime = Number.isNaN(from) || Number.isNaN(to)
  const badSize = choice.by === 'size' && !(megabytes > 0)
  const codec = state?.ready && !state.codecs.includes(choice.codec) ? 'h264' : choice.codec
  const wishes = useMemo(
    (): ShrinkWishes => ({
      limit: choice.by === 'size' ? Math.round((megabytes || 0) * MB) : null,
      quality: choice.quality,
      side: height ? Number(height) : null,
      fps: fps ? Number(fps) : null,
      codec,
      sound,
      gpu: choice.gpu,
      start: badTime ? null : from,
      end: badTime ? null : to,
    }),
    [choice, megabytes, height, fps, codec, sound, from, to, badTime],
  )

  const mine = useMemo(() => files.filter((f) => f.kind === 'video' && !f.version_of), [files])
  const known = items.filter((i) => i.source).map((i) => i.id).join()
  useEffect(() => {
    if (!known) return
    let stale = false
    const t = window.setTimeout(() => {
      shrink.plan(known.split(','), wishes).then(
        (p) => !stale && setPlans(p),
        () => undefined,
      )
    }, 120)
    return () => {
      stale = true
      window.clearTimeout(t)
    }
  }, [known, wishes])

  const ready = !!state?.ready
  useEffect(() => {
    if (!ready) return
    let stale = false
    setChip(null)
    shrink.chip(codec).then(
      (c) => !stale && setChip(c.label),
      () => undefined,
    )
    return () => {
      stale = true
    }
  }, [ready, codec])

  if (!state) {
    return (
      <p role="status" className="flex items-center justify-center gap-2 py-16 text-sm text-fg-2">
        <LoaderCircle size={16} className="animate-spin" aria-hidden /> {isPhone ? 'Getting ready…' : 'Looking for FFmpeg…'}
      </p>
    )
  }

  const can = (i: ShrinkItem) => (i.state === 'preparing' || !!i.source) && !plans[i.id]?.error
  const fresh = items.filter((i) => ['preparing', 'ready', 'failed'].includes(i.state) && can(i))
  const finished = items.filter((i) => i.state === 'done')
  // when all are done, the same button makes them again with other choices
  const todo = fresh.length ? fresh : finished.filter(can)
  const again = !fresh.length && finished.length > 0
  const copy = (list: ShrinkItem[]) =>
    act(async () => {
      await shrink.copy(list.map((i) => i.id))
      notify(`Copied. Paste ${list.length > 1 ? 'them' : 'it'} into the chat with ${isMac ? 'Cmd' : 'Ctrl'}+V.`)
    })
  const highest = Math.max(0, ...items.map((i) => (i.source ? side(i.source) : 0)))
  const fastest = Math.max(0, ...items.map((i) => i.source?.fps ?? 0))
  const field = 'w-full rounded-lg border border-line bg-surface px-2 py-1.5 text-sm'

  return (
    <div className="mx-auto grid max-w-5xl grid-cols-[minmax(0,1fr)] gap-6 lg:grid-cols-[minmax(0,1fr)_21rem]">
      <section aria-label="Videos" className="space-y-3">
        <div className="flex flex-wrap items-center gap-2">
          <p className="min-w-64 flex-1 text-sm text-fg-2">Make smaller copies to send. It happens on this {PC}, nothing is uploaded, and your originals stay as they are.</p>
          {items.length > 0 && (
            <button onClick={() => picker.current?.click()} className={btn}>
              <Plus size={14} aria-hidden /> Add videos
            </button>
          )}
          {items.length > 0 && mine.length > 0 && (
            <button onClick={() => setChoosing(true)} className={btn}>
              <Film size={14} aria-hidden /> From SharD
            </button>
          )}
          {finished.length > 1 && shrink.canCopy() && (
            <button onClick={() => void copy(finished)} className={btn}>
              <ClipboardCopy size={14} aria-hidden /> Copy all {finished.length}
            </button>
          )}
        </div>
        <input
          ref={picker}
          type="file"
          accept="video/*,.mkv,.avi,.wmv,.flv,.ts,.mts,.m2ts,.gif"
          multiple
          hidden
          aria-label="Videos from this computer"
          onChange={(e) => {
            const files = [...(e.target.files ?? [])]
            e.target.value = ''
            if (files.length) void send(files)
          }}
        />
        {!items.length && !sending.length && (
          <div className="flex flex-col items-center gap-3 rounded-xl border border-dashed border-line px-4 py-14 text-center">
            <Minimize2 size={36} strokeWidth={1.4} className="text-fg-2" aria-hidden />
            <p className="font-medium">{isPhone ? 'Choose a video to shrink' : 'Drop videos here'}</p>
            <div className="flex flex-wrap justify-center gap-2">
              <button onClick={() => picker.current?.click()} className={primary}>
                <Plus size={16} aria-hidden /> Choose from this {PC}
              </button>
              {mine.length > 0 && (
                <button onClick={() => setChoosing(true)} className={btn}>
                  <Film size={14} aria-hidden /> Choose from SharD
                </button>
              )}
            </div>
            <p className="max-w-sm text-xs text-fg-2">{MENU_CLICK} a video in Drive or Photos and choose Shrink video to add it from there.</p>
          </div>
        )}
        <ul className="space-y-2">
          {items.map((i) => (
            <Row key={i.id} item={i} plan={plans[i.id]} onRemove={() => void act(() => shrink.remove(i.id))}>
              {i.state === 'waiting' || i.state === 'working' ? (
                <button onClick={() => void act(() => shrink.stop(i.id))} className={btn}>
                  <Square size={13} aria-hidden /> Stop
                </button>
              ) : i.state === 'done' && i.smaller ? (
                <>
                  {shrink.canSend() && (
                    <button onClick={() => void act(() => shrink.sendTo(i.id))} className={primary}>
                      <Share2 size={15} aria-hidden /> Share…
                    </button>
                  )}
                  {shrink.canCopy() && (
                    <button onClick={() => void copy([i])} className={primary}>
                      <ClipboardCopy size={15} aria-hidden /> Copy file
                    </button>
                  )}
                  <button
                    onClick={() =>
                      void act(async () => {
                        const at = await shrink.save(i)
                        if (at) notify(`Saved to ${shown(at)}`)
                      })
                    }
                    className={btn}
                  >
                    <Save size={14} aria-hidden /> Save…
                  </button>
                  <button disabled={i.smaller.stored} onClick={() => void act(async () => onStored(await shrink.store(i.id)))} className={btn}>
                    {i.smaller.stored ? <Check size={14} aria-hidden /> : <FolderPlus size={14} aria-hidden />} {i.smaller.stored ? 'Added to SharD' : 'Add to SharD'}
                  </button>
                </>
              ) : null}
            </Row>
          ))}
          {sending.map((f) => (
            <li key={f.key} className="rounded-xl border border-line bg-surface p-3">
              <div className="flex items-center gap-3">
                <div className="min-w-0 flex-1">
                  <div className="truncate text-sm font-medium">{f.name}</div>
                  <div className="num text-xs text-fg-2">Reading · {Math.round(f.part * 100)}%</div>
                  <Bar part={f.part} />
                </div>
                <button
                  onClick={() => {
                    f.ctrl.abort()
                    setSending((s) => s.filter((x) => x.key !== f.key))
                  }}
                  aria-label={`Don't add ${f.name}`}
                  className="rounded p-1 text-fg-2 hover:bg-surface-2 hover:text-fg"
                >
                  <X size={16} />
                </button>
              </div>
            </li>
          ))}
        </ul>
      </section>
      {choosing && (
        <Modal title="Videos in SharD" onClose={closeChoosing} wide>
          <ul className="max-h-80 overflow-y-auto rounded-lg border border-line">
            {mine.map((f) => {
              const added = items.some((i) => i.file_id === f.id)
              return (
                <li key={f.id}>
                  <button aria-label={added ? `${f.name}, added` : `Add ${f.name}`} disabled={added} onClick={() => void act(() => shrink.add([f.id]))} className="flex w-full items-center gap-2 px-3 py-2 text-left text-sm hover:bg-surface-2">
                    {added ? <Check size={16} className="shrink-0 text-success" aria-hidden /> : <Plus size={16} className="shrink-0 text-fg-2" aria-hidden />}
                    <span className="min-w-0 flex-1 truncate">{f.name}</span>
                    <span className="num text-xs text-fg-2">{formatBytes(f.size)}</span>
                  </button>
                </li>
              )
            })}
          </ul>
          <div className="mt-4 flex justify-end">
            <button onClick={closeChoosing} className={primary}>
              Done
            </button>
          </div>
        </Modal>
      )}

      <div className="space-y-4">
        {!state.ready && isPhone && <p className="rounded-xl border border-line bg-surface p-4 text-sm text-warning">{state.problem ?? 'This phone has no video encoder SharD can use.'}</p>}
        {!state.ready && !isPhone && (
          <section className="rounded-xl border border-line bg-surface p-4">
            <h2 className="font-semibold">FFmpeg is needed</h2>
            <p className="mt-1 text-xs text-fg-2">The free program that does the work, the same one YouTube import uses. SharD gets it from GitHub once and checks it.</p>
            {state.problem && <p className="mt-2 text-xs text-warning">{state.problem}</p>}
            {state.fetching?.error && <p className="mt-2 text-xs text-danger">{state.fetching.error}</p>}
            {getting ? (
              <div className="num mt-3 text-xs text-fg-2" role="status">
                {formatBytes(state.fetching!.done)} of {state.fetching!.total ? formatBytes(state.fetching!.total) : '…'}
                <Bar part={state.fetching!.total ? state.fetching!.done / state.fetching!.total : 0} />
              </div>
            ) : (
              <button onClick={() => void act(() => api.fetchTool('ffmpeg'))} className={`${primary} mt-3 w-full justify-center`}>
                <Download size={15} aria-hidden /> Get FFmpeg <span className="text-xs font-normal opacity-80">{isMac ? '~35 MB' : '~150 MB'}</span>
              </button>
            )}
          </section>
        )}
        <section className="space-y-4 rounded-xl border border-line bg-surface p-4">
          <div role="radiogroup" aria-label="Shrink by" className="flex rounded-lg bg-surface-2 p-0.5">
            {(['size', 'quality'] as const).map((by) => (
              <button key={by} role="radio" aria-checked={choice.by === by} onClick={() => pick({ by })} className={`flex-1 rounded-md px-3 py-1.5 text-sm ${choice.by === by ? 'bg-surface font-medium text-fg shadow-sm' : 'text-fg-2 hover:text-fg'}`}>
                {by === 'size' ? 'To fit a size' : 'By quality'}
              </button>
            ))}
          </div>
          {choice.by === 'size' ? (
            <div role="radiogroup" aria-label="Size" className="grid grid-cols-2 gap-2">
              {PLACES.map((p) => (
                <Pick key={p.id} on={choice.place === p.id} label={p.label} sub={`${p.mb} MB`} title={p.why} onPick={() => pick({ place: p.id })} />
              ))}
              <div className={`col-span-2 flex items-center gap-2 rounded-lg border px-2.5 py-1.5 text-sm ${place ? 'border-line' : 'border-accent ring-1 ring-accent'}`}>
                <button type="button" role="radio" aria-checked={!place} onClick={() => pick({ place: 'custom' })} className={`flex-1 text-left ${place ? '' : 'font-medium'}`}>
                  Another size
                </button>
                <input value={choice.custom} inputMode="decimal" aria-label="Size in MB" onFocus={() => pick({ place: 'custom' })} onChange={(e) => pick({ place: 'custom', custom: e.target.value })} className="num w-16 rounded-md border border-line bg-surface px-2 py-0.5 text-right text-sm outline-none focus:border-accent" /> MB
              </div>
            </div>
          ) : (
            <div role="radiogroup" aria-label="Quality" className="grid grid-cols-3 gap-2">
              {QUALITIES.map((x) => (
                <Pick key={x.id} on={choice.quality === x.id} label={x.label} onPick={() => pick({ quality: x.id })} />
              ))}
            </div>
          )}
          <details className="text-sm">
            <summary className="cursor-pointer text-fg-2 hover:text-fg">More options</summary>
            <div className="mt-3 grid grid-cols-2 gap-3 text-xs text-fg-2">
              {one && (
                <>
                  <label>
                    Start at
                    <input value={start} onChange={(e) => setStart(e.target.value)} placeholder="0:00" className={field} />
                  </label>
                  <label>
                    End at
                    <input value={end} onChange={(e) => setEnd(e.target.value)} placeholder={one.source ? formatTime(one.source.duration) : ''} className={field} />
                  </label>
                </>
              )}
              <label>
                Picture
                <select value={height} onChange={(e) => setHeight(e.target.value)} className={field}>
                  <option value="">{choice.by === 'size' ? 'Best for the size' : 'As it is'}</option>
                  {SIDES.filter((x) => x <= highest || String(x) === height).map((x) => (
                    <option key={x} value={x}>{x}p</option>
                  ))}
                </select>
              </label>
              <label>
                Frame rate
                <select value={fps} onChange={(e) => setFps(e.target.value)} className={field}>
                  <option value="">{choice.by === 'size' ? 'Best for the size' : 'As it is'}</option>
                  {RATES.filter((x) => x <= fastest + 0.1 || String(x) === fps).map((x) => (
                    <option key={x} value={x}>{x} fps</option>
                  ))}
                </select>
              </label>
              <label className="col-span-2">
                Format
                <select value={codec} onChange={(e) => pick({ codec: e.target.value as Choice['codec'] })} className={field}>
                  {(state.codecs.length ? state.codecs : (['h264'] as const)).map((c) => (
                    <option key={c} value={c}>{CODECS[c]}</option>
                  ))}
                </select>
              </label>
              <label className="col-span-2 flex items-center gap-2 text-sm">
                <input type="checkbox" checked={sound} onChange={(e) => setSound(e.target.checked)} className="accent-[var(--accent)]" /> Keep the sound
              </label>
              {chip && (
                <label className="col-span-2 flex items-center gap-2 text-sm">
                  <input type="checkbox" checked={choice.gpu} onChange={(e) => pick({ gpu: e.target.checked })} className="accent-[var(--accent)]" /> Use the {chip} graphics chip (much faster)
                </label>
              )}
            </div>
          </details>
          {badTime && <p className="text-xs text-danger">Write times like 1:23 or 83.</p>}
          <button disabled={!ready || !todo.length || badTime || badSize} onClick={() => void act(() => shrink.start(todo.map((i) => i.id), wishes))} className={`${primary} w-full justify-center py-2`}>
            <Minimize2 size={16} aria-hidden />
            {again ? 'Shrink again' : todo.length > 1 ? `Shrink ${todo.length} videos` : 'Shrink'}
            {choice.by === 'size' && megabytes > 0 && ` to under ${rate(megabytes)} MB${todo.length > 1 ? ' each' : ''}`}
          </button>
        </section>
        <p className="px-1 text-xs text-fg-2">
          The copies wait here for a day, unencrypted on this {PC}, then SharD deletes them. The idea comes from{' '}
          <span className="text-fg">Video Shrink</span> by KingMrock.
        </p>
      </div>
    </div>
  )
}
