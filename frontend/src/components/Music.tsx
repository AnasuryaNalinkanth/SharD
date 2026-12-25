import {
  ArrowDown,
  ArrowUp,
  ChevronRight,
  Disc3,
  ListMusic,
  ListPlus,
  LoaderCircle,
  MoreHorizontal,
  Music2,
  Pause,
  PencilLine,
  Play,
  Plus,
  Repeat,
  Repeat1,
  Search,
  Shuffle,
  SkipBack,
  SkipForward,
  Trash2,
  Volume1,
  Volume2,
  VolumeX,
  X,
  MonitorPlay,
} from 'lucide-react'
import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from 'react'
import { isPhone } from '../platform'
import { api, formatTime, type Playlist, type Track } from '../api'
import { player, usePlayer } from '../player'
import { Modal, NameDialog } from './Dialogs'
import { ask } from './Ask'

export type MusicTab = 'songs' | 'albums' | 'artists' | 'playlists'
export const MUSIC_TABS: { id: MusicTab; label: string }[] = [
  { id: 'songs', label: 'Songs' },
  { id: 'albums', label: 'Albums' },
  { id: 'artists', label: 'Artists' },
  { id: 'playlists', label: 'Playlists' },
]

const UNKNOWN_ARTIST = 'Unknown artist'
const artistOf = (t: Track) => t.album_artist || t.artist || UNKNOWN_ARTIST
const byDiscTrack = (a: Track, b: Track) => (a.disc || 1) - (b.disc || 1) || (a.track || 999) - (b.track || 999) || a.title.localeCompare(b.title)

interface Album {
  key: string
  name: string
  artist: string
  year: number
  tracks: Track[]
  cover: string | null
}

function albumsOf(tracks: Track[]): Album[] {
  const m = new Map<string, Album>()
  for (const t of tracks) {
    const artist = artistOf(t)
    const name = t.album || 'Singles'
    const key = `${artist.toLowerCase()}\u0000${name.toLowerCase()}`
    let a = m.get(key)
    if (!a) m.set(key, (a = { key, name, artist, year: 0, tracks: [], cover: null }))
    a.tracks.push(t)
    a.year = Math.max(a.year, t.year)
    if (!a.cover && t.has_thumbnail) a.cover = t.id
  }
  const out = [...m.values()]
  for (const a of out) a.tracks.sort(byDiscTrack)
  return out.sort((a, b) => a.artist.localeCompare(b.artist) || a.year - b.year || a.name.localeCompare(b.name))
}

function Cover({ id, size = 40, round = false, className = '' }: { id: string | null; size?: number; round?: boolean; className?: string }) {
  const [bad, setBad] = useState(false)
  return (
    <span
      className={`flex shrink-0 items-center justify-center overflow-hidden bg-surface-2 text-fg-2 ${round ? 'rounded-full' : 'rounded-md'} ${className}`}
      style={{ width: size, height: size }}
    >
      {id && !bad ? (
        <img src={api.thumbnailUrl(id)} alt="" loading="lazy" onError={() => setBad(true)} className="size-full object-cover" />
      ) : (
        <Music2 size={Math.max(14, size * 0.42)} strokeWidth={1.5} aria-hidden />
      )}
    </span>
  )
}

const total = (ts: Track[]) => ts.reduce((s, t) => s + (t.duration || 0), 0)
function summary(ts: Track[]) {
  const d = total(ts)
  const mins = Math.round(d / 60)
  return `${ts.length} ${ts.length === 1 ? 'song' : 'songs'}${d ? ` · ${mins >= 60 ? `${Math.floor(mins / 60)} h ${mins % 60} min` : `${mins} min`}` : ''}`
}

/** A small menu next to a song: queue and playlists. */
function SongMenu({
  track,
  x,
  y,
  playlists,
  inPlaylist,
  onClose,
  onAddTo,
  onNewPlaylist,
  onRemoveFromPlaylist,
}: {
  track: Track
  x: number
  y: number
  playlists: Playlist[]
  inPlaylist?: boolean
  onClose: () => void
  onAddTo: (p: Playlist, t: Track) => void
  onNewPlaylist: (t: Track) => void
  onRemoveFromPlaylist?: (t: Track) => void
}) {
  const ref = useRef<HTMLDivElement>(null)
  useEffect(() => {
    ref.current?.querySelector('button')?.focus()
    const close = (e: Event) => {
      if (e instanceof KeyboardEvent && e.key !== 'Escape') return
      if (e.type === 'mousedown' && ref.current?.contains(e.target as Node)) return
      onClose()
    }
    window.addEventListener('mousedown', close)
    window.addEventListener('keydown', close)
    return () => {
      window.removeEventListener('mousedown', close)
      window.removeEventListener('keydown', close)
    }
  }, [onClose])
  const item = 'flex w-full items-center gap-2.5 px-3 py-1.5 text-left text-sm hover:bg-surface-2'
  const act = (f: () => void) => () => {
    f()
    onClose()
  }
  return (
    <div
      ref={ref}
      role="menu"
      className="fixed z-50 max-h-[70vh] w-60 overflow-y-auto rounded-lg border border-line bg-surface py-1 shadow-xl"
      style={{ left: Math.min(x, window.innerWidth - 250), top: Math.min(y, window.innerHeight - 320) }}
    >
      <button role="menuitem" className={item} onClick={act(() => player.playNext([track]))}>
        <ListPlus size={16} aria-hidden /> Play next
      </button>
      <button role="menuitem" className={item} onClick={act(() => player.addToQueue([track]))}>
        <ListMusic size={16} aria-hidden /> Add to queue
      </button>
      {inPlaylist && onRemoveFromPlaylist && (
        <button role="menuitem" className={`${item} text-danger`} onClick={act(() => onRemoveFromPlaylist(track))}>
          <X size={16} aria-hidden /> Remove from this playlist
        </button>
      )}
      <div className="my-1 border-t border-line" />
      <div className="px-3 py-1 text-xs text-fg-2">Add to playlist</div>
      {playlists.map((p) => (
        <button key={p.id} role="menuitem" className={item} onClick={act(() => onAddTo(p, track))}>
          <ListMusic size={16} className="text-fg-2" aria-hidden /> <span className="truncate">{p.name}</span>
        </button>
      ))}
      <button role="menuitem" className={item} onClick={act(() => onNewPlaylist(track))}>
        <Plus size={16} aria-hidden /> New playlist…
      </button>
    </div>
  )
}

/** A list of songs. Double-click (or Enter) plays the list from that song. */
function SongList({
  tracks,
  numbered = false,
  showAlbum = true,
  onMenu,
  reorder,
}: {
  tracks: Track[]
  numbered?: boolean
  showAlbum?: boolean
  onMenu: (t: Track, x: number, y: number) => void
  reorder?: (from: number, to: number) => void
}) {
  const p = usePlayer()
  const now = p.queue[p.index]?.id
  return (
    <div role="table" aria-label="Songs" className="text-sm">
      <div role="row" className="grid grid-cols-[2.5rem_minmax(0,1fr)_minmax(0,0.7fr)_4rem_2.5rem] items-center gap-3 border-b border-line px-2 py-1.5 text-xs text-fg-2 max-md:grid-cols-[2.5rem_minmax(0,1fr)_4rem_2.5rem]">
        <span role="columnheader">#</span>
        <span role="columnheader">Title</span>
        <span role="columnheader" className="max-md:hidden">{showAlbum ? 'Album' : ''}</span>
        <span role="columnheader" className="text-right">Time</span>
        <span />
      </div>
      {tracks.map((t, i) => {
        const playing = t.id === now
        return (
          <div
            key={`${t.id}-${i}`}
            role="row"
            tabIndex={0}
            onClick={isPhone ? () => player.playList(tracks, i, false) : undefined}
            onDoubleClick={isPhone ? undefined : () => player.playList(tracks, i, false)}
            onKeyDown={(e) => e.key === 'Enter' && player.playList(tracks, i, false)}
            onContextMenu={(e) => {
              e.preventDefault()
              onMenu(t, e.clientX, e.clientY)
            }}
            className={`group grid grid-cols-[2.5rem_minmax(0,1fr)_minmax(0,0.7fr)_4rem_2.5rem] items-center gap-3 rounded-md px-2 py-1.5 hover:bg-surface-2 focus-visible:bg-surface-2 max-md:grid-cols-[2.5rem_minmax(0,1fr)_4rem_2.5rem] ${playing ? 'text-accent' : ''}`}
          >
            <span className="relative flex size-8 items-center justify-center">
              {numbered ? (
                <span className="num text-xs text-fg-2 group-hover:invisible">{playing && p.playing ? <Disc3 size={16} className="animate-spin text-accent" /> : t.track || i + 1}</span>
              ) : (
                <span className="group-hover:invisible">
                  <Cover id={t.has_thumbnail ? t.id : null} size={32} />
                </span>
              )}
              <button
                onClick={(e) => {
                  e.stopPropagation()
                  if (playing) player.toggle()
                  else player.playList(tracks, i, false)
                }}
                aria-label={playing && p.playing ? `Pause ${t.title}` : `Play ${t.title}`}
                className="invisible absolute inset-0 flex items-center justify-center rounded-md text-fg group-hover:visible group-focus-visible:visible"
              >
                {playing && p.playing ? <Pause size={16} fill="currentColor" aria-hidden /> : <Play size={16} fill="currentColor" aria-hidden />}
              </button>
            </span>
            <span role="cell" className="min-w-0">
              <span className={`block truncate ${playing ? 'font-medium' : ''}`}>{t.title || t.name}</span>
              <span className="block truncate text-xs text-fg-2">{t.artist || UNKNOWN_ARTIST}</span>
            </span>
            <span role="cell" className="truncate text-fg-2 max-md:hidden">
              {showAlbum ? t.album : ''}
            </span>
            <span role="cell" className="num text-right text-xs text-fg-2">
              {t.duration ? formatTime(t.duration) : ''}
            </span>
            <span className="flex justify-end">
              {reorder ? (
                <span className="invisible flex group-hover:visible touch:visible" onClick={(e) => e.stopPropagation()}>
                  <button onClick={() => reorder(i, i - 1)} disabled={i === 0} aria-label="Move up" className="rounded p-0.5 text-fg-2 hover:text-fg disabled:opacity-30">
                    <ArrowUp size={14} />
                  </button>
                  <button onClick={() => reorder(i, i + 1)} disabled={i === tracks.length - 1} aria-label="Move down" className="rounded p-0.5 text-fg-2 hover:text-fg disabled:opacity-30">
                    <ArrowDown size={14} />
                  </button>
                </span>
              ) : null}
              <button
                onClick={(e) => {
                  e.stopPropagation()
                  const r = e.currentTarget.getBoundingClientRect()
                  onMenu(t, r.left - 200, r.bottom)
                }}
                aria-label={`More for ${t.title}`}
                className="rounded p-1 text-fg-2 opacity-0 hover:bg-surface hover:text-fg focus:opacity-100 group-hover:opacity-100 touch:opacity-100"
              >
                <MoreHorizontal size={16} />
              </button>
            </span>
          </div>
        )
      })}
    </div>
  )
}

function PlayButtons({ tracks }: { tracks: Track[] }) {
  return (
    <div className="flex gap-2">
      <button
        onClick={() => player.playList(tracks, 0, false)}
        disabled={!tracks.length}
        className="flex items-center gap-2 rounded-full bg-accent px-4 py-1.5 text-sm font-medium text-on-accent hover:bg-accent-hover disabled:opacity-50"
      >
        <Play size={16} fill="currentColor" aria-hidden /> Play
      </button>
      <button
        onClick={() => player.playList(tracks, Math.floor(Math.random() * tracks.length), true)}
        disabled={!tracks.length}
        className="flex items-center gap-2 rounded-full border border-line px-4 py-1.5 text-sm hover:bg-surface-2 disabled:opacity-50"
      >
        <Shuffle size={16} aria-hidden /> Shuffle
      </button>
    </div>
  )
}

function Header({ cover, round, kicker, title, sub, children }: { cover: string | null; round?: boolean; kicker: string; title: string; sub: string; children?: ReactNode }) {
  return (
    <div className="mb-6 flex flex-wrap items-end gap-5">
      <Cover id={cover} size={148} round={round} className="shadow-lg" />
      <div className="min-w-0 flex-1 space-y-1.5">
        <div className="text-xs text-fg-2">{kicker}</div>
        <h2 className="truncate text-2xl font-semibold tracking-[-0.02em]">{title}</h2>
        <div className="text-sm text-fg-2">{sub}</div>
        <div className="flex flex-wrap items-center gap-2 pt-2">{children}</div>
      </div>
    </div>
  )
}

function AlbumGrid({ albums, onOpen }: { albums: Album[]; onOpen: (a: Album) => void }) {
  return (
    <div className="grid grid-cols-[repeat(auto-fill,minmax(160px,1fr))] gap-5">
      {albums.map((a) => (
        <div key={a.key} className="group min-w-0">
          <div className="relative">
            <button onClick={() => onOpen(a)} aria-label={`Open ${a.name}`} className="block w-full">
              <span className="block aspect-square w-full overflow-hidden rounded-lg bg-surface-2 shadow-sm">
                {a.cover ? (
                  <img src={api.thumbnailUrl(a.cover)} alt="" loading="lazy" className="size-full object-cover transition-transform group-hover:scale-[1.03]" />
                ) : (
                  <span className="flex size-full items-center justify-center text-fg-2">
                    <Disc3 size={48} strokeWidth={1.2} aria-hidden />
                  </span>
                )}
              </span>
            </button>
            <button
              onClick={() => player.playList(a.tracks, 0, false)}
              aria-label={`Play ${a.name}`}
              className="absolute bottom-2 right-2 flex size-10 translate-y-1 items-center justify-center rounded-full bg-accent text-on-accent opacity-0 shadow-lg transition group-hover:translate-y-0 group-hover:opacity-100 focus:opacity-100 touch:translate-y-0 touch:opacity-100"
            >
              <Play size={18} fill="currentColor" className="ml-0.5" aria-hidden />
            </button>
          </div>
          <div className="mt-2 truncate text-sm font-medium">{a.name}</div>
          <div className="truncate text-xs text-fg-2">
            {a.artist}
            {a.year ? ` · ${a.year}` : ''}
          </div>
        </div>
      ))}
    </div>
  )
}

export function MusicView({
  tab,
  tracks,
  pending,
  notify,
  onImport,
}: {
  tab: MusicTab
  tracks: Track[] | null
  pending: number
  notify: (text: string, error?: boolean) => void
  onImport: () => void
}) {
  const [q, setQ] = useState('')
  const [sort, setSort] = useState<'added' | 'title' | 'artist' | 'album'>('added')
  const [album, setAlbum] = useState<Album | null>(null)
  const [artist, setArtist] = useState<string | null>(null)
  const [playlists, setPlaylists] = useState<Playlist[]>([])
  const [openList, setOpenList] = useState<Playlist | null>(null)
  const [menu, setMenu] = useState<{ t: Track; x: number; y: number } | null>(null)
  const [naming, setNaming] = useState<{ kind: 'new'; add: Track[] } | { kind: 'rename'; p: Playlist } | null>(null)

  const loadPlaylists = useCallback(() => api.playlists().then(setPlaylists, () => undefined), [])
  useEffect(() => {
    void loadPlaylists()
  }, [loadPlaylists])
  useEffect(() => {
    setAlbum(null)
    setArtist(null)
    setOpenList(null)
  }, [tab])

  const all = useMemo(() => tracks ?? [], [tracks])
  const byId = useMemo(() => new Map(all.map((t) => [t.id, t])), [all])
  const albums = useMemo(() => albumsOf(all), [all])
  const artists = useMemo(() => {
    const m = new Map<string, Track[]>()
    for (const t of all) {
      const a = artistOf(t)
      m.set(a, [...(m.get(a) ?? []), t])
    }
    return [...m.entries()].sort((a, b) => a[0].localeCompare(b[0]))
  }, [all])

  const needle = q.trim().toLowerCase()
  const match = (t: Track) => !needle || [t.title, t.artist, t.album, t.album_artist, t.genre, t.name].some((x) => x.toLowerCase().includes(needle))
  const songs = useMemo(() => {
    const list = all.filter(match)
    const cmp: Record<typeof sort, (a: Track, b: Track) => number> = {
      added: (a, b) => b.created_at.localeCompare(a.created_at),
      title: (a, b) => (a.title || a.name).localeCompare(b.title || b.name),
      artist: (a, b) => artistOf(a).localeCompare(artistOf(b)) || a.album.localeCompare(b.album) || byDiscTrack(a, b),
      album: (a, b) => a.album.localeCompare(b.album) || byDiscTrack(a, b),
    }
    return list.sort(cmp[sort])
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [all, needle, sort])

  const listTracks = useMemo(() => (openList?.tracks ?? []).map((id) => byId.get(id)).filter((t): t is Track => !!t), [openList, byId])

  const addTo = async (p: Playlist, ts: Track[]) => {
    try {
      const r = await api.playlistTracks(p.id, { add: ts.map((t) => t.id) })
      if (openList?.id === p.id) setOpenList(r)
      notify(`Added to ${p.name}`)
      void loadPlaylists()
    } catch (e) {
      notify((e as Error).message, true)
    }
  }

  const songMenu = menu && (
    <SongMenu
      track={menu.t}
      x={menu.x}
      y={menu.y}
      playlists={playlists}
      inPlaylist={!!openList}
      onClose={() => setMenu(null)}
      onAddTo={(p, t) => void addTo(p, [t])}
      onNewPlaylist={(t) => setNaming({ kind: 'new', add: [t] })}
      onRemoveFromPlaylist={(t) =>
        openList &&
        void api.playlistTracks(openList.id, { remove: [t.id] }).then((r) => {
          setOpenList(r)
          void loadPlaylists()
        })
      }
    />
  )
  const onMenu = (t: Track, x: number, y: number) => setMenu({ t, x, y })

  if (tracks === null) {
    return (
      <p role="status" className="flex items-center justify-center gap-2 py-16 text-sm text-fg-2">
        <LoaderCircle size={16} className="animate-spin" aria-hidden /> Loading your music…
      </p>
    )
  }

  let body: ReactNode
  if (!all.length) {
    body = (
      <div className="flex flex-col items-center gap-3 py-20 text-center">
        <Music2 size={44} strokeWidth={1.4} className="text-fg-2" aria-hidden />
        <p className="font-medium">No music yet</p>
        <p className="max-w-sm text-sm text-fg-2">
          {isPhone ? 'Upload MP3, M4A, FLAC, Ogg or WAV files.' : 'Upload MP3, M4A, FLAC, Ogg or WAV files (whole album folders work too), or bring songs in from YouTube.'} Titles, artists, albums and covers are read from the files.
        </p>
        {!isPhone && (
          <button onClick={onImport} className="mt-1 flex items-center gap-2 rounded-lg border border-line px-3 py-1.5 text-sm hover:bg-surface-2">
            <MonitorPlay size={16} aria-hidden /> Import from YouTube
          </button>
        )}
      </div>
    )
  } else if (tab === 'songs') {
    body = (
      <>
        <div className="mb-4 flex flex-wrap items-center gap-3">
          <PlayButtons tracks={songs} />
          <label className="ml-auto flex min-w-48 max-w-xs flex-1 items-center gap-2 rounded-lg border border-line bg-surface px-3 py-1.5 focus-within:border-accent">
            <Search size={16} className="text-fg-2" aria-hidden />
            <input value={q} onChange={(e) => setQ(e.target.value)} placeholder="Search songs, artists, albums" aria-label="Search music" className="w-full bg-transparent text-sm outline-none placeholder:text-fg-2" />
          </label>
          <select value={sort} onChange={(e) => setSort(e.target.value as typeof sort)} aria-label="Sort by" className="rounded-lg border border-line bg-surface px-2 py-1.5 text-sm">
            <option value="added">Recently added</option>
            <option value="title">Title</option>
            <option value="artist">Artist</option>
            <option value="album">Album</option>
          </select>
        </div>
        {songs.length ? <SongList tracks={songs} onMenu={onMenu} /> : <p className="py-12 text-center text-sm text-fg-2">Nothing matches your search.</p>}
      </>
    )
  } else if (tab === 'albums' && album) {
    const a = albums.find((x) => x.key === album.key) ?? album
    body = (
      <>
        <button onClick={() => setAlbum(null)} className="mb-4 flex items-center gap-1 text-sm text-fg-2 hover:text-fg">
          Albums <ChevronRight size={14} aria-hidden />
        </button>
        <Header cover={a.cover} kicker="Album" title={a.name} sub={`${a.artist}${a.year ? ` · ${a.year}` : ''} · ${summary(a.tracks)}`}>
          <PlayButtons tracks={a.tracks} />
        </Header>
        <SongList tracks={a.tracks} numbered showAlbum={false} onMenu={onMenu} />
      </>
    )
  } else if (tab === 'albums') {
    body = <AlbumGrid albums={albums} onOpen={setAlbum} />
  } else if (tab === 'artists' && artist) {
    const ts = artists.find(([a]) => a === artist)?.[1] ?? []
    const theirs = albums.filter((a) => a.artist === artist)
    body = (
      <>
        <button onClick={() => setArtist(null)} className="mb-4 flex items-center gap-1 text-sm text-fg-2 hover:text-fg">
          Artists <ChevronRight size={14} aria-hidden />
        </button>
        <Header cover={ts.find((t) => t.has_thumbnail)?.id ?? null} round kicker="Artist" title={artist} sub={`${theirs.length} ${theirs.length === 1 ? 'album' : 'albums'} · ${summary(ts)}`}>
          <PlayButtons tracks={theirs.flatMap((a) => a.tracks)} />
        </Header>
        <h3 className="mb-3 font-semibold">Albums</h3>
        <AlbumGrid
          albums={theirs}
          onOpen={(a) => {
            setArtist(null)
            setAlbum(a)
          }}
        />
      </>
    )
  } else if (tab === 'artists') {
    body = (
      <div className="grid grid-cols-[repeat(auto-fill,minmax(150px,1fr))] gap-5">
        {artists.map(([a, ts]) => (
          <button key={a} onClick={() => setArtist(a)} className="group flex min-w-0 flex-col items-center gap-2 rounded-xl p-2 text-center hover:bg-surface-2">
            <Cover id={ts.find((t) => t.has_thumbnail)?.id ?? null} size={120} round className="shadow-sm" />
            <span className="w-full truncate text-sm font-medium">{a}</span>
            <span className="text-xs text-fg-2">{summary(ts)}</span>
          </button>
        ))}
      </div>
    )
  } else if (openList) {
    body = (
      <>
        <button onClick={() => setOpenList(null)} className="mb-4 flex items-center gap-1 text-sm text-fg-2 hover:text-fg">
          Playlists <ChevronRight size={14} aria-hidden />
        </button>
        <Header cover={listTracks.find((t) => t.has_thumbnail)?.id ?? null} kicker="Playlist" title={openList.name} sub={summary(listTracks)}>
          <PlayButtons tracks={listTracks} />
          <button onClick={() => setNaming({ kind: 'rename', p: openList })} className="flex items-center gap-1.5 rounded-full px-3 py-1.5 text-sm hover:bg-surface-2">
            <PencilLine size={16} aria-hidden /> Rename
          </button>
          <button
            onClick={async () => {
              if (!(await ask(`Delete the playlist "${openList.name}"? The songs stay in your library.`, 'Delete playlist', true))) return
              void api.deletePlaylist(openList.id).then(() => {
                setOpenList(null)
                void loadPlaylists()
                notify('Playlist deleted')
              })
            }}
            className="flex items-center gap-1.5 rounded-full px-3 py-1.5 text-sm text-danger hover:bg-surface-2"
          >
            <Trash2 size={16} aria-hidden /> Delete
          </button>
        </Header>
        {listTracks.length ? (
          <SongList
            tracks={listTracks}
            onMenu={onMenu}
            reorder={(from, to) => {
              if (to < 0 || to >= listTracks.length) return
              const ids = listTracks.map((t) => t.id)
              const [x] = ids.splice(from, 1)
              ids.splice(to, 0, x)
              setOpenList({ ...openList, tracks: ids })
              void api.playlistTracks(openList.id, { order: ids }).then(setOpenList, (e) => notify((e as Error).message, true))
            }}
          />
        ) : (
          <p className="py-12 text-center text-sm text-fg-2">This playlist is empty. In Songs, use the ⋯ menu next to a song and choose this playlist.</p>
        )}
      </>
    )
  } else {
    body = (
      <div className="grid grid-cols-[repeat(auto-fill,minmax(160px,1fr))] gap-5">
        <button onClick={() => setNaming({ kind: 'new', add: [] })} className="flex aspect-square flex-col items-center justify-center gap-2 rounded-lg border border-dashed border-line text-sm text-fg-2 hover:border-accent hover:text-fg">
          <Plus size={28} strokeWidth={1.5} aria-hidden /> New playlist
        </button>
        {playlists.map((p) => (
          <button key={p.id} onClick={() => api.playlist(p.id).then(setOpenList, (e) => notify((e as Error).message, true))} className="group min-w-0 text-left">
            <span className="block aspect-square w-full overflow-hidden rounded-lg bg-surface-2 shadow-sm">
              {p.cover ? (
                <img src={api.thumbnailUrl(p.cover)} alt="" loading="lazy" className="size-full object-cover" />
              ) : (
                <span className="flex size-full items-center justify-center text-fg-2">
                  <ListMusic size={44} strokeWidth={1.2} aria-hidden />
                </span>
              )}
            </span>
            <span className="mt-2 block truncate text-sm font-medium">{p.name}</span>
            <span className="block text-xs text-fg-2">
              {p.count} {p.count === 1 ? 'song' : 'songs'}
            </span>
          </button>
        ))}
      </div>
    )
  }

  return (
    <>
      {pending > 0 && (
        <p role="status" className="mb-4 flex items-center gap-2 rounded-lg bg-accent-soft px-3 py-2 text-sm">
          <LoaderCircle size={14} className="animate-spin" aria-hidden /> Reading tags and covers of {pending} {pending === 1 ? 'song' : 'songs'} stored before this version…
        </p>
      )}
      {body}
      {songMenu}
      {naming && (
        <NameDialog
          title={naming.kind === 'new' ? 'New playlist' : 'Rename playlist'}
          initial={naming.kind === 'rename' ? naming.p.name : ''}
          confirmLabel={naming.kind === 'new' ? 'Create' : 'Rename'}
          onClose={() => setNaming(null)}
          onSubmit={async (name) => {
            const n = naming
            setNaming(null)
            try {
              if (n.kind === 'new') {
                const p = await api.createPlaylist(name, n.add.map((t) => t.id))
                notify(n.add.length ? `Added to ${p.name}` : `Created ${p.name}`)
              } else {
                const p = await api.renamePlaylist(n.p.id, name)
                if (openList?.id === p.id) setOpenList(p)
              }
              void loadPlaylists()
            } catch (e) {
              notify((e as Error).message, true)
            }
          }}
        />
      )}
    </>
  )
}

/** The bar along the bottom while music is loaded: in every view. */
export function NowPlayingBar() {
  const p = usePlayer()
  const [queueOpen, setQueueOpen] = useState(false)
  const [drag, setDrag] = useState<number | null>(null)
  const t = p.queue[p.index]
  if (!t) return null
  const d = p.duration || t.duration || 0
  const shown = drag ?? p.time
  const VolIcon = p.muted || p.volume === 0 ? VolumeX : p.volume < 0.5 ? Volume1 : Volume2
  const btn = 'rounded-full p-1.5 text-fg-2 hover:bg-surface-2 hover:text-fg disabled:opacity-40'
  const RepeatIcon = p.repeat === 'one' ? Repeat1 : Repeat
  return (
    <div className="relative">
      <div role="region" aria-label="Now playing" className="now-playing grid grid-cols-[minmax(0,1fr)_minmax(0,1.4fr)_minmax(0,1fr)] items-center gap-4 border-t border-line bg-surface px-4 py-2 max-md:grid-cols-[minmax(0,1fr)_auto]">
        <div className="flex min-w-0 items-center gap-3">
          <Cover id={t.has_thumbnail ? t.id : null} size={44} />
          <div className="min-w-0">
            <div className="truncate text-sm font-medium">{t.title || t.name}</div>
            <div className="truncate text-xs text-fg-2">
              {p.error ? <span className="text-danger">{p.error}</span> : [t.artist || UNKNOWN_ARTIST, t.album].filter(Boolean).join(' · ')}
            </div>
          </div>
        </div>
        <div className="flex min-w-0 flex-col items-center gap-0.5">
          <div className="flex items-center gap-1">
            <button onClick={() => player.setShuffle(!p.shuffle)} aria-pressed={p.shuffle} aria-label="Shuffle" title="Shuffle" className={`${btn} ${p.shuffle ? 'text-accent' : ''}`}>
              <Shuffle size={16} aria-hidden />
            </button>
            <button onClick={() => player.prev()} aria-label="Previous" className={btn}>
              <SkipBack size={18} fill="currentColor" aria-hidden />
            </button>
            <button onClick={() => player.toggle()} aria-label={p.playing ? 'Pause' : 'Play'} className="flex size-9 items-center justify-center rounded-full bg-fg text-bg hover:scale-105">
              {p.buffering && p.playing ? <LoaderCircle size={18} className="animate-spin" aria-hidden /> : p.playing ? <Pause size={18} fill="currentColor" aria-hidden /> : <Play size={18} fill="currentColor" className="ml-0.5" aria-hidden />}
            </button>
            <button onClick={() => player.next()} aria-label="Next" className={btn}>
              <SkipForward size={18} fill="currentColor" aria-hidden />
            </button>
            <button
              onClick={() => player.setRepeat(p.repeat === 'off' ? 'all' : p.repeat === 'all' ? 'one' : 'off')}
              aria-label={`Repeat: ${p.repeat}`}
              title={p.repeat === 'off' ? 'Repeat' : p.repeat === 'all' ? 'Repeat all' : 'Repeat one'}
              className={`${btn} ${p.repeat !== 'off' ? 'text-accent' : ''}`}
            >
              <RepeatIcon size={16} aria-hidden />
            </button>
          </div>
          <div className="flex w-full items-center gap-2 max-md:hidden">
            <span className="num w-10 text-right text-[11px] text-fg-2">{formatTime(shown)}</span>
            <div className="relative h-1 flex-1 rounded-full bg-surface-2">
              <div className="absolute inset-y-0 left-0 rounded-full bg-line" style={{ width: `${p.buffered * 100}%` }} />
              <div className="absolute inset-y-0 left-0 rounded-full bg-accent" style={{ width: d ? `${(shown / d) * 100}%` : 0 }} />
              <input
                type="range"
                min={0}
                max={d || 1}
                step={0.1}
                value={Math.min(shown, d || 1)}
                onChange={(e) => setDrag(Number(e.target.value))}
                onPointerUp={() => {
                  if (drag !== null) player.seek(drag)
                  setDrag(null)
                }}
                onKeyUp={() => {
                  if (drag !== null) player.seek(drag)
                  setDrag(null)
                }}
                aria-label="Seek"
                aria-valuetext={`${formatTime(shown)} of ${formatTime(d)}`}
                className="absolute inset-0 h-full w-full cursor-pointer opacity-0"
              />
            </div>
            <span className="num w-10 text-[11px] text-fg-2">{formatTime(d)}</span>
          </div>
        </div>
        <div className="flex items-center justify-end gap-1 max-md:hidden">
          <button onClick={() => setQueueOpen((o) => !o)} aria-pressed={queueOpen} aria-label="Queue" title="Queue" className={`${btn} ${queueOpen ? 'text-accent' : ''}`}>
            <ListMusic size={18} aria-hidden />
          </button>
          <button onClick={() => player.toggleMute()} aria-label={p.muted ? 'Unmute' : 'Mute'} className={btn}>
            <VolIcon size={18} aria-hidden />
          </button>
          <input
            type="range"
            min={0}
            max={1}
            step={0.01}
            value={p.muted ? 0 : p.volume}
            onChange={(e) => player.setVolume(Number(e.target.value))}
            aria-label="Volume"
            className="w-24 accent-[var(--accent)]"
          />
        </div>
      </div>
      {queueOpen && <QueuePanel onClose={() => setQueueOpen(false)} />}
    </div>
  )
}

function QueuePanel({ onClose }: { onClose: () => void }) {
  const p = usePlayer()
  const ref = useRef<HTMLDivElement>(null)
  useEffect(() => {
    ref.current?.querySelector('[aria-current="true"]')?.scrollIntoView({ block: 'center' })
  }, [])
  const btn = 'rounded p-1 text-fg-2 hover:bg-surface-2 hover:text-fg disabled:opacity-30'
  return (
    <div ref={ref} role="dialog" aria-label="Queue" className="queue-panel absolute bottom-full right-3 z-30 mb-2 flex max-h-[min(65vh,520px)] w-[22rem] max-w-[calc(100vw-1.5rem)] flex-col rounded-xl border border-line bg-surface shadow-2xl">
      <div className="flex items-center gap-2 border-b border-line px-4 py-2.5">
        <h2 className="flex-1 font-semibold">Queue</h2>
        <label className="flex items-center gap-1.5 text-xs text-fg-2" title="The next song is loaded ahead and starts the moment this one ends">
          <input type="checkbox" checked={p.gapless} onChange={(e) => player.setGapless(e.target.checked)} className="accent-[var(--accent)]" /> Gapless
        </label>
        <button onClick={() => player.clear()} className="rounded px-2 py-0.5 text-xs text-fg-2 hover:bg-surface-2 hover:text-fg">
          Clear
        </button>
        <button onClick={onClose} aria-label="Close queue" className={btn}>
          <X size={16} />
        </button>
      </div>
      <ol className="overflow-y-auto p-1.5">
        {p.queue.map((t, i) => (
          <li
            key={`${t.id}-${i}`}
            aria-current={i === p.index}
            className={`group flex items-center gap-2.5 rounded-md px-2 py-1.5 ${i === p.index ? 'bg-accent-soft' : 'hover:bg-surface-2'} ${i < p.index ? 'opacity-60' : ''}`}
          >
            <button onClick={() => player.jump(i)} className="flex min-w-0 flex-1 items-center gap-2.5 text-left">
              <Cover id={t.has_thumbnail ? t.id : null} size={32} />
              <span className="min-w-0">
                <span className={`block truncate text-sm ${i === p.index ? 'font-medium text-accent' : ''}`}>{t.title || t.name}</span>
                <span className="block truncate text-xs text-fg-2">{t.artist || UNKNOWN_ARTIST}</span>
              </span>
            </button>
            <span className="invisible flex group-hover:visible touch:visible">
              <button onClick={() => player.move(i, i - 1)} disabled={i === 0} aria-label="Move up" className={btn}>
                <ArrowUp size={14} />
              </button>
              <button onClick={() => player.move(i, i + 1)} disabled={i === p.queue.length - 1} aria-label="Move down" className={btn}>
                <ArrowDown size={14} />
              </button>
              <button onClick={() => player.removeAt(i)} aria-label="Remove from queue" className={btn}>
                <X size={14} />
              </button>
            </span>
          </li>
        ))}
      </ol>
    </div>
  )
}

/** Choose a playlist for several songs at once. */
export function PlaylistPicker({ onPick, onClose }: { onPick: (p: Playlist | string) => void; onClose: () => void }) {
  const [lists, setLists] = useState<Playlist[] | null>(null)
  const [name, setName] = useState('')
  useEffect(() => {
    api.playlists().then(setLists, () => setLists([]))
  }, [])
  return (
    <Modal title="Add to playlist" onClose={onClose}>
      <div className="max-h-64 space-y-0.5 overflow-y-auto">
        {lists?.map((p) => (
          <button key={p.id} onClick={() => onPick(p)} className="flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left text-sm hover:bg-surface-2">
            <ListMusic size={16} className="text-fg-2" aria-hidden /> {p.name}
          </button>
        ))}
      </div>
      <form
        className="mt-3 flex gap-2"
        onSubmit={(e) => {
          e.preventDefault()
          if (name.trim()) onPick(name.trim())
        }}
      >
        <input value={name} onChange={(e) => setName(e.target.value)} placeholder="New playlist name" aria-label="New playlist name" className="min-w-0 flex-1 rounded-lg border border-line bg-surface px-3 py-1.5 text-sm outline-none focus:border-accent" />
        <button type="submit" disabled={!name.trim()} className="rounded-lg bg-accent px-3 py-1.5 text-sm text-on-accent disabled:opacity-50">
          Create
        </button>
      </form>
    </Modal>
  )
}
