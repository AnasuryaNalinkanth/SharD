import { Bot, Download, LoaderCircle, Sparkles, X } from 'lucide-react'
import { useState } from 'react'
import { api, updates, type BotCheck, type UpdateInfo } from '../api'
import { ask } from './Ask'

/** "SharD x.y.z is available": shown when GitHub has a newer release. */
export function UpdateBanner({ info, onDismiss }: { info: UpdateInfo; onDismiss: () => void }) {
  const [state, setState] = useState<'idle' | 'installing' | 'restarting'>('idle')
  const [error, setError] = useState<string | null>(null)
  const [showNotes, setShowNotes] = useState(false)

  const install = async () => {
    if (!info.can_install) {
      api.openLink(info.url)
      return
    }
    if (!(await ask(`Update SharD to ${info.latest}? SharD downloads it, checks it, and restarts. Transfers pause and continue afterwards.`, 'Update')))
      return
    setState('installing')
    setError(null)
    try {
      await updates.install()
      setState('restarting')
    } catch (e) {
      setError((e as Error).message)
      setState('idle')
    }
  }

  return (
    <div role="status" className="border-b border-line bg-accent-soft px-6 py-2.5 text-sm">
      <div className="flex flex-wrap items-center gap-3">
        <Sparkles size={16} className="text-accent" aria-hidden />
        <span className="text-fg">
          SharD {info.latest} is available <span className="text-fg-2">(you have {info.current})</span>
        </span>
        {info.notes && (
          <button className="text-accent underline-offset-2 hover:underline" onClick={() => setShowNotes((v) => !v)}>
            {showNotes ? 'Hide' : "What's new"}
          </button>
        )}
        <div className="ml-auto flex items-center gap-2">
          {state === 'restarting' ? (
            <span className="flex items-center gap-2 text-fg-2">
              <LoaderCircle size={14} className="animate-spin" aria-hidden /> Restarting into the new version…
            </span>
          ) : (
            <button
              onClick={() => void install()}
              disabled={state !== 'idle'}
              className="inline-flex items-center gap-1.5 rounded-lg bg-accent px-3 py-1 font-medium text-on-accent hover:bg-accent-hover disabled:opacity-60"
            >
              {state === 'installing' ? <LoaderCircle size={14} className="animate-spin" aria-hidden /> : <Download size={14} aria-hidden />}
              {state === 'installing' ? 'Downloading…' : info.can_install ? 'Update now' : 'Download'}
            </button>
          )}
          {state === 'idle' && (
            <button onClick={onDismiss} aria-label="Hide until next launch" className="rounded-lg p-1 text-fg-2 hover:bg-surface-2 hover:text-fg">
              <X size={16} aria-hidden />
            </button>
          )}
        </div>
      </div>
      {showNotes && <p className="mt-2 max-h-40 overflow-y-auto whitespace-pre-wrap text-fg-2">{info.notes}</p>}
      {error && <p role="alert" className="mt-2 text-danger">{error}</p>}
    </div>
  )
}

/** "Re-add your bot": the bot lacks a permission this version needs, or
 * isn't in the server any more. */
export function BotBanner({ check, onDismiss }: { check: BotCheck; onDismiss: () => void }) {
  const server = check.server_name || 'your server'
  return (
    <div role="alert" className="flex flex-wrap items-center gap-3 border-b border-line bg-surface-2 px-6 py-2.5 text-sm max-sm:px-3">
      <Bot size={16} className="shrink-0 text-warning" aria-hidden />
      <span className="min-w-0 flex-1 text-fg max-sm:basis-[80%]">
        {check.in_server === false
          ? `Your SharD bot is no longer in ${server}. Add it again to keep using Discord storage.`
          : `Your SharD bot needs to be re-added to ${server} (missing: ${(check.missing ?? []).join(', ')}).`}{' '}
        <span className="text-fg-2">Your files and settings stay as they are.</span>
      </span>
      <div className="flex shrink-0 items-center gap-2">
        {check.invite_url && (
          <button
            onClick={() => api.openLink(check.invite_url!)}
            className="inline-flex items-center gap-1.5 rounded-lg bg-accent px-3 py-1 font-medium text-on-accent hover:bg-accent-hover"
          >
            Re-add bot
          </button>
        )}
        <button onClick={onDismiss} aria-label="Hide until next check" className="rounded-lg p-1 text-fg-2 hover:bg-surface-2 hover:text-fg">
          <X size={16} aria-hidden />
        </button>
      </div>
    </div>
  )
}

/** Ask whether the bot needs re-adding; null when all is well or unknown. */
export async function checkBot(): Promise<BotCheck | null> {
  try {
    const c = await updates.bot()
    return c.configured && c.ok === false ? c : null
  } catch {
    return null
  }
}
