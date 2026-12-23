/** Copy text; true when it reached the clipboard. The clipboard API can be missing
 * or refuse (WebKit is strict about it), so fall back to the older way. */
export async function copyText(text: string): Promise<boolean> {
  try {
    await navigator.clipboard.writeText(text)
    return true
  } catch {
    const box = document.createElement('textarea')
    box.value = text
    box.style.position = 'fixed'
    box.style.opacity = '0'
    const before = document.activeElement as HTMLElement | null
    document.body.append(box)
    box.select()
    const ok = document.execCommand('copy')
    box.remove()
    before?.focus()
    return ok
  }
}
