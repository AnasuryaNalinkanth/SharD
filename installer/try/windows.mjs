// Set up and use the packaged Windows app the way a person would, against the
// stand-in for Discord. For GitHub's Windows runners (it uses the real data
// folder), so it refuses to run anywhere else.
//   node installer/try/windows.mjs dist/SharD.exe <folder for screenshots>
// Needs playwright-core; it drives the app's own WebView2 window.
import { execFileSync, spawn } from 'node:child_process'
import { existsSync, mkdirSync } from 'node:fs'
import { resolve } from 'node:path'
import { chromium } from 'playwright-core'

if (process.env.GITHUB_ACTIONS !== 'true') throw new Error("Only for GitHub's runners")
const [exe, shots] = process.argv.slice(2).map((p) => resolve(p))
mkdirSync(shots, { recursive: true })
const origin = 'http://127.0.0.1:53134'
const discord = 'http://127.0.0.1:9911'
const sleep = (ms) => new Promise((r) => setTimeout(r, ms))
const check = (what, ok) => {
  console.log(`${ok ? 'ok   ' : 'FAIL '} ${what}`)
  if (!ok) process.exitCode = 1
}

const fake = spawn(process.execPath, ['installer/try/fake-discord.cjs', '9911'], { stdio: 'inherit' })
// an administrator's WebView2 (these runners) takes this from the registry, not from the environment
execFileSync('reg', ['add', 'HKLM\\SOFTWARE\\Policies\\Microsoft\\Edge\\WebView2\\AdditionalBrowserArguments', '/v', 'SharD.exe', '/d', '--remote-debugging-port=9222', '/f'], { stdio: 'ignore' })
const app = spawn(exe, [], {
  env: { ...process.env, SHARD_DISCORD_API: `${discord}/api/v10` },
  stdio: 'ignore',
})
let browser
let refused = ''
for (let i = 0; !browser && i < 90; i++) {
  await sleep(500)
  browser = await chromium.connectOverCDP('http://127.0.0.1:9222').catch((e) => void (refused = e.message))
}
let n = 0
let page
try {
  if (!browser) throw new Error(`the window never opened: ${refused}`)
  const pages = () => browser.contexts().flatMap((c) => c.pages())
  for (let i = 0; !page && i < 40; i++) {
    page = pages().find((p) => p.url().startsWith(origin))
    if (!page) await sleep(500)
  }
  if (!page) throw new Error(`SharD's page is missing, only: ${pages().map((p) => p.url())}`)
  page.setDefaultTimeout(20_000)
  let popups = 0
  page.on('dialog', (d) => (popups++, d.dismiss()))
  page.on('pageerror', (e) => check(`no script errors (${e.message})`, false))
  const shot = async (name) => {
    await sleep(300)
    await page.screenshot({ path: `${shots}/${String(++n).padStart(2, '0')}-${name}.jpg`, type: 'jpeg', quality: 80 })
  }
  const button = (name) => page.getByRole('button', { name, exact: true })

  await page.getByText('Welcome to SharD').waitFor()
  // remember what the app hands to the browser
  await page.evaluate(() => {
    const api = window.pywebview.api
    const open = api.open_discord_link
    window.opened = []
    api.open_discord_link = async (url) => {
      const ok = await open(url)
      window.opened.push({ url, ok })
      return ok
    }
  })
  const opened = async () => {
    await sleep(500)
    return page.evaluate(() => window.opened.at(-1))
  }
  await shot('discord-application')
  await page.getByLabel('Discord application ID').fill('123456789012345678')
  await button('Save').click()
  await button('Sign in with Discord').waitFor()
  await shot('sign-in')
  await button('Sign in with Discord').click()
  const signIn = await opened()
  check('the browser gets the sign-in page', signIn.ok && signIn.url.startsWith('https://discord.com/oauth2/authorize?'))
  await shot('waiting-for-discord')
  const back = await fetch(`${origin}/auth/callback?code=c&state=${encodeURIComponent(new URL(signIn.url).searchParams.get('state'))}`)
  check('the browser tab says there is one more step', (await back.text()).includes('connect your storage'))

  await page.getByText("let's connect your storage").waitFor()
  await shot('make-a-server')
  await button('I have a server').click()
  await button('Open the Bot page').click()
  check('the Bot page of the same application opens', (await opened()).url.endsWith('/applications/123456789012345678/bot'))
  await shot('bot-token')
  await page.getByLabel('Bot token').fill('WRONG.token-xxxxxxxxxxxxxxxx')
  await button('Check').click()
  await page.getByText('Discord did not accept this bot token').waitFor()
  await page.getByLabel('Bot token').fill('GOOD.token-for-the-walkthrough-000')
  await button('Check').click()
  await button('Add the bot to my server').waitFor()
  await shot('add-the-bot')
  await button('Add the bot to my server').click()
  const invite = await opened()
  check('the browser gets the invite', invite.ok && invite.url.includes('scope=bot'))
  await shot('waiting-for-the-bot')
  await fetch(`${discord}/__join`, { method: 'POST' })
  await page.getByRole('heading', { name: 'Save your recovery key' }).waitFor()
  check('the bot joining is noticed and connected', true)
  await shot('recovery-key')
  await button('Show my recovery key').click()
  await button('I saved it, open SharD').click()
  await page.getByText('New uploads go to Discord').waitFor()
  await shot('ready')

  // a question comes in SharD's own box, not the browser's
  await page.locator('input[type=file]').first().setInputFiles({ name: 'notes.txt', mimeType: 'text/plain', buffer: Buffer.from('hello') })
  const tile = page.getByText('notes.txt').first()
  await tile.waitFor()
  await tile.click({ button: 'right' })
  await page.getByRole('menuitem', { name: /trash|delete/i }).click()
  await page.getByRole('button', { name: 'Trash' }).first().click()
  await button('Empty trash').click()
  await page.getByRole('dialog').waitFor()
  await shot('empty-the-trash')
  await page.getByRole('dialog').getByRole('button').last().click()
  await page.getByText('notes.txt').first().waitFor({ state: 'detached' })

  // a photo loses its metadata before it is encrypted
  const photo = Buffer.from('/9j/4AAQSkZJRgABAQAAAQABAAD/4QBQRXhpZgAATU0AKgAAAAgAAgEyAAIAAAAUAAAAJgE7AAIAAAANAAAAOgAAAAAyMDIzOjA1OjA2IDA3OjA4OjA5AFNFQ1JFVGFydGlzdAAA/9sAQwANCQoLCggNCwoLDg4NDxMgFRMSEhMnHB4XIC4pMTAuKS0sMzpKPjM2RjcsLUBXQUZMTlJTUjI+WmFaUGBKUVJP/9sAQwEODg4TERMmFRUmTzUtNU9PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09P/8AAEQgAMABAAwEiAAIRAQMRAf/EAB8AAAEFAQEBAQEBAAAAAAAAAAABAgMEBQYHCAkKC//EALUQAAIBAwMCBAMFBQQEAAABfQECAwAEEQUSITFBBhNRYQcicRQygZGhCCNCscEVUtHwJDNicoIJChYXGBkaJSYnKCkqNDU2Nzg5OkNERUZHSElKU1RVVldYWVpjZGVmZ2hpanN0dXZ3eHl6g4SFhoeIiYqSk5SVlpeYmZqio6Slpqeoqaqys7S1tre4ubrCw8TFxsfIycrS09TV1tfY2drh4uPk5ebn6Onq8fLz9PX29/j5+v/EAB8BAAMBAQEBAQEBAQEAAAAAAAABAgMEBQYHCAkKC//EALURAAIBAgQEAwQHBQQEAAECdwABAgMRBAUhMQYSQVEHYXETIjKBCBRCkaGxwQkjM1LwFWJy0QoWJDThJfEXGBkaJicoKSo1Njc4OTpDREVGR0hJSlNUVVZXWFlaY2RlZmdoaWpzdHV2d3h5eoKDhIWGh4iJipKTlJWWl5iZmqKjpKWmp6ipqrKztLW2t7i5usLDxMXGx8jJytLT1NXW19jZ2uLj5OXm5+jp6vLz9PX29/j5+v/aAAwDAQACEQMRAD8AhooorzD6EKKKKACiiigAooooAKKKKACiiigAooooAKKKKACiiigAooooAKKKKACiiigD/9k=', 'base64')
  await page.locator('input[type=file]').first().setInputFiles({ name: 'holiday.jpg', mimeType: 'image/jpeg', buffer: photo })
  await page.getByRole('button', { name: /^Transfers/ }).first().click()
  await page.getByText('metadata removed').waitFor()
  await shot('metadata-removed')
  const stored = await page.evaluate(async () => {
    const headers = { 'X-SharD-Token': new URLSearchParams(location.search).get('t') ?? sessionStorage.getItem('shard-token') ?? '' }
    const list = await (await fetch('/api/files', { headers })).json()
    const f = (list.files ?? list).find((f) => f.name === 'holiday.jpg')
    return { taken: f.taken_at, text: await (await fetch(`/api/files/${f.id}/content`, { headers })).text() }
  })
  check('the stored photo has no metadata', photo.includes('SECRETartist') && stored.text.length > 100 && !stored.text.includes('SECRETartist'))
  check('its date is kept for Photos', stored.taken?.startsWith('2023-05-0'))

  // everything chosen during setup can be changed in Settings
  await button('Settings').click()
  await button('Use this PC instead').click()
  await button('Use Discord again').click()
  await button('Use this PC instead').waitFor()
  check('to this PC and back to Discord without the token', true)
  await button('Change bot or server').click()
  await page.getByRole('heading', { name: 'Change your bot or server' }).waitFor()
  await button('Use My SharD').waitFor()
  await shot('change-server')
  await button('Change').click()
  await page.getByLabel('Bot token').fill('OTHER.token-of-a-second-bot-00000')
  await button('Check').click()
  await page.getByRole('dialog', { name: 'Switch to a different bot?' }).waitFor()
  check('a different bot is warned about', true)
  await shot('different-bot')
  await button('Cancel').click()
  await button('Close').click()
  await button('Change bot or server').click()
  await button('Use My SharD').click()
  await button('Change application').click()
  await page.getByLabel('Discord application ID').fill('123456789012345679')
  await button('Save').click()
  await page.getByText('Saved. You stay signed in').waitFor()
  check('the application can be changed', true)
  await page.getByRole('heading', { name: 'New uploads are stored on' }).scrollIntoViewIfNeeded()
  await shot('settings')
  const privacy = page.getByRole('checkbox', { name: /Remove metadata from photos and videos/ })
  await privacy.scrollIntoViewIfNeeded()
  check('removing metadata is on', await privacy.isChecked())
  await shot('settings-privacy')
  check('no browser pop-ups', popups === 0)
  const menu = await page.evaluate(() => document.body.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true })))
  check('no browser right-click menu', menu === false)
} catch (e) {
  check(e.message, false)
  await page?.screenshot({ path: `${shots}/failed.jpg`, type: 'jpeg', quality: 80 }).catch(() => {})
}
const powershell = (command) => {
  try {
    return execFileSync('powershell', ['-NoProfile', '-Command', command]).toString()
  } catch (e) {
    return String(e.message)
  }
}
if (process.exitCode) {
  const logs = `${process.env.LOCALAPPDATA}\\SharD\\logs`
  for (const log of ['shard.log', 'window.log']) if (existsSync(`${logs}\\${log}`)) console.log(`== ${log}\n${powershell(`Get-Content -Tail 40 '${logs}\\${log}'`)}`)
  console.log(powershell("Get-CimInstance Win32_Process | Where-Object { $_.Name -match 'SharD|webview' } | ForEach-Object { $_.CommandLine }"))
  // the whole screen: a crash box or a missing WebView2 shows here
  powershell(`Add-Type -AssemblyName System.Windows.Forms, System.Drawing
$b = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
$i = New-Object System.Drawing.Bitmap $b.Width, $b.Height
[System.Drawing.Graphics]::FromImage($i).CopyFromScreen(0, 0, 0, 0, $i.Size)
$i.Save('${shots}\\screen.jpg', [System.Drawing.Imaging.ImageFormat]::Jpeg)`)
}
await browser?.close().catch(() => {})
fake.kill()
try {
  execFileSync('taskkill', ['/pid', String(app.pid), '/t', '/f'], { stdio: 'ignore' })
} catch {
  // already gone
}
process.exit()
