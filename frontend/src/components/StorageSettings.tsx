import { CircleCheck, Copy, HardDrive, KeyRound, LoaderCircle, Lock } from 'lucide-react'
import { useEffect, useState } from 'react'
import { api, type StorageSettings as Current } from '../api'
import { AutostartToggle } from './Autostart'
import { RestoreForm } from './Onboarding'
import { SignInApplication } from './SignIn'
import { copyText } from '../copy'
import { PC } from '../platform'

const card = 'rounded-xl border border-line bg-surface p-5'
const btn = 'inline-flex items-center gap-2 rounded-lg px-3.5 py-1.5 text-sm font-medium disabled:opacity-50'
const primary = `${btn} bg-accent text-on-accent hover:bg-accent-hover`
const secondary = `${btn} border border-line hover:bg-surface-2`

export function StorageSettings({
  onChanged,
  onLibraryChanged,
  onConnect,
}: {
  onChanged: (s: Current) => void
  onLibraryChanged: () => void
  /** open the guided setup */
  onConnect: () => void
}) {
  const [current, setCurrent] = useState<Current | null>(null)
  const [busy, setBusy] = useState<'local' | 'discord' | 'key' | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [recovery, setRecovery] = useState<string | null>(null)
  const [copied, setCopied] = useState(false)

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

  const showKey = async () => {
    const r = await run('key', api.recoveryKey)
    if (r) setRecovery(r.recovery_key)
  }

  const useLocal = async () => {
    const res = await run('local', api.useLocal)
    if (res) {
      setCurrent(res)
      onChanged(res)
    }
  }

  // the bot and server from before, with the saved token
  const connectAgain = async () => {
    if (!current) return
    const res = await run('discord', () => api.connectDiscord('', current.server_id, current.server_name))
    if (!res) return
    onChanged(res)
    api.storageSettings().then(setCurrent, () => setCurrent(res))
  }

  return (
    <div className="mx-auto max-w-2xl space-y-5">
      <section className={card}>
        <h2 className="mb-1 text-sm font-medium text-fg-2">New uploads are stored on</h2>
        {current === null ? (
          <p className="text-sm text-fg-2">Loading…</p>
        ) : current.provider === 'discord' && !current.token_lost ? (
          <div className="flex items-center justify-between gap-4">
            <p className="flex items-center gap-2">
              <CircleCheck size={18} className="text-success" aria-hidden />
              <span>
                Discord: <strong>{current.server_name || current.server_id}</strong>, #shard-storage
              </span>
            </p>
            <div className="flex shrink-0 flex-wrap justify-end gap-2">
              <button className={secondary} onClick={onConnect}>
                Change bot or server
              </button>
              <button className={secondary} disabled={busy !== null} onClick={useLocal}>
                {busy === 'local' && <LoaderCircle size={14} className="animate-spin" />}
                Use this {PC} instead
              </button>
            </div>
          </div>
        ) : (
          <>
            <p className="flex items-center gap-2">
              <HardDrive size={18} aria-hidden /> This {PC} only
            </p>
            {current.has_token ? (
              <div className="mt-3 flex flex-wrap items-center justify-between gap-3 rounded-lg bg-accent-soft px-4 py-3">
                <p className="min-w-0 flex-1 text-sm">
                  Your bot is still set up for <b>{current.server_name || current.server_id}</b>.
                </p>
                <button className={secondary} disabled={busy !== null} onClick={onConnect}>
                  Change bot or server
                </button>
                <button className={primary} disabled={busy !== null} onClick={() => void connectAgain()}>
                  {busy === 'discord' && <LoaderCircle size={14} className="animate-spin" />}
                  Use Discord again
                </button>
              </div>
            ) : (
              <div className="mt-3 flex flex-wrap items-center justify-between gap-3 rounded-lg bg-accent-soft px-4 py-3">
                <p className="min-w-0 flex-1 text-sm">
                  Connect a Discord server of your own and new files are stored there, encrypted, instead of filling up
                  this {PC}. SharD guides you through it in about three minutes.
                </p>
                <button className={primary} onClick={onConnect}>
                  Connect Discord
                </button>
              </div>
            )}
          </>
        )}
        <p className="mt-2 text-xs text-fg-2">
          Switching only affects new uploads. Files you already stored keep working where they are.
        </p>
      </section>

      <SignInApplication className={card} />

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
          it for you. To replace it with a new one, open Security and choose Change encryption key.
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
          <RestoreForm
            onRestored={() => {
              onLibraryChanged()
              api.storageSettings().then(setCurrent, () => undefined)
            }}
          />
        </section>
      )}

      {error && (
        <p role="alert" className="rounded-lg border border-danger px-3 py-2 text-sm text-danger">
          {error}
        </p>
      )}
    </div>
  )
}
