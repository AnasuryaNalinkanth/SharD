// Set up and use the packaged Windows app the way a person would, against the
// stand-in for Discord. For GitHub's Windows runners (it uses the real data
// folder), so it refuses to run anywhere else.
//   node installer/try/windows.mjs dist/SharD.exe <folder for screenshots>
// Needs playwright-core; it drives the app's own WebView2 window.
import { execFileSync, spawn } from 'node:child_process'
import { existsSync, mkdirSync, readdirSync, readFileSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { chromium } from 'playwright-core'
import { sendFromPage } from './send-page.mjs'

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

const powershell = (command) => {
  try {
    return execFileSync('powershell', ['-NoProfile', '-Command', command]).toString()
  } catch (e) {
    return String(e.message)
  }
}

/** One page that is all one link to another site. */
function linkPdf() {
  const text = 'BT /F 24 Tf 40 150 Td (A page that is one link) Tj ET'
  const objects = [
    '<</Type/Catalog/Pages 2 0 R>>',
    '<</Type/Pages/Kids[3 0 R]/Count 1>>',
    '<</Type/Page/Parent 2 0 R/MediaBox[0 0 400 300]/Contents 4 0 R/Resources<</Font<</F 5 0 R>>>>/Annots[6 0 R]>>',
    `<</Length ${text.length}>>stream\n${text}\nendstream`,
    '<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>',
    '<</Type/Annot/Subtype/Link/Rect[0 0 400 300]/A<</S/URI/URI(https://example.com/)>>>>',
  ]
  let pdf = '%PDF-1.4\n'
  const at = objects.map((o, i) => {
    const start = pdf.length
    pdf += `${i + 1} 0 obj${o}\nendobj\n`
    return `${String(start).padStart(10, '0')} 00000 n \n`
  })
  const xref = pdf.length
  pdf += `xref\n0 7\n0000000000 65535 f \n${at.join('')}trailer<</Size 7/Root 1 0 R>>\nstartxref\n${xref}\n%%EOF`
  return Buffer.from(pdf, 'latin1')
}

// YouTube helpers download, verify and start
const data = `${process.env.LOCALAPPDATA}\\SharD`
let got = true
try {
  execFileSync(exe, ['--get-media-tools'], { stdio: 'ignore' })
} catch {
  got = false
}
const toolLog = existsSync(`${data}\\logs\\shard.log`) ? readFileSync(`${data}\\logs\\shard.log`, 'utf8') : ''
// these runners share internet addresses, so GitHub sometimes answers 403 (its hourly limit)
if (!got && toolLog.includes('GitHub answered 403')) console.log("skip  getting the media tools: GitHub's hourly limit for this runner's address")
else {
  check('getting the media tools', got)
  for (const [tool, arg] of [['yt-dlp', '--version'], ['ffmpeg', '-version'], ['ffprobe', '-version'], ['deno', '--version']]) {
    let line = ''
    try {
      line = execFileSync(`${data}\\tools\\${tool}.exe`, [arg]).toString().split('\n')[0].slice(0, 60)
    } catch (e) {
      console.log(String(e.message).slice(0, 200))
    }
    check(`${tool} starts: ${line}`, line !== '')
  }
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
  const account = async (name, role = 'menuitem') => {
    await button('Account menu').click()
    await page.getByRole(role, { name }).click()
  }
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
  // the next address handed to the browser, which can take seconds to start
  let seen = 0
  const opened = async () => {
    await page.waitForFunction((n) => window.opened.length > n, seen)
    return page.evaluate((n) => window.opened[n], seen++)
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
  const botPage = (await opened()).url
  check(`the Bot page of the same application opens (${botPage})`, botPage.endsWith('/applications/123456789012345678/bot'))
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

  const users = `${process.env.LOCALAPPDATA}\\SharD\\users`
  const settings = readFileSync(`${users}\\${readdirSync(users)[0]}\\config.json`, 'utf8')
  check('Windows locks the bot token to this account', settings.includes('"dpapi:') && !settings.includes('token-for-the-walkthrough'))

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
  // a link inside somebody's PDF must not take the window to another site
  await button('Drive').click()
  await page.locator('input[type=file]').first().setInputFiles({ name: 'link.pdf', mimeType: 'application/pdf', buffer: linkPdf() })
  await page.getByText('link.pdf').first().waitFor()
  await sleep(3000) // its thumbnail
  await page.getByText('link.pdf').first().click()
  await page.locator('iframe[title="link.pdf"]').waitFor()
  await sleep(4000)
  await shot('pdf')
  await page.locator('iframe[title="link.pdf"]').click()
  await sleep(2000)
  const stayed = () => page.url().startsWith(origin) && page.frames().every((f) => !f.url().includes('example.com'))
  check('a link in a PDF does not load in the window', stayed())
  await page.evaluate(() => void (location.href = 'https://example.com/')).catch(() => {})
  await sleep(2000)
  check('the window never leaves SharD', stayed() && (await page.evaluate(() => !!window.pywebview?.api && !!document.querySelector('#root'))))
  await shot('still-shard')
  await page.reload()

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
  // a video gets small enough to send, and the file itself goes on the clipboard
  const ffmpeg = `${data}\\tools\\ffmpeg.exe`
  if (!existsSync(ffmpeg)) console.log('skip  shrinking a video: FFmpeg was not downloaded')
  else {
    const big = join(tmpdir(), 'Beach day.mp4')
    execFileSync(ffmpeg, ['-y', '-v', 'error', '-f', 'lavfi', '-i', 'testsrc2=s=1280x720:r=30:d=8', '-f', 'lavfi', '-i', 'sine=d=8', '-c:v', 'libx264', '-preset', 'ultrafast', '-crf', '8', '-pix_fmt', 'yuv420p', '-c:a', 'aac', '-metadata', 'title=SECRETplace', big])
    await button('New').click()
    await page.getByRole('menuitem', { name: 'Shrink videos' }).click()
    await page.getByText('Drop videos here').waitFor()
    await page.getByLabel('Videos from this computer').setInputFiles(big)
    await page.getByText('1280×720').waitFor({ timeout: 60_000 })
    await page.getByRole('textbox', { name: 'Size in MB' }).fill('3')
    await page.getByText(/^About .*MB/).waitFor()
    await shot('shrink')
    await button('Shrink to under 3 MB').click()
    await button('Copy file').waitFor({ timeout: 60_000 })
    await shot('shrunk')
    await button('Copy file').click()
    await page.getByText('Copied. Paste it').waitFor()
    const pasted = powershell('[Console]::OutputEncoding = [Text.Encoding]::UTF8; (Get-Clipboard -Format FileDropList).FullName').trim()
    check(`the smaller file is on the clipboard (${pasted.split('\\').pop()})`, pasted.endsWith('Beach day (3 MB).mp4') && existsSync(pasted))
    const small = existsSync(pasted) ? readFileSync(pasted) : Buffer.alloc(0)
    check(`it fits: ${readFileSync(big).length} to ${small.length} bytes`, small.length > 100_000 && small.length <= 3_000_000)
    const tries = await page.evaluate(async () => {
      const headers = { 'X-SharD-Token': sessionStorage.getItem('shard-token') }
      return (await (await fetch('/api/shrink', { headers })).json()).items[0].smaller.tries
    })
    check(`it fitted at the first try (${tries})`, tries === 1)
    check('its tags are gone', !small.includes('SECRETplace'))
    await button('Add to SharD').click()
    await button('Added to SharD').waitFor()
    await button('Drive').click()
    await page.getByText('Beach day (3 MB).mp4').first().waitFor()
    await page.getByText('Beach day (3 MB).mp4').first().click({ button: 'right' })
    await page.getByRole('menuitem', { name: 'Shrink video…' }).click()
    await page.getByText('Beach day (3 MB).mp4').first().waitFor()
    check('a video in SharD can be shrunk from its menu', true)
    await button('Remove Beach day.mp4 from the list').click()
    await page.getByText('Beach day.mp4').waitFor({ state: 'detached' })
    check('off the list, its copy is deleted', !existsSync(pasted))
  }
  // QuickSharDs is switched off for now: no screen shows it
  await button('Sharing').click()
  await page.getByRole('heading', { name: 'Open a share link' }).waitFor()
  check('QuickSharDs stays hidden', !/QuickSharDs|Receive files/i.test(await page.locator('body').innerText()))
  await shot('sharing')
  // its link, made without the screens, brings in files from someone else
  const receive = (method, path = '', body = undefined) =>
    page.evaluate(async ([method, path, body]) => {
      const headers = { 'X-SharD-Token': sessionStorage.getItem('shard-token'), 'Content-Type': 'application/json' }
      const r = await fetch(`/api/receive${path}`, { method, headers, body: body && JSON.stringify(body) })
      if (!r.ok) throw new Error(`${path} ${r.status} ${await r.text()}`)
      return method === 'DELETE' ? null : r.json()
    }, [method, path, body])
  const { id: linkId, link } = await receive('POST', '', { title: 'Goa trip photos', days: 7, password: 'sunny beach', max_bytes: 0 })
  // Microsoft's harmless sample that every antivirus must flag, in two halves so none reacts to this file
  const sample = join(tmpdir(), 'holiday photos.bat')
  writeFileSync(sample, ['AMSI Test Sample: 7e72c3ce-861b-4339-', '8740-0ac1484c1386'].join(''))
  const title = await sendFromPage({
    browser: 'msedge', discord, link, password: 'sunny beach', from: 'Priya', files: ['installer/macos/icon.png', 'README.md', sample],
    shot: `${shots}/${String(++n).padStart(2, '0')}-send-page.jpg`,
  })
  check(`the page says who gets the files (${title})`, title === 'Send files to Nelly')
  const got = await receive('POST', '/check')
  check('3 files came in', got.links[0].count === 3)
  await page.reload() // the screens don't watch for these files while it is off
  await button('Drive').click()
  await page.getByText('Goa trip photos').first().click({ button: 'right' })
  await page.getByRole('menuitem', { name: 'Share link' }).waitFor()
  check('nor does the folder menu', (await page.getByRole('menuitem', { name: /Receive/ }).count()) === 0)
  await page.getByRole('menuitem', { name: 'Open' }).click()
  await page.getByText('icon.png').first().waitFor()
  await page.getByText('Shard by: Priya').first().waitFor()
  await shot('shard-by')
  // a program from someone else: SharD warns, the person decides
  await page.getByText('holiday photos.bat').first().click({ button: 'right' })
  await page.getByRole('menuitem', { name: 'Download' }).click()
  await page.getByRole('dialog').getByRole('button', { name: 'Download anyway' }).waitFor()
  check('a program from someone else is warned about', true)
  await shot('risky-download')
  await page.getByRole('dialog').getByRole('button', { name: 'Cancel' }).click()
  // past the warning (the Save dialog is Windows' own, so this names the place itself)
  const saved = join(tmpdir(), 'saved holiday photos.bat')
  await page.evaluate(async (dest) => {
    const headers = { 'X-SharD-Token': sessionStorage.getItem('shard-token'), 'Content-Type': 'application/json' }
    const file = (await (await fetch('/api/files', { headers })).json()).find((f) => f.name === 'holiday photos.bat')
    await fetch('/api/desktop/download', { method: 'POST', headers, body: JSON.stringify({ file_id: file.id, dest }) })
  }, saved)
  await page.reload()
  await page.getByRole('button', { name: /^Transfers/ }).first().click()
  await button('Keep holiday photos.bat anyway').waitFor()
  check('the antivirus flags it and it is not in the folder yet', !existsSync(saved))
  await shot('flagged')
  await button('Keep holiday photos.bat anyway').click()
  await page.getByRole('dialog').getByRole('button', { name: 'Keep anyway' }).click()
  await page.getByText('Saved to').first().waitFor()
  check('the person can keep it', existsSync(saved))
  check('it is marked as coming from the internet', readFileSync(`${saved}:Zone.Identifier`, 'utf8').includes('ZoneId=3'))
  await receive('DELETE', `/${linkId}`)
  check('files sent through a link arrive', true)

  // everything chosen during setup can be changed in Settings
  await account('Settings')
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
  await button('Close').last().click() // the first one closes the window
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
  // the look: Monochrome to start with, and the old light and dark looks move over
  const look = () => page.evaluate(() => document.documentElement.dataset.theme)
  check('starts in Monochrome', (await look()) === 'mono')
  for (const [old, now] of [['light', 'whitespace'], ['dark', 'mono'], ['luna', 'luna']]) {
    await page.evaluate((t) => localStorage.setItem('shard-theme', t), old)
    await page.reload()
    await button('Account menu').waitFor()
    check(`"${old}" opens as ${now}`, (await look()) === now)
    await shot(`look-${now}`)
  }
  await account('Whitespace', 'menuitemradio')
  check('Whitespace can be picked', (await look()) === 'whitespace')
  await account('Settings')
  await page.getByRole('radio', { name: /^Classic/ }).click()
  await page.getByRole('menuitem', { name: 'Go' }).click()
  await page.getByRole('menuitemradio', { name: 'Photos' }).click()
  await page.getByRole('tab', { name: 'Duplicates' }).waitFor()
  check('the Go menu opens a page', true)
  await shot('classic')
  await account('Monochrome', 'menuitemradio')
  await button('New').click()
  await shot('new-menu')
  await page.getByRole('menuitem', { name: 'New folder' }).click()
  await page.getByRole('dialog', { name: 'New folder' }).waitFor()
  check('New makes a folder', true)
  await page.keyboard.press('Escape')
  check('no browser pop-ups', popups === 0)
  const menu = await page.evaluate(() => document.body.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true })))
  check('no browser right-click menu', menu === false)
} catch (e) {
  check(e.message, false)
  console.log(await page?.locator('body').innerText().catch(() => ''))
  await page?.screenshot({ path: `${shots}/failed.jpg`, type: 'jpeg', quality: 80 }).catch(() => {})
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
