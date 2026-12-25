/**
 * The Android app's side of `window.pywebview.api`, the bridge the interface
 * already uses for what only the app can do. MainActivity.java puts a small
 * `SharDAndroid` object into the page; this wraps it, so nothing else in the
 * interface has to know. Loaded before the app itself (main.tsx).
 */
import { post, request, type Job } from './api'

interface Host {
  /** answers through __shardAndroid: where to save `name` in Downloads, or "" if not allowed */
  savePath(call: number, name: string): void
  openFile(path: string): boolean
  openLink(url: string): boolean
  playing(on: boolean): void
  /** uploads or downloads are running: keep going in the background */
  working(on: boolean): void
  /** colour behind the status and navigation bars */
  barColor(rgb: string): void
}

declare global {
  interface Window {
    SharDAndroid?: Host
    __shardAndroid?: (call: number, value: string) => void
    /** the Back button or gesture; false: nothing left to go back to */
    __shardBack?: () => boolean
  }
}

type Saved = { ok: boolean; cancelled?: boolean; path?: string; job?: Job; error?: string }

export const setWorking = (on: boolean) => window.SharDAndroid?.working(on)

/** Back closes what is on top, as Esc does on a keyboard. */
export function closeTopmost(): boolean {
  if (document.fullscreenElement) {
    void document.exitFullscreen().catch(() => undefined)
    return true
  }
  if (!document.querySelector('[role=dialog], [role=menu]')) return false
  const from = document.activeElement ?? document.body
  from.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }))
  return true
}

const host = window.SharDAndroid
if (host) {
  const waiting = new Map<number, (path: string) => void>()
  let next = 1
  window.__shardAndroid = (call, value) => {
    waiting.get(call)?.(value)
    waiting.delete(call)
  }
  const savePath = (name: string) =>
    new Promise<string>((resolve) => {
      waiting.set(next, resolve)
      host.savePath(next++, name)
    })
  const noPlace: Saved = { ok: false, error: "SharD isn't allowed to save to Downloads. Allow storage for SharD in Android's settings." }

  window.pywebview = {
    api: {
      save_file: async (id) => {
        const info = await request<{ ok: boolean; name: string; error?: string }>(`/api/desktop/files/${id}/name`)
        if (!info.ok) return info
        const dest = await savePath(info.name)
        return dest ? post<Saved>('/api/desktop/download', { file_id: id, dest }) : noPlace
      },
      save_zip: async (file_ids, folder_ids, name) => {
        const what = { file_ids, folder_ids, name }
        const check = await post<Saved & { filename: string }>('/api/desktop/zip', what)
        if (!check.ok) return check
        const dest = await savePath(check.filename)
        return dest ? post<Saved>('/api/desktop/zip', { ...what, dest }) : noPlace
      },
      open_in_app: async (id) => {
        const r = await post<Saved>('/api/desktop/open', { file_id: id })
        if (r.ok && !host.openFile(r.path!)) return { ok: false, error: 'No app on this phone opens this kind of file' }
        return r
      },
      open_discord_link: async (url) => host.openLink(url),
      player_playing: async (on) => {
        host.playing(on)
        return null
      },
    },
  }

  // the system bars take the colour of the look in use
  const paint = () => {
    const frame = document.querySelector('.retro-window')
    const colour = (el: Element | null) => (el ? getComputedStyle(el).backgroundColor : '')
    const of = colour(frame)
    host.barColor(of && of !== 'rgba(0, 0, 0, 0)' ? of : colour(document.body))
  }
  new MutationObserver(paint).observe(document.documentElement, { attributeFilter: ['data-theme'] })
  matchMedia('(prefers-color-scheme: dark)').addEventListener('change', paint)
  window.addEventListener('load', paint)
  document.documentElement.classList.add('android')
}
