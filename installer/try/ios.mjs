// Use SharD in Apple's simulator the way a person would, against the stand-in
// for Discord (needs a Mac with Xcode):
//   ./build-ios.sh --simulator
//   node installer/try/ios.mjs dist/ios-simulator/SharD.app <folder for screenshots>
// The simulator's build asks this script, on port 9912, what to run in its page
// (followTheWalkthrough in ios/SharD.swift). The simulator shares this Mac's
// 127.0.0.1, so SharD's server can be reached from here too.
import { execFileSync, spawn } from 'node:child_process'
import { mkdirSync, readFileSync, readdirSync } from 'node:fs'
import { createServer } from 'node:http'
import { resolve } from 'node:path'
import { judge, shrinkInPage } from './shrink-page.mjs'

const [app, shots] = process.argv.slice(2).map((p) => resolve(p))
mkdirSync(shots, { recursive: true })
const id = 'io.github.anasuryanalinkanth.shard'
const origin = 'http://127.0.0.1:53134'
const discord = 'http://127.0.0.1:9911'
const sleep = (ms) => new Promise((r) => setTimeout(r, ms))
const simctl = (...args) => execFileSync('xcrun', ['simctl', ...args], { maxBuffer: 1 << 26, env: { ...process.env, SIMCTL_CHILD_SHARD_DISCORD_API: `${discord}/api/v10` } }).toString()
const check = (what, ok) => {
  console.log(`${ok ? 'ok   ' : 'FAIL '} ${what}`)
  if (!ok) process.exitCode = 1
}

// a phone of its own, so nothing on this Mac's other simulators is touched
const all = JSON.parse(simctl('list', '-j', 'runtimes', 'devicetypes'))
const runtime = all.runtimes.filter((r) => r.isAvailable && r.platform === 'iOS').at(-1)
const kind = runtime.supportedDeviceTypes.filter((d) => /^iPhone \d+$/.test(d.name)).sort((a, b) => a.name.localeCompare(b.name, 'en', { numeric: true })).at(-1)
const phone = simctl('create', 'SharD try-out', kind.identifier, runtime.identifier).trim()
console.log(`${kind.name}, ${runtime.name}`)
let n = 0
const shot = async (name) => {
  await sleep(900)
  simctl('io', phone, 'screenshot', `${shots}/${String(++n).padStart(2, '0')}-${name}.png`)
}

// --- running things in the page ---
const helpers = `
const wait = (ms) => new Promise((r) => setTimeout(r, ms))
const until = async (what, find, seconds = 20) => {
  for (let i = 0; i < seconds * 5; i++) { const found = await find(); if (found) return found; await wait(200) }
  throw new Error('gave up waiting for ' + what)
}
const shown = (e) => e.getClientRects().length > 0
const named = (e) => (e.getAttribute('aria-label') ?? e.textContent).trim()
const button = (name, inside = 'body') => until('button ' + name, () => [...document.querySelectorAll(inside + ' :is(button, [role=menuitem])')].find((e) => shown(e) && !e.disabled && named(e) === name))
const press = async (name, inside) => { (await button(name, inside)).click(); await wait(300) }
const text = (t, seconds) => until(t, () => document.body.innerText.includes(t), seconds)
const smallest = (t) => until(t, () => [...document.querySelectorAll('body *')].filter((e) => shown(e) && e.textContent.trim() === t).at(-1))
const fill = async (label, value) => {
  const input = await until('field ' + label, () => [...document.querySelectorAll('input')].find((e) => shown(e) && (e.getAttribute('aria-label') === label || [...(e.labels ?? [])].some((l) => l.textContent.includes(label)))))
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(input, value)
  input.dispatchEvent(new Event('input', { bubbles: true }))
  await wait(200)
}
const touch = (type, target, x, y) => {
  const e = new Event(type, { bubbles: true, cancelable: true })
  Object.defineProperty(e, 'touches', { value: type === 'touchend' ? [] : [{ clientX: x, clientY: y }] })
  target.dispatchEvent(e)
}
const files = async () => (await fetch('/api/files', { headers: { 'X-SharD-Token': sessionStorage.getItem('shard-token') } })).json()
;`
let waiting = null // the request of an app that waits for a step
let step = null // what the page should do now: { id, text, done }
let steps = 0
const give = () => {
  if (!waiting || !step) return
  waiting.writeHead(200, { 'x-step': String(step.id) })
  waiting.end(step.text)
  waiting = null
}
const guide = createServer((req, res) => {
  let body = ''
  req.on('data', (d) => (body += d))
  req.on('end', () => {
    // Any other answer is an old one sent again, or a freshly opened app: the
    // step got lost on the way, so it is given again
    const answer = JSON.parse(body)
    if (step && answer.step === String(step.id)) {
      step.done(answer)
      step = null
    }
    waiting = res
    res.on('close', () => waiting === res && (waiting = null))
    give()
  })
}).listen(9912, '127.0.0.1')
const run = async (text, seconds = 60) => {
  const { value, error } = await new Promise((done) => {
    const mine = { id: ++steps, text: helpers + text, done }
    step = mine
    give()
    setTimeout(() => {
      if (step === mine) step = null
      done({ error: 'no answer from the page' })
    }, seconds * 1000).unref()
  })
  if (error) throw new Error(error)
  return value
}
const launch = async () => {
  simctl('launch', '--terminate-running-process', phone, id)
  await sleep(500) // notice that the old one hung up
}

const wav = (seconds) => `(() => {
  const size = 8000 * ${seconds}, b = new DataView(new ArrayBuffer(44 + size))
  const s = (at, t) => [...t].forEach((c, i) => b.setUint8(at + i, c.charCodeAt(0)))
  s(0, 'RIFF'); b.setUint32(4, 36 + size, true); s(8, 'WAVEfmt '); b.setUint32(16, 16, true); b.setUint16(20, 1, true); b.setUint16(22, 1, true)
  b.setUint32(24, 8000, true); b.setUint32(28, 8000, true); b.setUint16(32, 1, true); b.setUint16(34, 8, true); s(36, 'data'); b.setUint32(40, size, true)
  new Uint8Array(b.buffer).fill(128, 44)
  return b.buffer
})()`
const pdf = `%PDF-1.4
1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj
2 0 obj<</Type/Pages/Kids[3 0 R]/Count 1>>endobj
3 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 300 400]/Contents 4 0 R/Resources<</Font<</F 5 0 R>>>>>>endobj
4 0 obj<</Length 41>>stream
BT /F 30 Tf 40 200 Td (Hello SharD) Tj ET
endstream endobj
5 0 obj<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>endobj
trailer<</Root 1 0 R>>`
const picture = readFileSync('ios/icon.png').toString('base64')

/** one thing going wrong doesn't keep the rest from being tried */
const part = async (name, steps) => {
  try {
    await steps()
  } catch (e) {
    check(`${name}: ${e.message}`, false)
    await shot(`failed-${name.replaceAll(' ', '-')}`)
    await launch()
  }
}

const fake = spawn(process.execPath, ['installer/try/fake-discord.cjs', '9911'], { stdio: 'inherit' })
try {
  simctl('boot', phone)
  simctl('bootstatus', phone, '-b')
  simctl('install', phone, app)
  await launch()

  await run(`await text('Welcome to SharD', 60)`, 180)
  await shot('discord-application')
  const state = await run(`
    await fill('Discord application ID', '123456789012345678')
    await press('Save')
    await button('Sign in with Discord')
    const real = window.fetch
    let url = ''
    window.fetch = async (...a) => { const r = await real(...a); if (String(a[0]).endsWith('/api/auth/start')) url = (await r.clone().json()).url; return r }
    await press('Sign in with Discord')
    await until('the sign-in address', () => url)
    window.fetch = real
    return new URL(url).searchParams.get('state')`)
  await sleep(5000)
  await shot('browser')
  const back = await fetch(`${origin}/auth/callback?code=c&state=${encodeURIComponent(state)}`)
  check('the browser is told there is one more step', (await back.text()).includes('connect your storage'))
  await run(`await text("let's connect your storage")`)
  await sleep(2000)
  await shot('browser-closed-by-itself')
  await run(`
    await press('I have a server')
    await fill('Bot token', 'GOOD.token-for-the-walkthrough-000')
    await press('Check')
    await button('Add the bot to my server')`)
  await shot('connect-storage')
  await fetch(`${discord}/__join`, { method: 'POST' })
  await run(`await press('Add the bot to my server'); await text('Save your recovery key', 40)`)
  await shot('recovery-key')
  await run(`
    await press('Show my recovery key')
    await press('I saved it, open SharD')
    await text('Your Drive is empty')`)
  await launch() // the browser with Discord's page is still on top; a person presses Done
  await run(`await text('Your Drive is empty', 40)`)

  await part('uploads', async () => {
    await run(`
      const put = new DataTransfer()
      put.items.add(new File([Uint8Array.from(atob('${picture}'), (c) => c.charCodeAt(0))], 'picture.png', { type: 'image/png' }))
      put.items.add(new File([${wav(60)}], 'song one.wav', { type: 'audio/wav' }))
      put.items.add(new File([${wav(60)}], 'song two.wav', { type: 'audio/wav' }))
      put.items.add(new File([${JSON.stringify(pdf)}], 'paper.pdf', { type: 'application/pdf' }))
      put.items.add(new File(['PK not really an app'], 'game.ipa'))
      put.items.add(new File(['hello from the phone'], 'notes.txt', { type: 'text/plain' }))
      const input = document.querySelector('input[type=file]')
      input.files = put.files
      input.dispatchEvent(new Event('change', { bubbles: true }))
      await until('six files', async () => (await files()).length === 6, 40)
      await until('previews', () => document.querySelectorAll('main img').length >= 2)`)
    check('files from the phone are in Drive', true)
    await shot('drive')
  })
  await part('menu and download', async () => {
    // touching and holding opens the menu; Download goes to SharD's folder in Files
    await run(`
      const tile = await smallest('notes.txt')
      tile.scrollIntoView({ block: 'center' })
      const at = tile.getBoundingClientRect()
      touch('touchstart', tile, at.x + 5, at.y + 5)
      await until('the menu', () => document.querySelector('[role=menu]'), 3)
      touch('touchend', tile)`)
    await shot('menu')
    await run(`await press('Download', '[role=menu]'); await text('Saved a verified copy to SharD in your Files app: notes.txt')`)
    const documents = `${simctl('get_app_container', phone, id, 'data').trim()}/Documents`
    check('the saved copy is the same', readFileSync(`${documents}/notes.txt`, 'utf8') === 'hello from the phone')
    check("SharD's own files aren't in the Files app", readdirSync(documents).every((f) => f === 'notes.txt'))
  })
  await part('viewer', async () => {
    await run(`(await smallest('paper.pdf')).click(); await until('the pages', () => document.querySelector('[role=img] canvas'))`)
    await shot('pdf')
    await run(`
      if (!window.__shardBack()) throw new Error('swiping back did nothing')
      await until('the viewer to close', () => !document.querySelector('[role=dialog]'))
      ;(await smallest('picture.png')).click()
      await until('the picture', () => [...document.querySelectorAll('[role=dialog] img')].some((i) => i.naturalWidth > 0 && !i.className.includes('invisible')))
      await wait(3000)
      if (!document.querySelector('[role=dialog] img')) throw new Error('the picture closed by itself')`)
    await shot('picture')
  })
  await part('other apps', async () => {
    const opened = await run(`
      await text('notes.txt', 40)
      window.__shardBack()
      const all = await files()
      const open = (name) => window.pywebview.api.open_in_app(all.find((f) => f.name === name).id)
      return { app: (await open('game.ipa')).ok, picture: (await open('picture.png')).ok }`)
    check('SharD never starts installing an app', opened.app === false)
    check('a picture can go to other apps', opened.picture === true)
    await sleep(3000)
    await shot('share-sheet')
  })
  await part('shrinking videos', async () => {
    const [clip, hdr, long] = ['sideways.mp4', 'hdr.mov', 'longer.mp4'].map((f) => readFileSync(`installer/try/${f}`).toString('base64'))
    const out = await run(`return await ${shrinkInPage(clip, hdr, long)}`, 400)
    judge(out, check)
    check('HDR becomes a normal video', out.hdr.state === 'done')
    // the same through the page
    await run(`
      await press('New'); await press('Shrink videos', '[role=menu]')
      await button('Choose from this phone')
      const put = new DataTransfer()
      put.items.add(new File([Uint8Array.from(atob('${clip}'), (c) => c.charCodeAt(0))], 'party.mp4', { type: 'video/mp4' }))
      const input = document.querySelector('input[aria-label="Videos from this computer"]')
      input.files = put.files
      input.dispatchEvent(new Event('change', { bubbles: true }))
      await text('720×1280', 60)
      const wide = [...document.querySelectorAll('main, main *')].find((e) => shown(e) && e.getBoundingClientRect().right > innerWidth + 1)
      if (wide) throw new Error('wider than the screen: ' + wide.outerHTML.slice(0, 120))
      await fill('Size in MB', '0.1')
      await press('Shrink to under 0.1 MB')
      await button('Share…')`, 200)
    await shot('shrunk')
    await run(`await press('Save…'); await text('Saved to SharD in your Files app: party')`)
    const documents = `${simctl('get_app_container', phone, id, 'data').trim()}/Documents`
    check('the smaller video is in the Files app', readdirSync(documents).includes('party (0.1 MB).mp4'))
    await run(`await press('Share…'); await wait(2500)`)
    await shot('send')
  })
  await part('restart', async () => {
    await launch()
    await run(`await text('notes.txt', 40)`)
    check('signed in with the same files after a restart', true)
  })
  await part('music and pauses', async () => {
    await run(`
      await press('Menu')
      await press('Music', 'aside')
      await press('Play')
      await until('music', () => document.querySelector('button[aria-label=Pause]'))`)
    await shot('music')
    const pid = simctl('spawn', phone, 'launchctl', 'list').split('\n').find((l) => l.includes(id))?.split(/\s+/)[0]
    // another app in front: music goes on. (The simulator is more generous than a phone.)
    simctl('launch', phone, 'com.apple.Preferences')
    await sleep(8000)
    check('music goes on behind another app', await run(`return !!document.querySelector('button[aria-label=Pause]')`))
    simctl('launch', phone, id)
    await run(`await press('Pause')`)
    simctl('launch', phone, 'com.apple.Preferences')
    await sleep(30_000)
    simctl('launch', phone, id)
    await run(`await press('Menu'); await press('Drive', 'aside'); await text('notes.txt'); if ((await files()).length !== 6) throw new Error('files are missing')`)
    check('SharD answers again after a pause', pid === simctl('spawn', phone, 'launchctl', 'list').split('\n').find((l) => l.includes(id))?.split(/\s+/)[0])
  })
  await part('YouTube import', async () => {
    // a computer would do it; here none is on
    await run(`
      await press('New'); await press('Import from YouTube', '[role=menu]')
      await fill('YouTube link', 'https://youtu.be/dQw4w9WgXcQ')
      await press('Import')
      await text('Needs one of your computers to be on', 55)
      const wide = [...document.querySelectorAll('main, main *')].find((e) => shown(e) && e.getBoundingClientRect().right > innerWidth + 1)
      if (wide) throw new Error('wider than the screen: ' + wide.outerHTML.slice(0, 120))`)
    await shot('youtube-import')
    await run(`await press('Cancel import'); await text('Cancelled'); await press('Menu'); await press('Drive', 'aside')`)
    check('a YouTube import asks for a computer, and can be cancelled', true)
  })
  await part('settings', async () => {
    await run(`await press('Menu'); await press('Account menu'); await press('Settings', '[role=menu]'); await text('Direct transfers')`)
    await shot('settings')
  })
  await part('themes', async () => {
    await run(`localStorage.setItem('shard-theme', 'whitespace'); setTimeout(() => location.reload(), 100)`)
    await sleep(1000)
    await run(`await text('notes.txt', 40)`)
    await shot('whitespace')
  })
} catch (e) {
  check(e.message, false)
  await shot('failed')
}
if (process.exitCode) {
  try {
    console.log(readFileSync(`${simctl('get_app_container', phone, id, 'data').trim()}/Library/Application Support/SharD/logs/shard.log`, 'utf8').slice(-4000))
    console.log(simctl('spawn', phone, 'log', 'show', '--last', '5m', '--style', 'compact', '--predicate', 'process == "SharD" AND NOT subsystem BEGINSWITH "com.apple"').slice(-6000))
  } catch (e) {
    console.log(e.message)
  }
}
fake.kill()
guide.close()
simctl('shutdown', phone)
simctl('delete', phone)
process.exit()
