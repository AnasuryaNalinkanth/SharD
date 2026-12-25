/** What differs between the Windows, Mac, Android and iPhone apps in the interface. */
/** an iPhone or iPad; told by the app's bridge (ios/SharD.swift), because an iPad says it is a Mac */
export const isIOS = !!window.webkit?.messageHandlers?.shard
export const isMac = !isIOS && /Macintosh|Mac OS X/.test(navigator.userAgent)
export const isAndroid = /Android/.test(navigator.userAgent)
/** touch, a small screen, and no folder sync or downloaded programs */
export const isPhone = isAndroid || isIOS

/** What texts call this computer ("on this PC"). Other computers stay "PC". */
export const PC = isPhone ? 'phone' : isMac ? 'Mac' : 'PC'
/** Where SharD's icon lives while its window is closed. */
export const TRAY = isMac ? 'menu bar' : 'tray'
export const OS = isAndroid ? 'Android' : isIOS ? 'iOS' : isMac ? 'macOS' : 'Windows'
/** How a file's menu is opened. */
export const MENU_CLICK = isPhone ? 'Touch and hold' : 'Right-click'

/** A saved file's place as the phone's Files app shows it; unchanged elsewhere. */
export const place = <T extends string | null | undefined>(path: T) =>
  isPhone && path ? path.replace(/^\/storage\/emulated\/\d+\/Download\//, 'Downloads/').replace(/^\/.*\/Documents\//, 'SharD in your Files app: ') : path
