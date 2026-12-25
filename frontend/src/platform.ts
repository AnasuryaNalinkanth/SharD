/** What differs between the Windows, Mac and Android apps in the interface. */
export const isMac = /Macintosh|Mac OS X/.test(navigator.userAgent)
export const isAndroid = /Android/.test(navigator.userAgent)

/** What texts call this computer ("on this PC"). Other computers stay "PC". */
export const PC = isAndroid ? 'phone' : isMac ? 'Mac' : 'PC'
/** Where SharD's icon lives while its window is closed. */
export const TRAY = isMac ? 'menu bar' : 'tray'
export const OS = isAndroid ? 'Android' : isMac ? 'macOS' : 'Windows'
/** How a file's menu is opened. */
export const MENU_CLICK = isAndroid ? 'Touch and hold' : 'Right-click'

/** A saved file's place as Android's Files app shows it; unchanged elsewhere. */
export const place = <T extends string | null | undefined>(path: T) =>
  isAndroid && path ? path.replace(/^\/storage\/emulated\/\d+\/Download\//, 'Downloads/') : path
