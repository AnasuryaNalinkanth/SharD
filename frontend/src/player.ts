/**
 * The music player. It lives outside React so it keeps playing while the
 * views change, and it streams every song by byte ranges (only the pieces
 * it needs; from this PC's own copy or another of your PCs when there is
 * one, else from Discord).
 *
 * Gapless: the next song is loaded into a second <audio> element while the
 * current one plays, and started at the exact moment the current one ends
 * (a timer aimed at the end, with 'ended' as the fallback), so albums that
 * flow from track to track don't get a pause between songs.
 *
 * In the desktop app the player tells the window that it's playing, so
 * closing the window hides it instead and music carries on, controlled from
 * the tray (Play/Pause, Next, Previous) and the keyboard's media keys.
 */
import { useSyncExternalStore } from 'react'
import { api, type Track } from './api'

export type Repeat = 'off' | 'all' | 'one'

export interface PlayerState {
  queue: Track[]
  index: number
  playing: boolean
  time: number
  duration: number
  /** waiting for pieces */
  buffering: boolean
  /** bytes buffered ahead, as a fraction of the song */
  buffered: number
  shuffle: boolean
  repeat: Repeat
  volume: number
  muted: boolean
  gapless: boolean
  error: string | null
}

const SAVED = 'shard-player'
const saved = (() => {
  try {
    return JSON.parse(localStorage.getItem(SAVED) ?? '{}') as Partial<PlayerState & { original: Track[] }>
  } catch {
    return {}
  }
})()

let state: PlayerState = {
  queue: Array.isArray(saved.queue) ? saved.queue.slice(0, 5000) : [],
  index: typeof saved.index === 'number' ? saved.index : -1,
  playing: false,
  time: typeof saved.time === 'number' ? saved.time : 0,
  duration: 0,
  buffering: false,
  buffered: 0,
  shuffle: !!saved.shuffle,
  repeat: saved.repeat === 'all' || saved.repeat === 'one' ? saved.repeat : 'off',
  volume: typeof saved.volume === 'number' ? Math.min(1, Math.max(0, saved.volume)) : 0.9,
  muted: false,
  gapless: saved.gapless !== false,
  error: null,
}
if (state.index >= state.queue.length) state.index = state.queue.length ? 0 : -1
/** the queue in the order it was made (shuffle reorders a copy) */
let original: Track[] = Array.isArray(saved.original) ? saved.original : state.queue.slice()

const listeners = new Set<() => void>()
function set(p: Partial<PlayerState>) {
  state = { ...state, ...p }
  listeners.forEach((l) => l())
}

let saveTimer = 0
function persist() {
  window.clearTimeout(saveTimer)
  saveTimer = window.setTimeout(() => {
    const { queue, index, time, shuffle, repeat, volume, gapless } = state
    try {
      localStorage.setItem(SAVED, JSON.stringify({ queue, index, time, shuffle, repeat, volume, gapless, original }))
    } catch {
      /* storage full: not important */
    }
  }, 500)
}

export function usePlayer(): PlayerState {
  return useSyncExternalStore(
    (l) => {
      listeners.add(l)
      return () => listeners.delete(l)
    },
    () => state,
  )
}

export const current = (): Track | null => state.queue[state.index] ?? null

// --- the two elements -------------------------------------------------------------

const make = () => {
  const a = new Audio()
  a.preload = 'auto'
  return a
}
let cur = make()
let spare = make()
/** queue index loaded in `spare`, or -1 */
let spareIndex = -1
let handoff = 0
let idleTimer = 0
let hidden = false

function srcFor(t: Track) {
  return api.streamUrl(t.id)
}

function nextIndex(): number {
  const n = state.queue.length
  if (!n) return -1
  if (state.repeat === 'one') return state.index
  if (state.index + 1 < n) return state.index + 1
  return state.repeat === 'all' ? 0 : -1
}

function wire(a: HTMLAudioElement) {
  a.onplaying = () => a === cur && set({ playing: true, buffering: false, error: null })
  a.onpause = () => a === cur && !a.ended && set({ playing: false })
  a.onwaiting = () => a === cur && set({ buffering: true })
  a.oncanplay = () => a === cur && set({ buffering: false })
  a.ondurationchange = () => a === cur && Number.isFinite(a.duration) && set({ duration: a.duration })
  a.onprogress = () => {
    if (a !== cur || !a.duration) return
    const b = a.buffered
    set({ buffered: b.length ? b.end(b.length - 1) / a.duration : 0 })
  }
  a.ontimeupdate = () => {
    if (a !== cur) return
    set({ time: a.currentTime })
    persist()
    prepareNext()
  }
  a.onended = () => {
    if (a !== cur) return
    window.clearTimeout(handoff)
    advance(true)
  }
  a.onerror = () => {
    if (a !== cur || !a.src) return
    set({ playing: false, buffering: false, error: "This song couldn't be played (an unsupported format, or a piece failed its check)" })
    window.setTimeout(() => state.error && a === cur && advance(true), 2500)
  }
}
wire(cur)
wire(spare)

function applyVolume() {
  for (const a of [cur, spare]) {
    a.volume = state.volume
    a.muted = state.muted
  }
}
applyVolume()

/** Load the next song into the spare element, and aim a timer at the end of this one. */
function prepareNext() {
  const ni = nextIndex()
  const left = (cur.duration || 0) - cur.currentTime
  if (ni < 0 || !state.gapless || state.repeat === 'one' || !Number.isFinite(left)) return
  if (spareIndex !== ni && left < 30) {
    spareIndex = ni
    spare.src = srcFor(state.queue[ni])
    spare.load()
  }
  if (spareIndex === ni && left < 1.2 && !handoff && !cur.paused && spare.readyState >= 3) {
    // start the next song a hair before this one's last sample, as the
    // first samples of a decoder usually come out a few ms late
    handoff = window.setTimeout(() => {
      handoff = 0
      if (cur.paused || spareIndex !== nextIndex()) return
      swap()
    }, Math.max(0, left * 1000 - 12))
  }
}

function swap() {
  const old = cur
  cur = spare
  spare = old
  const ni = spareIndex
  spareIndex = -1
  void cur.play().catch(() => undefined)
  // let the old one play its last milliseconds, then let it go
  window.setTimeout(() => {
    if (spare === old) {
      old.pause()
      old.removeAttribute('src')
      old.load()
    }
  }, 400)
  set({ index: ni, time: 0, duration: cur.duration || state.queue[ni]?.duration || 0, buffered: 0 })
  announce()
}

function load(i: number, play: boolean, at = 0) {
  window.clearTimeout(handoff)
  handoff = 0
  const t = state.queue[i]
  if (!t) return
  if (spareIndex === i && spare.src) {
    const old = cur
    cur = spare
    spare = old
    old.pause()
    old.removeAttribute('src')
    old.load()
  } else {
    cur.src = srcFor(t)
  }
  spareIndex = -1
  if (at > 0) cur.currentTime = at
  set({ index: i, time: at, duration: t.duration || 0, buffered: 0, error: null, buffering: play })
  if (play) void cur.play().catch((e) => set({ playing: false, buffering: false, error: (e as Error).message }))
  announce()
  persist()
}

function advance(auto: boolean) {
  const ni = auto ? nextIndex() : state.index + 1 < state.queue.length ? state.index + 1 : state.repeat === 'all' ? 0 : -1
  if (ni < 0) {
    cur.pause()
    set({ playing: false, time: 0 })
    if (state.queue.length) load(0, false)
    report()
    return
  }
  if (auto && state.repeat === 'one') {
    cur.currentTime = 0
    void cur.play()
    return
  }
  load(ni, true)
}

// --- announcing: media keys, Windows overlay, tray ---------------------------------

function announce() {
  const t = current()
  const ms = navigator.mediaSession
  if (ms && t) {
    ms.metadata = new MediaMetadata({
      title: t.title || t.name,
      artist: t.artist,
      album: t.album,
      artwork: t.has_thumbnail ? [{ src: api.thumbnailUrl(t.id), sizes: '320x320', type: 'image/webp' }] : [],
    })
  }
  report()
}

let reported = ''
function report() {
  const t = current()
  const body = { title: t ? t.title || t.name : '', artist: t?.artist ?? '', playing: state.playing, active: !!t }
  const key = JSON.stringify(body)
  if (key === reported) return
  reported = key
  void api.playerState(body).catch(() => undefined)
  void window.pywebview?.api?.player_playing?.(state.playing)
  if (navigator.mediaSession) navigator.mediaSession.playbackState = state.playing ? 'playing' : 'paused'
  // hidden in the tray and stopped: close the window for real after a while
  window.clearTimeout(idleTimer)
  if (hidden && !state.playing) idleTimer = window.setTimeout(() => void window.pywebview?.api?.window_exit?.(), 3 * 60_000)
}
listeners.add(report)

if (navigator.mediaSession) {
  const ms = navigator.mediaSession
  ms.setActionHandler('play', () => player.play())
  ms.setActionHandler('pause', () => player.pause())
  ms.setActionHandler('nexttrack', () => player.next())
  ms.setActionHandler('previoustrack', () => player.prev())
  try {
    ms.setActionHandler('seekto', (d) => d.seekTime !== undefined && player.seek(d.seekTime))
  } catch {
    /* older engines */
  }
}

declare global {
  interface Window {
    __shardMedia?: (cmd: string) => void
    __shardHidden?: (h: boolean) => void
  }
}
window.__shardMedia = (cmd) => (cmd === 'next' ? player.next() : cmd === 'prev' ? player.prev() : player.toggle())
window.__shardHidden = (h) => {
  hidden = h
  reported = ''
  report()
}

function shuffled<T>(a: T[]): T[] {
  const r = a.slice()
  for (let i = r.length - 1; i > 0; i--) {
    const j = Math.floor(Math.random() * (i + 1))
    ;[r[i], r[j]] = [r[j], r[i]]
  }
  return r
}

export const player = {
  /** Play `tracks` from `start` (replaces the queue). */
  playList(tracks: Track[], start = 0, shuffle = state.shuffle) {
    if (!tracks.length) return
    original = tracks.slice()
    let q = tracks.slice()
    let i = Math.min(Math.max(0, start), q.length - 1)
    if (shuffle) {
      const first = q[i]
      q = [first, ...shuffled(q.filter((_, k) => k !== i))]
      i = 0
    }
    spareIndex = -1
    set({ queue: q, shuffle })
    load(i, true)
  },
  play() {
    if (state.index < 0 && state.queue.length) return load(0, true)
    if (!cur.src && current()) return load(state.index, true, state.time)
    void cur.play().catch(() => undefined)
  },
  pause() {
    window.clearTimeout(handoff)
    handoff = 0
    cur.pause()
  },
  toggle() {
    if (cur.paused) player.play()
    else player.pause()
  },
  next() {
    if (state.queue.length) advance(false)
  },
  prev() {
    if (cur.currentTime > 3 || state.index <= 0) {
      if (state.index <= 0 && state.repeat === 'all' && cur.currentTime <= 3 && state.queue.length > 1) return load(state.queue.length - 1, true)
      cur.currentTime = 0
      set({ time: 0 })
      return
    }
    load(state.index - 1, true)
  },
  jump(i: number) {
    load(i, true)
  },
  seek(t: number) {
    window.clearTimeout(handoff)
    handoff = 0
    if (!cur.src && current()) return load(state.index, false, t)
    cur.currentTime = Math.max(0, Math.min(t, (cur.duration || state.duration || t) - 0.05))
    set({ time: cur.currentTime })
  },
  setVolume(v: number) {
    set({ volume: Math.min(1, Math.max(0, v)), muted: false })
    applyVolume()
    persist()
  },
  toggleMute() {
    set({ muted: !state.muted })
    applyVolume()
  },
  setRepeat(r: Repeat) {
    set({ repeat: r })
    spareIndex = -1
    persist()
  },
  setGapless(g: boolean) {
    set({ gapless: g })
    persist()
  },
  setShuffle(on: boolean) {
    const t = current()
    if (on) {
      original = state.queue.slice()
      const rest = state.queue.filter((_, k) => k !== state.index)
      set({ shuffle: true, queue: t ? [t, ...shuffled(rest)] : shuffled(rest), index: t ? 0 : -1 })
    } else {
      const keep = new Set(state.queue.map((x) => x.id))
      const q = original.filter((x) => keep.has(x.id))
      for (const x of state.queue) if (!q.some((y) => y.id === x.id)) q.push(x)
      set({ shuffle: false, queue: q, index: t ? Math.max(0, q.findIndex((x) => x.id === t.id)) : -1 })
    }
    spareIndex = -1
    persist()
  },
  /** after the current song */
  playNext(tracks: Track[]) {
    if (!state.queue.length) return player.playList(tracks)
    const q = state.queue.slice()
    q.splice(state.index + 1, 0, ...tracks)
    original.push(...tracks)
    spareIndex = -1
    set({ queue: q })
    persist()
  },
  addToQueue(tracks: Track[]) {
    if (!state.queue.length) {
      original = tracks.slice()
      set({ queue: tracks.slice(), index: 0 })
      load(0, false)
      return
    }
    original.push(...tracks)
    set({ queue: [...state.queue, ...tracks] })
    persist()
  },
  removeAt(i: number) {
    if (i === state.index) {
      const q = state.queue.filter((_, k) => k !== i)
      original = original.filter((x) => x.id !== state.queue[i].id)
      set({ queue: q })
      if (!q.length) return player.clear()
      load(Math.min(i, q.length - 1), state.playing)
      return
    }
    const gone = state.queue[i]
    original = original.filter((x) => x !== gone)
    set({ queue: state.queue.filter((_, k) => k !== i), index: i < state.index ? state.index - 1 : state.index })
    spareIndex = -1
    persist()
  },
  move(from: number, to: number) {
    if (from === to || to < 0 || to >= state.queue.length) return
    const q = state.queue.slice()
    const [t] = q.splice(from, 1)
    q.splice(to, 0, t)
    let idx = state.index
    if (from === idx) idx = to
    else if (from < idx && to >= idx) idx--
    else if (from > idx && to <= idx) idx++
    spareIndex = -1
    set({ queue: q, index: idx })
    persist()
  },
  clear() {
    window.clearTimeout(handoff)
    for (const a of [cur, spare]) {
      a.pause()
      a.removeAttribute('src')
      a.load()
    }
    spareIndex = -1
    original = []
    set({ queue: [], index: -1, playing: false, time: 0, duration: 0, error: null })
    persist()
  },
  /** songs deleted or trashed: take them out; refresh tags of the rest */
  sync(library: Track[]) {
    const byId = new Map(library.map((t) => [t.id, t]))
    if (!state.queue.length) return
    const playingId = current()?.id
    const q = state.queue.filter((t) => byId.has(t.id)).map((t) => byId.get(t.id)!)
    original = original.filter((t) => byId.has(t.id)).map((t) => byId.get(t.id)!)
    if (q.length === state.queue.length && q.every((t, i) => t === state.queue[i])) return
    const ni = playingId ? q.findIndex((t) => t.id === playingId) : -1
    if (playingId && ni < 0) {
      set({ queue: q })
      if (q.length) load(Math.min(state.index, q.length - 1), state.playing)
      else player.clear()
      return
    }
    set({ queue: q, index: ni })
    persist()
  },
}
