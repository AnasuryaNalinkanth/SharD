import {
  ArrowUpDown,
  ChevronRight,
  CloudUpload,
  FolderPlus,
  HardDrive,
  Images,
  LayoutGrid,
  Link2,
  List,
  LogOut,
  RefreshCw,
  Moon,
  Search,
  Settings,
  Sun,
  Trash2,
  Upload,
} from 'lucide-react'
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { api, formatBytes, sharing, updates, type BotCheck, type Share, type UpdateInfo, type DiscordUser, type FileInfo, type FileKind, type FolderInfo, type Job } from './api'
import { ContextMenu } from './components/ContextMenu'
import { MoveDialog, NameDialog } from './components/Dialogs'
import { FileGrid } from './components/FileGrid'
import { ShareDialog, SharingView } from './components/Sharing'
import { StorageSettings } from './components/StorageSettings'
import { TransferList, type LocalUpload } from './components/Transfers'
import { BotBanner, UpdateBanner, checkBot } from './components/Updates'
import { Viewer } from './components/Viewer'
import { FILE_MENU, FOLDER_MENU, TRASH_MENU, type MenuAction } from './menus'
import { makeThumbnail, thumbSourceFor } from './previews'

type View = 'drive' | 'photos' | 'sharing' | 'trash' | 'transfers' | 'settings'

/** Something a menu or dialog acts on. */
type Target = { file: FileInfo; folder?: undefined } | { folder: FolderInfo; file?: undefined }
type Dialog = { kind: 'new-folder' } | { kind: 'rename'; target: Target } | { kind: 'move'; target: Target }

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

function useTheme() {
  const [theme, setTheme] = useState(() => document.documentElement.dataset.theme ?? 'dark')
  useEffect(() => {
    document.documentElement.dataset.theme = theme
    localStorage.setItem('shard-theme', theme)
  }, [theme])
  return [theme, () => setTheme((t) => (t === 'dark' ? 'light' : 'dark'))] as const
}

function monthKey(iso: string) {
  return new Date(iso).toLocaleDateString(undefined, { year: 'numeric', month: 'long' })
}

export default function App({ user, onSignOut }: { user: DiscordUser; onSignOut: () => void }) {
  const [theme, toggleTheme] = useTheme()
  const [view, setView] = useState<View>('drive')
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
  const [sharingFile, setSharingFile] = useState<{ file: FileInfo; busy: boolean; share: Share | null; error: string | null } | null>(null)
  const [transfers, setTransfers] = useState<LocalUpload[]>([])
  const [jobs, setJobs] = useState<Job[]>([])
  const jobStates = useRef(new Map<string, Job['state']>())
  const [dragging, setDragging] = useState(false)
  const [toast, setToast] = useState<{ text: string; error?: boolean } | null>(null)
  const [update, setUpdate] = useState<UpdateInfo | null>(null)
  const [checkingUpdate, setCheckingUpdate] = useState(false)
  const [botCheck, setBotCheck] = useState<BotCheck | null>(null)
  const [storage, setStorage] = useState<{ provider: string; server_name: string } | null>(null)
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
    } catch (e) {
      setLoadError((e as Error).message)
    }
  }, [])

  useEffect(() => {
    void refresh()
    api.storageSettings().then(setStorage, () => undefined)
  }, [refresh])

  const patch = (key: string, p: Partial<LocalUpload>) =>
    setTransfers((ts) => ts.map((t) => (t.key === key ? { ...t, ...p } : t)))

  // Uploads and saves run as backend jobs that survive a restart; poll them
  // while any is active, and react when one finishes.
  const loadJobs = useCallback(async () => {
    let list: Job[]
    try {
      list = await api.transfers()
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
        if (j.state === 'done' && j.kind === 'upload') void refresh()
        if (j.state === 'done' && j.kind === 'download') notify(`Saved a verified copy to ${j.dest}`)
        if (j.state === 'failed') notify(`${j.name}: ${j.error ?? 'transfer failed'}`, true)
      }
      jobStates.current.set(j.id, j.state)
    }
    setJobs(list)
  }, [refresh, notify])

  const trackJob = useCallback((job: Job) => {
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

  const onMenuAction = async (action: MenuAction, t: Target) => {
    const f = t.file
    const d = t.folder
    const name = f?.name ?? d!.name
    if (action === 'open') {
      if (f) setViewing(f)
      else setFolderId(d!.id)
    }
    if (action === 'save' && f) await save(f)
    if (action === 'share' && f) setSharingFile({ file: f, busy: false, share: null, error: null })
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
      confirm(
        f
          ? `Delete "${name}" forever? Its stored pieces are removed and it can't be restored.`
          : `Delete "${name}" and everything in it forever? This can't be undone.`,
      )
    )
      await run(() => (f ? api.remove(f.id) : api.deleteFolder(d!.id)))
  }

  const emptyTrash = () => {
    if (!confirm("Empty the trash? Everything in it is deleted for good, including its stored pieces.")) return
    void run(async () => {
      const r = await api.emptyTrash()
      if (r.failed) notify(`${r.failed} file(s) couldn't be deleted (storage unreachable); they stay in the trash`, true)
    })
  }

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

  const visible = useMemo(() => {
    if (view === 'trash') return trashFiles
    let list = files ?? []
    if (view === 'photos') {
      list = list.filter((f) => f.kind === 'image' || f.kind === 'video')
      const lq = q.toLowerCase()
      return lq ? list.filter((f) => f.name.toLowerCase().includes(lq)) : list
    }
    if (searching) return results ?? []
    return list.filter((f) => f.folder_id === folderId)
  }, [files, trashFiles, view, q, searching, results, folderId])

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
    const { file, folder } = d.target
    if (d.kind === 'rename')
      return run(() => (file ? api.updateFile(file.id, { name: value }) : api.updateFolder(folder!.id, { name: value })))
    const dest = value === 'root' ? '' : value
    const destName = dest ? byId.get(dest)?.name : 'Drive'
    return run(
      () => (file ? api.updateFile(file.id, { folder_id: dest }) : api.updateFolder(folder!.id, { parent: dest })),
      `Moved to ${destName}`,
    )
  }

  // a folder can't move into itself or anything inside it
  const moveExclude = useMemo(() => {
    const t = dialog?.kind === 'move' ? dialog.target.folder : undefined
    if (!t) return new Set<string>()
    const out = new Set<string>()
    for (const f of folders) for (let p: FolderInfo | undefined = f; p; p = byId.get(p.parent)) if (p.id === t.id) out.add(f.id)
    return out
  }, [dialog, folders, byId])

  const used = useMemo(() => (files ?? []).reduce((n, f) => n + f.size, 0), [files])
  const activeTransfers =
    transfers.filter((t) => t.state === 'queued' || t.state === 'receiving').length +
    jobs.filter((j) => ['queued', 'running', 'retrying'].includes(j.state)).length

  const nav: { id: View; label: string; Icon: typeof HardDrive; badge?: number }[] = [
    { id: 'drive', label: 'Drive', Icon: HardDrive },
    { id: 'photos', label: 'Photos', Icon: Images },
    { id: 'sharing', label: 'Sharing', Icon: Link2 },
    { id: 'trash', label: 'Trash', Icon: Trash2 },
    { id: 'transfers', label: 'Transfers', Icon: ArrowUpDown, badge: activeTransfers },
    { id: 'settings', label: 'Storage', Icon: Settings },
  ]

  const title = { drive: 'Drive', photos: 'Photos', sharing: 'Sharing', trash: 'Trash', transfers: 'Transfers', settings: 'Storage' }[view]

  return (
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
        addUploads(e.dataTransfer.files)
      }}
    >
      <aside className="flex w-56 shrink-0 flex-col border-r border-line bg-surface p-3 max-md:w-16">
        <div className="mb-6 flex items-center gap-2.5 px-2 pt-1">
          <img src="/favicon.svg" alt="" className="size-7" />
          <span className="text-lg font-semibold tracking-tight max-md:hidden">SharD</span>
        </div>
        <nav aria-label="Main" className="space-y-0.5">
          {nav.map(({ id, label, Icon, badge }) => (
            <button
              key={id}
              onClick={() => {
                if (id === 'drive' && view === 'drive') setFolderId('')
                setView(id)
              }}
              aria-current={view === id ? 'page' : undefined}
              className={`flex w-full items-center gap-3 rounded-lg px-2.5 py-2 text-sm ${
                view === id ? 'bg-accent-soft font-medium text-accent' : 'text-fg-2 hover:bg-surface-2 hover:text-fg'
              }`}
            >
              <Icon size={18} strokeWidth={1.8} aria-hidden />
              <span className="flex-1 text-left max-md:hidden">{label}</span>
              {!!badge && (
                <span className="rounded-full bg-accent px-1.5 text-xs text-on-accent max-md:hidden">{badge}</span>
              )}
            </button>
          ))}
        </nav>
        <div className="mt-auto space-y-3 px-2 pb-1">
          <div className="text-xs text-fg-2 max-md:hidden">
            <div className="text-fg">{formatBytes(used)} used</div>
            <div>
              {storage?.provider === 'discord'
                ? `New uploads go to Discord (${storage.server_name || 'your server'})`
                : 'New uploads stay on this PC'}
            </div>
          </div>
          <div className="flex items-center gap-2 border-t border-line pt-3">
            {user.avatar_url ? (
              <img src={user.avatar_url} alt="" className="size-7 rounded-full" referrerPolicy="no-referrer" />
            ) : (
              <span className="flex size-7 items-center justify-center rounded-full bg-accent-soft text-xs font-medium text-accent">
                {user.display_name.slice(0, 1).toUpperCase()}
              </span>
            )}
            <div className="min-w-0 flex-1 max-md:hidden">
              <div className="truncate text-sm">{user.display_name}</div>
              <div className="truncate text-xs text-fg-2">@{user.username}</div>
            </div>
            <button
              onClick={() => confirm('Sign out of SharD? Your files stay on this PC for when you sign back in.') && onSignOut()}
              aria-label="Sign out"
              title="Sign out"
              className="rounded-lg p-1.5 text-fg-2 hover:bg-surface-2 hover:text-fg"
            >
              <LogOut size={16} aria-hidden />
            </button>
          </div>
          <button
            onClick={toggleTheme}
            aria-label={`Switch to ${theme === 'dark' ? 'light' : 'dark'} theme`}
            className="flex items-center gap-2 rounded-lg p-1.5 text-sm text-fg-2 hover:bg-surface-2 hover:text-fg"
          >
            {theme === 'dark' ? <Sun size={18} aria-hidden /> : <Moon size={18} aria-hidden />}
            <span className="max-md:hidden">{theme === 'dark' ? 'Light' : 'Dark'} theme</span>
          </button>
          <button
            onClick={() => void checkForUpdates()}
            disabled={checkingUpdate}
            aria-label="Check for updates"
            className="flex items-center gap-2 rounded-lg p-1.5 text-sm text-fg-2 hover:bg-surface-2 hover:text-fg disabled:opacity-60"
          >
            <RefreshCw size={18} className={checkingUpdate ? 'animate-spin' : ''} aria-hidden />
            <span className="max-md:hidden">Check for updates</span>
          </button>
        </div>
      </aside>

      <main className="flex min-w-0 flex-1 flex-col">
        {update && <UpdateBanner info={update} onDismiss={() => setUpdate(null)} />}
        {botCheck && <BotBanner check={botCheck} onDismiss={() => setBotCheck(null)} />}
        <header className="flex flex-wrap items-center gap-3 border-b border-line px-6 py-3">
          {view === 'drive' && crumbs.length > 0 && !searching ? (
            <nav aria-label="Folder path" className="flex min-w-0 items-center gap-1 text-lg">
              <button onClick={() => setFolderId('')} className="rounded-md px-1 font-semibold text-fg-2 hover:text-fg">
                Drive
              </button>
              {crumbs.map((c, i) => (
                <span key={c.id} className="flex min-w-0 items-center gap-1">
                  <ChevronRight size={16} className="shrink-0 text-fg-2" aria-hidden />
                  <button
                    onClick={() => setFolderId(c.id)}
                    aria-current={i === crumbs.length - 1 ? 'location' : undefined}
                    className={`truncate rounded-md px-1 font-semibold ${i === crumbs.length - 1 ? '' : 'text-fg-2 hover:text-fg'}`}
                  >
                    {c.name}
                  </button>
                </span>
              ))}
            </nav>
          ) : (
            <h1 className="text-lg font-semibold">{searching ? 'Search' : title}</h1>
          )}
          {(view === 'drive' || view === 'photos') && (
            <>
              <label className="ml-4 flex min-w-48 max-w-sm flex-1 items-center gap-2 rounded-lg border border-line bg-surface px-3 py-1.5 focus-within:border-accent">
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
                  <select aria-label="File type" value={kindFilter} onChange={(e) => setKindFilter(e.target.value as '' | FileKind)} className={selectCls}>
                    {KIND_FILTERS.map((k) => (
                      <option key={k.value} value={k.value}>
                        {k.label}
                      </option>
                    ))}
                  </select>
                  <select aria-label="Uploaded" value={dateFilter} onChange={(e) => setDateFilter(e.target.value)} className={selectCls}>
                    {DATE_FILTERS.map((k) => (
                      <option key={k.value} value={k.value}>
                        {k.label}
                      </option>
                    ))}
                  </select>
                  {folderId && searching && (
                    <select aria-label="Search where" value={scope} onChange={(e) => setScope(e.target.value as 'all' | 'here')} className={selectCls}>
                      <option value="all">Everywhere</option>
                      <option value="here">In this folder</option>
                    </select>
                  )}
                </>
              )}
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
            </>
          )}
          {view === 'drive' && !searching && (
            <button
              onClick={() => setDialog({ kind: 'new-folder' })}
              className="flex items-center gap-2 rounded-lg border border-line px-3 py-1.5 text-sm hover:bg-surface-2"
            >
              <FolderPlus size={16} aria-hidden /> New folder
            </button>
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
            onClick={() => inputRef.current?.click()}
            className={`flex items-center gap-2 rounded-lg bg-accent px-3.5 py-1.5 text-sm font-medium text-on-accent hover:bg-accent-hover ${view === 'transfers' || view === 'settings' || view === 'sharing' ? 'ml-auto' : ''}`}
          >
            <Upload size={16} aria-hidden /> Upload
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

        <section className="min-h-0 flex-1 overflow-y-auto p-6">
          {view === 'sharing' ? (
            <SharingView notify={notify} onSaved={trackJob} />
          ) : view === 'settings' ? (
            <StorageSettings onChanged={(s) => setStorage(s)} onLibraryChanged={() => void refresh()} />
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
            <p role="status" className="py-16 text-center text-sm text-fg-2">Loading…</p>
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
                  : searching || q
                    ? 'Nothing matches your search'
                    : view === 'photos'
                      ? 'No photos or videos yet'
                      : folderId
                        ? 'This folder is empty'
                        : 'Your Drive is empty'}
              </p>
              {view === 'trash' ? (
                <p className="text-sm text-fg-2">Deleted files wait here until you empty the trash.</p>
              ) : (
                !searching && !q && <p className="text-sm text-fg-2">Drag files here or use Upload.</p>
              )}
            </div>
          ) : view === 'photos' ? (
            Object.entries(
              visible.reduce<Record<string, FileInfo[]>>((acc, f) => {
                ;(acc[monthKey(f.created_at)] ??= []).push(f)
                return acc
              }, {}),
            ).map(([month, group]) => (
              <div key={month} className="mb-8">
                <h2 className="mb-3 text-sm font-medium text-fg-2">{month}</h2>
                <FileGrid files={group} layout="grid" onOpen={setViewing} onMenu={(file, x, y) => setMenu({ target: { file }, x, y })} />
              </div>
            ))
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
                showPath={searching || view === 'trash'}
                folders={visibleFolders}
                onOpen={setViewing}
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
      </main>

      {dragging && (
        <div className="pointer-events-none fixed inset-3 z-30 flex items-center justify-center rounded-2xl border-2 border-dashed border-accent bg-accent-soft">
          <div className="rounded-xl bg-surface px-5 py-3 font-medium">Drop to upload to SharD</div>
        </div>
      )}

      {menu && (
        <ContextMenu
          x={menu.x}
          y={menu.y}
          items={view === 'trash' ? TRASH_MENU : menu.target.file ? FILE_MENU : FOLDER_MENU}
          onClose={() => setMenu(null)}
          onAction={(a) => void onMenuAction(a, menu.target)}
        />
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
          name={sharingFile.file.name}
          busy={sharingFile.busy}
          share={sharingFile.share}
          error={sharingFile.error}
          onCreate={async (days) => {
            const f = sharingFile.file
            setSharingFile((s) => (s && s.file.id === f.id ? { ...s, busy: true, error: null } : s))
            try {
              const share = await sharing.create(f.id, days)
              setSharingFile((s) => (s && s.file.id === f.id ? { ...s, busy: false, share } : s))
            } catch (e) {
              setSharingFile((s) => (s && s.file.id === f.id ? { ...s, busy: false, error: (e as Error).message } : s))
            }
          }}
          onClose={() => setSharingFile(null)}
        />
      )}

      {viewing && (
        <Viewer file={viewing} files={visible} onNavigate={setViewing} onSave={save} onClose={() => setViewing(null)} onThumbnail={refresh} />
      )}

      {toast && (
        <div
          role={toast.error ? 'alert' : 'status'}
          className={`fixed bottom-5 left-1/2 z-50 max-w-md -translate-x-1/2 rounded-lg border bg-surface px-4 py-2.5 text-sm shadow-xl ${
            toast.error ? 'border-danger text-danger' : 'border-line'
          }`}
        >
          {toast.text}
        </div>
      )}
    </div>
  )
}
