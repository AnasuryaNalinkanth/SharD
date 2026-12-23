import { useEffect, useState } from 'react'
import { isMac } from '../platform'

/** "Start SharD with Windows" / "Open SharD at login" checkbox. Shown only in the installed app
 *  (null from the bridge means running from source or in a browser). It reads
 *  the real state each time, so turning SharD off under Task Manager's
 *  Startup apps shows up here unchecked. */
export function AutostartToggle({ className = '' }: { className?: string }) {
  const [on, setOn] = useState<boolean | null>(null)
  const [busy, setBusy] = useState(false)

  useEffect(() => {
    const read = () =>
      void window.pywebview?.api?.get_autostart?.().then((v) => setOn(v ?? null)).catch(() => setOn(null))
    read()
    // the desktop bridge can arrive after the first screen (sign-in) renders
    window.addEventListener('pywebviewready', read)
    return () => window.removeEventListener('pywebviewready', read)
  }, [])

  if (on === null) return null
  return (
    <label className={`flex items-start gap-2 text-left text-sm ${className}`}>
      <input
        type="checkbox"
        className="mt-0.5 accent-[var(--accent)]"
        checked={on}
        disabled={busy}
        onChange={async (e) => {
          setBusy(true)
          try {
            setOn((await window.pywebview?.api?.set_autostart?.(e.target.checked)) ?? null)
          } finally {
            setBusy(false)
          }
        }}
      />
      <span>
        {isMac ? 'Open SharD at login' : 'Start SharD with Windows'}
        <span className="block text-xs text-fg-2">
          {isMac
            ? 'Opens quietly in the menu bar when you log in to your Mac, so synced folders keep backing up. macOS also lists SharD under System Settings, General, Login Items; if it is off there, turn it on there.'
            : 'Opens quietly in the tray when you sign in to Windows, so synced folders keep backing up. You can also turn this off in Task Manager under Startup apps.'}
        </span>
      </span>
    </label>
  )
}
