import {
  FastForward,
  Gauge,
  LoaderCircle,
  Maximize,
  Minimize,
  Pause,
  PictureInPicture2,
  Play,
  Rewind,
  RotateCcw,
  Volume1,
  Volume2,
  VolumeX,
} from 'lucide-react'
import { useCallback, useEffect, useRef, useState } from 'react'
import { api, formatBytes, formatTime, type FileInfo, type PieceMap } from '../api'
import { isAndroid, isMac, PC } from '../platform'

const POS_KEY = 'shard-video-pos'
const SPEEDS = [0.5, 0.75, 1, 1.25, 1.5, 1.75, 2]

type Saved = Record<string, { t: number; d: number; at: number }>

function readPositions(): Saved {
  try {
    return JSON.parse(localStorage.getItem(POS_KEY) ?? '{}') as Saved
  } catch {
    return {}
  }
}

/** How far into a video you got (0..1), for "Continue watching". */
export function videoProgress(id: string): { t: number; d: number; at: number } | null {
  const p = readPositions()[id]
  return p && p.d > 0 ? p : null
}

export function savePosition(id: string, t: number, d: number) {
  const all = readPositions()
  if (!d || t < 10 || t > d - 15) delete all[id]
  else all[id] = { t, d, at: Date.now() }
  // keep the 200 most recent
  const keep = Object.entries(all).sort((a, b) => b[1].at - a[1].at).slice(0, 200)
  try {
    localStorage.setItem(POS_KEY, JSON.stringify(Object.fromEntries(keep)))
  } catch {
    /* full */
  }
}

/** "5–7" style ranges of piece numbers (shown 1-based). */
function ranges(n: number[]): string {
  const out: string[] = []
  for (let i = 0; i < n.length; i++) {
    const a = n[i]
    let b = a
    while (i + 1 < n.length && n[i + 1] === b + 1) b = n[++i]
    out.push(a === b ? `${a + 1}` : `${a + 1}–${b + 1}`)
  }
  return out.slice(0, 3).join(', ')
}

/**
 * The video player. It streams like a torrent client that plays while it
 * downloads: the pieces under the play head are fetched first and the next
 * ones are read ahead in order, from this PC's own copy, from another of
 * your PCs, or from Discord. The strip above the timeline is the piece map:
 * pieces held in memory, and the ones on their way.
 */
export function VideoPlayer({ file, onLoaded, onFailed }: { file: FileInfo; onLoaded: () => void; onFailed: () => void }) {
  const box = useRef<HTMLDivElement>(null)
  const v = useRef<HTMLVideoElement>(null)
  const [playing, setPlaying] = useState(false)
  const [time, setTime] = useState(0)
  const [dur, setDur] = useState(0)
  const [buffered, setBuffered] = useState<[number, number][]>([])
  const [waiting, setWaiting] = useState(true)
  const [volume, setVolume] = useState(() => Number(localStorage.getItem('shard-video-volume') ?? 1))
  const [muted, setMuted] = useState(false)
  const [rate, setRate] = useState(1)
  const [speedMenu, setSpeedMenu] = useState(false)
  const [full, setFull] = useState(false)
  const [shown, setShown] = useState(true)
  const [hover, setHover] = useState<{ x: number; t: number } | null>(null)
  const [pieces, setPieces] = useState<PieceMap | null>(null)
  const [resumed, setResumed] = useState<number | null>(null)
  const [flash, setFlash] = useState<string | null>(null)
  const hideTimer = useRef(0)

  const poke = useCallback(() => {
    setShown(true)
    window.clearTimeout(hideTimer.current)
    hideTimer.current = window.setTimeout(() => !v.current?.paused && setShown(false), 2500)
  }, [])

  const say = (text: string) => {
    setFlash(text)
    window.setTimeout(() => setFlash((f) => (f === text ? null : f)), 700)
  }

  // piece map, once a second while open
  useEffect(() => {
    let live = true
    const tick = () =>
      api.pieces(file.id).then(
        (p) => live && setPieces(p),
        () => undefined,
      )
    void tick()
    const t = window.setInterval(tick, 1000)
    return () => {
      live = false
      window.clearInterval(t)
    }
  }, [file.id])

  // remember where you stopped
  useEffect(() => {
    const el = v.current
    const save = () => el && savePosition(file.id, el.currentTime, el.duration || 0)
    const t = window.setInterval(save, 5000)
    return () => {
      window.clearInterval(t)
      save()
    }
  }, [file.id])

  useEffect(() => {
    const el = v.current
    if (el) {
      el.volume = volume
      el.muted = muted
    }
    localStorage.setItem('shard-video-volume', String(volume))
  }, [volume, muted])

  const seek = (t: number) => {
    const el = v.current
    if (!el) return
    el.currentTime = Math.max(0, Math.min(t, (el.duration || t) - 0.1))
    setTime(el.currentTime)
    poke()
  }
  const toggle = () => {
    const el = v.current
    if (!el) return
    if (el.paused) void el.play().catch(() => undefined)
    else el.pause()
    poke()
  }
  const toggleFull = async () => {
    const bridge = window.pywebview?.api?.window_fullscreen
    if (document.fullscreenElement) {
      await document.exitFullscreen().catch(() => undefined)
    } else {
      await box.current?.requestFullscreen().catch(() => undefined)
      // the Mac web view fills the screen by itself; WebView2 needs the window to
      if (!isMac) void bridge?.(true)
    }
  }
  useEffect(() => {
    const on = () => {
      const f = !!document.fullscreenElement
      setFull(f)
      if (!f) void window.pywebview?.api?.window_fullscreen?.(false)
    }
    document.addEventListener('fullscreenchange', on)
    return () => {
      document.removeEventListener('fullscreenchange', on)
      if (document.fullscreenElement) void document.exitFullscreen().catch(() => undefined)
      void window.pywebview?.api?.window_fullscreen?.(false)
    }
  }, [])

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const t = e.target as HTMLElement
      if (t.tagName === 'INPUT' || t.tagName === 'SELECT' || t.tagName === 'TEXTAREA') return
      const el = v.current
      if (!el) return
      const k = e.key
      let handled = true
      if (k === ' ' || k === 'k') toggle()
      else if (k === 'ArrowLeft' || k === 'j') {
        seek(el.currentTime - (k === 'j' ? 10 : 5))
        say(k === 'j' ? '−10 s' : '−5 s')
      } else if (k === 'ArrowRight' || k === 'l') {
        seek(el.currentTime + (k === 'l' ? 10 : 5))
        say(k === 'l' ? '+10 s' : '+5 s')
      } else if (k === 'ArrowUp') {
        setVolume((x) => Math.min(1, x + 0.05))
        setMuted(false)
      } else if (k === 'ArrowDown') setVolume((x) => Math.max(0, x - 0.05))
      else if (k === 'm') setMuted((m) => !m)
      else if (k === 'f') void toggleFull()
      else if (/^[0-9]$/.test(k) && el.duration) seek((Number(k) / 10) * el.duration)
      else if (k === ',' && el.paused) seek(el.currentTime - 1 / 30)
      else if (k === '.' && el.paused) seek(el.currentTime + 1 / 30)
      else if (k === '<' || k === '>') {
        const i = SPEEDS.indexOf(el.playbackRate)
        const n = SPEEDS[Math.min(SPEEDS.length - 1, Math.max(0, (i < 0 ? 2 : i) + (k === '>' ? 1 : -1)))]
        el.playbackRate = n
        setRate(n)
        say(`${n}×`)
      } else handled = false
      if (handled) {
        e.preventDefault()
        e.stopPropagation()
      }
    }
    window.addEventListener('keydown', onKey, true)
    return () => window.removeEventListener('keydown', onKey, true)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [])

  const onMeta = () => {
    const el = v.current
    if (!el) return
    setDur(el.duration)
    const p = videoProgress(file.id)
    if (p && p.t > 10 && p.t < el.duration - 15) {
      el.currentTime = p.t
      setResumed(p.t)
      window.setTimeout(() => setResumed(null), 6000)
    }
  }

  const pct = (t: number) => (dur ? `${(t / dur) * 100}%` : '0%')
  const loading = pieces?.loading ?? []
  const store = file.provider === 'discord' ? 'Discord' : `storage on this ${PC}`
  const from = pieces?.local ? `the copy on this ${PC}` : pieces?.sources.direct ? pieces.sources.peer || 'your other PC' : store
  const VolIcon = muted || volume === 0 ? VolumeX : volume < 0.5 ? Volume1 : Volume2
  const btn = 'rounded-md p-1.5 text-white/90 hover:bg-white/15 hover:text-white'

  return (
    <div
      ref={box}
      className={`group relative flex max-h-full max-w-full items-center justify-center overflow-hidden bg-black shadow-2xl ${full ? 'size-full' : 'rounded-lg'} ${shown ? '' : 'cursor-none'}`}
      onMouseMove={poke}
      onMouseLeave={() => !v.current?.paused && setShown(false)}
    >
      <video
        ref={v}
        key={file.id}
        src={api.streamUrl(file.id)}
        poster={file.has_thumbnail ? api.thumbnailUrl(file.id) : undefined}
        autoPlay
        playsInline
        // a tap first shows the controls
        onClick={isAndroid && !shown && playing ? poke : toggle}
        onDoubleClick={() => void toggleFull()}
        onLoadedMetadata={onMeta}
        onLoadedData={onLoaded}
        onError={onFailed}
        onPlay={() => {
          setPlaying(true)
          poke()
        }}
        onPause={() => {
          setPlaying(false)
          setShown(true)
          savePosition(file.id, v.current?.currentTime ?? 0, v.current?.duration ?? 0)
        }}
        onEnded={() => savePosition(file.id, 0, 0)}
        onWaiting={() => setWaiting(true)}
        onPlaying={() => setWaiting(false)}
        onCanPlay={() => setWaiting(false)}
        onTimeUpdate={(e) => setTime(e.currentTarget.currentTime)}
        onDurationChange={(e) => setDur(e.currentTarget.duration)}
        onProgress={(e) => {
          const b = e.currentTarget.buffered
          setBuffered(Array.from({ length: b.length }, (_, i) => [b.start(i), b.end(i)] as [number, number]))
        }}
        onRateChange={(e) => setRate(e.currentTarget.playbackRate)}
        aria-label={file.name}
        className={`block max-h-full max-w-full ${full ? 'size-full object-contain' : 'max-h-[calc(100vh-9rem)]'}`}
      />

      {waiting && (
        <div role="status" className="pointer-events-none absolute flex flex-col items-center gap-2 rounded-xl bg-black/60 px-4 py-3 text-sm text-white">
          <LoaderCircle size={26} className="animate-spin" aria-hidden />
          <span>{loading.length ? `Fetching piece${loading.length > 1 ? 's' : ''} ${ranges(loading)} from ${from}` : `Fetching pieces from ${from}`}</span>
        </div>
      )}
      {flash && <div className="pointer-events-none absolute rounded-full bg-black/60 px-4 py-2 text-lg font-medium text-white">{flash}</div>}
      {!playing && !waiting && (
        <button onClick={toggle} aria-label="Play" className="absolute flex size-16 items-center justify-center rounded-full bg-black/55 text-white hover:bg-black/70">
          <Play size={30} className="ml-1" fill="currentColor" aria-hidden />
        </button>
      )}
      {resumed !== null && (
        <div className="absolute left-4 top-4 flex items-center gap-2 rounded-lg bg-black/70 px-3 py-1.5 text-sm text-white">
          Resumed at {formatTime(resumed)}
          <button onClick={() => (seek(0), setResumed(null))} className="flex items-center gap-1 rounded px-1.5 py-0.5 text-white/90 hover:bg-white/15">
            <RotateCcw size={14} aria-hidden /> Start over
          </button>
        </div>
      )}

      <div
        className={`absolute inset-x-0 bottom-0 bg-gradient-to-t from-black/85 via-black/45 to-transparent px-4 pb-2.5 pt-10 transition-opacity duration-200 ${shown || !playing ? 'opacity-100' : 'pointer-events-none opacity-0'}`}
      >
        {/* piece map: what's held in memory and what's on its way */}
        {pieces && pieces.count > 1 && (
          <div className="mb-1 flex h-1 gap-px" aria-hidden title={`${pieces.count} pieces of ${formatBytes(pieces.chunk_size)}`}>
            {Array.from({ length: Math.min(pieces.count, 400) }, (_, i) => {
              const seq = pieces.count > 400 ? Math.floor((i * pieces.count) / 400) : i
              const have = pieces.have.includes(seq)
              const busy = pieces.loading.includes(seq)
              return <span key={i} className={`flex-1 rounded-[1px] ${have ? 'bg-white/70' : busy ? 'animate-pulse bg-accent' : 'bg-white/10'}`} />
            })}
          </div>
        )}
        <div
          className="relative h-4 cursor-pointer touch-none"
          role="slider"
          tabIndex={0}
          aria-label="Seek"
          aria-valuemin={0}
          aria-valuemax={Math.round(dur)}
          aria-valuenow={Math.round(time)}
          aria-valuetext={`${formatTime(time)} of ${formatTime(dur)}`}
          onPointerMove={(e) => {
            const r = e.currentTarget.getBoundingClientRect()
            setHover({ x: e.clientX - r.left, t: ((e.clientX - r.left) / r.width) * dur })
          }}
          onPointerLeave={() => setHover(null)}
          onPointerDown={(e) => {
            const r = e.currentTarget.getBoundingClientRect()
            seek(((e.clientX - r.left) / r.width) * dur)
          }}
        >
          <div className="absolute inset-x-0 top-1.5 h-1 rounded-full bg-white/25 group-hover:top-1 group-hover:h-2">
            {buffered.map(([a, b], i) => (
              <div key={i} className="absolute inset-y-0 rounded-full bg-white/40" style={{ left: pct(a), width: `calc(${pct(b)} - ${pct(a)})` }} />
            ))}
            <div className="absolute inset-y-0 left-0 rounded-full bg-accent" style={{ width: pct(time) }} />
            <div className="absolute top-1/2 size-3 -translate-x-1/2 -translate-y-1/2 rounded-full bg-accent shadow" style={{ left: pct(time) }} />
          </div>
          {hover && dur > 0 && (
            <div className="pointer-events-none absolute -top-7 -translate-x-1/2 rounded bg-black/80 px-1.5 py-0.5 text-xs text-white num" style={{ left: hover.x }}>
              {formatTime(hover.t)}
            </div>
          )}
        </div>
        <div className="mt-1 flex items-center gap-1 text-sm text-white">
          <button onClick={toggle} aria-label={playing ? 'Pause' : 'Play'} className={btn}>
            {playing ? <Pause size={20} fill="currentColor" aria-hidden /> : <Play size={20} fill="currentColor" aria-hidden />}
          </button>
          <button onClick={() => seek(time - 10)} aria-label="Back 10 seconds" title="Back 10 s (J)" className={btn}>
            <Rewind size={18} aria-hidden />
          </button>
          <button onClick={() => seek(time + 10)} aria-label="Forward 10 seconds" title="Forward 10 s (L)" className={btn}>
            <FastForward size={18} aria-hidden />
          </button>
          <div className="group/vol flex items-center">
            <button onClick={() => setMuted((m) => !m)} aria-label={muted ? 'Unmute' : 'Mute'} className={btn}>
              <VolIcon size={18} aria-hidden />
            </button>
            <input
              type="range"
              min={0}
              max={1}
              step={0.01}
              value={muted ? 0 : volume}
              onChange={(e) => {
                setVolume(Number(e.target.value))
                setMuted(false)
              }}
              aria-label="Volume"
              className="w-0 opacity-0 accent-[var(--accent)] transition-all group-hover/vol:w-20 group-hover/vol:opacity-100 focus:w-20 focus:opacity-100"
            />
          </div>
          <span className="num ml-2 text-xs text-white/85">
            {formatTime(time)} / {formatTime(dur)}
          </span>
          <span className="ml-3 hidden truncate text-xs text-white/60 sm:inline">
            {pieces?.local ? `Playing from the copy on this ${PC}` : pieces?.sources.direct ? `Pieces directly from ${pieces.sources.peer || 'your other PC'}` : `Streaming from ${store}`}
          </span>
          <div className="relative ml-auto">
            <button onClick={() => setSpeedMenu((s) => !s)} aria-label="Playback speed" aria-expanded={speedMenu} className={`${btn} flex items-center gap-1`}>
              <Gauge size={18} aria-hidden />
              <span className="num text-xs">{rate}×</span>
            </button>
            {speedMenu && (
              <div role="menu" className="absolute bottom-10 right-0 z-10 min-w-24 rounded-lg bg-black/90 py-1 text-sm text-white shadow-xl">
                {SPEEDS.map((s) => (
                  <button
                    key={s}
                    role="menuitemradio"
                    aria-checked={rate === s}
                    onClick={() => {
                      if (v.current) v.current.playbackRate = s
                      setSpeedMenu(false)
                    }}
                    className={`block w-full px-3 py-1 text-left hover:bg-white/15 ${rate === s ? 'text-accent' : ''}`}
                  >
                    {s === 1 ? 'Normal' : `${s}×`}
                  </button>
                ))}
              </div>
            )}
          </div>
          {document.pictureInPictureEnabled && (
            <button
              onClick={() => void (document.pictureInPictureElement ? document.exitPictureInPicture() : v.current?.requestPictureInPicture())?.catch(() => undefined)}
              aria-label="Picture in picture"
              className={btn}
            >
              <PictureInPicture2 size={18} aria-hidden />
            </button>
          )}
          <button onClick={() => void toggleFull()} aria-label={full ? 'Exit full screen' : 'Full screen'} title="Full screen (F)" className={btn}>
            {full ? <Minimize size={18} aria-hidden /> : <Maximize size={18} aria-hidden />}
          </button>
        </div>
      </div>
    </div>
  )
}
