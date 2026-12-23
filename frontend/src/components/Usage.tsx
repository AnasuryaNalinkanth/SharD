import { PC } from '../platform'
import { formatBytes, type FileKind, type Usage } from '../api'

const KINDS: { kind: FileKind; label: string; cls: string }[] = [
  { kind: 'image', label: 'Images', cls: 'bg-accent' },
  { kind: 'video', label: 'Videos', cls: 'bg-danger' },
  { kind: 'audio', label: 'Audio', cls: 'bg-warning' },
  { kind: 'document', label: 'Documents', cls: 'bg-success' },
  { kind: 'archive', label: 'Archives', cls: 'bg-fg-2' },
  { kind: 'file', label: 'Other', cls: 'bg-fg-2/50' },
]

const EXTRA = [
  { key: 'versions', label: 'Older versions', cls: 'bg-fg/30' },
  { key: 'trash', label: 'Trash', cls: 'bg-fg/15' },
] as const

function segments(u: Usage) {
  return [
    ...KINDS.map((k) => ({ ...k, bytes: u.by_kind[k.kind] ?? 0 })),
    ...EXTRA.map((e) => ({ ...e, kind: e.key, bytes: u[e.key] })),
  ].filter((s) => s.bytes > 0)
}

/** The bar: on this PC it fills against the disk; on Discord (no total
 * limit) it shows how what you store splits up. */
function Bar({ u, local, className = 'h-1.5' }: { u: Usage; local: boolean; className?: string }) {
  const whole = local ? u.total + u.disk.free : u.total
  return (
    <div className={`flex w-full overflow-hidden rounded-full bg-surface-2 ${className}`} aria-hidden>
      {whole > 0 &&
        segments(u).map((s) => (
          <span key={s.kind} className={s.cls} style={{ width: `${Math.max(0.5, (s.bytes / whole) * 100)}%` }} />
        ))}
    </div>
  )
}

export function UsageMeter({ usage, provider, onOpen }: { usage: Usage | null; provider?: string; onOpen: () => void }) {
  if (!usage) return null
  const local = provider !== 'discord'
  return (
    <button onClick={onOpen} className="block w-full space-y-1.5 rounded-lg text-left" title="See storage usage">
      <Bar u={usage} local={local} />
      <div className="text-fg">
        {formatBytes(usage.total)} used
        {local && <span className="text-fg-2"> · {formatBytes(usage.disk.free)} free on this {PC}</span>}
      </div>
    </button>
  )
}

/** Full breakdown, at the top of the Storage page. */
export function UsagePanel({
  usage,
  provider,
  channelId,
  serverName,
}: {
  usage: Usage | null
  provider?: string
  channelId?: string
  serverName?: string
}) {
  if (!usage) return null
  const local = provider !== 'discord'
  const place = (p: Usage['places'][number]) =>
    p.provider === 'local'
      ? 'This PC'
      : p.channel_id && p.channel_id === channelId
        ? `Discord: ${serverName || 'your server'} (current)`
        : `Discord: another server or channel (${p.channel_id || 'unknown'})`
  return (
    <section className="mx-auto mb-5 max-w-2xl rounded-xl border border-line bg-surface p-5" aria-label="Storage usage">
      <div className="mb-3 flex items-baseline justify-between gap-4">
        <h2 className="font-semibold">Storage usage</h2>
        <span className="text-sm text-fg-2">
          {formatBytes(usage.total)} in {usage.file_count} {usage.file_count === 1 ? 'file' : 'files'}
        </span>
      </div>
      <Bar u={usage} local={local} className="h-3" />
      <ul className="mt-3 flex flex-wrap gap-x-5 gap-y-1.5 text-xs text-fg-2">
        {segments(usage).map((s) => (
          <li key={s.kind} className="flex items-center gap-1.5">
            <span className={`size-2.5 rounded-full ${s.cls}`} aria-hidden />
            {s.label} <span className="text-fg">{formatBytes(s.bytes)}</span>
          </li>
        ))}
      </ul>
      <p className="mt-3 text-xs text-fg-2">
        {local
          ? `New uploads are stored on this ${PC}: ${formatBytes(usage.disk.free)} of ${formatBytes(usage.disk.total)} free on this drive.`
          : `New uploads go to Discord, which sets no fixed total limit for bot uploads, so there is no "full". SharD still needs free space on this ${PC} while a file is uploading or rebuilding.`}
        {usage.trash > 0 && ' Emptying the trash frees what it holds.'}
      </p>
      {usage.places.length > 1 && (
        <>
          <h3 className="mb-2 mt-4 text-sm font-medium">Where it is stored</h3>
          <ul className="divide-y divide-line rounded-lg border border-line text-sm">
            {usage.places.map((p) => (
              <li key={`${p.provider}:${p.channel_id}`} className="flex justify-between gap-4 px-3 py-2">
                <span className="truncate">{place(p)}</span>
                <span className="shrink-0 text-fg-2">
                  {formatBytes(p.bytes)} · {p.files} {p.files === 1 ? 'file' : 'files'}
                </span>
              </li>
            ))}
          </ul>
        </>
      )}
    </section>
  )
}
