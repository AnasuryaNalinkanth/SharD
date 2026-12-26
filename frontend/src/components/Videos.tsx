import { Film, Minimize2, MonitorPlay, Play, Search } from 'lucide-react'
import { useMemo, useState } from 'react'
import { api, formatBytes, formatTime, type FileInfo } from '../api'
import { videoProgress } from './VideoPlayer'

function Card({ f, onOpen, wide = false }: { f: FileInfo; onOpen: (f: FileInfo) => void; wide?: boolean }) {
  const p = videoProgress(f.id)
  return (
    <button onClick={() => onOpen(f)} onContextMenu={(e) => e.preventDefault()} className={`group min-w-0 text-left ${wide ? 'w-72 shrink-0' : ''}`}>
      <span className="relative block aspect-video w-full overflow-hidden rounded-lg bg-black shadow-sm">
        {f.has_thumbnail ? (
          <img src={api.thumbnailUrl(f.id)} alt="" loading="lazy" className="size-full object-cover transition-transform duration-300 group-hover:scale-[1.03]" />
        ) : (
          <span className="flex size-full items-center justify-center text-white/40">
            <Film size={40} strokeWidth={1.2} aria-hidden />
          </span>
        )}
        <span className="absolute inset-0 flex items-center justify-center bg-black/0 transition group-hover:bg-black/30">
          <span className="flex size-12 items-center justify-center rounded-full bg-black/60 text-white opacity-0 transition group-hover:opacity-100">
            <Play size={22} fill="currentColor" className="ml-0.5" aria-hidden />
          </span>
        </span>
        {p && (
          <>
            <span className="num absolute bottom-2 right-2 rounded bg-black/75 px-1.5 py-0.5 text-[11px] text-white">{formatTime(p.d - p.t)} left</span>
            <span className="absolute inset-x-0 bottom-0 h-1 bg-white/25">
              <span className="block h-full bg-accent" style={{ width: `${(p.t / p.d) * 100}%` }} />
            </span>
          </>
        )}
      </span>
      <span className="mt-2 block truncate text-sm font-medium">{f.name.replace(/\.[^.]+$/, '')}</span>
      <span className="block truncate text-xs text-fg-2">
        {formatBytes(f.size)}
        {f.path ? ` · ${f.path}` : ''}
      </span>
    </button>
  )
}

/** Every video in SharD, with "Continue watching" for the ones you started. */
export function VideosView({ files, onOpen, onImport, onShrink }: { files: FileInfo[]; onOpen: (f: FileInfo) => void; onImport: () => void; onShrink?: () => void }) {
  const [q, setQ] = useState('')
  const videos = useMemo(() => files.filter((f) => f.kind === 'video' && !f.version_of).sort((a, b) => b.created_at.localeCompare(a.created_at)), [files])
  const going = useMemo(
    () =>
      videos
        .map((f) => [f, videoProgress(f.id)] as const)
        .filter(([, p]) => p)
        .sort((a, b) => b[1]!.at - a[1]!.at)
        .map(([f]) => f)
        .slice(0, 12),
    [videos],
  )
  const needle = q.trim().toLowerCase()
  const shown = needle ? videos.filter((f) => f.name.toLowerCase().includes(needle) || f.path.toLowerCase().includes(needle)) : videos

  if (!videos.length) {
    return (
      <div className="flex flex-col items-center gap-3 py-20 text-center">
        <Film size={44} strokeWidth={1.4} className="text-fg-2" aria-hidden />
        <p className="font-medium">No videos yet</p>
        <p className="max-w-sm text-sm text-fg-2">Upload videos, or back up YouTube videos with New, Import from YouTube. They play while they stream, piece by piece, with seeking.</p>
        <button onClick={onImport} className="mt-1 flex items-center gap-2 rounded-lg border border-line px-3 py-1.5 text-sm hover:bg-surface-2">
          <MonitorPlay size={16} aria-hidden /> Import from YouTube
        </button>
      </div>
    )
  }
  return (
    <div className="space-y-8">
      {going.length > 0 && !needle && (
        <section>
          <h2 className="mb-3 font-semibold">Continue watching</h2>
          <div className="-mx-1 flex gap-4 overflow-x-auto px-1 pb-2">
            {going.map((f) => (
              <Card key={f.id} f={f} onOpen={onOpen} wide />
            ))}
          </div>
        </section>
      )}
      <section>
        <div className="mb-3 flex flex-wrap items-center gap-3">
          <h2 className="font-semibold">All videos</h2>
          <span className="text-sm text-fg-2">{videos.length}</span>
          {onShrink && (
            <button onClick={onShrink} className="ml-auto flex items-center gap-2 rounded-lg border border-line px-3 py-1.5 text-sm hover:bg-surface-2">
              <Minimize2 size={16} aria-hidden /> Shrink videos
            </button>
          )}
          <label className={`${onShrink ? '' : 'ml-auto '}flex min-w-48 max-w-xs flex-1 items-center gap-2 rounded-lg border border-line bg-surface px-3 py-1.5 focus-within:border-accent`}>
            <Search size={16} className="text-fg-2" aria-hidden />
            <input value={q} onChange={(e) => setQ(e.target.value)} placeholder="Search videos" aria-label="Search videos" className="w-full bg-transparent text-sm outline-none placeholder:text-fg-2" />
          </label>
        </div>
        <div className="grid grid-cols-[repeat(auto-fill,minmax(240px,1fr))] gap-x-4 gap-y-6">
          {shown.map((f) => (
            <Card key={f.id} f={f} onOpen={onOpen} />
          ))}
        </div>
      </section>
    </div>
  )
}
