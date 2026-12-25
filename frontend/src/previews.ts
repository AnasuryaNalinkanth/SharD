/**
 * Thumbnails the backend cannot make itself (it has no video decoder or PDF
 * renderer): the app draws a video frame or a PDF's first page on a canvas,
 * using the WebView's own decoders and pdf.js, and sends the picture to the
 * backend, which re-encodes it as the usual small WebP thumbnail.
 *
 * Sources are either a local object URL (at upload, so nothing is fetched)
 * or the streaming URL (an older file opened in the viewer, which fetches
 * only the pieces needed).
 */

const MAX_PX = 640
const TIMEOUT_MS = 20_000

export type ThumbSource = 'video' | 'pdf'

export function thumbSourceFor(kind: string, mime: string): ThumbSource | null {
  if (kind === 'video') return 'video'
  if (mime === 'application/pdf') return 'pdf'
  return null
}

function fit(w: number, h: number) {
  const s = Math.min(1, MAX_PX / Math.max(w, h))
  return { w: Math.max(1, Math.round(w * s)), h: Math.max(1, Math.round(h * s)) }
}

function toJpeg(canvas: HTMLCanvasElement): Promise<Blob | null> {
  return new Promise((resolve) => canvas.toBlob((b) => resolve(b), 'image/jpeg', 0.82))
}

function withTimeout<T>(p: Promise<T>, fallback: T): Promise<T> {
  return Promise.race([p, new Promise<T>((r) => window.setTimeout(() => r(fallback), TIMEOUT_MS))])
}

/** A frame about a tenth of the way in (at most 3 s), so it is rarely a black intro. */
export function videoFrame(src: string): Promise<Blob | null> {
  const video = document.createElement('video')
  const done = new Promise<Blob | null>((resolve) => {
    video.muted = true
    video.preload = 'metadata'
    video.playsInline = true
    video.onerror = () => resolve(null)
    video.onloadedmetadata = () => {
      const d = Number.isFinite(video.duration) ? video.duration : 0
      video.currentTime = Math.min(3, d * 0.1)
    }
    video.onseeked = async () => {
      if (!video.videoWidth) return resolve(null) // audio-only or undecodable
      const { w, h } = fit(video.videoWidth, video.videoHeight)
      const canvas = document.createElement('canvas')
      canvas.width = w
      canvas.height = h
      canvas.getContext('2d')?.drawImage(video, 0, 0, w, h)
      resolve(await toJpeg(canvas))
    }
    video.src = src
  })
  return withTimeout(done, null).finally(() => {
    video.removeAttribute('src')
    video.load() // stop any download still running
  })
}

/** Open a PDF by byte ranges. pdf.js is loaded only when first needed. */
export function openPdf(src: string) {
  let gone = false
  const task = (async () => {
    const pdfjs = await import('pdfjs-dist/legacy/build/pdf.mjs')
    const worker = await import('pdfjs-dist/legacy/build/pdf.worker.min.mjs?url')
    if (gone) throw new Error('closed')
    pdfjs.GlobalWorkerOptions.workerSrc = worker.default
    // range requests only: don't pull the whole file for one page
    return pdfjs.getDocument({ url: src, disableAutoFetch: true, disableStream: true, rangeChunkSize: 256 * 1024 })
  })()
  return {
    promise: task.then((t) => t.promise),
    destroy() {
      gone = true
      void task.then((t) => t.destroy()).catch(() => undefined)
    },
  }
}

/** Page 1 of a PDF. */
export async function pdfFirstPage(src: string): Promise<Blob | null> {
  const work = (async () => {
    const task = openPdf(src)
    try {
      const doc = await task.promise
      const page = await doc.getPage(1)
      const base = page.getViewport({ scale: 1 })
      const scale = MAX_PX / Math.max(base.width, base.height)
      const viewport = page.getViewport({ scale })
      const canvas = document.createElement('canvas')
      canvas.width = Math.ceil(viewport.width)
      canvas.height = Math.ceil(viewport.height)
      const ctx = canvas.getContext('2d')
      if (!ctx) return null
      ctx.fillStyle = '#fff' // PDFs assume white paper
      ctx.fillRect(0, 0, canvas.width, canvas.height)
      await page.render({ canvas, canvasContext: ctx, viewport }).promise
      return await toJpeg(canvas)
    } finally {
      task.destroy()
    }
  })().catch(() => null)
  return withTimeout(work, null)
}

export function makeThumbnail(source: ThumbSource, src: string): Promise<Blob | null> {
  return source === 'video' ? videoFrame(src) : pdfFirstPage(src)
}
