import { Check, Copy } from 'lucide-react'
import { useState } from 'react'
import { copyText } from '../copy'

export const DAY = 86_400
export const btn = 'inline-flex items-center gap-1.5 rounded-lg border border-line px-2.5 py-1 text-sm hover:bg-surface-2 disabled:opacity-50'
export const primary =
  'inline-flex items-center gap-1.5 rounded-lg bg-accent px-3 py-1.5 text-sm font-medium text-on-accent hover:bg-accent-hover disabled:opacity-50'

export function when(seconds: number) {
  return new Date(seconds * 1000).toLocaleDateString(undefined, { day: 'numeric', month: 'short', year: 'numeric' })
}

export function daysLeft(expires: number) {
  const d = Math.ceil((expires - Date.now() / 1000) / DAY)
  return d <= 0 ? 'expires today' : d === 1 ? '1 day left' : `${d} days left`
}

export function CopyButton({ text, label = 'Copy link' }: { text: string; label?: string }) {
  const [copied, setCopied] = useState(false)
  return (
    <button
      className={btn}
      onClick={() =>
        void copyText(text).then((ok) => {
          setCopied(ok)
          window.setTimeout(() => setCopied(false), 2000)
        })
      }
    >
      {copied ? <Check size={14} aria-hidden /> : <Copy size={14} aria-hidden />} {copied ? 'Copied' : label}
    </button>
  )
}
