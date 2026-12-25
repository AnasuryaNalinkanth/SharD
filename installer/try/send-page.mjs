// Opens a QuickSharDs link in a real browser and sends files like a person, with
// the page from this folder (web/send) and the stand-in for Discord:
//   node installer/try/send-page.mjs <chromium|webkit|firefox|msedge> <discord> <screenshot.jpg> <link> <file>...
// The page is served here with the stand-in's address in place of Discord's, so
// that the browser itself posts the files (WebKit hides upload bodies from
// Playwright's request interception).
// Needs playwright-core. PASSWORD and FROM fill in those boxes.
import { readFileSync } from 'node:fs'
import { createServer } from 'node:http'
import { extname } from 'node:path'
import { pathToFileURL } from 'node:url'
import * as playwright from 'playwright-core'

const types = { '.html': 'text/html', '.js': 'text/javascript', '.css': 'text/css', '.svg': 'image/svg+xml' }

export async function sendFromPage({ browser: name, discord, shot, link, files, password = '', from = '', context: look = {} }) {
  const server = createServer((req, res) => {
    const path = req.url.replace('/send/', '') || 'index.html'
    if (!/^[a-z]+\.[a-z]+$/.test(path) || !types[extname(path)]) return res.writeHead(404).end()
    const text = readFileSync(new URL(`../../web/send/${path}`, import.meta.url), 'utf8')
    res.writeHead(200, { 'content-type': types[extname(path)] }).end(text.replaceAll('https://discord.com', discord))
  })
  await new Promise((ok) => server.listen(0, '127.0.0.1', ok))
  const browser = await (playwright[name] ?? playwright.chromium).launch(playwright[name] ? {} : { channel: name })
  try {
    const context = await browser.newContext(look)
    const page = await context.newPage()
    page.setDefaultTimeout(30_000)
    const wrong = []
    page.on('pageerror', (e) => wrong.push(e.message))
    page.on('console', (m) => m.type() === 'error' && wrong.push(m.text()))
    await page.goto(`http://127.0.0.1:${server.address().port}/send/${new URL(link).hash}`)
    if (password) {
      await page.getByLabel('Password').fill(password)
      await page.getByRole('button', { name: 'Open' }).click()
    }
    await page.locator('#send h1').waitFor() // it is there, empty, before the link is read
    const heading = await page.locator('#send h1').textContent()
    await page.getByLabel('Your name').fill(from)
    await page.locator('#pick').setInputFiles(files)
    await page.getByText(/^Done, /).waitFor().catch(async (e) => {
      throw new Error([e.message, await page.locator('body').innerText(), ...wrong].join('\n'))
    })
    if (wrong.length) throw new Error(wrong.join('\n'))
    // last: Playwright adds a style of its own for this, which the page's rules refuse
    if (shot) await page.screenshot({ path: shot, type: 'jpeg', quality: 85 })
    return heading
  } finally {
    await browser.close()
    server.close()
  }
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  const [browser, discord, shot, link, ...files] = process.argv.slice(2)
  console.log(await sendFromPage({ browser, discord, shot, link, files, password: process.env.PASSWORD, from: process.env.FROM }))
}
