/** What differs between the Windows and the Mac app in the interface. */
export const isMac = /Macintosh|Mac OS X/.test(navigator.userAgent)

/** What texts call this computer ("on this PC"). Other computers stay "PC". */
export const PC = isMac ? 'Mac' : 'PC'
/** Where SharD's icon lives while its window is closed. */
export const TRAY = isMac ? 'menu bar' : 'tray'
export const OS = isMac ? 'macOS' : 'Windows'
