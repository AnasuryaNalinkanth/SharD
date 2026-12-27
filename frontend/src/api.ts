export type FileKind = 'image' | 'video' | 'audio' | 'document' | 'archive' | 'file'

/** Who a file from someone else came from. */
export interface SharedBy {
  /** "" = they gave no name */
  name: string
  /** true: the username their SharD is signed in with. false: just a name they typed. */
  account: boolean
}

export interface FileInfo {
  id: string
  name: string
  size: number
  mime: string
  kind: FileKind
  sha256: string
  chunks: number
  created_at: string
  has_thumbnail: boolean
  provider: string
  /** "" = top level of Drive */
  folder_id: string
  /** folder names, e.g. "Photos/2024"; "" at the top level */
  path: string
  trashed_at: string | null
  starred: boolean
  /** older copies kept in version history */
  versions: number
  /** set on an older copy: the current file's id */
  version_of: string
  /** photos: when it was taken (EXIF), if known */
  taken_at: string | null
  /** null: added by you */
  shared_by: SharedBy | null
}

/** A folder on this PC backed up into SharD automatically (one way). */
export interface SyncedFolder {
  id: string
  path: string
  name: string
  /** the SharD folder it goes into */
  folder_id: string
  paused: boolean
  files: number
  /** uploads queued or running */
  pending: number
  last_scan_at: number | null
  error: string | null
  events: { at: number; what: 'added' | 'updated' | 'trashed'; name: string }[]
}

export interface Album {
  id: string
  name: string
  count: number
  /** file id of the picture shown on the album card */
  cover: string | null
  created_at: string | null
  updated_at: string | null
  files?: FileInfo[]
}

export interface DuplicateGroup {
  /** identical: same bytes; similar: the same picture resized or re-saved */
  reason: 'identical' | 'similar'
  files: FileInfo[]
}

export interface RecentFile extends FileInfo {
  recent_at: string
  recent_reason: 'opened' | 'uploaded'
}

export interface Usage {
  total: number
  files: number
  versions: number
  trash: number
  by_kind: Partial<Record<FileKind, number>>
  /** one per provider, and per Discord channel (server) */
  places: { provider: string; channel_id: string; bytes: number; files: number }[]
  disk: { total: number; free: number }
  file_count: number
}

export type BulkAction = 'trash' | 'restore' | 'delete' | 'move' | 'star' | 'unstar'

export interface FolderInfo {
  id: string
  name: string
  parent: string
  path: string
  created_at: string | null
  trashed_at: string | null
  /** this folder or one above it is in the trash */
  in_trash: boolean
}

export interface SearchParams {
  q?: string
  kind?: string
  since?: string
  folder?: string
  recursive?: boolean
  trash?: boolean
  starred?: boolean
}

export interface StorageSettings {
  provider: 'local' | 'discord'
  has_token: boolean
  /** a token was saved, but this computer won't give it back: ask for it again */
  token_lost?: boolean
  server_id: string
  server_name: string
  channel_id: string
  channel_name?: string
  encrypted?: boolean
  backup?: { backed_up: number; pending: number } | null
  restored?: number
  not_private?: string[]
  /** first-run setup: "" never asked, "later" skipped, "local" this computer on
   * purpose, "key" recovery key not saved yet, "done" */
  setup?: '' | 'later' | 'local' | 'key' | 'done'
}

export interface RestoreResult {
  restored: number
  already_here: number
  no_key: number
  unreadable: number
  folders?: number
  albums?: number
}

export interface BotInfo {
  bot_name: string
  application_id: string
  invite_url: string
  servers: { id: string; name: string }[]
}

export interface DiscordUser {
  id: string
  username: string
  display_name: string
  avatar_url: string | null
}

export interface AuthState {
  signed_in: boolean
  user: DiscordUser | null
  /** nobody has signed in on this computer yet */
  first_run: boolean
  sign_in_available: boolean
  needs_client_id: boolean
  /** The Discord application used for sign-in ("" before setup); its ID is public. */
  client_id: string
  redirect_uri: string
  problem: string | null
}

/** A durable upload/download job run by the backend (survives a restart). */
export interface Job {
  id: string
  kind: 'upload' | 'download' | 'zip'
  name: string
  size: number
  file_id: string
  /** held: the antivirus flagged this download and the person hasn't chosen yet */
  state: 'queued' | 'running' | 'retrying' | 'held' | 'done' | 'failed' | 'cancelled'
  done_bytes: number
  done_chunks: number
  total_chunks: number
  error: string | null
  attempt: number
  retry_at: number | null
  cancelling: boolean
  created_at: number
  dest: string | null
  /** bytes per second over the last 20 s, while running */
  speed?: number | null
  /** seconds left at that speed */
  eta?: number | null
  /** bytes that came straight from another PC instead of Discord */
  direct_bytes?: number
  direct_from?: string
  /** what removing photo and video metadata did; empty for other files */
  metadata?: '' | 'clean' | 'removed' | 'partly' | 'kept' | 'off'
}

export interface PeerStatus {
  /** direct transfers between this user's own PCs */
  own: boolean
  /** people who open this user's share links may fetch from this PC */
  links: boolean
  device_name: string
  /** Discord bot connected (needed to find the other PC) */
  available: boolean
  active: { name: string; kind: 'own' | 'link'; bytes: number; pieces: number }[]
  received_bytes: number
  sent_bytes: number
  last_peer: string
  last_at: number | null
  last_error: string
}

export type ActivityCategory = 'account' | 'files' | 'sharing' | 'sync' | 'security' | 'app'

export interface ActivityEntry {
  id: string
  /** unix seconds */
  at: number
  type: string
  category: ActivityCategory
  text: string
  details: Record<string, unknown>
}

export interface ActivityPage {
  entries: ActivityEntry[]
  total: number
  more: boolean
  unreadable: number
  categories: ActivityCategory[]
}

export interface KeyStatus {
  available: boolean
  state: 'unavailable' | 'idle' | 'pending' | 'running' | 'failed' | 'interrupted'
  phase?: string | null
  label?: string
  full?: boolean
  done?: number
  total?: number
  error?: string | null
  key_id?: string
  new_key_id?: string | null
  last?: { finished_at: number; key_id: string; full: boolean } | null
  backup_connected?: boolean
}

export const security = {
  activity: (p: { category?: string; since?: string; until?: string; q?: string; before?: number; limit?: number }) => {
    const u = new URLSearchParams()
    for (const [k, v] of Object.entries(p)) if (v !== undefined && v !== '') u.set(k, String(v))
    return request<ActivityPage>(`/api/activity?${u}`)
  },
  keyStatus: () => request<KeyStatus>('/api/security/key'),
  newKey: () => post<{ recovery_key: string; key_id: string }>('/api/security/key/new'),
  discardKey: () => send<void>('DELETE', '/api/security/key/new'),
  changeKey: (confirm: string, full: boolean) => post<KeyStatus>('/api/security/key/change', { confirm, full }),
  resumeKeyChange: () => post<KeyStatus>('/api/security/key/resume'),
}

export interface CheckResult {
  ok: boolean
  chunks: number
  missing: number[]
  corrupt: number[]
  unreadable: number[]
}

interface DesktopBridge {
  save_file(id: string): Promise<{ ok: boolean; cancelled?: boolean; path?: string; job?: Job; error?: string }>
  save_zip(file_ids: string[], folder_ids: string[], name: string): Promise<{ ok: boolean; cancelled?: boolean; path?: string; job?: Job; error?: string }>
  pick_folder?(): Promise<string | null>
  open_in_app(id: string): Promise<{ ok: boolean; path?: string; error?: string }>
  /** the Save dialog for a video's smaller copy */
  save_shrunk?(id: string): Promise<{ ok: boolean; cancelled?: boolean; path?: string; error?: string }>
  /** put the smaller copies themselves on the clipboard, to paste into a chat */
  copy_shrunk?(ids: string[]): Promise<{ ok: boolean; error?: string }>
  /** the phone's list of apps to send the smaller copy to */
  share_shrunk?(id: string): Promise<{ ok: boolean; error?: string }>
  open_discord_link(url: string): Promise<boolean>
  /** null when SharD runs from source (there is no .exe to start) */
  get_autostart?(): Promise<boolean | null>
  set_autostart?(on: boolean): Promise<boolean | null>
  window_fullscreen?(on: boolean): Promise<null>
  /** really close the window (the music player does this once it stops while hidden) */
  window_exit?(): Promise<null>
  /** while true, closing the window only hides it so music keeps playing */
  player_playing?(on: boolean): Promise<null>
}

/** A song in the music library: tags read from the file, or guessed from its name. */
export interface Track {
  id: string
  name: string
  mime: string
  size: number
  created_at: string
  folder_id: string
  path: string
  starred: boolean
  has_thumbnail: boolean
  title: string
  artist: string
  album: string
  album_artist: string
  genre: string
  track: number
  disc: number
  year: number
  /** seconds; 0 = not known yet */
  duration: number
  scanned: boolean
}

export interface Playlist {
  id: string
  name: string
  count: number
  cover: string | null
  created_at: number
  updated_at: number
  tracks?: string[]
}

/** Which pieces of a file the player already holds, and where they came from. */
export interface PieceMap {
  count: number
  chunk_size: number
  size: number
  have: number[]
  loading: number[]
  /** this PC has an unchanged copy, so pieces are read from disk */
  local: boolean
  sources: { local: number; direct: number; storage: number; peer: string }
}

export interface ToolInfo {
  path: string
  own: boolean
  version?: string | null
  /** it is there but doesn't start on this computer */
  broken: boolean
}

export interface ImportTools {
  ytdlp: ToolInfo | null
  ffmpeg: ToolInfo | null
  deno: ToolInfo | null
  /** Node.js was found and will be used as yt-dlp's JavaScript runtime */
  node: boolean
  fetching: { tool: string; done: number; total: number; error: string | null } | null
  dir: string
}

export interface ImportJob {
  id: string
  url: string
  mode: 'video' | 'audio'
  quality: string
  folder_id: string
  /** one video or song, a playlist, or a YouTube Music album */
  kind: 'video' | 'playlist' | 'album'
  organize: boolean
  state: 'queued' | 'downloading' | 'processing' | 'storing' | 'done' | 'failed' | 'cancelled'
  title: string
  stage: string
  progress: number
  error: string | null
  transfer_id: string
  file_id: string
  /** playlist or album: its songs, and how many were handed to Transfers */
  total: number
  stored: number
  /** where the files went, such as "Music/Artist/Album" */
  folder_path: string
  created_at: number
}

/** What a smaller copy should be. */
export interface ShrinkWishes {
  /** the most bytes it may have; null: go by `quality` */
  limit: number | null
  quality: 'high' | 'medium' | 'low'
  /** the shorter side in pixels; null: SharD chooses */
  side: number | null
  fps: number | null
  codec: 'h264' | 'h265' | 'av1'
  sound: boolean
  gpu: boolean
  /** seconds */
  start: number | null
  end: number | null
}

export interface ShrinkPlan {
  /** it fits already: only its tags are taken out */
  copy: boolean
  codec: string
  width: number
  height: number
  fps: number
  estimate: number
  look: 'good' | 'ok' | 'soft' | 'blocky'
  /** it would not get smaller */
  pointless: boolean
}

/** A video on the Shrink page. */
export interface ShrinkItem {
  id: string
  name: string
  /** "" for a video that isn't in SharD */
  file_id: string
  state: 'preparing' | 'ready' | 'waiting' | 'working' | 'done' | 'failed'
  stage: string
  progress: number
  /** seconds */
  left: number | null
  error: string | null
  /** null until SharD has read it */
  source: { bytes: number; duration: number; width: number; height: number; fps: number; codec: string; audio: { codec: string } | null; hdr: boolean } | null
  smaller: { name: string; bytes: number; plan: ShrinkPlan; chip: string | null; seconds: number; tries: number; stored: boolean } | null
  picture: boolean
}

export interface ShrinkState {
  /** FFmpeg is here and starts */
  ready: boolean
  problem: string | null
  codecs: ShrinkWishes['codec'][]
  fetching: ImportTools['fetching']
  items: ShrinkItem[]
}

declare global {
  interface Window {
    pywebview?: { api: DesktopBridge }
  }
}

// The launcher passes a per-launch token as ?t=; keep it for this session only
// and remove it from the address bar.
const token = (() => {
  const url = new URL(location.href)
  const fromUrl = url.searchParams.get('t')
  if (fromUrl) {
    sessionStorage.setItem('shard-token', fromUrl)
    url.searchParams.delete('t')
    history.replaceState(null, '', url.pathname + url.search + url.hash)
    return fromUrl
  }
  return sessionStorage.getItem('shard-token') ?? ''
})()

const headers = { 'X-SharD-Token': token }

export async function request<T>(path: string, init: RequestInit = {}): Promise<T> {
  const res = await fetch(path, { ...init, headers: { ...headers, ...init.headers } })
  if (!res.ok) {
    const body = await res.json().catch(() => ({}))
    const err = new Error(body.detail ?? `Request failed (${res.status})`) as Error & { needs?: string }
    // a locked share link says what it needs: "password", or "person" (sent to someone else)
    err.needs = res.headers.get('X-SharD-Needs') ?? undefined
    throw err
  }
  return (res.status === 204 ? undefined : await res.json()) as T
}

const send = <T,>(method: string, path: string, body?: unknown) =>
  request<T>(path, {
    method,
    headers: { 'Content-Type': 'application/json' },
    body: body === undefined ? undefined : JSON.stringify(body),
  })
export const post = <T,>(path: string, body?: unknown) => send<T>('POST', path, body)

/** POST a file with byte-level progress (fetch can't report that). */
function sendFile<T>(path: string, file: File, onProgress: (sent: number) => void, signal: AbortSignal): Promise<T> {
  return new Promise((resolve, reject) => {
    const xhr = new XMLHttpRequest()
    xhr.open('POST', path)
    xhr.setRequestHeader('X-SharD-Token', token)
    xhr.setRequestHeader('Content-Type', 'application/octet-stream')
    xhr.upload.onprogress = (e) => onProgress(e.loaded)
    xhr.onload = () => {
      let body: { detail?: string } = {}
      try {
        body = JSON.parse(xhr.responseText)
      } catch {
        /* non-JSON error */
      }
      if (xhr.status === 202) resolve(body as T)
      else reject(new Error(body.detail ?? `Upload failed (${xhr.status})`))
    }
    xhr.onerror = () => reject(new Error('Connection to SharD was lost'))
    xhr.onabort = () => reject(new DOMException('Cancelled', 'AbortError'))
    signal.addEventListener('abort', () => xhr.abort())
    xhr.send(file)
  })
}

function query(p: SearchParams): string {
  const u = new URLSearchParams()
  for (const [k, v] of Object.entries(p)) if (v !== undefined && v !== '' && v !== false) u.set(k, v === true ? '1' : String(v))
  const s = u.toString()
  return s ? `?${s}` : ''
}

export const api = {
  hasToken: () => token !== '',
  me: () => request<AuthState>('/api/auth/me'),
  setClientId: (client_id: string) => post<AuthState>('/api/auth/client-id', { client_id }),
  startSignIn: () => post<{ url: string }>('/api/auth/start'),
  signOut: () => post<void>('/api/auth/logout'),
  storageSettings: () => request<StorageSettings>('/api/settings/storage'),
  verifyBot: (bot_token: string) => post<BotInfo>('/api/settings/discord/verify', { bot_token }),
  connectDiscord: (bot_token: string, server_id: string, server_name: string) =>
    post<StorageSettings>('/api/settings/discord/connect', { bot_token, server_id, server_name }),
  useLocal: () => post<StorageSettings>('/api/settings/storage/local'),
  setSetup: (setup: 'later' | 'local' | 'key' | 'done') => send<{ setup: string }>('PUT', '/api/settings/setup', { setup }),
  recoveryKey: () => request<{ recovery_key: string; key_id: string }>('/api/settings/recovery-key'),
  restore: (recovery_key: string) => post<RestoreResult>('/api/settings/restore', { recovery_key }),
  openLink(url: string) {
    if (window.pywebview?.api?.open_discord_link) void window.pywebview.api.open_discord_link(url)
    else window.open(url, '_blank', 'noopener,noreferrer')
  },
  /** Every file not in the trash (newest first). */
  list: () => request<FileInfo[]>('/api/files'),
  /** Search by name/folder words, type, date and folder; or list the trash. */
  search: (p: SearchParams) => request<FileInfo[]>(`/api/files${query(p)}`),
  /** Delete for good, pieces included. */
  remove: (id: string) => request<void>(`/api/files/${id}`, { method: 'DELETE' }),
  updateFile: (id: string, p: { name?: string; folder_id?: string }) => send<FileInfo>('PATCH', `/api/files/${id}`, p),
  trash: (id: string) => post<FileInfo>(`/api/files/${id}/trash`),
  restoreFile: (id: string) => post<FileInfo>(`/api/files/${id}/restore`),
  emptyTrash: () => post<{ files_deleted: number; folders_deleted: number; failed: number }>('/api/trash/empty'),
  folders: () => request<FolderInfo[]>('/api/folders'),
  createFolder: (name: string, parent: string) => post<FolderInfo>('/api/folders', { name, parent }),
  updateFolder: (id: string, p: { name?: string; parent?: string }) => send<FolderInfo>('PATCH', `/api/folders/${id}`, p),
  trashFolder: (id: string) => post<FolderInfo>(`/api/folders/${id}/trash`),
  restoreFolder: (id: string) => post<FolderInfo>(`/api/folders/${id}/restore`),
  deleteFolder: (id: string) => send<{ files_deleted: number; folders_deleted: number }>('DELETE', `/api/folders/${id}`),
  check: (id: string) => request<CheckResult>(`/api/files/${id}/check`),
  get: (id: string) => request<FileInfo>(`/api/files/${id}`),
  star: (id: string, starred: boolean) => post<FileInfo>(`/api/files/${id}/star`, { starred }),
  /** the viewer opened it (for Recents) */
  opened: (id: string) => post<void>(`/api/files/${id}/opened`),
  recent: () => request<RecentFile[]>('/api/recent'),
  usage: () => request<Usage>('/api/storage/usage'),
  versions: (id: string) => request<FileInfo[]>(`/api/files/${id}/versions`),
  restoreVersion: (id: string) => post<FileInfo>(`/api/versions/${id}/restore`),
  bulk: (action: BulkAction, files: string[], folders: string[], folder_id = '') =>
    post<{ done: number; failed: { id: string; error: string }[] }>('/api/bulk', { action, files, folders, folder_id }),
  albums: () => request<Album[]>('/api/albums'),
  album: (id: string) => request<Album>(`/api/albums/${id}`),
  createAlbum: (name: string, files: string[] = []) => post<Album>('/api/albums', { name, files }),
  renameAlbum: (id: string, name: string) => send<Album>('PATCH', `/api/albums/${id}`, { name }),
  deleteAlbum: (id: string) => send<void>('DELETE', `/api/albums/${id}`),
  albumFiles: (id: string, add: string[], remove: string[] = []) => post<Album>(`/api/albums/${id}/files`, { add, remove }),
  duplicates: () => request<DuplicateGroup[]>('/api/duplicates'),
  syncList: () => request<SyncedFolder[]>('/api/sync'),
  syncAdd: (path: string) => post<SyncedFolder>('/api/sync', { path }),
  syncPause: (id: string, paused: boolean) => send<SyncedFolder>('PATCH', `/api/sync/${id}`, { paused }),
  syncRemove: (id: string) => send<void>('DELETE', `/api/sync/${id}`),
  syncState: () => request<{ paused: boolean }>('/api/sync/state'),
  syncPauseAll: (paused: boolean) => send<{ paused: boolean }>('PUT', '/api/sync/state', { paused }),
  peer: () => request<PeerStatus>('/api/peer'),
  privacy: () => request<{ strip_metadata: boolean }>('/api/settings/privacy'),
  setPrivacy: (strip_metadata: boolean) => send<{ strip_metadata: boolean }>('PUT', '/api/settings/privacy', { strip_metadata }),
  setPeer: (body: { own?: boolean; links?: boolean }) => send<PeerStatus>('PUT', '/api/peer', body),
  syncNow: (id: string) => post<{ uploaded: number; trashed: number; folder: SyncedFolder }>(`/api/sync/${id}/run`),
  /** native folder picker in the app; null when cancelled or in a browser */
  pickFolder: async (): Promise<string | null> => ((await window.pywebview?.api?.pick_folder?.()) ?? null),
  /** The SharD app can hand videos, music and pictures to the PC's own player. */
  canOpenInApp: () => !!window.pywebview?.api?.open_in_app,
  async openInApp(id: string): Promise<void> {
    const r = await window.pywebview!.api.open_in_app(id)
    if (!r.ok) throw new Error(r.error ?? "Couldn't open it")
  },
  /** Save files and/or folders as one .zip (the desktop app only). */
  async saveZip(files: string[], folders: string[], name: string): Promise<Job | null> {
    if (!window.pywebview?.api?.save_zip) throw new Error('Downloading as a .zip works in the SharD app')
    const r = await window.pywebview.api.save_zip(files, folders, name)
    if (r.cancelled) return null
    if (!r.ok) throw new Error(r.error ?? 'Save failed')
    return r.job ?? null
  },
  transfers: () => request<Job[]>('/api/transfers'),
  cancelTransfer: (id: string) => post<Job>(`/api/transfers/${id}/cancel`),
  /** also keeps a held download */
  retryTransfer: (id: string) => post<Job>(`/api/transfers/${id}/retry`),
  clearTransfers: () => post<void>('/api/transfers/clear'),
  thumbnailUrl: (id: string) => `/api/files/${id}/thumbnail?t=${encodeURIComponent(token)}`,
  pieces: (id: string) => request<PieceMap>(`/api/files/${id}/pieces`),
  music: () => request<{ tracks: Track[]; pending: number; scanning: boolean }>('/api/music'),
  playlists: () => request<Playlist[]>('/api/playlists'),
  playlist: (id: string) => request<Playlist>(`/api/playlists/${id}`),
  createPlaylist: (name: string, files: string[] = []) => post<Playlist>('/api/playlists', { name, files }),
  renamePlaylist: (id: string, name: string) => send<Playlist>('PATCH', `/api/playlists/${id}`, { name }),
  deletePlaylist: (id: string) => send<void>('DELETE', `/api/playlists/${id}`),
  playlistTracks: (id: string, p: { add?: string[]; remove?: string[]; order?: string[] }) => post<Playlist>(`/api/playlists/${id}/tracks`, p),
  playerState: (p: { title: string; artist: string; playing: boolean; active: boolean }) => post<void>('/api/player/state', p),
  /** `tools` is null on a phone: one of the person's computers does the import */
  imports: () => request<{ tools: ImportTools | null; jobs: ImportJob[] }>('/api/import'),
  startImport: (url: string, mode: 'video' | 'audio', quality: string, folder_id = '', organize = true) =>
    post<ImportJob>('/api/import', { url, mode, quality, folder_id, organize }),
  cancelImport: (id: string) => post<ImportJob>(`/api/import/${id}/cancel`),
  clearImports: () => post<void>('/api/import/clear'),
  /** 'missing' fetches every helper without a copy that starts. */
  fetchTool: (key: 'ytdlp' | 'ffmpeg' | 'deno' | 'missing') => post<ImportTools>(`/api/import/tools/${key}`),
  removeTool: (key: 'ytdlp' | 'ffmpeg' | 'deno') => send<ImportTools>('DELETE', `/api/import/tools/${key}`),
  /** Byte-range streaming: the player or PDF viewer fetches only the pieces it needs. */
  streamUrl: (id: string) => `/api/files/${id}/stream?t=${encodeURIComponent(token)}`,
  /** Hand the backend a thumbnail the app rendered (video frame, PDF page). */
  putThumbnail: (id: string, image: Blob) =>
    request<void>(`/api/files/${id}/thumbnail`, { method: 'PUT', headers: { 'Content-Type': image.type }, body: image }),
  contentUrl: (id: string, download = false) =>
    `/api/files/${id}/content?t=${encodeURIComponent(token)}${download ? '&download=1' : ''}`,

  /** Hand a file to SharD with byte-level progress (fetch cannot report
   * upload progress). Resolves with the backend job that then stores it. */
  upload: (file: File, onProgress: (sent: number) => void, signal: AbortSignal, folder = '') =>
    sendFile<Job>(`/api/files?name=${encodeURIComponent(file.name)}&background=1&folder=${encodeURIComponent(folder)}`, file, onProgress, signal),

  /** Save a verified copy: native Save dialog in the desktop app (returns the
   * download job), browser download otherwise. */
  async save(file: FileInfo): Promise<Job | null> {
    if (window.pywebview?.api?.save_file) {
      const r = await window.pywebview.api.save_file(file.id)
      if (r.cancelled) return null
      if (!r.ok) throw new Error(r.error ?? 'Save failed')
      return r.job ?? null
    }
    const a = document.createElement('a')
    a.href = api.contentUrl(file.id, true)
    a.download = file.name
    a.click()
    return null
  },
}

export type Protection = 'plain' | 'password' | 'person'

/** Who can open a new link: anyone with it, people with the password, or one person (their SharD ID). */
export interface ShareOptions {
  password?: string
  to?: string
}

/** A share link this user made. */
export interface Share {
  id: string
  file_id: string
  name: string
  size: number
  count: number
  protection: Protection
  /** name of the one person a "person" link is for */
  recipient: string
  created_at: number // seconds
  expires_at: number
  link: string
}

/** A share link this user opened. */
export interface ReceivedLink {
  id: string
  name: string
  size: number
  mime: string
  shared_by: SharedBy
  expires_at: number
  opened_at: number
  expired: boolean
  saved_file_id: string | null
  has_thumbnail: boolean
  count: number
  protection: Protection
  files: { index: number; name: string; path: string; size: number; mime: string; has_thumbnail: boolean }[]
}

/** A QuickSharDs link: other people send files in through it. */
export interface ReceiveLink {
  id: string
  title: string
  link: string
  folder_id: string
  folder: string // its path
  has_password: boolean
  max_bytes: number // 0 = no limit
  created_at: number // seconds
  expires_at: number
  count: number
  bytes: number
  items: { message_id: string; name: string; size: number; sender: string; received_at: number; file_id: string; problem: string }[]
  receiving: { name: string; size: number; done: number } | null
  problem: string | null
}

export interface ReceiveState {
  links: ReceiveLink[]
  checked_at: number
}

export interface Contact {
  id: string
  name: string
  fingerprint: string
}

export interface UpdateInfo {
  current: string
  latest: string
  update_available: boolean
  can_install: boolean
  notes: string
  url: string
}

export interface BotCheck {
  configured: boolean
  ok?: boolean
  in_server?: boolean
  missing?: string[]
  invite_url?: string | null
  server_name?: string
}

export const updates = {
  check: (fresh = false) => request<UpdateInfo>(`/api/updates${fresh ? '?fresh=1' : ''}`),
  /** Does the storage bot have every permission this version needs? */
  bot: () => request<BotCheck>('/api/settings/discord/permissions'),
  install: () => post<{ installed: string }>('/api/updates/install'),
}

export const sharing = {
  create: (fileId: string, days = 30, opts: ShareOptions = {}) => post<Share>(`/api/files/${fileId}/share`, { days, ...opts }),
  /** one link to several files and/or folders */
  createMany: (files: string[], folders: string[], days = 30, opts: ShareOptions = {}) =>
    post<Share>('/api/shares', { files, folders, days, ...opts }),
  list: () => request<Share[]>('/api/shares'),
  revoke: (id: string) => send<void>('DELETE', `/api/shares/${id}`),
  open: (link: string, password?: string) => post<ReceivedLink>('/api/links/open', { link, password }),
  received: () => request<ReceivedLink[]>('/api/links'),
  /** one file: the upload job; several: every job, into a new folder */
  save: (id: string, index?: number) =>
    post<Job | { jobs: Job[]; folder_id: string }>(`/api/links/${id}/save`, index === undefined ? {} : { index }),
  forget: (id: string) => send<void>('DELETE', `/api/links/${id}`),
  streamUrl: (id: string, i = 0) => `/api/links/${id}/stream?i=${i}&t=${encodeURIComponent(token)}`,
  thumbnailUrl: (id: string, i = 0) => `/api/links/${id}/thumbnail?i=${i}&t=${encodeURIComponent(token)}`,
  me: () => request<{ id: string; fingerprint: string }>('/api/sharing/me'),
  contacts: () => request<Contact[]>('/api/contacts'),
  addContact: (id: string, name = '') => post<Contact>('/api/contacts', { id, name }),
  removeContact: (id: string) => send<void>('DELETE', `/api/contacts?id=${encodeURIComponent(id)}`),
}

export const shrink = {
  state: () => request<ShrinkState>('/api/shrink'),
  /** videos stored in SharD */
  add: (ids: string[]) => post<object>('/api/shrink', { ids }),
  /** a video from this computer, which isn't stored in SharD */
  send: (file: File, onProgress: (sent: number) => void, signal: AbortSignal) =>
    sendFile<{ id: string }>(`/api/shrink/upload?name=${encodeURIComponent(file.name)}`, file, onProgress, signal),
  /** the graphics chip that can do it, or null */
  chip: (codec: string) => request<{ label: string | null }>(`/api/shrink/chip?codec=${codec}`),
  plan: (ids: string[], wishes: ShrinkWishes) => post<Record<string, { plan?: ShrinkPlan; error?: string }>>('/api/shrink/plan', { ids, wishes }),
  start: (ids: string[], wishes: ShrinkWishes) => post<object>('/api/shrink/start', { ids, wishes }),
  stop: (id: string) => post<void>(`/api/shrink/${id}/stop`),
  remove: (id: string) => send<void>('DELETE', `/api/shrink/${id}`),
  /** add the smaller copy to SharD */
  store: (id: string) => post<Job>(`/api/shrink/${id}/store`),
  pictureUrl: (id: string) => `/api/shrink/${id}/picture?t=${encodeURIComponent(token)}`,
  canCopy: () => !!window.pywebview?.api?.copy_shrunk,
  async copy(ids: string[]) {
    const r = await window.pywebview!.api.copy_shrunk!(ids)
    if (!r.ok) throw new Error(r.error ?? "The file couldn't be copied")
  },
  canSend: () => !!window.pywebview?.api?.share_shrunk,
  async sendTo(id: string) {
    const r = await window.pywebview!.api.share_shrunk!(id)
    if (!r.ok) throw new Error(r.error ?? "The video couldn't be handed over")
  },
  /** The Save dialog, or a browser download. Where it went, or null. */
  async save(item: ShrinkItem): Promise<string | null> {
    if (window.pywebview?.api?.save_shrunk) {
      const r = await window.pywebview.api.save_shrunk(item.id)
      if (r.cancelled) return null
      if (!r.ok) throw new Error(r.error ?? 'Save failed')
      return r.path ?? null
    }
    const a = document.createElement('a')
    a.href = `/api/shrink/${item.id}/file?t=${encodeURIComponent(token)}`
    a.download = item.smaller?.name ?? item.name
    a.click()
    return null
  },
}

export const receive = {
  list: () => request<ReceiveState>('/api/receive'),
  /** without a folder, one named after the link is made */
  create: (p: { title: string; folder_id?: string; days: number; password?: string; max_bytes: number }) => post<ReceiveLink>('/api/receive', p),
  check: () => post<ReceiveState>('/api/receive/check'),
  close: (id: string, force = false) => send<void>('DELETE', `/api/receive/${id}${force ? '?force=1' : ''}`),
}

export function formatBytes(n: number): string {
  if (n < 1000) return `${n} B`
  const units = ['KB', 'MB', 'GB', 'TB']
  let v = n
  let i = -1
  do {
    v /= 1000
    i++
  } while (v >= 1000 && i < units.length - 1)
  return `${v.toFixed(v < 10 ? 1 : 0)} ${units[i]}`
}

/** 3:07, 1:02:33 */
export function formatTime(sec: number): string {
  if (!Number.isFinite(sec) || sec < 0) return '–:––'
  const s = Math.floor(sec % 60)
  const m = Math.floor(sec / 60) % 60
  const h = Math.floor(sec / 3600)
  return h ? `${h}:${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}` : `${m}:${String(s).padStart(2, '0')}`
}
