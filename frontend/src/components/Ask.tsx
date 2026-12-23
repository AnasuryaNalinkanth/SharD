/**
 * SharD's own "are you sure?" box. The browser's confirm() isn't used: the
 * Mac web view has none (it answers No without showing anything), and on
 * Windows it is titled with the local server's address.
 */
import { useEffect, useRef, useState } from 'react'
import { Modal } from './Dialogs'

type Question = { text: string; ok: string; danger: boolean; answer: (yes: boolean) => void }

let show: ((q: Question) => void) | null = null

/** Resolves true when the person agrees, false for Cancel, Esc or a click outside. */
export function ask(text: string, ok = 'OK', danger = false): Promise<boolean> {
  return new Promise((resolve) => (show ? show({ text, ok, danger, answer: resolve }) : resolve(false)))
}

/** Rendered once, above everything else. */
export function AskHost() {
  const [q, setQ] = useState<Question | null>(null)
  const yes = useRef<HTMLButtonElement>(null)
  useEffect(() => {
    show = (next) =>
      setQ((old) => {
        old?.answer(false) // a new question replaces one left open
        return next
      })
    return () => {
      show = null
    }
  }, [])
  useEffect(() => yes.current?.focus(), [q])
  useEffect(() => {
    if (!q) return
    // Esc answers this box only, not also a dialog it was opened from
    const esc = (e: KeyboardEvent) => {
      if (e.key !== 'Escape') return
      e.stopImmediatePropagation()
      setQ(null)
      q.answer(false)
    }
    window.addEventListener('keydown', esc, true)
    return () => window.removeEventListener('keydown', esc, true)
  }, [q])
  if (!q) return null
  const done = (answer: boolean) => {
    setQ(null)
    q.answer(answer)
  }
  // the first sentence is the question; the rest explains it
  const cut = q.text.indexOf('? ')
  const title = cut < 0 ? q.text : q.text.slice(0, cut + 1)
  const more = cut < 0 ? '' : q.text.slice(cut + 2)
  return (
    <Modal title={title} onClose={() => done(false)}>
      {more && <p className="text-sm text-fg-2">{more}</p>}
      <div className="mt-4 flex justify-end gap-2">
        <button type="button" onClick={() => done(false)} className="rounded-lg px-3.5 py-1.5 text-sm text-fg-2 hover:bg-surface-2">
          Cancel
        </button>
        <button
          ref={yes}
          type="button"
          onClick={() => done(true)}
          className={`rounded-lg px-3.5 py-1.5 text-sm font-medium ${q.danger ? 'border border-line text-danger hover:bg-surface-2' : 'bg-accent text-on-accent hover:bg-accent-hover'}`}
        >
          {q.ok}
        </button>
      </div>
    </Modal>
  )
}
