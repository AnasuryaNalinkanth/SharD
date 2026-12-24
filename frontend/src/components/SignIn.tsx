import { Copy, ExternalLink, LoaderCircle, ShieldCheck } from 'lucide-react'
import { useCallback, useEffect, useRef, useState, type ReactNode } from 'react'
import { api, type AuthState, type DiscordUser } from '../api'
import { copyText } from '../copy'
import { AutostartToggle } from './Autostart'
import { SetupProgress } from './Onboarding'

const PORTAL = 'https://discord.com/developers/applications'
const primary =
  'inline-flex items-center justify-center gap-2 rounded-lg bg-accent px-4 py-2 text-sm font-medium text-on-accent hover:bg-accent-hover disabled:opacity-50'
const secondary =
  'inline-flex items-center gap-2 rounded-lg border border-line px-3 py-1.5 text-sm hover:bg-surface-2 disabled:opacity-50'

function DiscordMark() {
  return (
    <svg viewBox="0 0 24 24" className="size-5" aria-hidden fill="currentColor">
      <path d="M20.3 4.4A19.6 19.6 0 0 0 15.4 3l-.6 1.3a18.2 18.2 0 0 0-5.6 0L8.6 3a19.5 19.5 0 0 0-4.9 1.4C.6 9 0 13.6.3 18.1a19.7 19.7 0 0 0 6 3l1.3-2a12.7 12.7 0 0 1-2-1l.5-.4a14 14 0 0 0 11.9 0l.5.4c-.6.4-1.3.7-2 1l1.3 2a19.6 19.6 0 0 0 6-3c.5-5.2-.8-9.7-3.5-13.7ZM8.5 15.3c-1.2 0-2.1-1-2.1-2.3s.9-2.3 2.1-2.3 2.2 1 2.1 2.3c0 1.3-.9 2.3-2.1 2.3Zm7 0c-1.2 0-2.1-1-2.1-2.3s.9-2.3 2.1-2.3 2.2 1 2.1 2.3c0 1.3-.9 2.3-2.1 2.3Z" />
    </svg>
  )
}

/** The page of one application where its redirects are; the list of applications without an ID. */
const redirectsPage = (id: string) => (/^\d{15,22}$/.test(id) ? `${PORTAL}/${id}/oauth2` : PORTAL)

/** The address Discord sends people back to, shown whole so it can also be copied by hand. */
function RedirectAddress({ uri }: { uri: string }) {
  const [copied, setCopied] = useState(false)
  return (
    <div className="mt-1.5 flex items-center gap-2">
      <code className="min-w-0 flex-1 rounded-md bg-bg px-2 py-1 text-[11px] break-all select-all">{uri}</code>
      <button className={secondary} aria-label="Copy redirect address" onClick={() => void copyText(uri).then(setCopied)}>
        <Copy size={14} aria-hidden /> {copied ? 'Copied' : 'Copy'}
      </button>
    </div>
  )
}

/** One-time setup when this install has no Discord application ID yet. */
function ClientIdSetup({ auth, onSaved, onCancel }: { auth: AuthState; onSaved: (a: AuthState) => void; onCancel?: () => void }) {
  const [id, setId] = useState('')
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)

  const save = async () => {
    setBusy(true)
    setError(null)
    try {
      onSaved(await api.setClientId(id.trim()))
    } catch (e) {
      setError((e as Error).message)
    } finally {
      setBusy(false)
    }
  }

  return (
    <div className="space-y-4 text-left">
      <p className="text-sm text-fg-2">
        SharD works through a Discord application of your own. You make it once: first it signs you in, and in the
        next step its bot stores your files.
      </p>
      <ol className="list-decimal space-y-3 pl-5 text-sm">
        <li>
          In the Discord Developer Portal, press <b>New Application</b> and name it SharD (or open the one you
          have).{' '}
          <button className="text-accent hover:underline" onClick={() => api.openLink(PORTAL)}>
            Open portal <ExternalLink size={12} className="inline" aria-hidden />
          </button>
        </li>
        <li>
          Under <b>OAuth2 → Redirects</b>, add this address exactly and press <b>Save Changes</b>:
          <RedirectAddress uri={auth.redirect_uri} />
        </li>
        <li>
          Copy the <b>Application ID</b> from General Information and paste it here. It is public; never paste a
          client secret or token.
        </li>
      </ol>
      <div className="flex gap-2">
        <input
          value={id}
          onChange={(e) => setId(e.target.value)}
          inputMode="numeric"
          placeholder="Application ID"
          aria-label="Discord application ID"
          className="min-w-0 flex-1 rounded-lg border border-line bg-bg px-3 py-1.5 text-sm outline-none focus:border-accent"
        />
        <button className={primary} disabled={!/^\s*\d{15,22}\s*$/.test(id) || busy} onClick={save}>
          {busy && <LoaderCircle size={14} className="animate-spin" />}
          Save
        </button>
      </div>
      {onCancel && (
        <button className="text-xs text-fg-2 hover:text-fg" onClick={onCancel}>
          Cancel
        </button>
      )}
      {error && (
        <p role="alert" className="text-sm text-danger">
          {error}
        </p>
      )}
    </div>
  )
}

/** In Settings: the application used for signing in, and changing it. */
export function SignInApplication({ className }: { className: string }) {
  const [auth, setAuth] = useState<AuthState | null>(null)
  const [state, setState] = useState<'' | 'changing' | 'saved'>('')
  useEffect(() => {
    api.me().then(setAuth, () => undefined)
  }, [])
  if (!auth) return null
  return (
    <section className={className}>
      <div className="flex items-center justify-between gap-4">
        <div className="min-w-0">
          <h2 className="font-semibold">Discord application</h2>
          <p className="text-sm text-fg-2">
            Used to sign in. Application ID <span className="num select-all">{auth.client_id}</span>
          </p>
        </div>
        {state !== 'changing' && (
          <button className={`${secondary} shrink-0`} onClick={() => setState('changing')}>
            Change application
          </button>
        )}
      </div>
      {state === 'saved' && (
        <p role="status" className="mt-2 text-sm text-success">
          Saved. You stay signed in; SharD uses it the next time you sign in.
        </p>
      )}
      {state === 'changing' && (
        <div className="mt-4 border-t border-line pt-4">
          <ClientIdSetup
            auth={auth}
            onSaved={(a) => {
              setAuth(a)
              setState('saved')
            }}
            onCancel={() => setState('')}
          />
        </div>
      )}
    </section>
  )
}

/** While the browser is on Discord: what to do when Discord refuses the application. */
function RefusedHelp({ auth, onRetry }: { auth: AuthState; onRetry: () => void }) {
  return (
    <div className="space-y-3 rounded-lg border border-line p-4 text-left text-sm">
      <p className="font-medium">Does Discord say “Invalid OAuth2 redirect_uri”?</p>
      <p className="text-fg-2">
        Then this address is missing from the application with the ID <span className="num select-all">{auth.client_id}</span>.
        Add it under <b>Redirects</b>, press <b>Save Changes</b>, then try again.
      </p>
      <RedirectAddress uri={auth.redirect_uri} />
      <div className="flex flex-wrap gap-2">
        <button className={secondary} onClick={() => api.openLink(redirectsPage(auth.client_id))}>
          Open its Redirects <ExternalLink size={12} aria-hidden />
        </button>
        <button className={secondary} onClick={onRetry}>
          Try again
        </button>
      </div>
    </div>
  )
}

function SignInScreen({ auth, onAuth }: { auth: AuthState; onAuth: (a: AuthState) => void }) {
  const [waiting, setWaiting] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [changingId, setChangingId] = useState(false)
  const timer = useRef<number | undefined>(undefined)

  const stop = () => {
    window.clearInterval(timer.current)
    setWaiting(false)
  }
  useEffect(() => () => window.clearInterval(timer.current), [])

  const signIn = async () => {
    setError(null)
    try {
      const { url } = await api.startSignIn()
      api.openLink(url)
      setWaiting(true)
      const deadline = Date.now() + 10 * 60_000
      window.clearInterval(timer.current)
      timer.current = window.setInterval(async () => {
        if (Date.now() > deadline) {
          stop()
          setError('The sign-in timed out. Try again.')
          return
        }
        const a = await api.me().catch(() => null)
        if (a?.signed_in) {
          stop()
          onAuth(a)
        }
      }, 1500)
    } catch (e) {
      setError((e as Error).message)
    }
  }

  const setup = auth.needs_client_id || changingId

  return (
    <div className="flex h-full overflow-y-auto p-6">
      <div className="m-auto w-full max-w-md">
        <div className="rounded-2xl border border-line bg-surface p-8 pt-6 text-center shadow-xl">
          {(auth.first_run || auth.needs_client_id) && !auth.problem && (
            <div className="mb-6">
              <SetupProgress step={0} />
            </div>
          )}
          <img src="/favicon.svg" alt="" className="mx-auto mb-4 size-12" />
          <h1 className="text-2xl font-semibold tracking-tight">Welcome to SharD</h1>
          <p className="mt-1 text-sm text-fg-2">Your digital life. Piece by piece.</p>

          <div className="mt-5">
            {auth.problem ? (
              <p role="alert" className="rounded-lg border border-danger px-3 py-2 text-sm text-danger">
                {auth.problem}
              </p>
            ) : setup ? (
              <ClientIdSetup
                auth={auth}
                onSaved={(a) => {
                  setChangingId(false)
                  onAuth(a)
                }}
                onCancel={auth.needs_client_id ? undefined : () => setChangingId(false)}
              />
            ) : waiting ? (
              <div role="status" className="space-y-3">
                <p className="flex items-center justify-center gap-2 text-sm">
                  <LoaderCircle size={16} className="animate-spin text-accent" aria-hidden />
                  Finish signing in on discord.com in your browser…
                </p>
                <button className={secondary} onClick={stop}>
                  Cancel
                </button>
                <RefusedHelp auth={auth} onRetry={() => void signIn()} />
              </div>
            ) : (
              <button className={`${primary} w-full py-2.5`} onClick={signIn}>
                <DiscordMark /> Sign in with Discord
              </button>
            )}
          </div>

          {!setup && !auth.problem && <AutostartToggle className="mt-5" />}

          {error && (
            <p role="alert" className="mt-4 text-sm text-danger">
              {error}
            </p>
          )}

          <p className="mt-5 flex items-start gap-2 text-left text-xs text-fg-2">
            <ShieldCheck size={16} className="mt-px shrink-0 text-success" aria-hidden />
            <span>
              Sign-in happens on Discord's own page. SharD only learns your Discord name and ID; it never sees your
              password or account token and can't read your messages or post as you.
            </span>
          </p>
          {!setup && !auth.problem && (
            <button className="mt-3 text-xs text-fg-2 hover:text-fg" 
              onClick={() => {
                stop()
                setChangingId(true)
              }}
            >
              Change Discord application
            </button>
          )}
        </div>
      </div>
    </div>
  )
}

/** Shows the sign-in screen until the user is signed in with Discord. */
export function AuthGate({ children }: { children: (user: DiscordUser, signOut: () => void) => ReactNode }) {
  const [auth, setAuth] = useState<AuthState | null>(null)
  const [error, setError] = useState<string | null>(null)

  const load = useCallback(() => {
    setError(null)
    api.me().then(setAuth, (e: Error) => setError(e.message))
  }, [])
  useEffect(load, [load])

  if (error)
    return (
      <div role="alert" className="flex h-full flex-col items-center justify-center gap-3 text-sm">
        <p className="text-danger">Couldn't reach SharD: {error}</p>
        {!api.hasToken() && <p className="text-fg-2">Open SharD from the app, not by typing its address.</p>}
        <button className={secondary} onClick={load}>
          Try again
        </button>
      </div>
    )
  if (!auth)
    return (
      <p role="status" className="flex h-full items-center justify-center text-sm text-fg-2">
        Loading…
      </p>
    )
  if (!auth.signed_in || !auth.user) return <SignInScreen auth={auth} onAuth={setAuth} />

  const signOut = () => {
    api.signOut().then(load, (e: Error) => setError(e.message))
  }
  return <>{children(auth.user, signOut)}</>
}
