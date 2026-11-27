import { Download, LoaderCircle, Sparkles, X } from 'lucide-react'
import { useState } from 'react'
import { api, updates, type UpdateInfo } from '../api'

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
    if (!confirm(`Update SharD to ${info.latest}? SharD downloads it, checks it, and restarts. Transfers pause and continue afterwards.`))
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
