import { Check, Copy, KeyRound, LoaderCircle } from 'lucide-react'
import { useCallback, useEffect, useState } from 'react'
import { api, security, type KeyStatus } from '../api'
import { copyText } from '../copy'
import { OS, PC } from '../platform'

const btn = 'rounded-lg border border-line px-3 py-1.5 hover:bg-surface-2 disabled:opacity-50'
const primary = 'rounded-lg bg-accent px-3.5 py-1.5 font-medium text-on-accent hover:bg-accent-hover disabled:opacity-50'

/** 64 hex characters in 8 groups, shown as two lines of four so it can be copied by hand. */
function KeyBlock({ value }: { value: string }) {
  const [copied, setCopied] = useState(false)
  const groups = value.split('-')
  return (
    <div className="rounded-lg border border-line bg-surface-2 p-4">
      <code aria-label="Recovery key" className="num grid select-all grid-cols-4 gap-x-4 gap-y-1 text-base text-fg max-sm:grid-cols-2">
        {groups.map((g, i) => (
          <span key={i}>{g}</span>
        ))}
      </code>
      <button
        onClick={() => void copyText(value).then(setCopied)}
        className="mt-3 flex items-center gap-1.5 text-fg-2 hover:text-fg"
      >
        {copied ? <Check size={14} aria-hidden /> : <Copy size={14} aria-hidden />}
        {copied ? 'Copied' : 'Copy to clipboard'}
      </button>
    </div>
  )
}

function RecoveryKey() {
  const [key, setKey] = useState<string | null>(null)
  const [error, setError] = useState<string | null>(null)
  return (
    <section aria-labelledby="rk" className="border-b border-line pb-8">
      <h2 id="rk" className="mb-1 text-lg font-semibold">Recovery key</h2>
      <p className="mb-4 max-w-prose text-fg-2">
        The only way to open your files on another PC, or on this one after {OS} is reinstalled. Keep it somewhere
        safe, away from this {PC}. Anyone who has it and your Discord server can read your files.
      </p>
      {key ? (
        <div className="max-w-md space-y-3">
          <KeyBlock value={key} />
          <button className={btn} onClick={() => setKey(null)}>
            Hide recovery key
          </button>
        </div>
      ) : (
        <button
          className={btn}
          onClick={() =>
            api.recoveryKey().then(
              (r) => setKey(r.recovery_key),
              (e) => setError((e as Error).message),
            )
          }
        >
          Show recovery key
        </button>
      )}
      {error && <p role="alert" className="mt-2 text-danger">{error}</p>}
    </section>
  )
}

function Progress({ status }: { status: KeyStatus }) {
  const pct = status.total ? Math.round(((status.done ?? 0) / status.total) * 100) : 0
  return (
    <div className="max-w-md">
      <div className="mb-2 flex items-center gap-2">
        <LoaderCircle size={16} className="animate-spin text-accent" aria-hidden />
        <span>{status.label || 'Working'}</span>
        {!!status.total && <span className="num ml-auto text-xs text-fg-2">{status.done} of {status.total}</span>}
      </div>
      <div className="h-1.5 overflow-hidden rounded-full bg-surface-2" role="progressbar" aria-valuenow={pct} aria-valuemin={0} aria-valuemax={100} aria-label="Key change progress">
        <div className="h-full bg-accent transition-[width]" style={{ width: `${pct}%` }} />
      </div>
      <p className="mt-3 text-fg-2">
        You can keep using SharD. Transfers wait until this is done. If SharD closes, it continues next time it opens.
      </p>
    </div>
  )
}

function ChangeKey({ notify }: { notify: (text: string, error?: boolean) => void }) {
  const [status, setStatus] = useState<KeyStatus | null>(null)
  const [fresh, setFresh] = useState<{ recovery_key: string } | null>(null)
  const [saved, setSaved] = useState(false)
  const [confirm, setConfirm] = useState('')
  const [full, setFull] = useState(false)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)

  const load = useCallback(() => security.keyStatus().then(setStatus, (e) => setError((e as Error).message)), [])
  useEffect(() => void load(), [load])
  const running = status?.state === 'running'
  useEffect(() => {
    if (!running) return
    const t = window.setInterval(() => void load(), 1000)
    return () => window.clearInterval(t)
  }, [running, load])
  // when a running change finishes, say so once
  const [wasRunning, setWasRunning] = useState(false)
  useEffect(() => {
    if (running) setWasRunning(true)
    else if (wasRunning && status?.state === 'idle') {
      setWasRunning(false)
      notify('Your encryption key is changed. The old recovery key no longer opens anything.')
    }
  }, [running, wasRunning, status, notify])

  const act = async (fn: () => Promise<unknown>) => {
    setBusy(true)
    setError(null)
    try {
      await fn()
    } catch (e) {
      setError((e as Error).message)
    } finally {
      setBusy(false)
      void load()
    }
  }

  if (!status) return <div className="skeleton h-24 max-w-md rounded-lg" aria-hidden />
  if (!status.available)
    return <p className="text-fg-2">Encryption is off in this build, so there is no key to change.</p>

  const intro = (
    <>
      <p className="mb-2 max-w-prose text-fg-2">
        Use this if your recovery key may have been seen by someone else. Each file's own key is locked again with a
        new key, the file list backup on Discord is uploaded again, and the old key is deleted. Your files aren't
        uploaded again, so this is quick.
      </p>
      <p className="mb-4 max-w-prose text-fg-2">
        Afterwards the old recovery key opens nothing. Your SharD ID changes too: people who share links only with you
        will need the new one.
      </p>
    </>
  )

  if (running) return <Progress status={status} />

  if (status.state === 'failed' || status.state === 'interrupted') {
    return (
      <div className="max-w-md">
        <p role="alert" className="mb-3">
          {status.state === 'failed'
            ? `The key change stopped while ${status.label?.toLowerCase() || 'working'}: ${status.error}`
            : 'A key change was interrupted. Your files are readable; finish it to retire the old key.'}
        </p>
        <button className={primary} disabled={busy} onClick={() => void act(security.resumeKeyChange)}>
          {status.state === 'failed' ? 'Try again' : 'Finish the key change'}
        </button>
      </div>
    )
  }

  if (!fresh) {
    return (
      <div>
        {intro}
        <button className={primary} disabled={busy} onClick={() => void act(async () => setFresh(await security.newKey()))}>
          Make a new key
        </button>
        {status.last && (
          <p className="mt-3 text-xs text-fg-2">
            Last changed {new Date(status.last.finished_at * 1000).toLocaleString()}.
          </p>
        )}
        {error && <p role="alert" className="mt-2 text-danger">{error}</p>}
      </div>
    )
  }

  const last4 = fresh.recovery_key.replaceAll('-', '').slice(-4)
  return (
    <div className="max-w-md space-y-4">
      <ol className="space-y-5">
        <li>
          <p className="mb-2 font-medium">1. Save your new recovery key</p>
          <p className="mb-3 text-fg-2">It is shown once here. Write it down or put it in your password manager now.</p>
          <KeyBlock value={fresh.recovery_key} />
          <label className="mt-3 flex items-center gap-2">
            <input type="checkbox" checked={saved} onChange={(e) => setSaved(e.target.checked)} className="accent-[var(--accent)]" />
            I saved the new recovery key somewhere safe
          </label>
        </li>
        <li className={saved ? '' : 'opacity-50'}>
          <p className="mb-2 font-medium">2. Type its last 4 characters</p>
          <input
            value={confirm}
            onChange={(e) => setConfirm(e.target.value)}
            disabled={!saved}
            maxLength={4}
            aria-label="Last 4 characters of the new recovery key"
            autoComplete="off"
            spellCheck={false}
            className="num w-24 rounded-lg border border-line bg-surface px-3 py-1.5 text-base outline-none focus:border-accent"
          />
          <label className="mt-4 flex items-start gap-2">
            <input type="checkbox" checked={full} onChange={(e) => setFull(e.target.checked)} disabled={!saved} className="mt-1 accent-[var(--accent)]" />
            <span>
              Also re-encrypt every file
              <span className="block text-fg-2">
                Gives each file a new key and uploads all of it again. As slow as uploading your whole library; use it
                if someone may have copied your old file list as well as the key.
              </span>
            </span>
          </label>
        </li>
      </ol>
      {error && <p role="alert" className="text-danger">{error}</p>}
      <div className="flex gap-2">
        <button
          className={primary}
          disabled={busy || !saved || confirm.trim().toLowerCase() !== last4}
          onClick={() =>
            void act(async () => {
              const s = await security.changeKey(confirm.trim(), full)
              setFresh(null)
              setSaved(false)
              setConfirm('')
              setWasRunning(true)
              setStatus(s)
            })
          }
        >
          {full ? 'Change key and re-encrypt' : 'Change key'}
        </button>
        <button
          className={btn}
          disabled={busy}
          onClick={() =>
            void act(async () => {
              await security.discardKey()
              setFresh(null)
              setSaved(false)
              setConfirm('')
            })
          }
        >
          Keep the current key
        </button>
      </div>
    </div>
  )
}

/** Security > Encryption key. */
export function SecurityView({ notify }: { notify: (text: string, error?: boolean) => void }) {
  return (
    <div className="mx-auto max-w-3xl space-y-8">
      <RecoveryKey />
      <section aria-labelledby="ck">
        <h2 id="ck" className="mb-1 flex items-center gap-2 text-lg font-semibold">
          <KeyRound size={18} className="text-fg-2" aria-hidden /> Change encryption key
        </h2>
        <ChangeKey notify={notify} />
      </section>
    </div>
  )
}
