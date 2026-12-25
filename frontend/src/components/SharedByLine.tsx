import { CircleHelp } from 'lucide-react'
import type { SharedBy } from '../api'

const nameOf = (by: SharedBy) => (by.account ? `@${by.name}` : by.name || 'no name given')

/** The whole line as text, for tooltips. */
export function sharedByText(by: SharedBy) {
  return `Shard by: ${nameOf(by)}${!by.account && by.name ? ' (unverified: anyone can type any name)' : ''}`
}

/**
 * "Shard by: @nelly" on a file someone else sent. A typed name never gets an @
 * and is always marked unverified, also when there is only room for the icon.
 */
export function SharedByLine({ by, compact, className = '' }: { by: SharedBy; compact?: boolean; className?: string }) {
  const why = by.account ? 'The Discord username their SharD is signed in with. Discord does not confirm it to you.' : sharedByText(by)
  return (
    <span className={`inline-flex min-w-0 max-w-full items-center gap-1 ${className}`} title={why}>
      <span className="truncate">
        Shard by: <bdi>{nameOf(by)}</bdi>
      </span>
      {!by.account &&
        by.name &&
        (compact ? <CircleHelp size={12} className="shrink-0 text-warning" aria-label="unverified" /> : <span className="shrink-0 text-warning">unverified</span>)}
    </span>
  )
}
