import { CheckCircle2, Disc3, Download, Film, ListMusic, LoaderCircle, MonitorPlay, Music2, RefreshCw, Trash2, X } from 'lucide-react'
import { useCallback, useEffect, useState } from 'react'
import { api, formatBytes, type FolderInfo, type ImportJob, type ImportTools, type ToolInfo } from '../api'
import { treeOrder } from '../menus'
import { isPhone, PC } from '../platform'

const VIDEO_Q = [
  { v: 'best', label: 'Best available' },
  { v: '2160', label: '4K (2160p)' },
  { v: '1440', label: '1440p' },
  { v: '1080', label: '1080p' },
  { v: '720', label: '720p' },
  { v: '480', label: '480p' },
  { v: '360', label: '360p' },
]
const AUDIO_Q = [
  { v: 'm4a', label: 'M4A (AAC, as YouTube sends it)', ff: false },
  { v: 'opus', label: 'Opus (best quality, as sent)', ff: true },
  { v: 'mp3', label: 'MP3 (converted, plays everywhere)', ff: true },
]

const ACTIVE = ['queued', 'downloading', 'processing', 'storing']

/** What a pasted link points at (the backend checks it again). */
function linkKind(url: string): 'album' | 'playlist' | 'video' | null {
  const u = url.trim()
  if (!u) return null
  if (/[?&]v=|youtu\.be\/|\/(shorts|live|embed)\//.test(u)) return 'video'
  if (/list=OLAK5uy_|\/browse\/MPREb_/.test(u)) return 'album'
  if (/[?&]list=/.test(u)) return 'playlist'
  return null
}

function JobIcon({ j }: { j: ImportJob }) {
  const Icon = j.kind === 'album' ? Disc3 : j.kind === 'playlist' ? ListMusic : j.mode === 'audio' ? Music2 : Film
  return <Icon size={18} className="shrink-0 text-fg-2" aria-hidden />
}

function ToolRow({
  name,
  what,
  size,
  info,
  tools,
  onFetch,
  onRemove,
  optional,
}: {
  name: string
  what: string
  size: string
  info: ToolInfo | null
  tools: ImportTools
  onFetch: () => void
  onRemove: () => void
  optional?: string
}) {
  const key = name === 'yt-dlp' ? 'ytdlp' : name === 'FFmpeg' ? 'ffmpeg' : 'deno'
  const f = tools.fetching?.tool === key ? tools.fetching : null
  const busy = !!tools.fetching && !tools.fetching.error
  const works = !!info && !info.broken
  return (
    <div className="border-t border-line py-3 first:border-t-0">
      <div className="min-w-0">
        <div className="flex items-center gap-2 text-sm font-medium">
          {works ? <CheckCircle2 size={16} className="text-success" aria-hidden /> : <span className="size-4 rounded-full border border-line" aria-hidden />}
          {name}
          {info?.version && <span className="num text-xs font-normal text-fg-2">{info.version}</span>}
          {optional && !works && <span className="text-xs font-normal text-fg-2">{optional}</span>}
        </div>
        <p className="mt-0.5 text-xs text-fg-2">{what}</p>
        {info?.broken && <p className="mt-0.5 text-xs text-warning">This copy doesn’t start on this {PC}. Get {name} again.</p>}
        {info && <p className="mt-0.5 truncate text-xs text-fg-2" title={info.path}>{info.own ? 'SharD’s copy' : `Found on this ${PC}`}: {info.path}</p>}
        {f && !f.error && (
          <div className="mt-2">
            <div className="h-1.5 overflow-hidden rounded-full bg-surface-2">
              <div className="h-full bg-accent transition-[width]" style={{ width: f.total ? `${(f.done / f.total) * 100}%` : '5%' }} />
            </div>
            <p className="num mt-1 text-xs text-fg-2">
              {formatBytes(f.done)} of {f.total ? formatBytes(f.total) : '…'}, checked against GitHub’s SHA-256 when done
            </p>
          </div>
        )}
        {f?.error && <p className="mt-1 text-xs text-danger">{f.error}</p>}
      </div>
      <div className="mt-2 flex flex-wrap gap-1.5">
        <button onClick={onFetch} disabled={busy} className="flex items-center gap-1.5 whitespace-nowrap rounded-lg border border-line px-2.5 py-1 text-sm hover:bg-surface-2 disabled:opacity-50">
          {works && info.own ? <RefreshCw size={14} aria-hidden /> : <Download size={14} aria-hidden />}
          {works && info.own ? 'Update' : `Get ${name}`} <span className="text-xs text-fg-2">{size}</span>
        </button>
        {info?.own && (
          <button onClick={onRemove} disabled={busy} aria-label={`Remove ${name}`} className="rounded-lg p-1.5 text-fg-2 hover:bg-surface-2 hover:text-danger">
            <Trash2 size={15} aria-hidden />
          </button>
        )}
      </div>
    </div>
  )
}

/**
 * Bring a YouTube video or song into SharD for your own backup: yt-dlp
 * downloads it on this PC, and SharD stores it like any upload (encrypted
 * pieces on your Discord). Then it plays from Videos or Music any time.
 */
export function ImportView({ folders, notify, onStored }: { folders: FolderInfo[]; notify: (t: string, error?: boolean) => void; onStored: () => void }) {
  const [loaded, setLoaded] = useState(false)
  const [tools, setTools] = useState<ImportTools | null>(null)
  const [jobs, setJobs] = useState<ImportJob[]>([])
  const [url, setUrl] = useState('')
  const [mode, setMode] = useState<'video' | 'audio'>(() => (localStorage.getItem('shard-import-mode') === 'audio' ? 'audio' : 'video'))
  const [vq, setVq] = useState(() => localStorage.getItem('shard-import-vq') ?? '1080')
  const [aq, setAq] = useState(() => localStorage.getItem('shard-import-aq') ?? 'm4a')
  const [folder, setFolder] = useState('')
  const [organize, setOrganize] = useState(() => localStorage.getItem('shard-import-organize') !== 'off')
  const [busy, setBusy] = useState(false)

  const load = useCallback(async () => {
    try {
      const r = await api.imports()
      setTools(r.tools)
      setLoaded(true)
      setJobs((before) => {
        const was = new Map(before.map((j) => [j.id, j.state]))
        if (r.jobs.some((j) => j.state === 'done' && was.get(j.id) && was.get(j.id) !== 'done')) onStored()
        return r.jobs
      })
    } catch (e) {
      notify((e as Error).message, true)
    }
  }, [notify, onStored])

  useEffect(() => {
    void load()
  }, [load])
  const live = jobs.some((j) => ACTIVE.includes(j.state)) || (!!tools?.fetching && !tools.fetching.error)
  useEffect(() => {
    if (!live) return
    const t = window.setInterval(() => void load(), isPhone ? 2000 : 1000)
    return () => window.clearInterval(t)
  }, [live, load])

  useEffect(() => {
    localStorage.setItem('shard-import-mode', mode)
    localStorage.setItem('shard-import-vq', vq)
    localStorage.setItem('shard-import-aq', aq)
    localStorage.setItem('shard-import-organize', organize ? 'on' : 'off')
  }, [mode, vq, aq, organize])

  // a YouTube Music link or an album is almost always wanted as songs
  const kind = linkKind(url)
  const onUrl = (v: string) => {
    setUrl(v)
    if (/music\.youtube\.com/.test(v) || linkKind(v) === 'album') setMode('audio')
  }

  // a phone doesn't know what the computer has; the computer says so if something is missing
  const has = (t?: ToolInfo | null) => isPhone || (!!t && !t.broken)
  const yt = has(tools?.ytdlp)
  const ff = has(tools?.ffmpeg)
  const js = has(tools?.deno) || !!tools?.node
  const quality = mode === 'video' ? vq : aq
  const needsFf = mode === 'audio' && AUDIO_Q.find((q) => q.v === aq)?.ff && !ff

  const start = async () => {
    setBusy(true)
    try {
      await api.startImport(url.trim(), mode, quality, folder, organize)
      setUrl('')
      void load()
    } catch (e) {
      notify((e as Error).message, true)
    } finally {
      setBusy(false)
    }
  }

  const fetchTool = async (k: 'ytdlp' | 'ffmpeg' | 'deno' | 'missing') => {
    try {
      setTools(await api.fetchTool(k))
    } catch (e) {
      notify((e as Error).message, true)
    }
  }
  const removeTool = async (k: 'ytdlp' | 'ffmpeg' | 'deno') => {
    try {
      setTools(await api.removeTool(k))
    } catch (e) {
      notify((e as Error).message, true)
    }
  }

  if (!loaded) {
    return (
      <p role="status" className="flex items-center justify-center gap-2 py-16 text-sm text-fg-2">
        <LoaderCircle size={16} className="animate-spin" aria-hidden /> {isPhone ? 'Looking for imports…' : 'Looking for yt-dlp…'}
      </p>
    )
  }

  const seg = (on: boolean) => `flex items-center gap-2 rounded-md px-3 py-1.5 text-sm ${on ? 'bg-surface font-medium text-fg shadow-sm' : 'text-fg-2 hover:text-fg'}`
  return (
    <div className="mx-auto grid max-w-5xl grid-cols-[minmax(0,1fr)] gap-6 lg:grid-cols-[minmax(0,1fr)_20rem]">
      <div className="space-y-6">
        <section className="rounded-xl border border-line bg-surface p-5">
          <h2 className="flex items-center gap-2 font-semibold">
            <MonitorPlay size={18} className="text-accent" aria-hidden /> Back up from YouTube
          </h2>
          <p className="mt-1 text-sm text-fg-2">
            Paste a link to a video, a song, a playlist or a whole YouTube Music album. {isPhone ? 'One of your computers downloads it with yt-dlp, so it has to be on, with SharD running and the same recovery key as this phone. It' : `SharD downloads it with yt-dlp on this ${PC},`} files songs by artist and album with their covers and track numbers, then stores everything in your SharD like any upload, so it plays any time, even if it leaves YouTube.
          </p>
          <form
            className="mt-4 space-y-3"
            onSubmit={(e) => {
              e.preventDefault()
              void start()
            }}
          >
            <input
              value={url}
              onChange={(e) => onUrl(e.target.value)}
              placeholder="Link to a video, song, playlist or album"
              aria-label="YouTube link"
              spellCheck={false}
              className="w-full rounded-lg border border-line bg-bg px-3 py-2 text-sm outline-none focus:border-accent"
            />
            <div className="flex flex-wrap items-center gap-3">
              <div role="radiogroup" aria-label="What to keep" className="flex rounded-lg bg-surface-2 p-0.5">
                <button type="button" role="radio" aria-checked={mode === 'video'} onClick={() => setMode('video')} className={seg(mode === 'video')}>
                  <Film size={15} aria-hidden /> Video
                </button>
                <button type="button" role="radio" aria-checked={mode === 'audio'} onClick={() => setMode('audio')} className={seg(mode === 'audio')}>
                  <Music2 size={15} aria-hidden /> Audio only
                </button>
              </div>
              <select
                aria-label="Quality"
                value={quality}
                onChange={(e) => (mode === 'video' ? setVq(e.target.value) : setAq(e.target.value))}
                className="rounded-lg border border-line bg-surface px-2 py-1.5 text-sm"
              >
                {(mode === 'video' ? VIDEO_Q : AUDIO_Q).map((q) => (
                  <option key={q.v} value={q.v}>
                    {q.label}
                    {'ff' in q && q.ff && !ff ? ' (needs FFmpeg)' : ''}
                  </option>
                ))}
              </select>
              {!isPhone && (
                <select aria-label="Save into" value={folder} onChange={(e) => setFolder(e.target.value)} className="min-w-0 max-w-52 rounded-lg border border-line bg-surface px-2 py-1.5 text-sm">
                  <option value="">Drive (top level)</option>
                  {treeOrder(folders.filter((f) => !f.in_trash)).map(({ folder: f, depth }) => (
                    <option key={f.id} value={f.id}>
                      {'  '.repeat(depth)}
                      {f.name}
                    </option>
                  ))}
                </select>
              )}
              <button
                type="submit"
                disabled={!url.trim() || busy || !yt || !!needsFf}
                className="ml-auto flex items-center gap-2 rounded-lg bg-accent px-4 py-1.5 text-sm font-medium text-on-accent hover:bg-accent-hover disabled:opacity-50"
              >
                {busy ? <LoaderCircle size={16} className="animate-spin" aria-hidden /> : <Download size={16} aria-hidden />} Import
              </button>
            </div>
            {(mode === 'audio' || (kind && kind !== 'video')) && (
              <label className="flex items-center gap-2 text-sm text-fg-2">
                <input type="checkbox" checked={organize} onChange={(e) => setOrganize(e.target.checked)} className="accent-[var(--accent)]" />
                {mode === 'audio' ? (
                  <span>
                    File songs into <span className="text-fg">{folder ? 'Artist › Album' : 'Music › Artist › Album'}</span>
                    {kind === 'playlist' ? ' (a playlist gets its own folder and a playlist in Music)' : ''}
                  </span>
                ) : (
                  <span>Put a playlist's videos in a folder of its own</span>
                )}
              </label>
            )}
            {kind && kind !== 'video' && <p className="text-xs text-fg-2">{kind === 'album' ? 'Whole album' : 'Whole playlist'}: up to 300 items, one after another. Anything unavailable is skipped.</p>}
            {!yt && <p className="text-sm text-warning">Get yt-dlp first (on the right). It's a separate free program; SharD runs it, it isn't built in.</p>}
            {yt && !js && <p className="text-xs text-warning">Get Deno too: without it, YouTube imports usually fail.</p>}
            {mode === 'video' && !ff && yt && <p className="text-xs text-fg-2">Without FFmpeg, YouTube only offers files up to about 360p that hold both picture and sound. Get FFmpeg for 720p, 1080p and higher.</p>}
            {needsFf && <p className="text-xs text-warning">This format needs FFmpeg.</p>}
          </form>
        </section>

        <section aria-label="Imports">
          <div className="mb-2 flex items-center">
            <h2 className="flex-1 font-semibold">Imports</h2>
            {jobs.some((j) => !ACTIVE.includes(j.state)) && (
              <button onClick={() => void api.clearImports().then(load)} className="rounded px-2 py-0.5 text-xs text-fg-2 hover:bg-surface-2 hover:text-fg">
                Clear finished
              </button>
            )}
          </div>
          {jobs.length === 0 ? (
            <p className="rounded-xl border border-dashed border-line py-8 text-center text-sm text-fg-2">Nothing imported yet.</p>
          ) : (
            <ul className="space-y-2">
              {jobs.map((j) => (
                <li key={j.id} className="rounded-xl border border-line bg-surface px-4 py-3">
                  <div className="flex items-center gap-3">
                    <JobIcon j={j} />
                    <div className="min-w-0 flex-1">
                      <div className="truncate text-sm font-medium">{j.title || j.url}</div>
                      <div className={`text-xs ${j.state === 'failed' ? 'text-danger' : 'text-fg-2'}`}>
                        {j.state === 'failed' ? j.error : j.state === 'done' && j.kind === 'video' && !isPhone ? 'Handed to Transfers; it appears in your library when stored' : j.stage}
                        {j.folder_path && j.state !== 'failed' ? ` · in ${j.folder_path}` : ''}
                        {' · '}
                        {j.mode === 'audio' ? j.quality.toUpperCase() : j.quality === 'best' ? 'best' : `${j.quality}p`}
                      </div>
                    </div>
                    {ACTIVE.includes(j.state) && (isPhone || j.state !== 'storing') && (
                      <button onClick={() => void api.cancelImport(j.id).then(load)} aria-label="Cancel import" className="rounded p-1 text-fg-2 hover:bg-surface-2 hover:text-fg">
                        <X size={16} />
                      </button>
                    )}
                  </div>
                  {ACTIVE.includes(j.state) && (
                    <div className="mt-2 h-1.5 overflow-hidden rounded-full bg-surface-2">
                      <div className={`h-full bg-accent transition-[width] ${j.state === 'queued' ? 'w-0' : ''}`} style={{ width: `${Math.max(2, j.progress * 100)}%` }} />
                    </div>
                  )}
                </li>
              ))}
            </ul>
          )}
        </section>
      </div>

      <aside className="space-y-4">
        {tools && (
          <section className="rounded-xl border border-line bg-surface px-4 py-2">
            <h2 className="pt-2 font-semibold">Helpers</h2>
            <p className="pb-1 text-xs text-fg-2">Free programs SharD runs on this {PC}. Downloaded only when you ask, from GitHub.</p>
            {(!yt || !ff || !js) && (
              <button
                onClick={() => void fetchTool('missing')}
                disabled={!!tools.fetching && !tools.fetching.error}
                className="my-2 flex w-full items-center justify-center gap-2 rounded-lg bg-accent px-3 py-1.5 text-sm font-medium text-on-accent hover:bg-accent-hover disabled:opacity-50"
              >
                <Download size={15} aria-hidden /> Get what's missing
              </button>
            )}
            <ToolRow name="yt-dlp" what="Downloads from YouTube. Update it when YouTube imports start failing." size={PC === 'Mac' ? '~38 MB' : '~18 MB'} info={tools.ytdlp} tools={tools} onFetch={() => void fetchTool('ytdlp')} onRemove={() => void removeTool('ytdlp')} />
            <ToolRow name="FFmpeg" what="Joins HD video and sound, makes MP3 and Opus, and puts titles and covers inside the files." size={PC === 'Mac' ? '~35 MB' : '~150 MB'} info={tools.ffmpeg} tools={tools} optional="recommended" onFetch={() => void fetchTool('ffmpeg')} onRemove={() => void removeTool('ffmpeg')} />
            <ToolRow
              name="Deno"
              what={tools.node && !has(tools.deno) ? `Not needed: Node.js on this ${PC} is used.` : 'The JavaScript runtime newer yt-dlp needs to read YouTube.'}
              size="~45 MB"
              info={tools.deno}
              tools={tools}
              optional={tools.node ? 'optional' : 'needed'}
              onFetch={() => void fetchTool('deno')}
              onRemove={() => void removeTool('deno')}
            />
          </section>
        )}
        <p className="px-1 text-xs text-fg-2">For your own backups of videos and music you're allowed to keep. YouTube and YouTube Music links only (videos, playlists, albums); mixes and other sites aren't accepted.</p>
      </aside>
    </div>
  )
}
