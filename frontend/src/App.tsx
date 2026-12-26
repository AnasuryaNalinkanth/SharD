import {
  ArrowUpDown,
  Menu as MenuIcon,
  ChevronRight,
  Clock,
  CloudUpload,
  Download,
  FolderInput,
  FolderSync,
  ImageMinus,
  ImagePlus,
  PencilLine,
  RotateCcw,
  Star,
  X,
  FolderPlus,
  HardDrive,
  Images,
  LayoutGrid,
  Link2,
  List,
  LogOut,
  Moon,
  Sun,
  Plus,
  ChevronsUpDown,
  RefreshCw,
  Search,
  Settings,
  ShieldCheck,
  Palette,
  Trash2,
  Upload,
  Film,
  Music2,
  Minimize2,
  MonitorPlay,
} from 'lucide-react'
import { useCallback, useEffect, useMemo, useRef, useState, Fragment, type MouseEvent, type ReactNode } from 'react'
import { api, formatBytes, sharing, shrink, updates, type BotCheck, type BulkAction, type Share, type UpdateInfo, type DiscordUser, type FileInfo, type FileKind, type FolderInfo, type Job, type RecentFile, type StorageSettings as StorageInfo, type Usage, type Album, type DuplicateGroup } from './api'
import { ContextMenu } from './components/ContextMenu'
import { MoveDialog, NameDialog } from './components/Dialogs'
import { FileGrid } from './components/FileGrid'
import { fileKey, folderKey, useDropTarget } from './selection'
import { UsageMeter, UsagePanel } from './components/Usage'
import { AlbumCards, AlbumPicker, DuplicateList, Scrubber, Timeline } from './components/Photos'
import { byMonth, photoDate } from './photos'
import { VersionDialog } from './components/Versions'
import { SyncView } from './components/Sync'
import { DirectTransfers } from './components/DirectTransfers'
import { useReceiveNews } from './components/QuickShards'
import { ShareDialog, SharingView } from './components/Sharing'
import { PrivacySettings } from './components/PrivacySettings'
import { StorageSettings } from './components/StorageSettings'
import { Onboarding, SetupBanner, type SetupState } from './components/Onboarding'
import { AppearanceSettings, savedTheme } from './components/Appearance'
import { RetroFrame, ThemeContext, isRetro, useOwnFrame, type Menu } from './components/RetroFrame'
import { RetroIcon, type RetroIconName } from './components/RetroIcons'
import { TransferList, type LocalUpload } from './components/Transfers'
import { BotBanner, UpdateBanner, checkBot } from './components/Updates'
import { Viewer } from './components/Viewer'
import { ActivityView } from './components/Activity'
import { SecurityView } from './components/Security'
import { FOLDER_MENU, TRASH_MENU, canShrink, fileMenu, type MenuAction, type MenuItems } from './menus'
import { makeThumbnail, thumbSourceFor } from './previews'
import { MUSIC_TABS, MusicView, NowPlayingBar, type MusicTab } from './components/Music'
import { VideosView } from './components/Videos'
import { ImportView } from './components/Import'
import { ShrinkView } from './components/Shrink'
import { player } from './player'
import type { Track } from './api'
import { ask } from './components/Ask'
import { isPhone, MENU_CLICK, PC, place } from './platform'
import { closeTopmost, setWorking } from './phone'
import { downloadWarning } from './risk'

type View = 'drive' | 'recent' | 'starred' | 'photos' | 'videos' | 'music' | 'import' | 'shrink' | 'sharing' | 'sync' | 'trash' | 'transfers' | 'security' | 'settings'
type SecurityTab = 'activity' | 'key'

/** Something a menu or dialog acts on. */
type Target = { file: FileInfo; folder?: undefined } | { folder: FolderInfo; file?: undefined }
type Dialog =
  | { kind: 'new-folder' }
  | { kind: 'rename'; target: Target }
  | { kind: 'move'; target: Target }
  | { kind: 'move-many'; keys: string[] }
  | { kind: 'new-album'; files: string[] }
  | { kind: 'rename-album'; album: Album }
  | { kind: 'album-pick'; files: string[] }

type PhotoTab = 'library' | 'favorites' | 'albums' | 'duplicates'
const PHOTO_TABS: { id: PhotoTab; label: string }[] = [
  { id: 'library', label: 'Library' },
  { id: 'favorites', label: 'Favorites' },
  { id: 'albums', label: 'Albums' },
  { id: 'duplicates', label: 'Duplicates' },
]
const isMedia = (f: FileInfo) => f.kind === 'image' || f.kind === 'video'

const KIND_FILTERS: { value: '' | FileKind; label: string }[] = [
  { value: '', label: 'Any type' },
  { value: 'image', label: 'Images' },
  { value: 'video', label: 'Videos' },
  { value: 'audio', label: 'Audio' },
  { value: 'document', label: 'Documents' },
  { value: 'archive', label: 'Archives' },
  { value: 'file', label: 'Other' },
]

const DATE_FILTERS = [
  { value: '', label: 'Any time' },
  { value: '1', label: 'Today' },
  { value: '7', label: 'Past 7 days' },
  { value: '30', label: 'Past 30 days' },
  { value: '365', label: 'Past year' },
]

function sinceDays(days: string): string | undefined {
  if (!days) return undefined
  const d = new Date()
  d.setHours(0, 0, 0, 0) // local midnight, sent as a UTC time
  d.setDate(d.getDate() - (Number(days) - 1))
  return d.toISOString()
}

const selectCls =
  'rounded-lg border border-line bg-surface px-2 py-1.5 text-sm text-fg outline-none focus:border-accent'

/** The look picked in Settings, remembered on this computer. */
function useTheme() {
  const [theme, setTheme] = useState(savedTheme)
  useEffect(() => {
    document.documentElement.dataset.theme = theme
    localStorage.setItem('shard-theme', theme)
  }, [theme])
  return [theme, setTheme] as const
}

/** A place items can be dropped on to move them there (breadcrumb, Drive). */
function DropButton({
  onDropKeys,
  className,
  children,
  ...rest
}: { onDropKeys?: (keys: string[]) => void; className: string; children: ReactNode } & React.ButtonHTMLAttributes<HTMLButtonElement>) {
  const target = useDropTarget(onDropKeys)
  return (
    <button {...rest} {...target.props} className={`${className} ${target.over ? 'bg-accent-soft ring-2 ring-accent' : ''}`}>
      {children}
    </button>
  )
}

type AccountAction = 'settings' | 'security' | 'mono' | 'whitespace' | 'themes' | 'update' | 'signout'
type NewAction = 'upload' | 'folder' | 'import' | 'shrink'
const NEW_MENU: MenuItems<NewAction> = [
  { action: 'upload', label: 'Upload files', Icon: Upload },
  { action: 'folder', label: 'New folder', Icon: FolderPlus },
  '-',
  { action: 'import', label: 'Import from YouTube', Icon: MonitorPlay },
  ...(isPhone ? [] : [{ action: 'shrink', label: 'Shrink videos', Icon: Minimize2 } as const]),
]

export default function App({ user, onSignOut }: { user: DiscordUser; onSignOut: () => void }) {
  const [theme, setTheme] = useTheme()
  const retro = isRetro(theme) ? theme : null
  useOwnFrame()
  /** a period icon in the retro themes, the usual one otherwise */
  const ic = (name: RetroIconName, modern: ReactNode, size = 16) => (retro ? <RetroIcon name={name} size={size} /> : modern)
  const [view, setView] = useState<View>('drive')
  const [navOpen, setNavOpen] = useState(false) // the sidebar, on a phone
  const [toShrink, setToShrink] = useState<File[]>([]) // dropped on the Shrink page
  const [receiveInto, setReceiveInto] = useState<string | null>(null) // folder for a new QuickSharDs link
  const [securityTab, setSecurityTab] = useState<SecurityTab>('activity')
  const [files, setFiles] = useState<FileInfo[] | null>(null)
  const [loadError, setLoadError] = useState<string | null>(null)
  const [query, setQuery] = useState('')
  const [layout, setLayout] = useState<'grid' | 'list'>('grid')
  const [viewing, setViewing] = useState<FileInfo | null>(null)
  const [menu, setMenu] = useState<{ target: Target; x: number; y: number } | null>(null)
  const [folders, setFolders] = useState<FolderInfo[]>([])
  const [openFolder, setFolderId] = useState('') // "" = top level of Drive
  const [trashFiles, setTrashFiles] = useState<FileInfo[]>([])
  const [kindFilter, setKindFilter] = useState<'' | FileKind>('')
  const [dateFilter, setDateFilter] = useState('')
  const [scope, setScope] = useState<'all' | 'here'>('all')
  const [results, setResults] = useState<FileInfo[] | null>(null)
  const [dialog, setDialog] = useState<Dialog | null>(null)
  // what the Share dialog is for: one file, a folder, or a selection
  const [sharingFile, setSharingFile] = useState<{
    key: string
    name: string
    files: string[]
    folders: string[]
    busy: boolean
    share: Share | null
    error: string | null
  } | null>(null)
  const shareItems = (name: string, files: string[], folders: string[]) =>
    setSharingFile({ key: crypto.randomUUID(), name, files, folders, busy: false, share: null, error: null })
  const [transfers, setTransfers] = useState<LocalUpload[]>([])
  const [jobs, setJobs] = useState<Job[]>([])
  const jobStates = useRef(new Map<string, Job['state']>())
  const [dragging, setDragging] = useState(false)
  const [toast, setToast] = useState<{ text: string; error?: boolean } | null>(null)
  const [update, setUpdate] = useState<UpdateInfo | null>(null)
  const [checkingUpdate, setCheckingUpdate] = useState(false)
  const [botCheck, setBotCheck] = useState<BotCheck | null>(null)
  const [storage, setStorage] = useState<StorageInfo | null>(null)
  // the guided setup, while it is open in place of the app
  const [setup, setSetup] = useState<{ start: 'storage' | 'key'; first: boolean } | null>(null)
  const [usage, setUsage] = useState<Usage | null>(null)
  const [recents, setRecents] = useState<RecentFile[]>([])
  const [selected, setSelected] = useState<Set<string>>(new Set())
  const anchor = useRef<string | null>(null) // where a Shift-click range starts
  const [versionsFor, setVersionsFor] = useState<FileInfo | null>(null)
  const [photoTab, setPhotoTab] = useState<PhotoTab>('library')
  const [albums, setAlbums] = useState<Album[] | null>(null)
  const [openAlbum, setOpenAlbum] = useState<Album | null>(null)
  const [dupes, setDupes] = useState<DuplicateGroup[] | null>(null)
  const [tracks, setTracks] = useState<Track[] | null>(null)
  const [musicPending, setMusicPending] = useState(0)
  const [musicTab, setMusicTab] = useState<MusicTab>('songs')
  const scrollRef = useRef<HTMLElement>(null)
  const [popup, setPopup] = useState<{ kind: 'account' | 'new'; x: number; y: number } | null>(null)
  const closePopup = useCallback(() => setPopup(null), [])
  const inputRef = useRef<HTMLInputElement>(null)
  const queue = useRef<{ file: File; key: string; ctrl: AbortController; folder: string }[]>([])
  const busy = useRef(false)
  // thumbnails drawn from the local file while it uploads, sent once stored
  const pendingThumbs = useRef(new Map<string, Promise<Blob | null>>())
  const byId = useMemo(() => new Map(folders.map((f) => [f.id, f])), [folders])
  // if the open folder was trashed or deleted, show the top level
  const folderId = byId.get(openFolder)?.in_trash === false ? openFolder : ''

  const notify = useCallback((text: string, error = false) => {
    setToast({ text, error })
    window.setTimeout(() => setToast((t) => (t?.text === text ? null : t)), 5000)
  }, [])

  const refresh = useCallback(async () => {
    try {
      const [all, dirs, trash] = await Promise.all([api.list(), api.folders(), api.search({ trash: true })])
      setFiles(all)
      setFolders(dirs)
      setTrashFiles(trash)
      setLoadError(null)
      api.usage().then(setUsage, () => undefined)
      api.recent().then(setRecents, () => undefined)
    } catch (e) {
      setLoadError((e as Error).message)
    }
  }, [])

  useEffect(() => {
    void refresh()
    api.storageSettings().then(
      (s) => {
        setStorage(s)
        // signed in, but nobody chose where files go: finish setting up first
        if (s.provider === 'local' && !s.has_token && !s.token_lost && s.setup === '') setSetup({ start: 'storage', first: true })
      },
      () => undefined,
    )
  }, [refresh])

  const saveSetup = (value: SetupState) => {
    if (!value) return
    setStorage((s) => s && { ...s, setup: value })
    void api.setSetup(value).catch(() => undefined)
  }
  const reminder = storage?.token_lost && storage.provider === 'discord' ? 'token' : storage?.setup === 'key' ? 'key' : storage?.setup === 'later' && storage.provider === 'local' ? 'later' : null

  const patch = (key: string, p: Partial<LocalUpload>) =>
    setTransfers((ts) => ts.map((t) => (t.key === key ? { ...t, ...p } : t)))

  // Uploads and saves run as backend jobs that survive a restart; poll them
  // while any is active, and react when one finishes.
  const tracked = useRef(0)
  const loadJobs = useCallback(async () => {
    let list: Job[]
    try {
      let seen: number
      do {
        seen = tracked.current
        list = await api.transfers()
      } while (seen !== tracked.current) // a job began meanwhile: this list may lack it
    } catch {
      return
    }
    for (const j of list) {
      const thumb = pendingThumbs.current.get(j.id)
      if (thumb && ['done', 'failed', 'cancelled'].includes(j.state)) {
        pendingThumbs.current.delete(j.id)
        if (j.state === 'done')
          void thumb.then((b) => b && api.putThumbnail(j.file_id, b).then(refresh)).catch(() => undefined)
      }
      const before = jobStates.current.get(j.id)
      if (before && before !== j.state) {
        if (j.state === 'done' && j.kind === 'upload') {
          void refresh()
          api.get(j.file_id).then(
            (f) => f.versions > 0 && notify(`${f.name} replaced the file of the same name; the previous copy is in Version history`),
            () => undefined,
          )
        }
        if (j.state === 'done' && j.kind !== 'upload') notify(`Saved a verified copy to ${place(j.dest)}`)
        if (j.state === 'held') notify(`${j.name}: ${j.error ?? ''} Choose under Transfers whether to keep it.`, true)
        if (j.state === 'failed') notify(`${j.name}: ${j.error ?? 'transfer failed'}`, true)
      }
      jobStates.current.set(j.id, j.state)
    }
    setJobs(list)
  }, [refresh, notify])

  const trackJob = useCallback((job: Job) => {
    tracked.current++
    jobStates.current.set(job.id, job.state)
    setJobs((js) => [job, ...js.filter((j) => j.id !== job.id)])
  }, [])

  // Look for a newer release once per launch; quietly skip if offline.
  useEffect(() => {
    updates.check().then((u) => u.update_available && setUpdate(u), () => undefined)
    void checkBot().then(setBotCheck)
  }, [])

  const checkForUpdates = async () => {
    setCheckingUpdate(true)
    try {
      const bot = await checkBot() // answered even if GitHub can't be reached
      setBotCheck(bot)
      const u = await updates.check(true)
      if (u.update_available) setUpdate(u)
      else notify(`You have the latest SharD (${u.current})${bot ? '. Your bot needs to be re-added, see the top of the window.' : ''}`)
    } catch (e) {
      notify((e as Error).message, true)
    } finally {
      setCheckingUpdate(false)
    }
  }

  const jobsActive = jobs.some((j) => ['queued', 'running', 'retrying'].includes(j.state))
  useEffect(() => {
    void loadJobs() // shows transfers resumed from last time
  }, [loadJobs])
  useEffect(() => {
    if (!jobsActive) return
    const timer = window.setInterval(() => void loadJobs(), 1000)
    return () => window.clearInterval(timer)
  }, [jobsActive, loadJobs])

  // folder sync queues uploads by itself: pick them up and show new folders
  const syncActivity = useCallback(() => {
    void loadJobs()
    void refresh()
  }, [loadJobs, refresh])

  // so does QuickSharDs, when someone sends a file
  useReceiveNews(notify, syncActivity)
  const receiveOpened = useCallback(() => setReceiveInto(null), [])

  const jobAction = useCallback(
    async (fn: (id: string) => Promise<Job>, id: string) => {
      try {
        trackJob(await fn(id))
      } catch (e) {
        notify((e as Error).message, true)
      }
      void loadJobs()
    },
    [trackJob, loadJobs, notify],
  )

  // One upload at a time keeps disk and memory use flat.
  const pump = useCallback(async () => {
    if (busy.current) return
    busy.current = true
    while (queue.current.length) {
      const { file, key, ctrl, folder } = queue.current.shift()!
      if (ctrl.signal.aborted) continue
      patch(key, { state: 'receiving' })
      const source = thumbSourceFor(file.type.split('/')[0], file.type)
      let thumb: Promise<Blob | null> | null = null
      if (source) {
        const local = URL.createObjectURL(file) // read from disk, nothing fetched
        thumb = makeThumbnail(source, local).finally(() => URL.revokeObjectURL(local))
      }
      try {
        const job = await api.upload(file, (sent) => patch(key, { sent }), ctrl.signal, folder)
        if (thumb) pendingThumbs.current.set(job.id, thumb)
        // the backend job takes over (storing, retries, resume, cancel)
        setTransfers((ts) => ts.filter((t) => t.key !== key))
        trackJob(job)
      } catch (e) {
        const err = e as Error
        patch(key, err.name === 'AbortError' ? { state: 'cancelled' } : { state: 'failed', error: err.message })
      }
    }
    busy.current = false
  }, [trackJob])

  // Uploads go into the Drive folder that is open (top level elsewhere).
  const uploadFolder = view === 'drive' ? folderId : ''
  const addUploads = useCallback(
    (list: FileList | File[]) => {
      const items = [...list].map((file) => {
        const key = crypto.randomUUID()
        const ctrl = new AbortController()
        return { file, key, ctrl, folder: uploadFolder }
      })
      if (!items.length) return
      setTransfers((ts) => [
        ...items.map(({ file, key, ctrl }) => ({
          key,
          name: file.name,
          size: file.size,
          sent: 0,
          state: 'queued' as const,
          cancel: () => {
            ctrl.abort()
            setTransfers((all) =>
              all.map((t) => (t.key === key && t.state === 'queued' ? { ...t, state: 'cancelled' } : t)),
            )
          },
        })),
        ...ts,
      ])
      queue.current.push(...items)
      void pump()
    },
    [pump, uploadFolder],
  )

  const save = useCallback(
    async (f: FileInfo) => {
      const warning = downloadWarning([f])
      if (warning && !(await ask(warning, 'Download anyway', true))) return
      try {
        const job = await api.save(f)
        if (job) {
          trackJob(job)
          notify(`Saving ${f.name}; progress is under Transfers`)
        }
      } catch (e) {
        notify((e as Error).message, true)
      }
    },
    [notify, trackJob],
  )

  /** Open in the viewer, and remember it for Recents (older versions aren't). */
  const openFile = useCallback((f: FileInfo) => {
    setViewing(f)
    if (!f.version_of) void api.opened(f.id).catch(() => undefined)
  }, [])

  // music: the library loads when Music is open (and after uploads), and
  // is polled while older songs still have their tags read
  const loadMusic = useCallback(async () => {
    try {
      const r = await api.music()
      setTracks(r.tracks)
      setMusicPending(r.pending)
      player.sync(r.tracks)
    } catch {
      /* shown when the view has no data */
    }
  }, [])
  useEffect(() => {
    if (view === 'music') void loadMusic()
  }, [view, files, loadMusic])
  useEffect(() => {
    if (view !== 'music' || !musicPending) return
    const t = window.setInterval(() => void loadMusic(), 2000)
    return () => window.clearInterval(t)
  }, [view, musicPending, loadMusic])

  /** A song opened from Drive, Recent or Starred plays in the music bar, with the songs around it. */
  const playAudio = useCallback(
    (f: FileInfo, list: FileInfo[]) => {
      const lib = new Map((tracks ?? []).map((t) => [t.id, t]))
      const asTrack = (x: FileInfo): Track =>
        lib.get(x.id) ?? {
          id: x.id, name: x.name, mime: x.mime, size: x.size, created_at: x.created_at, folder_id: x.folder_id, path: x.path,
          starred: x.starred, has_thumbnail: x.has_thumbnail, title: x.name.replace(/\.[^.]+$/, ''), artist: '', album: '',
          album_artist: '', genre: '', track: 0, disc: 0, year: 0, duration: 0, scanned: false,
        }
      const songs = list.filter((x) => x.kind === 'audio')
      player.playList(songs.map(asTrack), Math.max(0, songs.findIndex((x) => x.id === f.id)), false)
      if (!f.version_of) void api.opened(f.id).catch(() => undefined)
      if (!tracks) void loadMusic() // proper tags for what's queued
    },
    [tracks, loadMusic],
  )

  const saveZip = useCallback(
    async (fileIds: string[], folderIds: string[], name: string) => {
      const inside = new Set(folderIds)
      for (let n = -1; n !== inside.size; ) {
        n = inside.size
        for (const f of folders) if (inside.has(f.parent)) inside.add(f.id)
      }
      const all = [...(files ?? []), ...trashFiles].filter((f) => fileIds.includes(f.id) || inside.has(f.folder_id))
      const warning = downloadWarning(all)
      if (warning && !(await ask(warning, 'Download anyway', true))) return
      try {
        const job = await api.saveZip(fileIds, folderIds, name)
        if (job) {
          trackJob(job)
          notify(`Saving ${job.name}; progress is under Transfers`)
        }
      } catch (e) {
        notify((e as Error).message, true)
      }
    },
    [notify, trackJob, files, folders, trashFiles],
  )

  /** Change files on screen at once (star, rename, move), then ask SharD; put them back if it says no. */
  const optimistic = useCallback(
    async (ids: string[], change: (f: FileInfo) => FileInfo, request: () => Promise<unknown>, done?: string) => {
      const hit = new Set(ids)
      const apply = <T extends FileInfo>(list: T[]) => list.map((f) => (hit.has(f.id) ? (change(f) as T) : f))
      const before = { files, results, recents }
      setFiles((cur) => cur && apply(cur))
      setResults((cur) => cur && apply(cur))
      setRecents((cur) => apply(cur))
      try {
        await request()
        if (done) notify(done)
      } catch (e) {
        setFiles(before.files)
        setResults(before.results)
        setRecents(before.recents)
        notify((e as Error).message, true)
      }
      void refresh()
    },
    [files, results, recents, notify, refresh],
  )

  const run = useCallback(
    async (fn: () => Promise<unknown>, done?: string) => {
      try {
        await fn()
        if (done) notify(done)
      } catch (e) {
        notify((e as Error).message, true)
      }
      void refresh()
    },
    [notify, refresh],
  )

  /** Videos from SharD go to the Shrink page; the originals stay as they are. */
  const shrinkFiles = async (list: FileInfo[]) => {
    try {
      await shrink.add(list.map((f) => f.id))
      setView('shrink')
    } catch (e) {
      notify((e as Error).message, true)
    }
  }
  const shrinkTaken = useCallback(() => setToShrink([]), [])

  const onMenuAction = async (action: MenuAction, t: Target) => {
    const f = t.file
    const d = t.folder
    const name = f?.name ?? d!.name
    if (action === 'open') {
      if (f && f.kind === 'audio' && !f.version_of) playAudio(f, visible)
      else if (f) openFile(f)
      else {
        setView('drive')
        setFolderId(d!.id)
      }
    }
    if (action === 'save' && f) await save(f)
    if (action === 'save' && d) await saveZip([], [d.id], d.name)
    if (action === 'star' && f)
      await optimistic([f.id], (x) => ({ ...x, starred: !f.starred }), () => api.star(f.id, !f.starred), f.starred ? 'Star removed' : `Starred ${name}`)
    if (action === 'select') setSelected((cur) => new Set(cur).add(f ? fileKey(f) : folderKey(d!)))
    if (action === 'shrink' && f) await shrinkFiles([f])
    if (action === 'versions' && f) setVersionsFor(f)
    if (action === 'receive' && d) {
      setReceiveInto(d.id)
      setView('sharing')
    }
    if (action === 'share') shareItems(name, f ? [f.id] : [], d ? [d.id] : [])
    if (action === 'rename' || action === 'move') setDialog({ kind: action, target: t })
    if (action === 'check' && f) {
      try {
        const r = await api.check(f.id)
        if (r.ok) notify(`${f.name}: all ${r.chunks} chunks present and intact`)
        else
          notify(
            `${f.name}: ${r.missing.length} missing, ${r.corrupt.length} corrupt, ${r.unreadable.length} unreadable chunk(s)`,
            true,
          )
      } catch (e) {
        notify((e as Error).message, true)
      }
    }
    if (action === 'trash')
      await run(() => (f ? api.trash(f.id) : api.trashFolder(d!.id)), `"${name}" moved to the trash`)
    if (action === 'restore')
      await run(() => (f ? api.restoreFile(f.id) : api.restoreFolder(d!.id)), `"${name}" restored`)
    if (
      action === 'delete' &&
      (await ask(
        f
          ? `Delete "${name}" forever? Its stored pieces are removed and it can't be restored.`
          : `Delete "${name}" and everything in it forever? This can't be undone.`,
        'Delete forever',
        true,
      ))
    )
      await run(() => (f ? api.remove(f.id) : api.deleteFolder(d!.id)))
  }

  const signOut = async () => {
    if (await ask(`Sign out of SharD? Your files stay on this ${PC} for when you sign back in.`, 'Sign out')) onSignOut()
  }

  const emptyTrash = async () => {
    if (!(await ask('Empty the trash? Everything in it is deleted for good, including its stored pieces.', 'Empty trash', true))) return
    void run(async () => {
      const r = await api.emptyTrash()
      if (r.failed) notify(`${r.failed} file(s) couldn't be deleted (storage unreachable); they stay in the trash`, true)
    })
  }

  // --- selection and bulk actions ----------------------------------------------

  const clearSelection = useCallback(() => {
    setSelected(new Set())
    anchor.current = null
  }, [])

  /** Ctrl/plain click toggles; Shift-click selects the range from the last one. */
  const onSelect = useCallback((key: string, e: MouseEvent, ordered: string[]) => {
    setSelected((cur) => {
      const next = new Set(cur)
      const a = anchor.current ? ordered.indexOf(anchor.current) : -1
      const b = ordered.indexOf(key)
      if (e.shiftKey && a >= 0 && b >= 0) {
        for (const k of ordered.slice(Math.min(a, b), Math.max(a, b) + 1)) next.add(k)
      } else if (next.has(key)) next.delete(key)
      else next.add(key)
      return next
    })
    if (!e.shiftKey) anchor.current = key
  }, [])

  const split = (keys: Iterable<string>) => {
    const fileIds: string[] = []
    const folderIds: string[] = []
    for (const k of keys) (k.startsWith('f:') ? fileIds : folderIds).push(k.slice(2))
    return { fileIds, folderIds }
  }

  const bulk = useCallback(
    async (action: BulkAction, keys: Iterable<string>, folderId = '', done?: string) => {
      const { fileIds, folderIds } = split(keys)
      // star, unstar and move show at once; the list is reloaded after
      const change =
        action === 'star' || action === 'unstar'
          ? (f: FileInfo) => ({ ...f, starred: action === 'star' })
          : action === 'move'
            ? (f: FileInfo) => ({ ...f, folder_id: folderId })
            : null
      if (change) {
        const hit = new Set(fileIds)
        setFiles((cur) => cur && cur.map((f) => (hit.has(f.id) ? change(f) : f)))
      }
      try {
        const r = await api.bulk(action, fileIds, folderIds, folderId)
        if (r.failed.length) notify(`${r.done} done, ${r.failed.length} failed: ${r.failed[0].error}`, true)
        else if (done) notify(done.replace('{n}', String(r.done)))
      } catch (e) {
        notify((e as Error).message, true)
      }
      clearSelection()
      void refresh()
    },
    [notify, refresh, clearSelection],
  )

  const moveItems = useCallback(
    (keys: string[], dest: string) => {
      const name = dest ? (folders.find((f) => f.id === dest)?.name ?? 'folder') : 'Drive'
      void bulk('move', keys, dest, `Moved {n} ${keys.length === 1 ? 'item' : 'items'} to ${name}`)
    },
    [bulk, folders],
  )

  const downloadKeys = async (keys: string[]) => {
    const { fileIds, folderIds } = split(keys)
    const byFile = new Map([...(files ?? []), ...trashFiles, ...recents].map((f) => [f.id, f]))
    if (fileIds.length === 1 && !folderIds.length) {
      const f = byFile.get(fileIds[0])
      if (f) await save(f)
      return
    }
    const name = folderIds.length === 1 && !fileIds.length ? (folders.find((f) => f.id === folderIds[0])?.name ?? 'SharD') : 'SharD download'
    await saveZip(fileIds, folderIds, name)
    clearSelection()
  }

  // what a drag carries: the whole selection when the dragged item is in it
  const dragFor = useCallback((key: string) => (selected.has(key) ? [...selected] : [key]), [selected])

  // --- folders, search ---------------------------------------------------------


  const crumbs = useMemo(() => {
    const out: FolderInfo[] = []
    for (let f = byId.get(folderId); f && out.length < 40; f = byId.get(f.parent)) out.unshift(f)
    return out
  }, [byId, folderId])

  const q = query.trim()
  const searching = view === 'drive' && (q !== '' || kindFilter !== '' || dateFilter !== '')
  const searchIn = scope === 'here' && folderId ? folderId : undefined
  useEffect(() => {
    if (!searching) return
    let stale = false
    const timer = window.setTimeout(() => {
      api
        .search({ q, kind: kindFilter, since: sinceDays(dateFilter), folder: searchIn, recursive: !!searchIn })
        .then((r) => !stale && setResults(r))
        .catch((e) => !stale && notify((e as Error).message, true))
    }, 150)
    return () => {
      stale = true
      window.clearTimeout(timer)
    }
  }, [searching, q, kindFilter, dateFilter, searchIn, files, notify])

  const visible = useMemo((): FileInfo[] => {
    if (view === 'trash') return trashFiles
    if (view === 'recent') return recents
    if (view === 'starred') return (files ?? []).filter((f) => f.starred)
    let list = files ?? []
    if (view === 'photos') {
      if (photoTab === 'albums') list = openAlbum?.files ?? []
      else if (photoTab === 'duplicates') return (dupes ?? []).flatMap((g) => g.files)
      else list = list.filter((f) => isMedia(f) && (photoTab === 'library' || f.starred))
      const lq = q.toLowerCase()
      if (lq) list = list.filter((f) => f.name.toLowerCase().includes(lq))
      return photoTab === 'albums' ? list : [...list].sort((a, b) => photoDate(b).localeCompare(photoDate(a)))
    }
    if (searching) return results ?? []
    return list.filter((f) => f.folder_id === folderId)
  }, [files, trashFiles, recents, view, q, searching, results, folderId, photoTab, openAlbum, dupes])

  // Photos: albums and duplicate groups load when their tab is open and
  // reload whenever the file list changes
  const openAlbumId = openAlbum?.id
  useEffect(() => {
    if (view !== 'photos') return
    if (photoTab === 'albums') {
      api.albums().then(setAlbums, (e) => notify((e as Error).message, true))
      if (openAlbumId) api.album(openAlbumId).then(setOpenAlbum, () => setOpenAlbum(null))
    }
    if (photoTab === 'duplicates') api.duplicates().then(setDupes, (e) => notify((e as Error).message, true))
  }, [view, photoTab, files, openAlbumId, notify])

  const months = useMemo(
    () => (view === 'photos' && (photoTab === 'library' || photoTab === 'favorites') ? byMonth(visible) : []),
    [view, photoTab, visible],
  )

  const addToAlbum = useCallback(
    async (album: Album | null, name: string, fileIds: string[]) => {
      try {
        const a = album ? await api.albumFiles(album.id, fileIds) : await api.createAlbum(name, fileIds)
        notify(album ? `Added to ${a.name}` : `Made the album "${a.name}"`)
        if (openAlbum?.id === a.id) setOpenAlbum(a)
        api.albums().then(setAlbums, () => undefined)
      } catch (e) {
        notify((e as Error).message, true)
      }
      clearSelection()
    },
    [notify, openAlbum, clearSelection],
  )

  const visibleFolders = useMemo(() => {
    if (view === 'trash') return folders.filter((f) => f.trashed_at && !byId.get(f.parent)?.in_trash)
    if (view !== 'drive') return []
    const live = folders.filter((f) => !f.in_trash)
    if (searching) {
      if (kindFilter || dateFilter || !q) return []
      const words = q.toLowerCase().split(/\s+/)
      const inScope = (f: FolderInfo) => {
        if (!searchIn) return true
        for (let p = byId.get(f.parent); p; p = byId.get(p.parent)) if (p.id === searchIn) return true
        return false
      }
      return live.filter((f) => inScope(f) && words.every((w) => f.name.toLowerCase().includes(w)))
    }
    return live.filter((f) => f.parent === folderId).sort((a, b) => a.name.localeCompare(b.name))
  }, [folders, byId, view, searching, kindFilter, dateFilter, q, searchIn, folderId])

  const submitDialog = async (value: string) => {
    if (!dialog) return
    const d = dialog
    setDialog(null)
    if (d.kind === 'new-folder') return run(() => api.createFolder(value, folderId))
    if (d.kind === 'album-pick') return
    if (d.kind === 'new-album') {
      setPhotoTab('albums')
      return addToAlbum(null, value, d.files)
    }
    if (d.kind === 'rename-album')
      return run(async () => setOpenAlbum(await api.renameAlbum(d.album.id, value)), 'Album renamed')
    const dest = value === 'root' ? '' : value
    if (d.kind === 'move-many') return moveItems(d.keys, dest)
    const { file, folder } = d.target
    if (d.kind === 'rename')
      return file
        ? optimistic([file.id], (x) => ({ ...x, name: value }), () => api.updateFile(file.id, { name: value }))
        : run(() => api.updateFolder(folder!.id, { name: value }))
    const destName = dest ? byId.get(dest)?.name : 'Drive'
    return file
      ? optimistic([file.id], (x) => ({ ...x, folder_id: dest }), () => api.updateFile(file.id, { folder_id: dest }), `Moved to ${destName}`)
      : run(() => api.updateFolder(folder!.id, { parent: dest }), `Moved to ${destName}`)
  }

  // a folder can't move into itself or anything inside it
  const moveExclude = useMemo(() => {
    const moving =
      dialog?.kind === 'move'
        ? dialog.target.folder
          ? [dialog.target.folder.id]
          : []
        : dialog?.kind === 'move-many'
          ? dialog.keys.filter((k) => k.startsWith('d:')).map((k) => k.slice(2))
          : []
    const out = new Set<string>()
    if (!moving.length) return out
    for (const f of folders) for (let p: FolderInfo | undefined = f; p; p = byId.get(p.parent)) if (moving.includes(p.id)) out.add(f.id)
    return out
  }, [dialog, folders, byId])

  // selection is per view and folder
  useEffect(() => clearSelection(), [view, folderId, searching, photoTab, openAlbum?.id, clearSelection])
  const visibleKeys = useMemo(
    () => new Set([...visibleFolders.map(folderKey), ...visible.map(fileKey)]),
    [visible, visibleFolders],
  )
  const sel = useMemo(() => [...selected].filter((k) => visibleKeys.has(k)), [selected, visibleKeys])
  const selFiles = useMemo(() => visible.filter((f) => selected.has(fileKey(f))), [visible, selected])
  const canSelect = view === 'drive' || view === 'photos' || view === 'trash' || view === 'recent' || view === 'starred'

  useEffect(() => {
    if (!canSelect) return
    const onKey = (e: KeyboardEvent) => {
      const t = e.target as HTMLElement
      if (t.tagName === 'INPUT' || t.tagName === 'TEXTAREA' || t.tagName === 'SELECT' || viewing || dialog || menu) return
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'a') {
        e.preventDefault()
        setSelected(new Set(visibleKeys))
      } else if (e.key === 'Escape' && sel.length) clearSelection()
      else if (e.key === 'Delete' && sel.length && view !== 'trash') void bulk('trash', sel, '', 'Moved {n} to the trash')
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [canSelect, visibleKeys, sel, view, viewing, dialog, menu, bulk, clearSelection])
  const activeTransfers =
    transfers.filter((t) => t.state === 'queued' || t.state === 'receiving').length +
    jobs.filter((j) => ['queued', 'running', 'retrying', 'held'].includes(j.state)).length

  const allNav: { label?: string; items: { id: View; label: string; Icon: typeof HardDrive; badge?: number }[] }[] = [
    {
      label: 'Files',
      items: [
        { id: 'drive', label: 'Drive', Icon: HardDrive },
        { id: 'recent', label: 'Recent', Icon: Clock },
        { id: 'starred', label: 'Starred', Icon: Star },
      ],
    },
    {
      label: 'Media',
      items: [
        { id: 'photos', label: 'Photos', Icon: Images },
        { id: 'videos', label: 'Videos', Icon: Film },
        { id: 'music', label: 'Music', Icon: Music2 },
      ],
    },
    {
      label: 'Share and sync',
      items: [
        { id: 'sharing', label: 'Sharing', Icon: Link2 },
        { id: 'sync', label: 'Folder sync', Icon: FolderSync },
      ],
    },
    {
      items: [
        { id: 'transfers', label: 'Transfers', Icon: ArrowUpDown, badge: activeTransfers },
        { id: 'trash', label: 'Trash', Icon: Trash2 },
      ],
    },
  ]
  // a phone doesn't let an app watch other folders
  const nav = isPhone ? allNav.map((g) => ({ ...g, items: g.items.filter((n) => n.id !== 'sync') })) : allNav

  useEffect(() => {
    setWorking(activeTransfers > 0)
  }, [activeTransfers])
  // the phone's Back: close what is open, then up a folder, then Drive, then leave
  useEffect(() => {
    if (!isPhone) return
    window.__shardBack = () => {
      if (closeTopmost()) return true
      if (navOpen) setNavOpen(false)
      else if (selected.size) clearSelection()
      else if (setup) return false
      else if (view === 'photos' && openAlbum) setOpenAlbum(null)
      else if (view !== 'drive') setView('drive')
      else if (query || kindFilter || dateFilter) {
        setQuery('')
        setKindFilter('')
        setDateFilter('')
      } else if (folderId) setFolderId(byId.get(folderId)?.parent ?? '')
      else return false
      return true
    }
    return () => {
      window.__shardBack = undefined
    }
  }, [navOpen, selected, clearSelection, setup, view, openAlbum, query, kindFilter, dateFilter, folderId, byId])

  const newFolder = () => {
    if (view !== 'drive') setView('drive')
    setDialog({ kind: 'new-folder' })
  }
  const accountMenu: MenuItems<AccountAction> = [
    { action: 'settings', label: 'Settings', Icon: Settings },
    { action: 'security', label: 'Security', Icon: ShieldCheck },
    '-',
    { action: 'mono', label: 'Monochrome', Icon: Moon, checked: theme === 'mono' },
    { action: 'whitespace', label: 'Whitespace', Icon: Sun, checked: theme === 'whitespace' },
    { action: 'themes', label: 'More themes…', Icon: Palette },
    '-',
    { action: 'update', label: 'Check for updates', Icon: RefreshCw },
    '-',
    { action: 'signout', label: 'Sign out', Icon: LogOut },
  ]
  const onAccount = (a: AccountAction) => {
    if (a === 'mono' || a === 'whitespace') setTheme(a)
    else if (a === 'update') void checkForUpdates()
    else if (a === 'signout') void signOut()
    else setView(a === 'security' ? 'security' : 'settings')
  }
  const onNew = (a: NewAction) => {
    if (a === 'upload') inputRef.current?.click()
    else if (a === 'folder') newFolder()
    else setView(a)
  }
  /** for a button that opens a menu: a second click closes it */
  const opens = (kind: 'account' | 'new') => ({
    'aria-haspopup': 'menu' as const,
    'aria-expanded': popup?.kind === kind,
    onMouseDown: (e: MouseEvent) => popup?.kind === kind && e.stopPropagation(),
    onClick: (e: MouseEvent<HTMLElement>) => {
      const at = e.currentTarget.getBoundingClientRect()
      setPopup(popup?.kind === kind ? null : { kind, x: kind === 'new' ? at.right - 224 : at.left, y: kind === 'new' ? at.bottom + 4 : at.top - 4 })
    },
  })

  const title = { drive: 'Drive', recent: 'Recent', starred: 'Starred', photos: 'Photos', videos: 'Videos', music: 'Music', import: 'Import from YouTube', shrink: 'Shrink videos', sharing: 'Sharing', sync: 'Folder sync', trash: 'Trash', transfers: 'Transfers', security: 'Security', settings: 'Settings' }[view]

  const barBtn = 'flex items-center gap-1.5 rounded-lg px-2.5 py-1.5 text-sm hover:bg-surface-2'
  const layoutToggle = (
    <div className="ml-auto flex rounded-lg border border-line" role="group" aria-label="Layout">
      {(['grid', 'list'] as const).map((l) => (
        <button
          key={l}
          onClick={() => setLayout(l)}
          aria-pressed={layout === l}
          aria-label={l === 'grid' ? 'Grid view' : 'List view'}
          className={`p-1.5 ${layout === l ? 'bg-surface-2 text-fg' : 'text-fg-2'}`}
        >
          {l === 'grid' ? <LayoutGrid size={16} /> : <List size={16} />}
        </button>
      ))}
    </div>
  )

  const app = setup && storage ? (
    <Onboarding
      start={setup.start}
      first={setup.first}
      name={user.display_name}
      storage={storage}
      onStorage={(s) => {
        setStorage({ ...s, setup: storage.setup })
        void checkBot().then(setBotCheck)
      }}
      onRestored={() => void refresh()}
      onClose={(value) => {
        setSetup(null)
        if (value) saveSetup(value)
        if (value === 'done') notify(isPhone ? 'SharD is ready. Press New to add files.' : 'SharD is ready. Drop files anywhere to upload them.')
      }}
    />
  ) : (
    <div
      className="flex h-full"
      onDragOver={(e) => {
        if (![...e.dataTransfer.types].includes('Files')) return
        e.preventDefault()
        setDragging(true)
      }}
      onDragLeave={(e) => e.relatedTarget === null && setDragging(false)}
      onDrop={(e) => {
        e.preventDefault()
        setDragging(false)
        if (view === 'shrink') setToShrink([...e.dataTransfer.files])
        else addUploads(e.dataTransfer.files)
      }}
    >
      {navOpen && <div className="fixed inset-0 z-30 bg-overlay sm:hidden" onClick={() => setNavOpen(false)} aria-hidden />}
      <aside
        onClick={(e) => (e.target as Element).closest('button') && setNavOpen(false)}
        className={`flex w-56 shrink-0 flex-col overflow-y-auto border-r border-line p-3 sm:max-md:w-16 max-sm:fixed max-sm:inset-y-0 max-sm:left-0 max-sm:z-40 max-sm:bg-bg ${navOpen ? '' : 'max-sm:hidden'}`}
      >
        <div className="mb-6 flex items-center gap-2.5 px-2 pt-1">
          <img src="/favicon.svg" alt="" className="size-6" />
          <span className="text-lg font-semibold tracking-[-0.02em] sm:max-md:hidden">SharD</span>
        </div>
        <nav aria-label="Main" className="space-y-0.5">
          {nav.map((group, g) => (
            <Fragment key={g}>
              {group.label ? <h2 className="nav-head">{group.label}</h2> : <div className="nav-head" data-line role="separator" />}
              {group.items.map(({ id, label, Icon, badge }) => (
            <DropButton
              key={id}
              onDropKeys={id === 'drive' ? (keys) => moveItems(keys, '') : undefined}
              onClick={() => {
                if (id === 'drive' && view === 'drive') setFolderId('')
                setView(id)
              }}
              aria-current={view === id ? 'page' : undefined}
              className={`relative flex w-full items-center gap-3 rounded-md px-2.5 py-[7px] touch:py-2.5 ${
                view === id
                  ? 'font-medium text-fg before:absolute before:inset-y-1.5 before:-left-3 before:w-[3px] before:rounded-r before:bg-accent'
                  : 'text-fg-2 hover:bg-surface-2 hover:text-fg'
              }`}
            >
              {ic(id as RetroIconName, <Icon size={18} strokeWidth={1.7} aria-hidden className={view === id ? 'text-accent' : ''} />, 18)}
              <span className="flex-1 text-left sm:max-md:hidden">{label}</span>
              {!!badge && (
                <span className="num rounded-full bg-accent px-1.5 text-xs text-on-accent sm:max-md:hidden">{badge}</span>
              )}
            </DropButton>
              ))}
            </Fragment>
          ))}
        </nav>
        <div className="mt-auto space-y-3 px-2 pt-3 pb-1">
          <div className="space-y-1 text-xs text-fg-2 sm:max-md:hidden">
            <UsageMeter usage={usage} provider={storage?.provider} onOpen={() => setView('settings')} />
            <div>
              {storage?.provider === 'discord' && !storage.token_lost
                ? `New uploads go to Discord (${storage.server_name || 'your server'})`
                : `New uploads stay on this ${PC}. `}
              {storage?.provider === 'local' && (
                <button className="text-accent hover:underline" onClick={() => setSetup({ start: 'storage', first: false })}>
                  Connect Discord
                </button>
              )}
            </div>
          </div>
          <div className="border-t border-line pt-2">
            <button
              {...opens('account')}
              aria-label="Account menu"
              title="Settings, themes and more"
              aria-current={view === 'settings' || view === 'security' ? 'page' : undefined}
              className={`flex w-full items-center gap-2 rounded-lg p-1.5 text-left hover:bg-surface-2 ${view === 'settings' || view === 'security' ? 'bg-surface-2' : ''}`}
            >
              {user.avatar_url ? (
                <img src={user.avatar_url} alt="" className="size-7 shrink-0 rounded-full" referrerPolicy="no-referrer" />
              ) : (
                <span className="flex size-7 shrink-0 items-center justify-center rounded-full bg-accent-soft text-xs font-medium text-accent">
                  {user.display_name.slice(0, 1).toUpperCase()}
                </span>
              )}
              <span className="min-w-0 flex-1 sm:max-md:hidden">
                <span className="block truncate text-sm">{user.display_name}</span>
                <span className="block truncate text-xs text-fg-2">@{user.username}</span>
              </span>
              {checkingUpdate ? (
                <RefreshCw size={14} className="shrink-0 animate-spin text-fg-2" aria-hidden />
              ) : (
                <ChevronsUpDown size={14} className="shrink-0 text-fg-2 sm:max-md:hidden" aria-hidden />
              )}
            </button>
          </div>
        </div>
      </aside>

      <main className="flex min-w-0 flex-1 flex-col">
        {update && <UpdateBanner info={update} onDismiss={() => setUpdate(null)} />}
        {reminder && (
          <SetupBanner
            setup={reminder}
            onOpen={() => setSetup({ start: reminder === 'key' ? 'key' : 'storage', first: false })}
            onStop={() => {
              if (reminder === 'token') void api.useLocal().then((s) => setStorage((old) => ({ ...s, setup: old?.setup })), (e) => notify((e as Error).message, true))
              else saveSetup(reminder === 'key' ? 'done' : 'local')
            }}
          />
        )}
        {botCheck && <BotBanner check={botCheck} onDismiss={() => setBotCheck(null)} />}
        <header className="flex flex-wrap items-center gap-3 border-b border-line px-6 py-3 max-sm:gap-2 max-sm:!px-3">
          <button onClick={() => setNavOpen(true)} aria-label="Menu" aria-expanded={navOpen} className="rounded-lg p-1.5 text-fg-2 hover:bg-surface-2 sm:hidden">
            <MenuIcon size={22} aria-hidden />
            {activeTransfers > 0 && <span className="absolute size-2 -translate-y-5 translate-x-4 rounded-full bg-accent" aria-hidden />}
          </button>
          {view === 'drive' && crumbs.length > 0 && !searching ? (
            <nav aria-label="Folder path" className="flex min-w-0 items-center gap-1 text-lg">
              <DropButton
                onDropKeys={(keys) => moveItems(keys, '')}
                onClick={() => setFolderId('')}
                className="rounded-md px-1 font-semibold text-fg-2 hover:text-fg"
              >
                Drive
              </DropButton>
              {crumbs.map((c, i) => (
                <span key={c.id} className="flex min-w-0 items-center gap-1">
                  <ChevronRight size={16} className="shrink-0 text-fg-2" aria-hidden />
                  <DropButton
                    onDropKeys={i === crumbs.length - 1 ? undefined : (keys) => moveItems(keys, c.id)}
                    onClick={() => setFolderId(c.id)}
                    aria-current={i === crumbs.length - 1 ? 'location' : undefined}
                    className={`truncate rounded-md px-1 font-semibold ${i === crumbs.length - 1 ? '' : 'text-fg-2 hover:text-fg'}`}
                  >
                    {c.name}
                  </DropButton>
                </span>
              ))}
            </nav>
          ) : (
            <h1 className="text-lg font-semibold">{searching ? 'Search' : title}</h1>
          )}
          {(view === 'drive' || view === 'photos') && (
            <>
              <label className="ml-4 flex min-w-48 max-w-sm flex-1 max-sm:order-last max-sm:ml-0 max-sm:max-w-none max-sm:basis-full items-center gap-2 rounded-lg border border-line bg-surface px-3 py-1.5 focus-within:border-accent">
                <Search size={16} className="text-fg-2" aria-hidden />
                <input
                  value={query}
                  onChange={(e) => setQuery(e.target.value)}
                  placeholder={view === 'drive' ? 'Search names and folders' : 'Search by name'}
                  aria-label={view === 'drive' ? 'Search names and folders' : 'Search by name'}
                  className="w-full bg-transparent text-sm outline-none placeholder:text-fg-2"
                />
              </label>
              {view === 'drive' && (
                <>
                  <select aria-label="File type" value={kindFilter} onChange={(e) => setKindFilter(e.target.value as '' | FileKind)} className={`${selectCls} max-sm:order-last ${searching ? '' : 'max-sm:hidden'}`}>
                    {KIND_FILTERS.map((k) => (
                      <option key={k.value} value={k.value}>
                        {k.label}
                      </option>
                    ))}
                  </select>
                  <select aria-label="Uploaded" value={dateFilter} onChange={(e) => setDateFilter(e.target.value)} className={`${selectCls} max-sm:order-last ${searching ? '' : 'max-sm:hidden'}`}>
                    {DATE_FILTERS.map((k) => (
                      <option key={k.value} value={k.value}>
                        {k.label}
                      </option>
                    ))}
                  </select>
                  {folderId && searching && (
                    <select aria-label="Search where" value={scope} onChange={(e) => setScope(e.target.value as 'all' | 'here')} className={`${selectCls} max-sm:order-last`}>
                      <option value="all">Everywhere</option>
                      <option value="here">In this folder</option>
                    </select>
                  )}
                </>
              )}
              {view === 'drive' ? layoutToggle : <span className="ml-auto" />}
            </>
          )}
          {(view === 'recent' || view === 'starred') && layoutToggle}
          {view === 'security' && (
            <div role="tablist" aria-label="Security" className="flex gap-1">
              {(
                [
                  ['activity', 'Activity'],
                  ['key', 'Encryption key'],
                ] as const
              ).map(([id, label]) => (
                <button
                  key={id}
                  role="tab"
                  aria-selected={securityTab === id}
                  onClick={() => setSecurityTab(id)}
                  className={`rounded-full px-3 py-1 ${securityTab === id ? 'bg-accent-soft font-medium text-accent' : 'text-fg-2 hover:bg-surface-2 hover:text-fg'}`}
                >
                  {label}
                </button>
              ))}
            </div>
          )}
          {view === 'music' && (
            <div role="tablist" aria-label="Music" className="flex gap-1 max-sm:order-last max-sm:w-full max-sm:overflow-x-auto">
              {MUSIC_TABS.map((t) => (
                <button
                  key={t.id}
                  role="tab"
                  aria-selected={musicTab === t.id}
                  onClick={() => setMusicTab(t.id)}
                  className={`rounded-full px-3 py-1 text-sm ${musicTab === t.id ? 'bg-accent-soft font-medium text-accent' : 'text-fg-2 hover:bg-surface-2 hover:text-fg'}`}
                >
                  {t.label}
                </button>
              ))}
            </div>
          )}
          {view === 'photos' && (
            <div role="tablist" aria-label="Photos" className="order-last flex w-full gap-1 overflow-x-auto">
              {PHOTO_TABS.map((t) => (
                <button
                  key={t.id}
                  role="tab"
                  aria-selected={photoTab === t.id}
                  onClick={() => {
                    setPhotoTab(t.id)
                    setOpenAlbum(null)
                  }}
                  className={`rounded-full px-3 py-1 text-sm ${photoTab === t.id ? 'bg-accent-soft font-medium text-accent' : 'text-fg-2 hover:bg-surface-2 hover:text-fg'}`}
                >
                  {t.label}
                </button>
              ))}
            </div>
          )}
          {view === 'trash' && (
            <button
              onClick={emptyTrash}
              disabled={!visible.length && !visibleFolders.length}
              className="ml-auto rounded-lg border border-line px-3 py-1.5 text-sm text-danger hover:bg-surface-2 disabled:opacity-50"
            >
              Empty trash
            </button>
          )}
          <button
            {...opens('new')}
            className={`flex items-center gap-2 rounded-lg bg-accent px-3.5 py-1.5 text-sm font-medium text-on-accent hover:bg-accent-hover ${view === 'transfers' || view === 'settings' || view === 'sharing' || view === 'sync' || view === 'security' || view === 'music' || view === 'videos' || view === 'import' || view === 'shrink' ? 'ml-auto' : ''} max-sm:px-2.5`}
          >
            <Plus size={16} aria-hidden /> New
          </button>
          <input
            ref={inputRef}
            type="file"
            multiple
            hidden
            onChange={(e) => {
              if (e.target.files) addUploads(e.target.files)
              e.target.value = ''
            }}
          />
        </header>

        {sel.length > 0 && (
          <div role="toolbar" aria-label="Selected items" className="flex flex-wrap items-center gap-1 border-b border-line bg-accent-soft px-4 py-2">
            <button onClick={clearSelection} aria-label="Clear selection" className={barBtn}>
              <X size={16} aria-hidden />
            </button>
            <span className="mr-3 text-sm font-medium">{sel.length} selected</span>
            {view === 'trash' ? (
              <>
                <button onClick={() => void bulk('restore', sel, '', 'Restored {n}')} className={barBtn}>
                  <RotateCcw size={16} aria-hidden /> Restore
                </button>
                <button
                  onClick={async () => {
                    if (await ask(`Delete ${sel.length} item(s) forever? Their stored pieces are removed and they can't be restored.`, 'Delete forever', true))
                      void bulk('delete', sel, '', 'Deleted {n} for good')
                  }}
                  className={`${barBtn} text-danger`}
                >
                  <X size={16} aria-hidden /> Delete forever
                </button>
              </>
            ) : (
              <>
                <button onClick={() => void downloadKeys(sel)} className={barBtn}>
                  <Download size={16} aria-hidden /> Download
                </button>
                <button
                  onClick={() => {
                    const { fileIds, folderIds } = split(sel)
                    const only = sel.length === 1 ? (selFiles[0]?.name ?? folders.find((f) => f.id === folderIds[0])?.name) : undefined
                    shareItems(only ?? `${sel.length} items`, fileIds, folderIds)
                  }}
                  className={barBtn}
                >
                  <Link2 size={16} aria-hidden /> Share
                </button>
                {selFiles.length === sel.length && selFiles.every(canShrink) && (
                  <button onClick={() => void shrinkFiles(selFiles)} className={barBtn}>
                    <Minimize2 size={16} aria-hidden /> Shrink
                  </button>
                )}
                {view === 'photos' && openAlbum ? (
                  <button
                    onClick={() =>
                      void run(async () => {
                        setOpenAlbum(await api.albumFiles(openAlbum.id, [], selFiles.map((f) => f.id)))
                        clearSelection()
                      }, 'Removed from the album (the photos are still in your library)')
                    }
                    className={barBtn}
                  >
                    <ImageMinus size={16} aria-hidden /> Remove from album
                  </button>
                ) : (
                  selFiles.length > 0 &&
                  (view === 'photos' || selFiles.some(isMedia)) && (
                    <button onClick={() => setDialog({ kind: 'album-pick', files: selFiles.map((f) => f.id) })} className={barBtn}>
                      <ImagePlus size={16} aria-hidden /> Add to album
                    </button>
                  )
                )}
                {view !== 'photos' && (
                  <button onClick={() => setDialog({ kind: 'move-many', keys: sel })} className={barBtn}>
                    <FolderInput size={16} aria-hidden /> Move
                  </button>
                )}
                {selFiles.length > 0 &&
                  (selFiles.every((f) => f.starred) ? (
                    <button onClick={() => void bulk('unstar', selFiles.map(fileKey), '', 'Removed {n} star(s)')} className={barBtn}>
                      <Star size={16} aria-hidden /> {view === 'photos' ? 'Remove from favorites' : 'Remove star'}
                    </button>
                  ) : (
                    <button onClick={() => void bulk('star', selFiles.map(fileKey), '', view === 'photos' ? 'Added {n} to favorites' : 'Starred {n}')} className={barBtn}>
                      <Star size={16} aria-hidden /> {view === 'photos' ? 'Favorite' : 'Star'}
                    </button>
                  ))}
                <button onClick={() => void bulk('trash', sel, '', 'Moved {n} to the trash')} className={`${barBtn} text-danger`}>
                  <Trash2 size={16} aria-hidden /> Trash
                </button>
              </>
            )}
            <button onClick={() => setSelected(new Set(visibleKeys))} className={`${barBtn} ml-auto`}>
              Select all
            </button>
          </div>
        )}

        <div className="relative flex min-h-0 flex-1 flex-col">
        <section ref={scrollRef} className="min-h-0 flex-1 overflow-y-auto p-6 max-sm:p-3">
          {view === 'import' ? (
            <ImportView folders={folders} notify={notify} onStored={() => void loadJobs()} />
          ) : view === 'shrink' ? (
            <ShrinkView dropped={toShrink} onTaken={shrinkTaken} notify={notify} onStored={trackJob} files={files ?? []} />
          ) : view === 'music' ? (
            <MusicView tab={musicTab} tracks={tracks} pending={musicPending} notify={notify} onImport={() => setView('import')} />
          ) : view === 'videos' && files ? (
            <VideosView files={files} onOpen={openFile} onImport={() => setView('import')} onShrink={isPhone ? undefined : () => setView('shrink')} />
          ) : view === 'security' ? (
            securityTab === 'activity' ? <ActivityView /> : <SecurityView notify={notify} />
          ) : view === 'sharing' ? (
            <SharingView
              notify={notify}
              onSaved={trackJob}
              folders={folders}
              receiveInto={receiveInto}
              onReceiveOpened={receiveOpened}
              onOpenFolder={(id) => {
                setView('drive')
                setFolderId(id)
              }}
            />
          ) : view === 'sync' ? (
            <SyncView
              notify={notify}
              onActivity={syncActivity}
              onOpenFolder={(id) => {
                setView('drive')
                setFolderId(id)
              }}
            />
          ) : view === 'settings' ? (
            <>
              <AppearanceSettings theme={theme} onChange={setTheme} />
              <UsagePanel usage={usage} provider={storage?.provider} channelId={storage?.channel_id} serverName={storage?.server_name} />
              <StorageSettings onChanged={(s) => setStorage((old) => ({ ...s, setup: old?.setup }))} onConnect={() => setSetup({ start: 'storage', first: false })} onLibraryChanged={() => void refresh()} />
              {isPhone && (
                <div className="mx-auto mt-5 max-w-2xl">
                  <DirectTransfers notify={notify} />
                </div>
              )}
              <PrivacySettings notify={notify} />
            </>
          ) : view === 'transfers' ? (
            <TransferList
              uploads={transfers}
              jobs={jobs}
              onCancelJob={(id) => void jobAction(api.cancelTransfer, id)}
              onRetryJob={(id) => void jobAction(api.retryTransfer, id)}
              onClear={() => {
                setTransfers((ts) => ts.filter((t) => t.state === 'queued' || t.state === 'receiving'))
                setJobs((js) => js.filter((j) => j.state !== 'done' && j.state !== 'cancelled'))
                void api.clearTransfers().catch(() => undefined)
              }}
            />
          ) : loadError ? (
            <div role="alert" className="py-16 text-center text-sm">
              <p className="text-danger">Couldn't load your files: {loadError}</p>
              {!api.hasToken() && <p className="mt-2 text-fg-2">Open SharD from the app, not by typing its address.</p>}
              <button onClick={refresh} className="mt-4 rounded-lg border border-line px-3 py-1.5 hover:bg-surface-2">
                Try again
              </button>
            </div>
          ) : files === null ? (
            <div role="status" aria-label="Loading your files" className="grid grid-cols-[repeat(auto-fill,minmax(168px,1fr))] gap-3">
              {Array.from({ length: 12 }, (_, i) => (
                <div key={i} aria-hidden>
                  <div className="skeleton aspect-square rounded-lg" />
                  <div className="skeleton mt-2 h-3 w-2/3 rounded" />
                </div>
              ))}
            </div>
          ) : view === 'photos' && photoTab === 'albums' && !openAlbum ? (
            albums === null ? (
              <p role="status" className="py-16 text-center text-sm text-fg-2">Loading…</p>
            ) : (
              <AlbumCards
                albums={albums}
                onOpen={(a) => {
                  setOpenAlbum(a)
                  api.album(a.id).then(setOpenAlbum, (e) => notify((e as Error).message, true))
                }}
                onNew={() => setDialog({ kind: 'new-album', files: [] })}
              />
            )
          ) : view === 'photos' && openAlbum ? (
            <>
              <div className="mb-5 flex flex-wrap items-center gap-2">
                <button onClick={() => setOpenAlbum(null)} className="text-sm text-fg-2 hover:text-fg">
                  Albums
                </button>
                <ChevronRight size={14} className="text-fg-2" aria-hidden />
                <h2 className="font-semibold">{openAlbum.name}</h2>
                <span className="text-sm text-fg-2">· {openAlbum.count} {openAlbum.count === 1 ? 'item' : 'items'}</span>
                <button onClick={() => setDialog({ kind: 'rename-album', album: openAlbum })} className={`${barBtn} ml-auto`}>
                  <PencilLine size={16} aria-hidden /> Rename
                </button>
                <button
                  onClick={async () => {
                    if (await ask(`Delete the album "${openAlbum.name}"? The photos in it stay in your library.`, 'Delete album', true))
                      void run(async () => {
                        await api.deleteAlbum(openAlbum.id)
                        setOpenAlbum(null)
                      }, 'Album deleted')
                  }}
                  className={`${barBtn} text-danger`}
                >
                  <Trash2 size={16} aria-hidden /> Delete album
                </button>
              </div>
              {visible.length === 0 ? (
                <p className="py-12 text-center text-sm text-fg-2">
                  This album is empty. In Library, select photos and choose Add to album.
                </p>
              ) : (
                <FileGrid files={visible} layout="grid" mosaic onOpen={openFile} onMenu={(file, x, y) => setMenu({ target: { file }, x, y })} selected={selected} onSelect={onSelect} />
              )}
            </>
          ) : view === 'photos' && photoTab === 'duplicates' ? (
            dupes === null ? (
              <p role="status" className="py-16 text-center text-sm text-fg-2">Looking for duplicates…</p>
            ) : dupes.length === 0 ? (
              <p className="py-16 text-center text-sm text-fg-2">No duplicate photos or videos found.</p>
            ) : (
              <DuplicateList
                groups={dupes}
                grid={(group) => (
                  <FileGrid files={group} layout="grid" showPath onOpen={openFile} onMenu={(file, x, y) => setMenu({ target: { file }, x, y })} selected={selected} onSelect={onSelect} />
                )}
                onKeepNewest={async (g) => {
                  const rest = [...g.files].sort((a, b) => b.created_at.localeCompare(a.created_at)).slice(1)
                  if (await ask(`Move ${rest.length} older ${rest.length === 1 ? 'copy' : 'copies'} to the trash? You can restore them from Trash.`, 'Move to trash'))
                    void bulk('trash', rest.map(fileKey), '', 'Moved {n} to the trash')
                }}
              />
            )
          ) : visible.length === 0 && visibleFolders.length === 0 ? (
            <div className="flex flex-col items-center gap-3 py-20 text-center">
              {view === 'trash' ? (
                <Trash2 size={44} strokeWidth={1.4} className="text-fg-2" aria-hidden />
              ) : (
                <CloudUpload size={44} strokeWidth={1.4} className="text-fg-2" aria-hidden />
              )}
              <p className="font-medium">
                {view === 'trash'
                  ? 'The trash is empty'
                  : view === 'recent'
                    ? 'Nothing opened or uploaded yet'
                    : view === 'starred'
                      ? 'No starred files'
                      : searching || q
                    ? 'Nothing matches your search'
                    : view === 'photos'
                      ? photoTab === 'favorites'
                        ? 'No favorites yet'
                        : 'No photos or videos yet'
                      : folderId
                        ? 'This folder is empty'
                        : 'Your Drive is empty'}
              </p>
              {view === 'trash' ? (
                <p className="text-sm text-fg-2">Deleted files wait here until you empty the trash.</p>
              ) : view === 'starred' ? (
                <p className="text-sm text-fg-2">{MENU_CLICK} a file and choose Add star to find it here quickly.</p>
              ) : view === 'recent' ? null : (
                !searching && !q && <p className="text-sm text-fg-2">{isPhone ? 'Press New to add files.' : 'Drag files here or use New.'}</p>
              )}
            </div>
          ) : view === 'photos' ? (
            <Timeline
              months={months}
              grid={(group) => (
                <FileGrid files={group} layout="grid" mosaic onOpen={openFile} onMenu={(file, x, y) => setMenu({ target: { file }, x, y })} selected={selected} onSelect={onSelect} />
              )}
            />
          ) : (
            <>
              {view === 'trash' && (
                <p className="mb-4 text-sm text-fg-2">
                  Items here still use storage. Restore them, or empty the trash to delete them and their pieces for good.
                </p>
              )}
              <FileGrid
                files={visible}
                layout={layout}
                showPath={searching || view === 'trash' || view === 'recent' || view === 'starred'}
                folders={visibleFolders}
                selected={selected}
                onSelect={onSelect}
                onDropInto={view === 'drive' ? (dest, keys) => moveItems(keys, dest) : undefined}
                dragFor={view === 'drive' ? dragFor : undefined}
                onOpen={(f) => (f.kind === 'audio' && !f.version_of ? playAudio(f, visible) : openFile(f))}
                onMenu={(file, x, y) => setMenu({ target: { file }, x, y })}
                onOpenFolder={(folder) => {
                  if (view === 'trash') return
                  setQuery('')
                  setKindFilter('')
                  setDateFilter('')
                  setFolderId(folder.id)
                }}
                onFolderMenu={(folder, x, y) => setMenu({ target: { folder }, x, y })}
              />
            </>
          )}
        </section>
        {months.length > 1 && <Scrubber months={months} scrollRef={scrollRef} />}
        </div>
        <NowPlayingBar />
      </main>

      {dragging && (
        <div className="pointer-events-none fixed inset-3 z-30 flex items-center justify-center rounded-2xl border-2 border-dashed border-accent bg-accent-soft">
          <div className="rounded-xl bg-surface px-5 py-3 font-medium">{view === 'shrink' ? 'Drop to shrink' : 'Drop to upload to SharD'}</div>
        </div>
      )}

      {menu && (
        <ContextMenu
          x={menu.x}
          y={menu.y}
          items={view === 'trash' ? TRASH_MENU : menu.target.file ? fileMenu(menu.target.file) : FOLDER_MENU}
          onClose={() => setMenu(null)}
          onAction={(a) => void onMenuAction(a, menu.target)}
        />
      )}

      {popup?.kind === 'account' && (
        <ContextMenu x={popup.x} y={popup.y} up label="Account" items={accountMenu} onClose={closePopup} onAction={onAccount} />
      )}
      {popup?.kind === 'new' && (
        <ContextMenu x={popup.x} y={popup.y} label="New" items={NEW_MENU} onClose={closePopup} onAction={onNew} />
      )}

      {dialog?.kind === 'new-folder' && (
        <NameDialog title="New folder" confirmLabel="Create" onSubmit={submitDialog} onClose={() => setDialog(null)} />
      )}
      {dialog?.kind === 'rename' && (
        <NameDialog
          title="Rename"
          initial={dialog.target.file?.name ?? dialog.target.folder!.name}
          confirmLabel="Rename"
          onSubmit={submitDialog}
          onClose={() => setDialog(null)}
        />
      )}
      {dialog?.kind === 'album-pick' && (
        <AlbumPicker
          count={dialog.files.length}
          onPick={(a) => {
            const files = dialog.files
            setDialog(null)
            void addToAlbum(a, '', files)
          }}
          onCreate={(name) => {
            const files = dialog.files
            setDialog(null)
            void addToAlbum(null, name, files)
          }}
          onClose={() => setDialog(null)}
        />
      )}
      {dialog?.kind === 'new-album' && (
        <NameDialog title="New album" confirmLabel="Create" onSubmit={submitDialog} onClose={() => setDialog(null)} />
      )}
      {dialog?.kind === 'rename-album' && (
        <NameDialog title="Rename album" initial={dialog.album.name} confirmLabel="Rename" onSubmit={submitDialog} onClose={() => setDialog(null)} />
      )}
      {dialog?.kind === 'move-many' && (
        <MoveDialog
          name={`${dialog.keys.length} items`}
          folders={folders}
          current={folderId}
          exclude={moveExclude}
          onPick={(id) => void submitDialog(id || 'root')}
          onClose={() => setDialog(null)}
        />
      )}
      {dialog?.kind === 'move' && (
        <MoveDialog
          name={dialog.target.file?.name ?? dialog.target.folder!.name}
          folders={folders}
          current={dialog.target.file?.folder_id ?? dialog.target.folder!.parent}
          exclude={moveExclude}
          onPick={(id) => void submitDialog(id || 'root')}
          onClose={() => setDialog(null)}
        />
      )}

      {sharingFile && (
        <ShareDialog
          name={sharingFile.name}
          busy={sharingFile.busy}
          share={sharingFile.share}
          error={sharingFile.error}
          onCreate={async (days, opts) => {
            const { key, files: fileIds, folders: folderIds } = sharingFile
            setSharingFile((s) => (s && s.key === key ? { ...s, busy: true, error: null } : s))
            try {
              const share =
                fileIds.length === 1 && !folderIds.length
                  ? await sharing.create(fileIds[0], days, opts)
                  : await sharing.createMany(fileIds, folderIds, days, opts)
              setSharingFile((s) => (s && s.key === key ? { ...s, busy: false, share } : s))
            } catch (e) {
              setSharingFile((s) => (s && s.key === key ? { ...s, busy: false, error: (e as Error).message } : s))
            }
          }}
          onClose={() => setSharingFile(null)}
        />
      )}

      {viewing && (
        <Viewer
          file={viewing}
          files={viewing.version_of ? [] : view === 'videos' ? (files ?? []).filter((f) => f.kind === 'video') : visible}
          onNavigate={openFile}
          onSave={save}
          onClose={() => setViewing(null)}
          onThumbnail={refresh}
        />
      )}

      {versionsFor && (
        <VersionDialog
          file={versionsFor}
          notify={notify}
          onOpen={(f) => {
            setVersionsFor(null)
            setViewing(f)
          }}
          onSave={(f) => void save(f)}
          onChanged={() => void refresh()}
          onClose={() => setVersionsFor(null)}
        />
      )}

      {toast && (
        <div
          role={toast.error ? 'alert' : 'status'}
          className={`fixed bottom-5 left-1/2 z-50 max-w-md -translate-x-1/2 max-sm:bottom-20 max-sm:w-max max-sm:max-w-[calc(100vw-2rem)] rounded-lg border bg-surface px-4 py-2.5 text-sm shadow-xl ${
            toast.error ? 'border-danger text-danger' : 'border-line'
          }`}
        >
          {toast.text}
        </div>
      )}
    </div>
  )

  const go = (v: View) => () => setView(v)
  const menus: Menu[] = [
    {
      label: 'File',
      items: [
        { label: 'Upload files…', onSelect: () => inputRef.current?.click() },
        { label: 'New folder…', onSelect: newFolder },
        { label: 'Import from YouTube…', onSelect: go('import') },
        ...(isPhone ? [] : [{ label: 'Shrink videos…', onSelect: go('shrink') }]),
        '-',
        { label: 'Sign out', onSelect: () => void signOut() },
        { label: 'Close', onSelect: () => (window as unknown as { pywebview?: { api: { window_close?: () => void } } }).pywebview?.api.window_close?.() },
      ],
    },
    {
      label: 'View',
      items: [
        { label: 'Large icons', onSelect: () => setLayout('grid'), checked: layout === 'grid' },
        { label: 'Details', onSelect: () => setLayout('list'), checked: layout === 'list' },
      ],
    },
    {
      label: 'Go',
      items: nav.flatMap((group, g) => [
        ...(g ? (['-'] as const) : []),
        ...group.items.map((n) => ({ label: n.label, onSelect: go(n.id), checked: view === n.id })),
      ]),
    },
    {
      label: 'Tools',
      items: [
        { label: 'Security', onSelect: go('security') },
        { label: 'Settings…', onSelect: go('settings') },
      ],
    },
    { label: 'Help', items: [{ label: 'Check for updates', onSelect: () => void checkForUpdates() }] },
  ]
  const count = view === 'drive' || view === 'recent' || view === 'starred' || view === 'trash' ? visible.length + visibleFolders.length : null
  const status = [
    count === null ? title : `${count} object(s)`,
    usage ? `${formatBytes(usage.total)} used` : '',
    storage?.provider === 'discord' && !storage.token_lost ? `Discord: ${storage.server_name || 'your server'}` : `This ${PC}`,
  ]
  return (
    <ThemeContext.Provider value={theme}>
      <RetroFrame
        look={theme}
        title={retro ? `SharD - ${searching ? 'Search' : title}` : 'SharD'}
        menus={setup ? [] : menus}
        status={setup ? ['Setting up SharD'] : status}
        center={
          setup || (theme !== 'aero' && theme !== 'apple')
            ? undefined
            : { label: 'Upload files', icon: ic('upload', <Upload size={22} aria-hidden />, 22), onClick: () => inputRef.current?.click() }
        }
        side={setup ? undefined : [
          { label: 'New folder', icon: ic('newfolder', <FolderPlus size={18} aria-hidden />, 18), onClick: newFolder },
          { label: 'Transfers', icon: ic('transfers', <ArrowUpDown size={18} aria-hidden />, 18), onClick: go('transfers') },
        ]}
      >
        {app}
      </RetroFrame>
    </ThemeContext.Provider>
  )
}
