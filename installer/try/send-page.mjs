// Opens a QuickSharDs link in a real browser and sends files like a person, with
// the page from this folder (web/send) and the stand-in for Discord:
//   node installer/try/send-page.mjs <chromium|webkit|firefox|msedge> <discord> <screenshot.jpg> <link> <file>...
// Needs playwright-core. PASSWORD and FROM fill in those boxes.
import { readFileSync } from 'node:fs'
import { extname } from 'node:path'
import { pathToFileURL } from 'node:url'
import * as playwright from 'playwright-core'

const types = { '.html': 'text/html', '.js': 'text/javascript', '.css': 'text/css', '.svg': 'image/svg+xml' }

export async function sendFromPage({ browser: name, discord, shot, link, files, password = '', from = '', context: look = {} }) {
  const browser = await (playwright[name] ?? playwright.chromium).launch(playwright[name] ? {} : { channel: name })
  try {
    const context = await browser.newContext(look)
    const page = await context.newPage()
    page.setDefaultTimeout(30_000)
    const wrong = []
    page.on('pageerror', (e) => wrong.push(e.message))
    page.on('console', (m) => m.type() === 'error' && wrong.push(m.text()))
    const home = new URL('.', link)
    await context.route(
      (url) => url.href.startsWith(home.href),
      (route) => {
        const path = route.request().url().slice(home.href.length).split(/[?#]/)[0] || 'index.html'
        return route.fulfill({ contentType: types[extname(path)], body: readFileSync(new URL(`../../web/send/${path}`, import.meta.url)) })
      },
    )
    await context.route('https://discord.com/**', async (route) => {
      const r = route.request()
      const headers = { 'content-type': r.headers()['content-type'] }
      const answer = await fetch(r.url().replace('https://discord.com', discord), { method: r.method(), headers, body: r.postDataBuffer() })
      return route.fulfill({ status: answer.status, headers: Object.fromEntries(answer.headers), body: Buffer.from(await answer.arrayBuffer()) })
    })
    await page.goto(link)
    if (password) {
      await page.getByLabel('Password').fill(password)
      await page.getByRole('button', { name: 'Open' }).click()
    }
    await page.locator('#send h1').waitFor() // it is there, empty, before the link is read
    const heading = await page.locator('#send h1').textContent()
    await page.getByLabel('Your name').fill(from)
    await page.locator('#pick').setInputFiles(files)
    await page.getByText(/^Done, /).waitFor()
    if (shot) await page.screenshot({ path: shot, type: 'jpeg', quality: 85 })
    if (wrong.length) throw new Error(wrong.join('\n'))
    return heading
  } finally {
    await browser.close()
  }
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  const [browser, discord, shot, link, ...files] = process.argv.slice(2)
  console.log(await sendFromPage({ browser, discord, shot, link, files, password: process.env.PASSWORD, from: process.env.FROM }))
}
