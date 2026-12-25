/**
 * Files made by other people that can do something when opened, not only show
 * something. SharD names them in a warning before the download; the person
 * decides.
 */
import type { FileInfo } from './api'
import { isPhone } from './platform'

export type Risk = 'app' | 'program' | 'script' | 'macro' | 'shortcut' | 'disk'

const KINDS: Record<Risk, string> = {
  app: 'apk apks apkm xapk aab ipa',
  program: 'exe msi msp msix msixbundle appx appxbundle appinstaller com scr pif cpl dll sys ocx xll jar gadget application clickonce pkg mpkg app run bin elf deb rpm appimage',
  script: 'bat cmd ps1 psm1 vbs vbe js jse mjs wsf wsh hta msc reg inf sct sh bash zsh command tool workflow scpt applescript py pyw pl rb php chm svg svgz html htm xhtml shtml mht mhtml',
  macro: 'docm dotm xlsm xltm xlsb xlam pptm potm ppsm ppam sldm doc dot xls xlt ppt pps',
  shortcut: 'lnk url webloc desktop scf library-ms search-ms settingcontent-ms',
  disk: 'iso img vhd vhdx dmg',
}
const BY_EXT = new Map(Object.entries(KINDS).flatMap(([k, list]) => list.split(' ').map((e) => [e, k as Risk] as const)))

/** What each kind is called in a sentence. */
export const RISK_NAME: Record<Risk, string> = {
  app: 'an app',
  program: 'a program',
  script: 'a file that can run code',
  macro: 'an Office file that can contain macros',
  shortcut: 'a shortcut that can start something else',
  disk: 'a disk image that can hold programs',
}

/** The kind of risk a file name stands for, or null for ordinary files. */
export function riskOf(name: string): Risk | null {
  // Windows drops dots and spaces at the end: "a.exe. " is a.exe
  const m = /\.([^.]+)$/.exec(name.replace(/[. ]+$/, '').toLowerCase())
  return (m && BY_EXT.get(m[1])) || null
}

/** The question to ask before these are downloaded (or handed to another app), or null when there is none. */
export function downloadWarning(files: Pick<FileInfo, 'name' | 'from_others'>[], opening = false): string | null {
  const risky = files.flatMap((f) => {
    const risk = f.from_others && riskOf(f.name)
    return risk ? [{ name: f.name, risk }] : []
  })
  if (!risky.length) return null
  const care = 'Files like this can harm your device or lock your files. Only download it if you know the sender and were expecting it.'
  if (isPhone && risky.some((r) => r.risk === 'app')) {
    // the main way a phone gets infected
    const which = risky.length === 1 ? risky[0].name : 'these files'
    return `Download ${which}? This is dangerous unless you know exactly what it is: ${risky.length === 1 ? 'it is an app' : 'there is an app among them'} that came from someone else, not from an app store, and nobody checked it. A harmful app can read your messages, passwords and bank details. SharD never installs it for you.`
  }
  if (opening) return `Open ${risky[0].name} in another app? It is ${RISK_NAME[risky[0].risk]}, and it came from someone else. ${care.replace('download', 'open')}`
  if (risky.length === 1) return `Download ${risky[0].name}? It is ${RISK_NAME[risky[0].risk]}, and it came from someone else. ${care}`
  const names = risky.slice(0, 3).map((r) => r.name).join(', ')
  const more = risky.length > 3 ? ` and ${risky.length - 3} more` : ''
  return `Download these files? ${risky.length} of them can run code and came from someone else: ${names}${more}. ${care.replace('Files like this', 'Such files').replace('download it', 'download them').replace('were expecting it', 'were expecting them')}`
}
