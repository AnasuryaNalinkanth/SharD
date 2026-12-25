import { PC } from '../platform'
import { ArrowLeftRight } from 'lucide-react'
import { useCallback, useEffect, useState } from 'react'
import { api, formatBytes, type PeerStatus } from '../api'
import { isPhone } from '../platform'

/** "Direct transfers": pieces move straight between PCs when both are on,
 *  with Discord as the fallback. Two switches: your own PCs, and people who
 *  open your share links. */
export function DirectTransfers({ notify }: { notify: (text: string, error?: boolean) => void }) {
  const [s, setS] = useState<PeerStatus | null>(null)
  const [busy, setBusy] = useState(false)

  const load = useCallback(() => {
    api.peer().then(setS).catch(() => setS(null))
  }, [])

  useEffect(() => {
    load()
    const t = window.setInterval(load, 5000)
    return () => window.clearInterval(t)
  }, [load])

  if (!s) return null
  const set = async (body: { own?: boolean; links?: boolean }) => {
    setBusy(true)
    try {
      setS(await api.setPeer(body))
    } catch (e) {
      notify((e as Error).message, true)
    } finally {
      setBusy(false)
    }
  }
  return (
    <section className="space-y-2 rounded-xl border border-line bg-surface p-4" aria-labelledby="direct-h">
      <h2 id="direct-h" className="flex items-center gap-2 font-semibold">
        <ArrowLeftRight size={18} className="text-accent" aria-hidden /> Direct transfers
      </h2>
      <p className="text-sm text-fg-2">
        When another PC that has the file is on, downloads also pull pieces straight from it (over your home network,
        or over the internet) instead of only from Discord. Pieces stay encrypted on the way and are checked when they
        arrive. If the PCs can't reach each other, Discord is used as usual.
      </p>
      {!s.available && (
        <p className="text-sm text-fg-2">Connect your Discord bot in Settings first: it's how your PCs find each other.</p>
      )}
      <label className="flex items-start gap-2 text-sm">
        <input type="checkbox" className="mt-0.5 accent-[var(--accent)]" checked={s.own} disabled={busy}
          onChange={(e) => void set({ own: e.target.checked })} />
        <span>
          Between my PCs
          <span className="block text-xs text-fg-2">
            Any PC signed in with your recovery key. This one is called “{s.device_name}”.{isPhone ? '' : ' It also imports from YouTube when your phone asks.'}
          </span>
        </span>
      </label>
      <label className="flex items-start gap-2 text-sm">
        <input type="checkbox" className="mt-0.5 accent-[var(--accent)]" checked={s.links} disabled={busy}
          onChange={(e) => void set({ links: e.target.checked })} />
        <span>
          Let people I share with download from this {PC} while it's on
          <span className="block text-xs text-fg-2">
            Faster for them. Anyone with one of your links can then see this {PC}'s internet address while they download.
          </span>
        </span>
      </label>
      {(s.received_bytes > 0 || s.sent_bytes > 0 || s.active.length > 0) && (
        <p className="text-xs text-fg-2" role="status">
          {s.active.length > 0 && <>Connected to {s.active.map((a) => a.name || 'a PC').join(', ')} · </>}
          Since SharD started: {formatBytes(s.received_bytes)} received directly, {formatBytes(s.sent_bytes)} sent.
        </p>
      )}
    </section>
  )
}
