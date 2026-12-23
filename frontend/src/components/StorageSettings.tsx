import { CircleCheck, Copy, ExternalLink, HardDrive, KeyRound, LoaderCircle, Lock, RefreshCw } from 'lucide-react'
import { useEffect, useState, type ReactNode } from 'react'
import { api, type BotInfo, type StorageSettings as Current } from '../api'
import { AutostartToggle } from './Autostart'
import { copyText } from '../copy'
import { PC } from '../platform'

const PORTAL = 'https://discord.com/developers/applications'

const card = 'rounded-xl border border-line bg-surface p-5'
const btn = 'inline-flex items-center gap-2 rounded-lg px-3.5 py-1.5 text-sm font-medium disabled:opacity-50'
const primary = `${btn} bg-accent text-on-accent hover:bg-accent-hover`
const secondary = `${btn} border border-line hover:bg-surface-2`

function Step({ n, title, children }: { n: number; title: string; children: ReactNode }) {
  return (
    <li className="flex gap-4">
      <span className="flex size-7 shrink-0 items-center justify-center rounded-full bg-accent-soft text-sm font-semibold text-accent">
        {n}
      </span>
      <div className="min-w-0 flex-1 space-y-2 pb-6">
        <h3 className="font-medium">{title}</h3>
        {children}
      </div>
    </li>
  )
}

export function StorageSettings({
  onChanged,
  onLibraryChanged,
}: {
  onChanged: (s: Current) => void
  onLibraryChanged: () => void
}) {
  const [current, setCurrent] = useState<Current | null>(null)
  const [token, setToken] = useState('')
  const [bot, setBot] = useState<BotInfo | null>(null)
  const [server, setServer] = useState('')
  const [busy, setBusy] = useState<'verify' | 'connect' | 'local' | 'key' | 'restore' | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [recovery, setRecovery] = useState<string | null>(null)
  const [copied, setCopied] = useState(false)
  const [restoreKey, setRestoreKey] = useState('')
  const [restoreMsg, setRestoreMsg] = useState<string | null>(null)
  const [notPrivate, setNotPrivate] = useState<string[]>([])

  useEffect(() => {
    api.storageSettings().then(setCurrent, (e) => setError((e as Error).message))
  }, [])

  const run = async <T,>(kind: NonNullable<typeof busy>, fn: () => Promise<T>) => {
    setBusy(kind)
    setError(null)
    try {
      return await fn()
    } catch (e) {
      setError((e as Error).message)
      return undefined
    } finally {
      setBusy(null)
    }
  }

  const verify = async () => {
    const info = await run('verify', () => api.verifyBot(token))
    if (!info) return
    setBot(info)
    if (info.servers.length === 1) setServer(info.servers[0].id)
  }

  const connect = async () => {
    const name = bot?.servers.find((s) => s.id === server)?.name ?? ''
    const res = await run('connect', () => api.connectDiscord(token, server, name))
    if (!res) return
    setToken('')
    setBot(null)
    setNotPrivate(res.not_private ?? [])
    onChanged(res)
    if (res.restored) onLibraryChanged()
    api.storageSettings().then(setCurrent, () => setCurrent(res))
  }

  const showKey = async () => {
    const r = await run('key', api.recoveryKey)
    if (r) setRecovery(r.recovery_key)
  }

  const restore = async () => {
    setRestoreMsg(null)
    const r = await run('restore', () => api.restore(restoreKey))
    if (!r) return
    setRestoreKey('')
    const parts = [`${r.restored} file${r.restored === 1 ? '' : 's'} restored`]
    if (r.already_here) parts.push(`${r.already_here} already here`)
    if (r.no_key) parts.push(`${r.no_key} need a different recovery key`)
    if (r.unreadable) parts.push(`${r.unreadable} unreadable`)
    setRestoreMsg(parts.join(', '))
    if (r.restored) onLibraryChanged()
    api.storageSettings().then(setCurrent, () => undefined)
  }

  const useLocal = async () => {
    const res = await run('local', api.useLocal)
    if (res) {
      setCurrent(res)
      onChanged(res)
    }
  }

  return (
    <div className="mx-auto max-w-2xl space-y-5">
      <section className={card}>
        <h2 className="mb-1 text-sm font-medium text-fg-2">New uploads are stored on</h2>
        {current === null ? (
          <p className="text-sm text-fg-2">Loading…</p>
        ) : current.provider === 'discord' ? (
          <div className="flex items-center justify-between gap-4">
            <p className="flex items-center gap-2">
              <CircleCheck size={18} className="text-success" aria-hidden />
              Discord: <strong>{current.server_name || current.server_id}</strong>, #shard-storage
            </p>
            <button className={secondary} disabled={busy !== null} onClick={useLocal}>
              {busy === 'local' && <LoaderCircle size={14} className="animate-spin" />}
              Use this {PC} instead
            </button>
          </div>
        ) : (
          <p className="flex items-center gap-2">
            <HardDrive size={18} aria-hidden /> This {PC}
          </p>
        )}
        <p className="mt-2 text-xs text-fg-2">
          Switching only affects new uploads. Files you already stored keep working where they are.
        </p>
      </section>

      <AutostartToggle className={card} />

      <section className={card}>
        <p className="flex items-center gap-2 text-sm">
          <Lock size={16} className="text-success" aria-hidden />
          Every piece is encrypted on this {PC} (AES-256-GCM) before it is stored, so Discord only sees
          unreadable data.
        </p>
        {current?.backup && (
          <p className="mt-2 text-xs text-fg-2">
            File list backup in #shard-index: {current.backup.backed_up} backed up
            {current.backup.pending ? `, ${current.backup.pending} waiting to upload` : ''}.
          </p>
        )}
      </section>

      <section className={card}>
        <h2 className="mb-1 flex items-center gap-2 font-semibold">
          <KeyRound size={18} aria-hidden /> Recovery key
        </h2>
        <p className="mb-3 text-sm text-fg-2">
          Your files can only be decrypted with this key. Save it somewhere safe outside this {PC}, such as a
          password manager or on paper. You need it to open your files on a new PC, and SharD cannot recover
          it for you.
        </p>
        {recovery ? (
          <div className="flex flex-wrap items-center gap-2">
            <code className="rounded-lg bg-surface-2 px-3 py-2 font-mono text-sm break-all select-all">{recovery}</code>
            <button
              className={secondary}
              onClick={() => {
                void copyText(recovery).then(setCopied)
              }}
            >
              <Copy size={14} aria-hidden /> {copied ? 'Copied' : 'Copy'}
            </button>
            <button className={secondary} onClick={() => setRecovery(null)}>
              Hide
            </button>
          </div>
        ) : (
          <button className={secondary} disabled={busy !== null} onClick={showKey}>
            {busy === 'key' && <LoaderCircle size={14} className="animate-spin" />}
            Show recovery key
          </button>
        )}
      </section>

      {current?.provider === 'discord' && (
        <section className={card}>
          <h2 className="mb-1 font-semibold">Restore files from another PC</h2>
          <p className="mb-3 text-sm text-fg-2">
            Paste the recovery key from the PC that uploaded them. SharD reads the file list from #shard-index
            and your files appear here. Nothing is downloaded until you open a file.
          </p>
          <div className="flex gap-2">
            <input
              type="password"
              autoComplete="off"
              spellCheck={false}
              value={restoreKey}
              onChange={(e) => setRestoreKey(e.target.value)}
              placeholder="Recovery key (or leave empty to re-check)"
              aria-label="Recovery key"
              className="min-w-0 flex-1 rounded-lg border border-line bg-bg px-3 py-1.5 text-sm outline-none focus:border-accent"
            />
            <button className={primary} disabled={busy !== null} onClick={restore}>
              {busy === 'restore' && <LoaderCircle size={14} className="animate-spin" />}
              Restore
            </button>
          </div>
          {restoreMsg && (
            <p role="status" className="mt-2 flex items-center gap-2 text-sm text-success">
              <CircleCheck size={16} aria-hidden /> {restoreMsg}
            </p>
          )}
        </section>
      )}

      <section className={card}>
        <h2 className="mb-4 text-lg font-semibold">
          {current?.provider === 'discord' ? 'Connect a different bot or server' : 'Store files on Discord'}
        </h2>
        <ol>
          <Step n={1} title="Create your own bot">
            <p className="text-sm text-fg-2">
              In the Discord Developer Portal choose <b>New Application</b>, open <b>Bot</b>, then{' '}
              <b>Reset Token</b> and copy it. Treat the token like a password: it only stays on this {PC}.
            </p>
            <button className={secondary} onClick={() => api.openLink(PORTAL)}>
              Open Developer Portal <ExternalLink size={14} aria-hidden />
            </button>
          </Step>

          <Step n={2} title="Paste the bot token">
            <div className="flex gap-2">
              <input
                type="password"
                autoComplete="off"
                spellCheck={false}
                value={token}
                onChange={(e) => {
                  setToken(e.target.value)
                  setBot(null)
                }}
                placeholder="Bot token"
                aria-label="Bot token"
                className="min-w-0 flex-1 rounded-lg border border-line bg-bg px-3 py-1.5 text-sm outline-none focus:border-accent"
              />
              <button className={primary} disabled={token.trim().length < 20 || busy !== null} onClick={verify}>
                {busy === 'verify' && <LoaderCircle size={14} className="animate-spin" />}
                Check
              </button>
            </div>
            {bot && (
              <p className="flex items-center gap-2 text-sm text-success">
                <CircleCheck size={16} aria-hidden /> Token works for <b>{bot.bot_name}</b>
              </p>
            )}
          </Step>

          <Step n={3} title="Add the bot to your SharD server">
            <p className="text-sm text-fg-2">
              Create a server in Discord yourself first (for example called SharD); bots can't create
              servers. Then invite the bot to it. SharD will create a #shard-storage channel there.
            </p>
            <button className={secondary} disabled={!bot} onClick={() => bot && api.openLink(bot.invite_url)}>
              Invite bot to a server <ExternalLink size={14} aria-hidden />
            </button>
          </Step>

          <Step n={4} title="Choose the server and connect">
            {bot ? (
              <div className="flex flex-wrap items-center gap-2">
                <select
                  value={server}
                  onChange={(e) => setServer(e.target.value)}
                  aria-label="Server"
                  className="min-w-48 rounded-lg border border-line bg-bg px-3 py-1.5 text-sm"
                >
                  <option value="">{bot.servers.length ? 'Choose a server' : 'Bot is in no servers yet'}</option>
                  {bot.servers.map((s) => (
                    <option key={s.id} value={s.id}>
                      {s.name}
                    </option>
                  ))}
                </select>
                <button className={secondary} disabled={busy !== null} onClick={verify} aria-label="Refresh server list">
                  <RefreshCw size={14} aria-hidden />
                </button>
                <button className={primary} disabled={!server || busy !== null} onClick={connect}>
                  {busy === 'connect' && <LoaderCircle size={14} className="animate-spin" />}
                  Connect and test
                </button>
              </div>
            ) : (
              <p className="text-sm text-fg-2">Check your token first.</p>
            )}
            <p className="text-xs text-fg-2">
              Connecting creates #shard-storage and #shard-index, then uploads, downloads and deletes a small
              test piece to make sure everything works. Deleting messages in those channels breaks files.
            </p>
          </Step>
        </ol>
        {notPrivate.length > 0 && (
          <div role="status" className="rounded-lg border border-warning px-3 py-2 text-sm text-fg-2">
            <p className="text-warning">
              {notPrivate.map((n) => `#${n}`).join(' and ')} {notPrivate.length === 1 ? 'is' : 'are'} visible to
              everyone in your server.
            </p>
            <p className="mt-1">
              Their pieces are encrypted, but it is safer to hide them. In Discord, open each channel&apos;s
              settings, choose Permissions, turn on Private Channel and add your SharD bot. New SharD channels are
              made private automatically.
            </p>
          </div>
        )}
        {error && (
          <p role="alert" className="rounded-lg border border-danger px-3 py-2 text-sm text-danger">
            {error}
          </p>
        )}
      </section>
    </div>
  )
}
