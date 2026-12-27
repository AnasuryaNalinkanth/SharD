// Install SharD on a running Android emulator (or a phone kept for testing) and
// use it the way a person would, against the stand-in for Discord:
//   node installer/try/android.mjs dist/SharD-Android-debug.apk <folder for screenshots>
// Needs adb and playwright-core, which looks inside the debug build's web view.
// It removes SharD and its data first, so it only runs on GitHub's runners
// unless SHARD_TRY=1 says that is fine.
import { execFileSync, spawn } from 'node:child_process'
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { _android } from 'playwright-core'
import { judge, shrinkInPage } from './shrink-page.mjs'

if (process.env.GITHUB_ACTIONS !== 'true' && process.env.SHARD_TRY !== '1') throw new Error('This erases SharD on the connected device. Set SHARD_TRY=1 to go on')
const [apk, shots] = process.argv.slice(2).map((p) => resolve(p))
mkdirSync(shots, { recursive: true })
const pkg = 'io.github.anasuryanalinkanth.shard'
const origin = 'http://127.0.0.1:53134'
const discord = 'http://127.0.0.1:9911'
const sleep = (ms) => new Promise((r) => setTimeout(r, ms))
const adb = (...args) => execFileSync('adb', args, { maxBuffer: 1 << 28 })
const sh = (command) => adb('shell', command).toString()
const check = (what, ok) => {
  console.log(`${ok ? 'ok   ' : 'FAIL '} ${what}`)
  if (!ok) process.exitCode = 1
}
const until = async (what, test, seconds = 20) => {
  for (let i = 0; i < seconds * 2; i++) {
    if (await test()) return check(what, true)
    await sleep(500)
  }
  check(what, false)
}
let n = 0
/** the real screen, bars included */
const shot = async (name) => {
  await sleep(700)
  writeFileSync(`${shots}/${String(++n).padStart(2, '0')}-${name}.png`, adb('exec-out', 'screencap', '-p'))
}
/** where something with this text is on the screen, from Android's own view of it */
const find = async (text, seconds = 15) => {
  for (let i = 0; i < seconds; i++) {
    let xml = ''
    try {
      xml = adb('exec-out', 'uiautomator', 'dump', '/dev/tty').toString()
    } catch {
      // the screen was still moving
    }
    for (const node of xml.match(/<node [^>]*>/g) ?? []) {
      if (!node.includes(`text="${text}"`) && !node.includes(`content-desc="${text}"`)) continue
      const [, a, b, c, d] = node.match(/bounds="\[(\d+),(\d+)\]\[(\d+),(\d+)\]"/).map(Number)
      return [(a + c) >> 1, (b + d) >> 1]
    }
    await sleep(1000)
  }
  throw new Error(`"${text}" isn't on the screen`)
}
const service = () => sh(`dumpsys activity services ${pkg}`)
const start = () => sh(`am start -W -n ${pkg}/.MainActivity --es discord ${discord}/api/v10`)

/** a silent recording, so there is something to play */
const wav = (seconds) => {
  const size = 8000 * seconds
  const b = Buffer.alloc(44 + size, 128)
  b.write('RIFF', 0)
  b.writeUInt32LE(36 + size, 4)
  b.write('WAVEfmt ', 8)
  b.writeUInt32LE(16, 16)
  b.writeUInt16LE(1, 20)
  b.writeUInt16LE(1, 22)
  b.writeUInt32LE(8000, 24)
  b.writeUInt32LE(8000, 28)
  b.writeUInt16LE(1, 32)
  b.writeUInt16LE(8, 34)
  b.write('data', 36)
  b.writeUInt32LE(size, 40)
  return b
}
const pdf = Buffer.from(`%PDF-1.4
1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj
2 0 obj<</Type/Pages/Kids[3 0 R]/Count 1>>endobj
3 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 300 400]/Contents 4 0 R/Resources<</Font<</F 5 0 R>>>>>>endobj
4 0 obj<</Length 41>>stream
BT /F 30 Tf 40 200 Td (Hello SharD) Tj ET
endstream endobj
5 0 obj<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>endobj
trailer<</Root 1 0 R>>`)

/** one thing going wrong doesn't keep the rest from being tried */
const part = async (name, steps) => {
  try {
    await steps()
  } catch (e) {
    check(`${name}: ${e.message}`, false)
    await shot(`failed-${name.replaceAll(' ', '-')}`)
    sh(`am force-stop ${pkg}`)
    start()
    page = await open()
    await page.locator('main').waitFor()
  }
}

const fake = spawn(process.execPath, ['installer/try/fake-discord.cjs', '9911'], { stdio: 'inherit' })
let page, device, open
try {
  try {
    adb('uninstall', pkg)
  } catch {
    // it wasn't installed
  }
  adb('install', apk)
  adb('reverse', 'tcp:9911', 'tcp:9911')
  adb('forward', 'tcp:53134', 'tcp:53134') // the browser on the phone, coming back from Discord
  adb('push', 'installer/macos/icon.png', '/sdcard/Download/picture.png')
  // the picker lists what Android has indexed, which can take longer than this try-out
  sh('content call --uri content://media --method scan_volume --arg external_primary')
  sh('logcat -c')
  start()

  device = (await _android.devices())[0]
  open = async () => {
    for (let i = 0; ; i++) {
      try {
        const p = await (await device.webView({ pkg })).page()
        await p.evaluate(() => document.readyState)
        p.setDefaultTimeout(30_000)
        p.on('pageerror', (e) => check(`no script errors (${e.message})`, false))
        return p
      } catch (e) {
        if (i === 20) throw e
        await sleep(1000) // still the page of the app that was just closed
      }
    }
  }
  page = await open()
  const button = (name) => page.getByRole('button', { name, exact: true })
  const go = async (view) => {
    await button('Menu').click()
    await page.locator('aside nav').getByRole('button', { name: view }).click()
  }

  await page.getByText('Welcome to SharD').waitFor()
  await shot('discord-application')
  await page.getByLabel('Discord application ID').fill('123456789012345678')
  await button('Save').click()
  await button('Sign in with Discord').waitFor()
  await shot('sign-in')
  const signIn = page.waitForResponse((r) => r.url().endsWith('/api/auth/start')).then((r) => r.json())
  await button('Sign in with Discord').click()
  const { url } = await signIn
  await until('SharD stays awake while the browser is open', () => service().includes('isForeground=true'))
  check('another app is in front', !sh('dumpsys activity activities | grep -i ResumedActivity').includes(pkg))
  await sleep(15_000) // long enough for Android to freeze an app it thinks is idle
  await shot('browser')
  const back = await fetch(`${origin}/auth/callback?code=c&state=${encodeURIComponent(new URL(url).searchParams.get('state'))}`)
  check('the browser is told there is one more step', (await back.text()).includes('connect your storage'))
  start()

  await page.getByText("let's connect your storage").waitFor()
  await shot('connect-storage')
  await button('I have a server').click()
  await page.getByLabel('Bot token').fill('GOOD.token-for-the-walkthrough-000')
  await button('Check').click()
  await button('Add the bot to my server').click()
  await sleep(2000)
  await fetch(`${discord}/__join`, { method: 'POST' })
  start()
  await page.getByRole('heading', { name: 'Save your recovery key' }).waitFor()
  await shot('recovery-key')
  await button('Show my recovery key').click()
  await button('I saved it, open SharD').click()
  await page.getByText('Your Drive is empty').waitFor()

  await part('file picker', async () => {
    console.log(sh('ls -l /sdcard/Download'))
    // a file chosen in Android's own picker
    await button('New').click()
    await page.getByRole('menuitem', { name: 'Upload files' }).click()
    await sleep(3000)
    await shot('file-picker')
    // "Recent" can miss a file that was only just copied to the phone; Downloads shows the folder itself
    sh(`input tap ${(await find('Show roots')).join(' ')}`)
    await sleep(5000) // the list fills in bit by bit
    await shot('file-picker-places')
    sh(`input tap ${(await find('Downloads')).join(' ')}`)
    await sleep(3000)
    await shot('file-picker-downloads')
    sh(`input tap ${(await find('picture.png')).join(' ')}`)
    await page.getByText('picture.png').first().waitFor()
    check('a picture from the phone is in Drive', true)
    if (sh('dumpsys activity activities | grep -i ResumedActivity').includes('permission')) sh(`input tap ${(await find('Allow')).join(' ')}`)
  })
  await part('uploads', async () => {
    await page.locator('input[type=file]').first().setInputFiles([
      { name: 'song one.wav', mimeType: 'audio/wav', buffer: wav(60) },
      { name: 'song two.wav', mimeType: 'audio/wav', buffer: wav(60) },
      { name: 'paper.pdf', mimeType: 'application/pdf', buffer: pdf },
      { name: 'notes.txt', mimeType: 'text/plain', buffer: Buffer.from('hello from the phone') },
    ])
    await page.getByText('notes.txt').first().waitFor()
    await page.waitForFunction(() => document.querySelectorAll('main img').length >= 2)
    await shot('drive')
  })
  await part('menu and download', async () => {
    // touching and holding opens the menu; Download goes to Downloads/SharD
    const [x, y] = await find('notes.txt')
    sh(`input swipe ${x} ${y - 60} ${x} ${y - 60} 900`)
    await page.getByRole('menuitem', { name: 'Download' }).waitFor()
    await shot('menu')
    await page.getByRole('menuitem', { name: 'Download' }).click()
    await page.getByText('Saved a verified copy to Downloads/SharD/notes.txt').waitFor()
    check('the saved copy is the same', sh('cat /sdcard/Download/SharD/notes.txt') === 'hello from the phone')
  })
  await part('viewer and other apps', async () => {
    await page.getByText('paper.pdf').first().click()
    await page.locator('[role=img] canvas').first().waitFor()
    await shot('pdf')
    sh('input keyevent BACK')
    await page.getByRole('dialog').waitFor({ state: 'detached' })
    check('Back closes the viewer', true)
    await page.getByText('picture.png').first().click()
    await page.waitForFunction(() => [...document.querySelectorAll('[role=dialog] img')].some((i) => i.naturalWidth > 0 && !i.className.includes('invisible')))
    await shot('picture')
    sh('input keyevent BACK')
    await page.getByRole('dialog').waitFor({ state: 'detached' })
    const openElsewhere = (name) =>
      page.evaluate(async (name) => {
        const token = sessionStorage.getItem('shard-token')
        const files = await (await fetch('/api/files', { headers: { 'X-SharD-Token': token } })).json()
        return window.pywebview.api.open_in_app(files.find((f) => f.name === name).id)
      }, name)
    await page.locator('input[type=file]').first().setInputFiles([{ name: 'game.apk', mimeType: 'application/vnd.android.package-archive', buffer: Buffer.from('PK not really an app') }])
    await page.getByText('game.apk').first().waitFor()
    check('SharD never starts installing an app', !(await openElsewhere('game.apk')).ok)
    const opened = await openElsewhere('picture.png')
    await sleep(2500)
    await shot('opened-in-another-app')
    check(`a picture opens in another app (${opened.error ?? 'opened'})`, opened.ok)
    start()
  })
  await part('shrinking videos', async () => {
    const [clip, hdr, long] = ['sideways.mp4', 'hdr.mov', 'longer.mp4'].map((f) => readFileSync(`installer/try/${f}`))
    judge(await page.evaluate(shrinkInPage(clip.toString('base64'), hdr.toString('base64'), long.toString('base64'))), check)
    // the same through the page
    await button('New').click()
    await page.getByRole('menuitem', { name: 'Shrink videos' }).click()
    await button('Choose from this phone').waitFor()
    await page.getByLabel('Videos from this computer').setInputFiles([{ name: 'party.mp4', mimeType: 'video/mp4', buffer: clip }])
    await page.getByText('720×1280').waitFor({ timeout: 60_000 })
    const wide = await page.evaluate(() => [...document.querySelectorAll('main, main *')].find((e) => e.getClientRects().length && e.getBoundingClientRect().right > innerWidth + 1)?.outerHTML.slice(0, 120))
    check(`the page fits the screen${wide ? `: ${wide}` : ''}`, !wide)
    await page.getByRole('textbox', { name: 'Size in MB' }).fill('0.1')
    await button('Shrink to under 0.1 MB').click()
    await button('Share…').waitFor({ timeout: 120_000 })
    await shot('shrunk')
    await button('Save…').click()
    await page.getByText('Saved to Downloads/SharD/party (0.1 MB).mp4').waitFor()
    const size = Number(sh("stat -c %s '/sdcard/Download/SharD/party (0.1 MB).mp4'"))
    check(`the smaller video is in Downloads (${size} bytes)`, size > 20_000 && size <= 100_000)
    await button('Share…').click()
    await until('Android offers apps to send it to', () => /ChooserActivity|ResolverActivity/.test(sh('dumpsys activity activities | grep -i ResumedActivity')))
    await shot('send')
    sh('input keyevent BACK')
    start()
  })
  await part('music', async () => {
    // music goes on, with its buttons, after leaving SharD
    await go('Music')
    await page.getByText('song one').first().click()
    await page.waitForFunction(() => document.querySelector('button[aria-label=Pause]'))
    await shot('music')
    sh('input keyevent HOME')
    await sleep(8000)
    check('music keeps SharD awake', service().includes('isForeground=true'))
    const playing = () => /state=PlaybackState \{state=(PLAYING\()?3/.test(sh('dumpsys media_session'))
    await until('Android knows music is playing', playing)
    sh('cmd statusbar expand-notifications')
    await shot('notification')
    sh('cmd statusbar collapse')
    sh('cmd media_session dispatch pause')
    await until('the headset or lock screen can pause it', () => page.evaluate(() => navigator.mediaSession?.playbackState !== 'playing' && !!document.querySelector('button[aria-label=Play]')))
    start()
  })
  await part('YouTube import', async () => {
    // a computer would do it; here none is on
    await button('New').click()
    await page.getByRole('menuitem', { name: 'Import from YouTube' }).click()
    await page.getByLabel('YouTube link').fill('https://youtu.be/dQw4w9WgXcQ')
    await button('Import').click()
    await page.getByText('Needs one of your computers to be on').waitFor({ timeout: 60_000 })
    await shot('youtube-import')
    check('the import page fits the screen', await page.evaluate(() => [...document.querySelectorAll('main, main *')].every((e) => e.getBoundingClientRect().right <= innerWidth + 1)))
    await button('Cancel import').click()
    await page.getByText('Cancelled').waitFor()
    check('a YouTube import asks for a computer, and can be cancelled', true)
    await go('Drive')
  })
  await part('settings', async () => {
    await button('Menu').click()
    await button('Account menu').click()
    await page.getByRole('menuitem', { name: 'Settings' }).click()
    await page.getByRole('heading', { name: 'Direct transfers' }).waitFor()
    await shot('settings')
    sh('input keyevent BACK')
    await page.getByText('notes.txt').first().waitFor()
    check('Back goes to Drive', true)
  })
  await part('restart', async () => {
    sh(`am force-stop ${pkg}`)
    start()
    page = await open()
    await page.getByText('notes.txt').first().waitFor()
    check('signed in with the same files after a restart', true)
    sh('settings put system accelerometer_rotation 0; settings put system user_rotation 1')
    await sleep(1500)
    await shot('sideways')
    sh('settings put system user_rotation 0')
  })
} catch (e) {
  check(e.message, false)
  await shot('failed')
}
if (process.exitCode) {
  console.log(sh(`run-as ${pkg} tail -n 40 files/SharD/logs/shard.log`))
  console.log(sh("logcat -d -v brief | grep -E 'AndroidRuntime|SharD|F/DEBUG|F/libc|E/chromium' | tail -n 150"))
}
fake.kill()
process.exit()
