import { EyeOff } from 'lucide-react'
import { useEffect, useState } from 'react'
import { api } from '../api'

/** Settings > Privacy: take metadata out of photos and videos before they are encrypted. */
export function PrivacySettings({ notify }: { notify: (text: string, error?: boolean) => void }) {
  const [strip, setStrip] = useState<boolean | null>(null)
  const [busy, setBusy] = useState(false)

  useEffect(() => {
    api.privacy().then((p) => setStrip(p.strip_metadata), () => setStrip(null))
  }, [])

  if (strip === null) return null
  const change = async (on: boolean) => {
    setBusy(true)
    try {
      setStrip((await api.setPrivacy(on)).strip_metadata)
    } catch (e) {
      notify((e as Error).message, true)
    } finally {
      setBusy(false)
    }
  }
  return (
    <section className="mx-auto mt-5 max-w-2xl space-y-2 rounded-xl border border-line bg-surface p-5" aria-labelledby="privacy-h">
      <h2 id="privacy-h" className="flex items-center gap-2 font-semibold">
        <EyeOff size={18} className="text-accent" aria-hidden /> Privacy
      </h2>
      <label className="flex items-start gap-2 text-sm">
        <input type="checkbox" className="mt-0.5 accent-[var(--accent)]" checked={strip} disabled={busy}
          onChange={(e) => void change(e.target.checked)} />
        <span>
          Remove metadata from photos and videos before encrypting them
          <span className="block text-xs text-fg-2">
            Location, camera, author and editing details are taken out of the copy SharD stores, so nobody you share it
            with gets them. The picture and sound don't change, and neither do the files on your computer. SharD keeps
            the date taken in your own file list to sort Photos. Files already in SharD stay as they are.
          </span>
        </span>
      </label>
    </section>
  )
}
