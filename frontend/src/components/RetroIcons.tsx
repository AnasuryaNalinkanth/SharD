/**
 * Period-style icons for the retro themes, drawn for SharD (not copied).
 * One drawing per icon on a 32-unit grid, with each part tagged by a colour
 * role (y yellow, w paper, g grey, b blue, r red, n green, c cyan; a trailing
 * d is the darker shade). The theme decides how roles are painted: Classic
 * flat 16-colour fills, black outlines and crisp edges; the others gradients
 * from <RetroIconDefs/> and soft outlines (see themes.css).
 */
import type { ReactNode } from 'react'

export type RetroIconName =
  | 'drive' | 'recent' | 'starred' | 'photos' | 'sharing' | 'sync' | 'trash' | 'transfers' | 'security' | 'settings'
  | 'folder' | 'image' | 'video' | 'audio' | 'document' | 'archive' | 'file'
  | 'upload' | 'newfolder' | 'app' | 'theme' | 'update' | 'signout'
  | 'videos' | 'music' | 'import'

const page = <path className="w" d="M7 2.5h13l6 6v21H7z" />
const fold = <path className="wd" d="M20 2.5v6h6z" />
const lines = (
  <>
    <rect className="l" x="10" y="12" width="13" height="1.6" />
    <rect className="l" x="10" y="16" width="13" height="1.6" />
    <rect className="l" x="10" y="20" width="13" height="1.6" />
    <rect className="l" x="10" y="24" width="9" height="1.6" />
  </>
)
const folder = (
  <>
    <path className="yd" d="M2.5 7.5h9l2.5 3h15.5v17h-27z" />
    <path className="y" d="M2.5 12.5h27v15h-27z" />
    <rect className="l hi" x="4" y="14" width="24" height="1.4" />
  </>
)

function gear(cx: number, cy: number, r: number, teeth = 8) {
  const pts: string[] = []
  for (let i = 0; i < teeth * 2; i++) {
    const a0 = (i * Math.PI) / teeth - Math.PI / (teeth * 2.6)
    const a1 = (i * Math.PI) / teeth + Math.PI / (teeth * 2.6)
    const rr = i % 2 ? r * 0.74 : r
    for (const a of [a0, a1]) pts.push(`${(cx + rr * Math.cos(a)).toFixed(2)} ${(cy + rr * Math.sin(a)).toFixed(2)}`)
  }
  return `M${pts.join('L')}Z`
}

const ICONS: Record<RetroIconName, ReactNode> = {
  folder,
  file: (
    <>
      {page}
      {fold}
    </>
  ),
  document: (
    <>
      {page}
      {fold}
      {lines}
    </>
  ),
  image: (
    <>
      <rect className="w" x="2.5" y="5.5" width="27" height="21" />
      <rect className="c" x="5" y="8" width="22" height="16" />
      <circle className="y" cx="21.5" cy="12.5" r="2.6" />
      <path className="n" d="M5 24v-3l6-7 5 6 4-4 7 8z" />
    </>
  ),
  photos: (
    <>
      <rect className="gd" x="10" y="5.5" width="11" height="5" />
      <rect className="g" x="2.5" y="9.5" width="27" height="18" />
      <circle className="bd" cx="16" cy="18.5" r="6.5" />
      <circle className="c" cx="16" cy="18.5" r="3.2" />
      <rect className="w" x="23" y="12" width="4" height="3" />
    </>
  ),
  video: (
    <>
      <rect className="gd" x="3.5" y="5.5" width="25" height="21" />
      <rect className="c" x="8.5" y="9" width="15" height="14" />
      <path className="r n0" d="M13.5 12.5v7l6-3.5z" />
      {[8, 12.5, 17, 21.5].map((y) => (
        <g key={y}>
          <rect className="w" x="5" y={y} width="2" height="2" />
          <rect className="w" x="25" y={y} width="2" height="2" />
        </g>
      ))}
    </>
  ),
  audio: (
    <>
      {page}
      {fold}
      <path className="bd" d="M13.5 11.5l9-3v13.5" />
      <rect className="bd" x="12" y="11" width="2.2" height="12" />
      <rect className="bd" x="20.6" y="8.5" width="2.2" height="12.5" />
      <ellipse className="bd" cx="11.5" cy="23.5" rx="3.2" ry="2.5" />
      <ellipse className="bd" cx="20" cy="21.5" rx="3.2" ry="2.5" />
    </>
  ),
  archive: (
    <>
      <rect className="yd" x="4.5" y="11.5" width="23" height="17" />
      <path className="y" d="M3 6.5h26v6H3z" />
      <rect className="gd" x="14.5" y="6.5" width="3" height="22" />
      {[9, 13, 17, 21, 25].map((y) => (
        <rect key={y} className="l" x="15" y={y} width="2" height="1.4" />
      ))}
    </>
  ),
  drive: (
    <>
      <path className="wd" d="M3 13.5l4.5-6h17l4.5 6z" />
      <rect className="g" x="3" y="13.5" width="26" height="11" />
      <rect className="l" x="6" y="18" width="12" height="1.6" />
      <rect className="n" x="23" y="17" width="3.2" height="2.6" />
    </>
  ),
  recent: (
    <>
      <circle className="w" cx="16" cy="16" r="12.5" />
      {[0, 90, 180, 270].map((a) => (
        <rect key={a} className="l" x="15.2" y="5" width="1.6" height="3" transform={`rotate(${a} 16 16)`} />
      ))}
      <rect className="k" x="15" y="8.5" width="2" height="8.5" />
      <rect className="k" x="15" y="15" width="7" height="2" />
      <circle className="r" cx="16" cy="16" r="1.4" />
    </>
  ),
  starred: <path className="y" d="M16 2.8l3.9 8.3 9.1 1-6.8 6.2 1.9 9-8.1-4.6-8.1 4.6 1.9-9L3 12.1l9.1-1z" />,
  sharing: (
    <>
      <rect className="k" x="8" y="15" width="2" height="9" />
      <rect className="k" x="8" y="22.5" width="13" height="2" />
      <rect className="g" x="2.5" y="3.5" width="14" height="11" />
      <rect className="b" x="4.5" y="5.5" width="10" height="7" />
      <rect className="g" x="15.5" y="15.5" width="14" height="11" />
      <rect className="b" x="17.5" y="17.5" width="10" height="7" />
      <rect className="gd" x="19.5" y="26.5" width="6" height="2.5" />
    </>
  ),
  sync: (
    <>
      <path className="n" d="M5 15a11 11 0 0 1 19-6.6l2.5-2.4.5 9h-9l3-2.8A6.6 6.6 0 0 0 9.5 15z" />
      <path className="b" d="M27 17a11 11 0 0 1-19 6.6L5.5 26 5 17h9l-3 2.8A6.6 6.6 0 0 0 22.5 17z" />
    </>
  ),
  trash: (
    <>
      <rect className="gd" x="12.5" y="2.5" width="7" height="3.5" />
      <rect className="g" x="5.5" y="6" width="21" height="4" />
      <path className="w" d="M7.5 10h17l-2 19.5h-13z" />
      {[11.5, 15.5, 19.5].map((x) => (
        <rect key={x} className="l" x={x} y="12.5" width="1.6" height="14" />
      ))}
    </>
  ),
  transfers: (
    <>
      <path className="n" d="M9.5 3l7 8h-4.5v15h-5V11H2.5z" />
      <path className="b" d="M22.5 29l-7-8H20V6h5v15h4.5z" />
    </>
  ),
  security: (
    <>
      <path className="gd n0 ring" d="M10 15V10a6 6 0 0 1 12 0v5" />
      <rect className="y" x="5.5" y="14.5" width="21" height="15" />
      <circle className="k" cx="16" cy="20.5" r="2.4" />
      <rect className="k" x="15" y="21" width="2" height="5" />
    </>
  ),
  settings: (
    <>
      <path className="g" d={gear(13, 13, 10.5)} />
      <circle className="gd" cx="13" cy="13" r="3.6" />
      <path className="yd" d={gear(23.5, 23.5, 6.5, 6)} />
      <circle className="w" cx="23.5" cy="23.5" r="2" />
    </>
  ),
  upload: (
    <>
      <rect className="g" x="3.5" y="21.5" width="25" height="7" />
      <rect className="n" x="22" y="24" width="3.5" height="2" />
      <path className="n" d="M16 2.5l9 9.5h-5.5v8h-7v-8H7z" />
    </>
  ),
  newfolder: (
    <>
      {folder}
      <path className="y sparkle" d="M25 1.5l1.6 4 4 1.6-4 1.6-1.6 4-1.6-4-4-1.6 4-1.6z" />
    </>
  ),
  app: (
    <>
      <rect className="c" x="2.5" y="2.5" width="27" height="27" rx="4" />
      <path className="y" d="M18.5 4.5L8 18h7l-2 9.5L24 13.5h-7z" />
    </>
  ),
  theme: (
    <>
      <path className="w" d="M16 3C8.5 3 3 8.4 3 15c0 6.3 5 11 10.5 11 2 0 2.6-1.4 2-3-.8-2 .5-3.6 2.6-3.6H22c4 0 7-2.8 7-6.4C29 7.7 23.2 3 16 3z" />
      <circle className="r" cx="9.5" cy="14" r="2.3" />
      <circle className="y" cx="12.5" cy="8.5" r="2.3" />
      <circle className="n" cx="19" cy="7.5" r="2.3" />
      <circle className="b" cx="24" cy="11.5" r="2.3" />
    </>
  ),
  update: (
    <>
      <circle className="b" cx="16" cy="16" r="13" />
      <path className="w" d="M16 7l7 8h-4.5v9h-5v-9H9z" />
    </>
  ),
  signout: (
    <>
      <rect className="yd" x="4.5" y="3.5" width="14" height="25" />
      <path className="r" d="M30 16l-7-7v4.5h-9v5h9V23z" />
    </>
  ),
  // the media sections
  videos: (
  <>
    <rect className="gd" x="2.5" y="6.5" width="27" height="19" />
    <rect className="bd" x="5" y="9" width="22" height="14" />
    <path className="w" d="M13 12v8l7-4z" />
    <rect className="gd" x="11" y="25.5" width="10" height="3" />
  </>
  ),
  music: (
  <>
    <path className="bd" d="M11.5 8l15-4v17h-2.6V9.6l-9.8 2.6V25h-2.6z" />
    <ellipse className="b" cx="9" cy="25" rx="4" ry="3.2" />
    <ellipse className="b" cx="21.5" cy="21.5" rx="4" ry="3.2" />
  </>
  ),
  import: (
  <>
    <rect className="r" x="2.5" y="6.5" width="27" height="19" rx="5" />
    <path className="w" d="M13 11v10l8.5-5z" />
    <rect className="n" x="20" y="21" width="9" height="9" />
    <path className="w" d="M24.5 29l-3-3.2h2v-3.3h2v3.3h2z" />
  </>
  ),
}

export function RetroIcon({ name, size = 16, className = '' }: { name: RetroIconName; size?: number; className?: string }) {
  return (
    <svg viewBox="0 0 32 32" width={size} height={size} className={`ri shrink-0 ${className}`} aria-hidden focusable="false">
      {ICONS[name]}
    </svg>
  )
}

/* gradients the glossy skins paint with (top light, bottom dark) */
const GRADS: Record<string, [string, string]> = {
  y: ['#fff4b8', '#f0c03c'],
  yd: ['#f2cf6a', '#c48a1c'],
  w: ['#ffffff', '#dde3ec'],
  wd: ['#d9dfe8', '#a9b4c4'],
  g: ['#f4f6f8', '#b6bec8'],
  gd: ['#a7b0ba', '#5e6873'],
  b: ['#9fd0ff', '#2a68d4'],
  bd: ['#5c8fe6', '#173f96'],
  r: ['#ffa688', '#d33618'],
  n: ['#c4f59a', '#3a9a22'],
  c: ['#c4f2ff', '#3aa6d6'],
}

/** Rendered once while a glossy retro theme is on. */
export function RetroIconDefs() {
  return (
    <svg width="0" height="0" style={{ position: 'absolute' }} aria-hidden focusable="false">
      <defs>
        {Object.entries(GRADS).map(([k, [a, b]]) => (
          <linearGradient key={k} id={`rg-${k}`} x1="0" y1="0" x2="0.35" y2="1">
            <stop offset="0" stopColor={a} />
            <stop offset="1" stopColor={b} />
          </linearGradient>
        ))}
      </defs>
    </svg>
  )
}
