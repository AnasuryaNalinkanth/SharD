import { place } from '../platform'
import { ArrowDown, ArrowUp, CircleAlert, CircleCheck, CircleSlash, LoaderCircle, RotateCw, X } from 'lucide-react'
import { formatBytes, type Job } from '../api'
import { ask } from './Ask'
import { btn } from './LinkBits'

/** A file still being handed from the window to SharD (before it becomes a Job). */
export interface LocalUpload {
  key: string
  name: string
  size: number
  sent: number
  state: 'queued' | 'receiving' | 'failed' | 'cancelled'
  error?: string
  cancel: () => void
}

type RowState = 'queued' | 'receiving' | 'running' | 'retrying' | 'held' | 'done' | 'failed' | 'cancelled'

interface Row {
  key: string
  name: string
  size: number
  done: number
  kind: 'upload' | 'download' | 'zip'
  state: RowState
  label: string
  speed?: number | null
  eta?: number | null
  onCancel?: () => void
  onRetry?: () => void
  onKeep?: () => void
}

/** "45 s left", "12 min left", "1 h 20 min left" */
function timeLeft(secs: number): string {
  if (secs < 60) return `${Math.max(1, Math.round(secs))} s left`
  const m = Math.round(secs / 60)
  if (m < 60) return `${m} min left`
  return `${Math.floor(m / 60)} h ${m % 60} min left`
}

const ACTIVE: RowState[] = ['queued', 'receiving', 'running', 'retrying']

function direct(j: Job): string {
  if (!j.direct_bytes) return ''
  return ` · ${formatBytes(j.direct_bytes)} directly from ${j.direct_from || 'your other PC'}`
}

function metadataNote(j: Job): string {
  switch (j.metadata) {
    case 'removed':
      return ' · metadata removed'
    case 'partly':
      return ' · most metadata removed, some has to stay for the file to open'
    case 'kept':
      return " · metadata not removed: SharD can't clean this file"
    default:
      return ''
  }
}

function jobLabel(j: Job): string {
  if (j.cancelling) return 'Cancelling after the current piece…'
  switch (j.state) {
    case 'queued':
      return j.done_chunks ? `Waiting to continue (${j.done_chunks} of ${j.total_chunks} pieces done)` : 'Waiting'
    case 'running':
      return `${j.kind === 'upload' ? 'Uploading to Discord' : j.kind === 'zip' ? 'Zipping' : 'Downloading'} · ${j.done_chunks} of ${j.total_chunks} pieces${direct(j)}`
    case 'retrying': {
      const secs = j.retry_at ? Math.max(0, Math.ceil(j.retry_at - Date.now() / 1000)) : 0
      return `Connection problem, retrying in ${secs}s (try ${j.attempt + 1}) · ${j.error ?? ''}`
    }
    case 'done':
      return j.kind === 'upload' ? `Uploaded and checked${metadataNote(j)}` : `Saved to ${place(j.dest) ?? 'disk'}${direct(j)}`
    case 'held':
      return `${j.error ?? 'Your antivirus says this is harmful.'} It isn't in your folder yet.`
    case 'failed':
      return j.error ?? 'Failed'
    case 'cancelled':
      return 'Cancelled'
  }
}

export function TransferList({
  uploads,
  jobs,
  onCancelJob,
  onRetryJob,
  onClear,
}: {
  uploads: LocalUpload[]
  jobs: Job[]
  onCancelJob: (id: string) => void
  onRetryJob: (id: string) => void
  onClear: () => void
}) {
  const rows: Row[] = [
    ...uploads.map((u): Row => ({
      key: u.key,
      name: u.name,
      size: u.size,
      done: u.sent,
      kind: 'upload',
      state: u.state,
      label: u.state === 'failed' ? (u.error ?? 'Failed') : { queued: 'Waiting', receiving: 'Preparing', cancelled: 'Cancelled' }[u.state],
      onCancel: u.state === 'queued' || u.state === 'receiving' ? u.cancel : undefined,
    })),
    ...jobs.map((j): Row => ({
      key: j.id,
      name: j.name,
      size: j.size,
      done: j.done_bytes,
      kind: j.kind,
      state: j.state,
      label: jobLabel(j),
      speed: j.speed,
      eta: j.eta,
      onCancel: ACTIVE.includes(j.state) && !j.cancelling ? () => onCancelJob(j.id) : undefined,
      onRetry: j.state === 'failed' ? () => onRetryJob(j.id) : undefined,
      onKeep:
        j.state === 'held'
          ? async () => {
              const text = `Keep ${j.name}? Your antivirus says it is harmful. Opening it could damage this device, lock your files or steal your passwords.`
              if (await ask(text, 'Keep anyway', true)) onRetryJob(j.id)
            }
          : undefined,
    })),
  ]
  // a failed job is discarded with X (that deletes the pieces it stored)
  for (const r of rows) if (r.state === 'failed' && !r.onCancel && jobs.some((j) => j.id === r.key)) r.onCancel = () => onCancelJob(r.key)

  if (rows.length === 0) {
    return <p className="py-16 text-center text-fg-2">No transfers yet. Uploads and downloads appear here while they run.</p>
  }
  const finished =
    rows.some((r) => r.state === 'done' || r.state === 'cancelled') || uploads.some((u) => u.state === 'failed')
  return (
    <div className="space-y-2">
      {finished && (
        <div className="flex justify-end">
          <button onClick={onClear} className="text-sm text-fg-2 hover:text-fg">
            Clear finished
          </button>
        </div>
      )}
      <ul className="divide-y divide-line border-y border-line">
        {rows.map((r) => {
          const pct = r.size ? Math.min(100, Math.round((r.done / r.size) * 100)) : 100
          const active = ACTIVE.includes(r.state)
          const showBar = r.state === 'receiving' || r.state === 'running' || r.state === 'retrying' || (r.state === 'queued' && r.done > 0)
          return (
            <li key={r.key} className="flex items-center gap-3 px-1 py-3">
              <span className="shrink-0">
                {r.state === 'done' && <CircleCheck size={18} className="text-success" aria-hidden />}
                {(r.state === 'failed' || r.state === 'held' || r.state === 'retrying') && (
                  <CircleAlert size={18} className={r.state !== 'retrying' ? 'text-danger' : 'text-warning'} aria-hidden />
                )}
                {r.state === 'cancelled' && <CircleSlash size={18} className="text-fg-2" aria-hidden />}
                {(r.state === 'receiving' || r.state === 'running') &&
                  (r.kind === 'upload' ? <ArrowUp size={18} className="text-accent" aria-hidden /> : <ArrowDown size={18} className="text-accent" aria-hidden />)}
                {r.state === 'queued' && <LoaderCircle size={18} className="text-fg-2" aria-hidden />}
              </span>
              <div className="min-w-0 flex-1">
                <div className="flex items-baseline gap-2">
                  <span className="truncate font-medium">{r.name}</span>
                  <span className="num shrink-0 text-xs text-fg-2">
                    {active && r.done > 0 ? `${formatBytes(r.done)} of ` : ''}
                    {formatBytes(r.size)}
                  </span>
                  {r.state === 'running' && r.speed ? (
                    <span className="num ml-auto shrink-0 text-xs" aria-label={`${formatBytes(r.speed)} per second, ${timeLeft(r.eta ?? 0)}`}>
                      {formatBytes(r.speed)}/s
                      {r.eta != null && <span className="text-fg-2"> · {timeLeft(r.eta)}</span>}
                    </span>
                  ) : null}
                </div>
                <div className={`text-xs ${r.state === 'held' ? 'text-danger' : r.state === 'failed' ? 'truncate text-danger' : 'truncate text-fg-2'}`} title={r.label}>
                  {r.label}
                  {showBar && ` · ${pct}%`}
                </div>
                {showBar && (
                  <div
                    className="mt-1.5 h-1 overflow-hidden rounded-full bg-surface-2"
                    role="progressbar"
                    aria-valuenow={pct}
                    aria-label={`${r.name} ${r.label}`}
                  >
                    <div className="h-full rounded-full bg-accent transition-[width]" style={{ width: `${pct}%` }} />
                  </div>
                )}
              </div>
              {r.onKeep && (
                <>
                  <button onClick={() => onCancelJob(r.key)} aria-label={`Delete ${r.name}`} className={btn}>
                    Delete
                  </button>
                  <button onClick={r.onKeep} aria-label={`Keep ${r.name} anyway`} className={`${btn} text-danger`}>
                    Keep anyway
                  </button>
                </>
              )}
              {r.onRetry && (
                <button onClick={r.onRetry} aria-label={`Retry ${r.name}`} title="Retry (continues where it stopped)" className="rounded-md p-1 text-fg-2 hover:bg-surface-2 hover:text-fg">
                  <RotateCw size={16} />
                </button>
              )}
              {r.onCancel && (
                <button
                  onClick={r.onCancel}
                  aria-label={`${r.state === 'failed' ? 'Discard' : 'Cancel'} ${r.name}`}
                  title={r.state === 'failed' ? 'Discard (deletes the pieces stored so far)' : 'Cancel'}
                  className="rounded-md p-1 text-fg-2 hover:bg-surface-2 hover:text-fg"
                >
                  <X size={16} />
                </button>
              )}
            </li>
          )
        })}
      </ul>
    </div>
  )
}
