import { ask } from './Ask'
import { downloadWarning } from '../risk'
import { isPhone, isMac, MENU_CLICK, OS, isAndroid, isIOS } from '../platform'
import { ChevronLeft, ChevronRight, Download, ExternalLink, LoaderCircle, X } from 'lucide-react'
import { useEffect, useRef, useState, type ReactNode } from 'react'
import { api, formatBytes, type FileInfo } from '../api'
import { makeThumbnail, thumbSourceFor } from '../previews'
import { SharedByLine } from './SharedByLine'
import { FileIcon } from './FileIcon'
import { PdfPages } from './PdfPages'
import { VideoPlayer } from './VideoPlayer'
import { player } from '../player'

interface Props {
  file: FileInfo
  files: FileInfo[]
  onNavigate: (f: FileInfo) => void
  onSave: (f: FileInfo) => void
  onClose: () => void
  onThumbnail: () => void
}

const COPYING = 'Rebuilding a verified copy…'

type Mode = 'image' | 'video' | 'audio' | 'pdf' | 'text' | 'none'

// Containers the built-in player (Edge WebView2) can't read at all; MKV and
// HEVC are tried, since they play when the codec inside is supported.
const NEVER_PLAYS = /\.(avi|wmv|asf|flv|f4v|vob|mpg|mpeg|m2ts|mts|ts|3gp|3g2|rm|rmvb|divx|ogv|wma|ape|ac3|dts|amr)$/i

function modeFor(f: FileInfo): Mode {
  if ((f.kind === 'video' || f.kind === 'audio') && NEVER_PLAYS.test(f.name)) return 'none'
  if (f.kind === 'image') return 'image'
  if (f.kind === 'video') return 'video'
  if (f.kind === 'audio') return 'audio'
  if (f.mime === 'application/pdf') return 'pdf'
  if (f.mime === 'text/plain' || f.mime === 'text/csv') return 'text'
  return 'none'
}

const playableKind = (f: FileInfo) => f.kind === 'video' || f.kind === 'audio'

/**
 * Images: the cached thumbnail at once, then the full image, rebuilt and
 * verified now. Video, audio, PDF and text are streamed: the player asks for
 * byte ranges and the backend fetches and checks only the pieces they cover,
 * so playback starts without downloading the whole file. Download still
 * rebuilds and verifies the full file.
 */
export function Viewer({ file, files, onNavigate, onSave, onClose, onThumbnail }: Props) {
  const [loaded, setLoaded] = useState(false)
  const [failed, setFailed] = useState(false)
  const [opening, setOpening] = useState<string | null>(null) // "Opening in your player…" / an error
  const closeRef = useRef<HTMLButtonElement>(null)
  const media = files.filter((f) => f.kind === 'image' || f.kind === 'video')
  const idx = media.findIndex((f) => f.id === file.id)
  const mode = modeFor(file)
  // any other type can open in the app Android has for it
  const openable = playableKind(file) || isPhone

  useEffect(() => {
    setLoaded(false)
    setFailed(false)
    setOpening(null)
  }, [file.id])

  const playable = playableKind(file)
  const openElsewhere = async () => {
    const warning = downloadWarning([file], true)
    if (warning && !(await ask(warning, 'Open anyway', true))) return
    setOpening(COPYING)
    try {
      await api.openInApp(file.id)
      setOpening(isIOS ? null : 'Opened in another app.') // iOS shows its own list of apps
    } catch (e) {
      setOpening((e as Error).message)
    }
  }

  useEffect(() => closeRef.current?.focus(), [])
  // one thing plays at a time
  useEffect(() => {
    if (mode === 'video' || mode === 'audio') player.pause()
  }, [file.id, mode])

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') onClose()
      if (mode === 'video') return // the player's own keys (arrows seek)
      if (idx >= 0 && e.key === 'ArrowRight' && idx < media.length - 1) onNavigate(media[idx + 1])
      if (idx > 0 && e.key === 'ArrowLeft') onNavigate(media[idx - 1])
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [idx, media, onClose, onNavigate, mode])

  // Older files (or ones whose thumbnail couldn't be made at upload) get one
  // the first time they are viewed, once the preview itself has loaded.
  useEffect(() => {
    const source = thumbSourceFor(file.kind, file.mime)
    if (!source || file.has_thumbnail || !loaded || failed) return
    let live = true
    void makeThumbnail(source, api.streamUrl(file.id)).then(async (blob) => {
      if (!blob || !live) return
      try {
        await api.putThumbnail(file.id, blob)
        onThumbnail()
      } catch {
        /* a thumbnail is optional */
      }
    })
    return () => {
      live = false
    }
  }, [file.id, file.kind, file.mime, file.has_thumbnail, loaded, failed, onThumbnail])

  const navBtn =
    'absolute top-1/2 -translate-y-1/2 rounded-full bg-surface/80 p-2 text-fg hover:bg-surface disabled:opacity-0'
  const spinner = (text: string) => (
    <div role="status" className="absolute flex items-center gap-2 rounded-full bg-surface px-3 py-1.5 text-sm text-fg-2">
      <LoaderCircle size={16} className="animate-spin" aria-hidden /> {text}
    </div>
  )

  let body: ReactNode
  if (failed || mode === 'none') {
    body = (
      <div className="flex flex-col items-center gap-3 rounded-xl bg-surface p-10 text-center text-fg-2">
        <FileIcon kind={file.kind} size={56} />
        {failed ? (
          <p className="max-w-xs text-sm text-danger">
            {mode === 'video' || mode === 'audio'
              ? "The built-in player can't play this file. It probably uses a format it doesn't support (some MKV and HEVC/H.265 videos), or a piece failed its integrity check."
              : 'This file could not be shown. It may not be a format the viewer supports, or it failed its integrity check. Try Check integrity from its menu ('.concat(MENU_CLICK, ').')}
          </p>
        ) : playable ? (
          <p className="max-w-xs text-sm">The built-in player can't play this format (AVI, WMV, MPEG and similar).</p>
        ) : (
          <p className="max-w-xs text-sm">Previews for this file type aren't available. Download it to open it.</p>
        )}
        {openable && api.canOpenInApp() && (
          <div className="flex flex-col items-center gap-1.5">
            <button
              onClick={() => void openElsewhere()}
              disabled={opening === COPYING}
              className="flex items-center gap-2 rounded-lg bg-accent px-3 py-1.5 text-sm text-on-accent hover:bg-accent-hover disabled:opacity-60"
            >
              <ExternalLink size={16} aria-hidden /> {playable ? 'Open in my video player' : 'Open in another app'}
            </button>
            {opening && <p role="status" className="max-w-xs text-xs">{opening}</p>}
            <p className="max-w-xs text-xs">Uses the app {OS} opens this type with ({isAndroid ? 'your gallery' : isIOS ? 'Files' : isMac ? 'QuickTime Player' : 'Films & TV'}, VLC…). The copy is deleted after a day.</p>
          </div>
        )}
        <dl className="mt-2 grid grid-cols-[auto_1fr] gap-x-4 gap-y-1 text-left text-xs">
          <dt>Type</dt>
          <dd className="text-fg">{file.mime}</dd>
          <dt>Added</dt>
          <dd className="text-fg">{new Date(file.created_at).toLocaleString()}</dd>
          <dt>SHA-256</dt>
          <dd className="max-w-56 break-all font-mono text-fg">{file.sha256}</dd>
        </dl>
      </div>
    )
  } else if (mode === 'image') {
    body = (
      <>
        {!loaded && file.has_thumbnail && (
          <img src={api.thumbnailUrl(file.id)} alt="" className="absolute max-h-[70%] max-w-[70%] scale-150 blur-md" />
        )}
        {!loaded && spinner('Rebuilding and verifying…')}
        <img
          key={file.id}
          src={api.contentUrl(file.id)}
          alt={file.name}
          onLoad={() => setLoaded(true)}
          onError={() => setFailed(true)}
          className={`max-h-full max-w-full rounded-lg object-contain shadow-2xl ${loaded ? '' : 'invisible'}`}
        />
      </>
    )
  } else if (mode === 'video') {
    body = <VideoPlayer file={file} onLoaded={() => setLoaded(true)} onFailed={() => setFailed(true)} />
  } else if (mode === 'audio') {
    body = (
      <div className="flex w-full max-w-md flex-col items-center gap-5 rounded-xl bg-surface p-10 text-fg-2">
        <FileIcon kind="audio" size={56} />
        <div className="max-w-full truncate text-sm text-fg">{file.name}</div>
        <audio
          key={file.id}
          src={api.streamUrl(file.id)}
          controls
          autoPlay
          onLoadedData={() => setLoaded(true)}
          onError={() => setFailed(true)}
          aria-label={file.name}
          className="w-full"
        />
        {!loaded && <p className="text-xs">Fetching the first pieces…</p>}
      </div>
    )
  } else if (mode === 'pdf' && isPhone) {
    // Android's web view has no PDF viewer of its own
    body = <PdfPages key={file.id} src={api.streamUrl(file.id)} onLoaded={() => setLoaded(true)} onFailed={() => setFailed(true)} />
  } else {
    // pdf / text: the WebView's own viewer, reading byte ranges
    body = (
      <>
        {!loaded && spinner('Opening…')}
        <iframe
          key={file.id}
          src={api.streamUrl(file.id)}
          title={file.name}
          onLoad={() => setLoaded(true)}
          className="size-full rounded-lg bg-white shadow-2xl"
        />
      </>
    )
  }

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label={file.name}
      className="fixed inset-0 z-40 flex flex-col bg-overlay backdrop-blur-sm"
      onMouseDown={(e) => e.target === e.currentTarget && onClose()}
    >
      <header className="flex items-center gap-3 px-5 py-3 text-fg">
        <div className="min-w-0 flex-1">
          <div className="truncate font-medium">{file.name}</div>
          <div className="text-xs text-fg-2">
            {formatBytes(file.size)} · {file.chunks} {file.chunks === 1 ? 'chunk' : 'chunks'}
            {(mode === 'video' || mode === 'audio' || mode === 'pdf') && ' · streaming, pieces checked as they arrive'}
            {file.shared_by && (
              <>
                {' · '}
                <SharedByLine by={file.shared_by} className="align-bottom" />
              </>
            )}
          </div>
        </div>
        <button
          onClick={() => onSave(file)}
          className="flex items-center gap-2 rounded-lg bg-accent px-3 py-1.5 text-sm text-on-accent hover:bg-accent-hover"
        >
          <Download size={16} aria-hidden /> Download
        </button>
        <button ref={closeRef} onClick={onClose} aria-label="Close" className="rounded-lg p-1.5 hover:bg-surface-2">
          <X size={20} />
        </button>
      </header>

      <div
        className="relative flex min-h-0 flex-1 items-center justify-center p-6 max-sm:p-2"
        onMouseDown={(e) => e.target === e.currentTarget && onClose()}
      >
        {body}

        {idx >= 0 && (
          <>
            <button aria-label="Previous" disabled={idx <= 0} onClick={() => onNavigate(media[idx - 1])} className={`${navBtn} left-4`}>
              <ChevronLeft size={22} />
            </button>
            <button aria-label="Next" disabled={idx >= media.length - 1} onClick={() => onNavigate(media[idx + 1])} className={`${navBtn} right-4`}>
              <ChevronRight size={22} />
            </button>
          </>
        )}
      </div>
    </div>
  )
}
