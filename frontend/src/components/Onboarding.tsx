/**
 * Setting SharD up, start to finish: sign in (SignIn.tsx), connect the storage
 * bot, save the recovery key. Opens by itself after the first sign-in, and
 * again from the reminder at the top of the window or from Settings.
 */
import { Check, CircleCheck, Copy, ExternalLink, KeyRound, LoaderCircle, Lock } from 'lucide-react'
import { useCallback, useEffect, useRef, useState, type ReactNode } from 'react'
import { api, type BotInfo, type StorageSettings } from '../api'
import { copyText } from '../copy'
import { PC } from '../platform'
import { ask } from './Ask'

const PORTAL = 'https://discord.com/developers/applications'
const DISCORD = 'https://discord.com/channels/@me'
const btn = 'inline-flex items-center justify-center gap-2 rounded-lg px-4 py-2 text-sm font-medium disabled:opacity-50'
const primary = `${btn} bg-accent text-on-accent hover:bg-accent-hover`
const secondary = `${btn} border border-line hover:bg-surface-2`
const field = 'min-w-0 flex-1 rounded-lg border border-line bg-bg px-3 py-2 text-sm outline-none focus:border-accent'

const STEPS = ['Sign in', 'Connect storage', 'Save your key']

/** Where someone is in the whole setup, on every screen of it. */
export function SetupProgress({ step }: { step: number }) {
  return (
    <ol className="flex items-center justify-center gap-2 text-xs" aria-label={`Setup, step ${step + 1} of ${STEPS.length}`}>
      {STEPS.map((label, i) => (
        <li key={label} aria-current={i === step ? 'step' : undefined} className="flex items-center gap-2">
          {i > 0 && <span className="h-px w-5 bg-line" aria-hidden />}
          <span
            className={`num flex size-5 items-center justify-center rounded-full ${
              i < step ? 'bg-success text-bg' : i === step ? 'bg-accent text-on-accent' : 'border border-line text-fg-2'
            }`}
          >
            {i < step ? <Check size={12} strokeWidth={3} aria-label="Done" /> : i + 1}
          </span>
          <span className={i === step ? 'font-medium text-fg' : 'text-fg-2'}>{label}</span>
        </li>
      ))}
    </ol>
  )
}

/** One of the things to do: only the current one is open, finished ones shrink to a line. */
function Task({ n, at, title, done, children }: { n: number; at: number; title: string; done: ReactNode; children: ReactNode }) {
  const finished = n < at
  return (
    <li className={`flex gap-3 border-t border-line py-4 first:border-t-0 ${n > at ? 'opacity-50' : ''}`}>
      <span
        className={`num mt-px flex size-6 shrink-0 items-center justify-center rounded-full text-xs font-semibold ${
          finished ? 'bg-success text-bg' : 'bg-accent-soft text-accent'
        }`}
      >
        {finished ? <Check size={14} strokeWidth={3} aria-label="Done" /> : n}
      </span>
      <div className="min-w-0 flex-1">
        <h2 className="font-medium">{title}</h2>
        {finished && <div className="text-sm text-fg-2">{done}</div>}
        {n === at && <div className="mt-2 space-y-3 text-sm">{children}</div>}
      </div>
    </li>
  )
}

const Again = ({ label = 'Change', onClick }: { label?: string; onClick: () => void }) => (
  <button className="text-accent hover:underline" onClick={onClick}>
    {label}
  </button>
)

function ConnectStorage({ saved, onConnected }: { saved: boolean; onConnected: (s: StorageSettings) => void }) {
  const [at, setAt] = useState(1)
  const [token, setToken] = useState('')
  const [bot, setBot] = useState<BotInfo | null>(null)
  const [checking, setChecking] = useState(false)
  const [waiting, setWaiting] = useState(false)
  const [connecting, setConnecting] = useState('')
  const [error, setError] = useState<string | null>(null)
  // the servers the bot was in before the invite was opened
  const before = useRef(new Set<string>())
  const savedBot = useRef<BotInfo | null>(null)

  // the application's own Bot page; its ID may still be loading when asked
  const appId = useRef<Promise<string>>(undefined)
  useEffect(() => {
    appId.current = api.me().then((a) => a.client_id, () => '')
  }, [])
  const openBotPage = async () => {
    const id = (await appId.current) ?? ''
    api.openLink(/^\d{15,22}$/.test(id) ? `${PORTAL}/${id}/bot` : PORTAL)
  }

  // a bot connected earlier: its saved token works without being sent again
  // (an empty token means "the saved one"), so only the server is left to pick
  useEffect(() => {
    if (!saved) return
    api.verifyBot('').then(
      (b) => {
        savedBot.current = b
        setBot(b)
        setAt(3)
      },
      () => undefined, // the token was reset: start from the beginning
    )
  }, [saved])

  const check = async (value: string) => {
    setChecking(true)
    setError(null)
    try {
      const found = await api.verifyBot(value)
      const old = savedBot.current
      if (
        old &&
        old.application_id !== found.application_id &&
        !(await ask(
          `Switch to a different bot? Files you already stored on Discord are in channels only ${old.bot_name} can see, so they won't open with ${found.bot_name} unless you give it access to those channels in Discord first.`,
          'Switch bot',
          true,
        ))
      ) {
        setToken('')
        return
      }
      setBot(found)
      setAt(3)
    } catch (e) {
      setError((e as Error).message)
    } finally {
      setChecking(false)
    }
  }

  const connect = useCallback(
    async (server: { id: string; name: string }) => {
      setWaiting(false)
      setConnecting(server.name)
      setError(null)
      try {
        onConnected(await api.connectDiscord(token, server.id, server.name))
      } catch (e) {
        setError((e as Error).message)
        setConnecting('')
        api.verifyBot(token).then(setBot, () => undefined)
      }
    },
    [token, onConnected],
  )

  const invite = () => {
    if (!bot) return
    before.current = new Set(bot.servers.map((s) => s.id))
    setError(null)
    api.openLink(bot.invite_url)
    setWaiting(true)
  }

  // After the invite opens, look for the bot arriving in a server and carry on
  // by itself. Gives up after ten minutes; the button starts it again.
  useEffect(() => {
    if (!waiting) return
    let stopped = false
    let timer = 0
    const until = Date.now() + 10 * 60_000
    const look = async () => {
      const info = await api.verifyBot(token).catch(() => null)
      if (stopped) return
      if (info) setBot(info)
      const arrived = info?.servers.find((s) => !before.current.has(s.id))
      if (arrived) void connect(arrived)
      else if (Date.now() > until) setWaiting(false)
      else timer = window.setTimeout(look, 3000)
    }
    timer = window.setTimeout(look, 3000)
    return () => {
      stopped = true
      window.clearTimeout(timer)
    }
  }, [waiting, token, connect])

  const servers = bot?.servers ?? []
  return (
    <>
      <ol>
        <Task n={1} at={at} title="Make a Discord server for your files" done={<Again label="Show how again" onClick={() => setAt(1)} />}>
          <p className="text-fg-2">
            In Discord, press the <b>+</b> at the bottom of your server list, choose <b>Create My Own</b> and name it
            SharD. Keep it to yourself: it only holds your files.
          </p>
          <div className="flex flex-wrap gap-2">
            <button className={secondary} onClick={() => api.openLink(DISCORD)}>
              Open Discord <ExternalLink size={14} aria-hidden />
            </button>
            <button className={primary} onClick={() => setAt(bot ? 3 : 2)}>
              I have a server
            </button>
          </div>
        </Task>

        <Task
          n={2}
          at={at}
          title="Paste your bot's token"
          done={
            <>
              Works for <b className="text-fg">{bot?.bot_name}</b>.{' '}
              <Again
                onClick={() => {
                  setWaiting(false)
                  setBot(null)
                  setToken('')
                  setAt(2)
                }}
              />
            </>
          }
        >
          <p className="text-fg-2">
            The bot carries your files in and out of that server. It is part of the Discord application you signed in
            with: open its <b>Bot</b> page, press <b>Reset Token</b>, then <b>Copy</b>.
          </p>
          <button className={secondary} onClick={() => void openBotPage()}>
            Open the Bot page <ExternalLink size={14} aria-hidden />
          </button>
          <form
            className="flex gap-2"
            onSubmit={(e) => {
              e.preventDefault()
              if (token.trim().length >= 20 && !checking) void check(token)
            }}
          >
            <input
              type="password"
              autoComplete="off"
              spellCheck={false}
              value={token}
              disabled={checking}
              onChange={(e) => setToken(e.target.value)}
              onPaste={(e) => {
                // a pasted token needs no extra click
                const text = e.clipboardData.getData('text').trim()
                if (text.length < 20) return
                e.preventDefault()
                setToken(text)
                void check(text)
              }}
              placeholder="Bot token"
              aria-label="Bot token"
              className={field}
            />
            <button className={primary} disabled={token.trim().length < 20 || checking}>
              {checking && <LoaderCircle size={14} className="animate-spin" aria-hidden />}
              Check
            </button>
          </form>
          <p className="text-xs text-fg-2">Treat the token like a password. It stays on this {PC} and is only sent to Discord.</p>
        </Task>

        <Task n={3} at={at} title="Add the bot to your server" done={null}>
          {connecting ? (
            <p role="status" className="flex items-center gap-2">
              <LoaderCircle size={16} className="shrink-0 animate-spin text-accent" aria-hidden />
              <span>
                Setting up <b>{connecting}</b> and testing it with a small file…
              </span>
            </p>
          ) : waiting ? (
            <>
              <p role="status" className="flex items-center gap-2">
                <LoaderCircle size={16} className="shrink-0 animate-spin text-accent" aria-hidden />
                Waiting for the bot to join. SharD continues by itself.
              </p>
              <p className="text-fg-2">
                In your browser, pick your server, press <b>Continue</b>, leave every permission ticked and press{' '}
                <b>Authorize</b>.
              </p>
              <button className={secondary} onClick={invite}>
                Open the page again <ExternalLink size={14} aria-hidden />
              </button>
            </>
          ) : (
            <>
              {servers.length > 0 && (
                <>
                  <p className="text-fg-2">
                    Your bot is already in {servers.length === 1 ? 'a server' : 'these servers'}. Where should your files go?
                  </p>
                  <div className="flex max-h-40 flex-wrap gap-2 overflow-y-auto">
                    {servers.map((s) => (
                      <button key={s.id} className={servers.length === 1 ? primary : secondary} onClick={() => void connect(s)}>
                        Use {s.name}
                      </button>
                    ))}
                  </div>
                </>
              )}
              {servers.length === 0 && (
                <p className="text-fg-2">
                  Discord opens in your browser. Pick your server there and press <b>Authorize</b>. SharD notices and
                  does the rest.
                </p>
              )}
              <button className={servers.length ? secondary : primary} onClick={invite}>
                {servers.length ? 'Add it to another server' : 'Add the bot to my server'} <ExternalLink size={14} aria-hidden />
              </button>
            </>
          )}
        </Task>
      </ol>
      {error && (
        <div role="alert" className="rounded-lg border border-danger px-3 py-2 text-sm text-danger">
          <p>{error}</p>
          {bot && at === 3 && (
            <button className="mt-1 underline" onClick={invite}>
              Add the bot again with every permission ticked
            </button>
          )}
        </div>
      )}
    </>
  )
}

/** Channels that existed before and that everyone in the server can see. */
export function NotPrivate({ names }: { names: string[] }) {
  if (!names.length) return null
  return (
    <div role="status" className="rounded-lg border border-warning px-3 py-2 text-sm text-fg-2">
      <p className="text-warning">
        {names.map((n) => `#${n}`).join(' and ')} {names.length === 1 ? 'is' : 'are'} visible to everyone in your server.
      </p>
      <p className="mt-1">
        Your files are encrypted, but it is safer to hide them. In Discord, open each channel&apos;s settings, choose
        Permissions, turn on Private Channel and add your SharD bot.
      </p>
    </div>
  )
}

/** Bring back the files of another computer with its recovery key. */
export function RestoreForm({ onRestored }: { onRestored: () => void }) {
  const [key, setKey] = useState('')
  const [busy, setBusy] = useState(false)
  const [message, setMessage] = useState<string | null>(null)
  const [error, setError] = useState<string | null>(null)

  const restore = async () => {
    setBusy(true)
    setMessage(null)
    setError(null)
    try {
      const r = await api.restore(key)
      setKey('')
      const parts = [`${r.restored} file${r.restored === 1 ? '' : 's'} restored`]
      if (r.already_here) parts.push(`${r.already_here} already here`)
      if (r.no_key) parts.push(`${r.no_key} need a different recovery key`)
      if (r.unreadable) parts.push(`${r.unreadable} unreadable`)
      setMessage(parts.join(', '))
      if (r.restored) onRestored()
    } catch (e) {
      setError((e as Error).message)
    } finally {
      setBusy(false)
    }
  }

  return (
    <div className="space-y-2">
      <div className="flex gap-2">
        <input
          type="password"
          autoComplete="off"
          spellCheck={false}
          value={key}
          onChange={(e) => setKey(e.target.value)}
          placeholder="Recovery key (or leave empty to re-check)"
          aria-label="Recovery key from your other computer"
          className={field}
        />
        <button className={secondary} disabled={busy} onClick={() => void restore()}>
          {busy && <LoaderCircle size={14} className="animate-spin" aria-hidden />}
          Restore
        </button>
      </div>
      {message && (
        <p role="status" className="flex items-center gap-2 text-sm text-success">
          <CircleCheck size={16} aria-hidden /> {message}
        </p>
      )}
      {error && (
        <p role="alert" className="text-sm text-danger">
          {error}
        </p>
      )}
    </div>
  )
}

function SaveKey({ server, notPrivate, onSaved, onLater, onRestored }: { server: string; notPrivate: string[]; onSaved: () => void; onLater: () => void; onRestored: () => void }) {
  const [key, setKey] = useState('')
  const [copied, setCopied] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [restoring, setRestoring] = useState(false)

  const reveal = () => {
    setError(null)
    api.recoveryKey().then((r) => setKey(r.recovery_key), (e: Error) => setError(e.message))
  }

  return (
    <div className="space-y-4 text-sm">
      <p className="flex items-center gap-2 text-success">
        <CircleCheck size={16} className="shrink-0" aria-hidden />
        <span>
          Connected and tested. New uploads go to <b>{server || 'your server'}</b>.
        </span>
      </p>
      <NotPrivate names={notPrivate} />
      <p className="text-fg-2">
        Your files are locked with this key before they leave your {PC}. If the {PC} breaks, the key is the only way to
        open them again, and nobody can recover it for you. Keep it in a password manager or on paper.
      </p>
      {key ? (
        <div className="flex items-center gap-2">
          <code className="min-w-0 flex-1 rounded-lg bg-surface-2 px-3 py-2 break-all select-all">{key}</code>
          <button className={secondary} onClick={() => void copyText(key).then(setCopied)}>
            <Copy size={14} aria-hidden /> {copied ? 'Copied' : 'Copy'}
          </button>
        </div>
      ) : (
        <button className={primary} onClick={reveal}>
          <KeyRound size={14} aria-hidden /> Show my recovery key
        </button>
      )}
      {error && (
        <p role="alert" className="text-danger">
          {error}
        </p>
      )}
      {key && (
        <button className={`${primary} w-full`} onClick={onSaved}>
          I saved it, open SharD
        </button>
      )}
      <div className="space-y-3 border-t border-line pt-4">
        {restoring ? (
          <>
            <p className="text-fg-2">Paste the recovery key from your other computer. Its files show up here.</p>
            <RestoreForm onRestored={onRestored} />
          </>
        ) : (
          <button className="text-accent hover:underline" onClick={() => setRestoring(true)}>
            I already use SharD on another computer
          </button>
        )}
        {!key && (
          <button className="block text-fg-2 hover:text-fg" onClick={onLater}>
            Remind me later
          </button>
        )}
      </div>
    </div>
  )
}

export type SetupState = NonNullable<StorageSettings['setup']>

export function Onboarding({
  start,
  first,
  name,
  storage,
  onStorage,
  onRestored,
  onClose,
}: {
  start: 'storage' | 'key'
  /** opened by itself after the first sign-in, not from Settings or the reminder */
  first: boolean
  name: string
  storage: StorageSettings
  onStorage: (s: StorageSettings) => void
  onRestored: () => void
  /** what to remember; undefined leaves it as it was */
  onClose: (setup?: SetupState) => void
}) {
  const [step, setStep] = useState(start)
  const [notPrivate, setNotPrivate] = useState<string[]>([])
  const connectedBefore = useRef(storage.has_token)

  const connected = (s: StorageSettings) => {
    onStorage(s)
    if (s.restored) onRestored()
    const open = s.not_private ?? []
    if (connectedBefore.current && !open.length) {
      onClose() // a different bot or server; the key was dealt with the first time
      return
    }
    setNotPrivate(open)
    setStep('key')
    if (!connectedBefore.current) void api.setSetup('key').catch(() => undefined)
  }

  return (
    <div className="flex h-full overflow-y-auto p-6">
      <div className="m-auto w-full max-w-lg">
        <div className="rounded-2xl border border-line bg-surface p-7 pt-6 shadow-xl">
          <SetupProgress step={step === 'storage' ? 1 : 2} />
          <h1 className="mt-6 text-xl font-semibold tracking-tight">
            {step === 'key' ? 'Save your recovery key' : first ? `Hi ${name}, let's connect your storage` : storage.has_token ? 'Change your bot or server' : 'Connect your Discord storage'}
          </h1>
          {step === 'storage' ? (
            <>
              <p className="mt-1 mb-2 text-sm text-fg-2">
                {first ? "You're signed in, but SharD has nowhere to put your files yet. " : ''}
                {storage.has_token
                  ? 'New uploads go to the server you pick here. Files you already stored stay where they are, so keep the old server and keep the bot in it.'
                  : 'Your files go to a private Discord server that you own. This takes about three minutes, once.'}
              </p>
              <ConnectStorage saved={storage.has_token} onConnected={connected} />
              <p className="mt-2 flex items-start gap-2 border-t border-line pt-4 text-xs text-fg-2">
                <Lock size={14} className="mt-px shrink-0 text-success" aria-hidden />
                Everything is encrypted on this {PC} first, so Discord only sees unreadable data.
              </p>
            </>
          ) : (
            <div className="mt-3">
              <SaveKey
                server={storage.server_name}
                notPrivate={notPrivate}
                onSaved={() => onClose('done')}
                onLater={() => onClose('key')}
                onRestored={onRestored}
              />
            </div>
          )}
        </div>
        {step === 'storage' && (
          <p className="mt-4 text-center text-sm text-fg-2">
            {first ? (
              <>
                <button className="underline hover:text-fg" onClick={() => onClose('later')}>
                  Skip for now
                </button>{' '}
                and keep files only on this {PC}
              </>
            ) : (
              <button className="underline hover:text-fg" onClick={() => onClose()}>
                Close
              </button>
            )}
          </p>
        )}
      </div>
    </div>
  )
}

/** Setup was left halfway: say what is missing and open it again. */
export function SetupBanner({ setup, onOpen, onStop }: { setup: 'later' | 'key' | 'token'; onOpen: () => void; onStop: () => void }) {
  const key = setup === 'key'
  return (
    <div role="status" className="flex flex-wrap items-center gap-3 border-b border-line bg-accent-soft px-6 py-2.5 text-sm">
      {key ? <KeyRound size={16} className="shrink-0 text-accent" aria-hidden /> : <Lock size={16} className="shrink-0 text-accent" aria-hidden />}
      <span className="min-w-0 flex-1">
        {setup === 'token'
          ? `SharD can't read your saved bot token, so new files stay on this ${PC}. Restart SharD, or enter the token again.`
          : key
          ? `Save your recovery key. Without it, your files can't be opened if this ${PC} breaks.`
          : `Setup isn't finished: your files are only on this ${PC}, not on Discord.`}
      </span>
      <button onClick={onOpen} className="rounded-lg bg-accent px-3 py-1 font-medium text-on-accent hover:bg-accent-hover">
        {key ? 'Save it now' : setup === 'token' ? 'Enter the token' : 'Finish setup'}
      </button>
      <button onClick={onStop} className="rounded-lg px-2 py-1 text-fg-2 hover:bg-surface-2 hover:text-fg">
        {key ? 'I have it' : `Keep files on this ${PC}`}
      </button>
    </div>
  )
}
