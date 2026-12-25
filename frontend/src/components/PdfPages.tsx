import { useEffect, useRef, useState } from 'react'
import { openPdf } from '../previews'

type Doc = Awaited<ReturnType<typeof openPdf>['promise']>

/** One page, drawn when it comes near the screen and let go when it is far away. */
function Page({ doc, n, ratio }: { doc: Doc; n: number; ratio: number }) {
  const box = useRef<HTMLDivElement>(null)
  const [near, setNear] = useState(false)
  const [shape, setShape] = useState(ratio)

  useEffect(() => {
    const io = new IntersectionObserver(([e]) => setNear(e.isIntersecting), { rootMargin: '100% 0px' })
    io.observe(box.current!)
    return () => io.disconnect()
  }, [])

  useEffect(() => {
    const el = box.current
    if (!near || !el) return
    let stop = () => {}
    let live = true
    void (async () => {
      const page = await doc.getPage(n)
      if (!live) return
      const base = page.getViewport({ scale: 1 })
      setShape(base.height / base.width)
      const viewport = page.getViewport({ scale: (el.clientWidth * Math.min(3, devicePixelRatio)) / base.width })
      const canvas = document.createElement('canvas')
      canvas.width = Math.ceil(viewport.width)
      canvas.height = Math.ceil(viewport.height)
      canvas.className = 'size-full'
      const drawing = page.render({ canvas, viewport })
      stop = () => drawing.cancel()
      await drawing.promise
      if (live) el.replaceChildren(canvas)
    })().catch(() => undefined) // scrolled away while drawing
    return () => {
      live = false
      stop()
      el.replaceChildren()
    }
  }, [doc, n, near])

  return <div ref={box} role="img" aria-label={`Page ${n}`} className="w-full bg-white" style={{ aspectRatio: `1 / ${shape}` }} />
}

/** A PDF as a scrolling column of pages, for web views without a PDF viewer. */
export function PdfPages({ src, onLoaded, onFailed }: { src: string; onLoaded: () => void; onFailed: () => void }) {
  const [doc, setDoc] = useState<{ pdf: Doc; ratio: number } | null>(null)
  const done = useRef({ onLoaded, onFailed })
  useEffect(() => {
    done.current = { onLoaded, onFailed }
  })

  useEffect(() => {
    let live = true
    const task = openPdf(src)
    task.promise
      .then(async (pdf) => {
        const first = (await pdf.getPage(1)).getViewport({ scale: 1 })
        if (!live) return
        setDoc({ pdf, ratio: first.height / first.width })
        done.current.onLoaded()
      })
      .catch(() => live && done.current.onFailed())
    return () => {
      live = false
      task.destroy()
    }
  }, [src])

  if (!doc) return <p role="status" className="text-sm text-fg-2">Opening…</p>
  return (
    <div className="size-full space-y-2 overflow-y-auto rounded-lg">
      {Array.from({ length: doc.pdf.numPages }, (_, i) => (
        <Page key={i} doc={doc.pdf} n={i + 1} ratio={doc.ratio} />
      ))}
    </div>
  )
}
