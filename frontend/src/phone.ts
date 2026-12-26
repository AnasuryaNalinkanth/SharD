/**
 * The phone apps' side of `window.pywebview.api`, the bridge the interface
 * already uses for what only the app can do. MainActivity.java puts a small
 * `SharDAndroid` object into the page, SharD.swift a message handler named
 * `shard`; this wraps either, so nothing else in the interface has to know.
 * Loaded before the app itself (main.tsx).
 */
import { post, request, type Job } from './api'
import { isAndroid, isIOS } from './platform'

/** What the page asks of the app around it. */
interface Host {
  /** where to save `name`, or "" if not allowed */
  savePath(name: string): Promise<string>
  openFile(path: string): Promise<boolean>
  /** the phone's list of apps to send a file to */
  shareFile(path: string): Promise<boolean>
  openLink(url: string): Promise<boolean>
  playing(on: boolean): void
  /** uploads or downloads are running: keep going in the background, as far as the phone allows */
  working(on: boolean): void
  /** colour behind the status and navigation bars */
  barColor(rgb: string): void
}

/** The same, as Java can offer it: savePath answers through __shardAndroid. */
interface AndroidBridge {
  savePath(call: number, name: string): void
  openFile(path: string): boolean
  shareFile(path: string): boolean
  openLink(url: string): boolean
  playing(on: boolean): void
  working(on: boolean): void
  barColor(rgb: string): void
}

declare global {
  interface Window {
    SharDAndroid?: AndroidBridge
    webkit?: { messageHandlers?: { shard?: { postMessage(message: unknown[]): Promise<unknown> } } }
    __shardAndroid?: (call: number, value: string) => void
    /** Android's Back, or a swipe from the left edge on an iPhone; false: nothing left to go back to */
    __shardBack?: () => boolean
  }
}

type Saved = { ok: boolean; cancelled?: boolean; path?: string; job?: Job; error?: string }

function androidHost(app: AndroidBridge): Host {
  const waiting = new Map<number, (path: string) => void>()
  let next = 1
  window.__shardAndroid = (call, value) => {
    waiting.get(call)?.(value)
    waiting.delete(call)
  }
  return {
    savePath: (name) =>
      new Promise((resolve) => {
        waiting.set(next, resolve)
        app.savePath(next++, name)
      }),
    openFile: async (path) => app.openFile(path),
    shareFile: async (path) => app.shareFile(path),
    openLink: async (url) => app.openLink(url),
    playing: (on) => app.playing(on),
    working: (on) => app.working(on),
    barColor: (rgb) => app.barColor(rgb),
  }
}

function iosHost(): Host {
  const app = window.webkit!.messageHandlers!.shard!
  const tell = (...message: unknown[]) => void app.postMessage(message).catch(() => undefined)
  return {
    savePath: async (name) => String((await app.postMessage(['savePath', name])) ?? ''),
    openFile: async (path) => (await app.postMessage(['openFile', path])) === true,
    // the same list: iOS has only one
    shareFile: async (path) => (await app.postMessage(['openFile', path])) === true,
    openLink: async (url) => (await app.postMessage(['openLink', url])) === true,
    playing: (on) => tell('playing', on),
    working: (on) => tell('working', on),
    barColor: (rgb) => tell('barColor', rgb),
  }
}

const host = isIOS ? iosHost() : window.SharDAndroid ? androidHost(window.SharDAndroid) : null

export const setWorking = (on: boolean) => host?.working(on)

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

if (host) {
  const noPlace: Saved = { ok: false, error: isAndroid ? "SharD isn't allowed to save to Downloads. Allow storage for SharD in Android's settings." : "SharD couldn't make the file on this phone. It may be full." }

  window.pywebview = {
    api: {
      save_file: async (id) => {
        const info = await request<{ ok: boolean; name: string; error?: string }>(`/api/desktop/files/${id}/name`)
        if (!info.ok) return info
        const dest = await host.savePath(info.name)
        return dest ? post<Saved>('/api/desktop/download', { file_id: id, dest }) : noPlace
      },
      save_zip: async (file_ids, folder_ids, name) => {
        const what = { file_ids, folder_ids, name }
        const check = await post<Saved & { filename: string }>('/api/desktop/zip', what)
        if (!check.ok) return check
        const dest = await host.savePath(check.filename)
        return dest ? post<Saved>('/api/desktop/zip', { ...what, dest }) : noPlace
      },
      open_in_app: async (id) => {
        const r = await post<Saved>('/api/desktop/open', { file_id: id })
        if (r.ok && !(await host.openFile(r.path!))) return { ok: false, error: 'No app on this phone opens this kind of file' }
        return r
      },
      save_shrunk: async (id) => {
        const r = await post<Saved & { files?: { name: string }[] }>('/api/desktop/shrunk', { ids: [id] })
        if (!r.ok || !r.files) return r
        const dest = await host.savePath(r.files[0].name)
        return dest ? post<Saved>('/api/desktop/shrunk', { ids: [id], dest }) : noPlace
      },
      share_shrunk: async (id) => {
        const r = await post<Saved>('/api/desktop/shrunk', { ids: [id], share: true })
        if (r.ok && !(await host.shareFile(r.path!))) return { ok: false, error: "The phone's list of apps didn't open" }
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
  document.documentElement.classList.add('phone')
}

/** iOS sends no contextmenu event for touching and holding, and zooms into small text fields. */
function likeAndroid() {
  document.querySelector('meta[name=viewport]')?.setAttribute('content', 'width=device-width, initial-scale=1, maximum-scale=1')
  const HOLD_MS = 500
  const MOVED = 10 // px: a scroll, not a hold
  let timer = 0
  let at = { x: 0, y: 0 }
  let held = false
  const stop = () => clearTimeout(timer)
  document.addEventListener(
    'touchstart',
    (e) => {
      stop()
      held = false
      const touch = e.touches[0]
      const target = e.target as Element
      if (e.touches.length !== 1 || target.closest('input, textarea, .select-all, code, [role=dialog] video')) return
      at = { x: touch.clientX, y: touch.clientY }
      timer = window.setTimeout(() => {
        held = true
        target.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, view: window, clientX: at.x, clientY: at.y }))
      }, HOLD_MS)
    },
    { passive: true },
  )
  document.addEventListener(
    'touchmove',
    (e) => {
      const touch = e.touches[0]
      if (Math.hypot(touch.clientX - at.x, touch.clientY - at.y) > MOVED) stop()
    },
    { passive: true },
  )
  // letting go after a hold isn't also a tap
  document.addEventListener('touchend', (e) => {
    stop()
    if (held && e.cancelable) e.preventDefault()
  }, { passive: false })
  document.addEventListener('touchcancel', stop)
}
if (isIOS) likeAndroid()
