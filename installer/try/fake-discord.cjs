// A stand-in for Discord on this computer, so the packaged app can be set up and
// used without an account: node fake-discord.cjs <port>, and start SharD with
// SHARD_DISCORD_API=http://127.0.0.1:<port>/api/v10.
// POST /__join is the person adding the bot to their server.
const http = require('http')

const port = Number(process.argv[2])
const APP = '123456789012345678'
const GUILD = '222222222222222222'
const TOKEN = 'GOOD.token-for-the-walkthrough-000'
const OTHER = 'OTHER.token-of-a-second-bot-00000'
let nextId = 10000
let joined = false
const channels = []
const webhooks = {} // id -> { token, channel }
const messages = {}
const files = {}

function messageCall(method, channel, id, headers, body, hook) {
  const list = messages[channel]
  if (!list) return [404, {}]
  if (method === 'POST') {
    const msg = { id: String(++nextId), channel_id: channel, author: { id: hook ?? APP }, content: '', attachments: [] }
    if (hook) msg.webhook_id = hook
    if ((headers['content-type'] ?? '').includes('multipart')) {
      const text = body.toString('latin1')
      const filename = text.match(/name="files\[0\]"; filename="([^"]+)"/)[1]
      const from = text.indexOf('\r\n\r\n', text.indexOf('files[0]"; filename')) + 4
      const data = body.subarray(from, text.lastIndexOf('\r\n--'))
      const at = `/cdn/${msg.id}/${filename}`
      files[at] = data
      msg.author.username = text.match(/"username":"([^"]+)"/)?.[1]
      msg.attachments = [{ id: msg.id, filename, size: data.length, url: `http://127.0.0.1:${port}${at}` }]
    } else msg.content = JSON.parse(body).content
    list.push(msg)
    return [200, msg]
  }
  if (!id) return [200, [...list].reverse()]
  const i = list.findIndex((x) => x.id === id)
  if (method === 'DELETE') return list.splice(i, i < 0 ? 0 : 1), [204]
  return i < 0 ? [404, {}] : [200, list[i]]
}

function answer(method, path, headers, body) {
  if (path === '/__join') return (joined = true), [200, {}]
  const hook = path.match(/^\/webhooks\/(\d+)\/([^/]+)(?:\/messages\/(\d+))?$/)
  if (hook) {
    const [, id, token, message] = hook
    if (webhooks[id]?.token !== token) return [404, {}]
    if (method === 'DELETE' && !message) return delete webhooks[id], [204]
    return messageCall(method, webhooks[id].channel, message, headers, body, id)
  }
  if (path === '/oauth2/token') return [200, { access_token: 'a', token_type: 'Bearer' }]
  if (path === '/oauth2/token/revoke') return [200, {}]
  if (headers.authorization === 'Bearer a') return [200, { id: '80351110224678912', username: 'nelly', global_name: 'Nelly', avatar: null }]
  if (headers.authorization === `Bot ${OTHER}`) return [200, path.endsWith('/guilds') ? [] : { id: '987654321098765432', name: 'Second bot' }]
  if (headers.authorization !== `Bot ${TOKEN}`) return [401, {}]
  if (path === '/oauth2/applications/@me') return [200, { id: APP, name: 'SharD' }]
  if (path === '/users/@me') return [200, { id: APP }]
  if (path === '/users/@me/guilds') return [200, joined ? [{ id: GUILD, name: 'My SharD' }] : []]
  if (/^\/guilds\/\d+\/members/.test(path)) return [200, { roles: ['3'] }]
  if (/^\/guilds\/\d+\/roles/.test(path)) return [200, [{ id: '3', permissions: '8' }]]
  if (/^\/guilds\/\d+\/channels/.test(path)) {
    if (method === 'GET') return [200, channels]
    const { name, permission_overwrites } = JSON.parse(body)
    const channel = { id: String(++nextId), name, type: 0, permission_overwrites }
    channels.push(channel)
    messages[channel.id] = []
    return [201, channel]
  }
  const m = path.match(/^\/channels\/(\d+)\/messages(?:\/(\d+))?/)
  if (m) return messageCall(method, m[1], m[2], headers, body)
  const w = path.match(/^\/channels\/(\d+)\/webhooks$/)
  if (w) {
    const hook = { id: String(++nextId), token: `hook-token-${nextId}-${'x'.repeat(40)}` }
    webhooks[hook.id] = { token: hook.token, channel: w[1] }
    return [200, hook]
  }
  const c = path.match(/^\/channels\/(\d+)$/)
  if (c && method === 'DELETE') {
    channels.splice(channels.findIndex((x) => x.id === c[1]) >>> 0, 1)
    delete messages[c[1]]
    return [200, {}]
  }
  return c ? [200, channels.find((x) => x.id === c[1]) ?? {}] : [404, {}]
}

http
  .createServer((req, res) => {
    const parts = []
    req.on('data', (d) => parts.push(d))
    req.on('end', () => {
      const path = new URL(req.url, 'http://x').pathname.replace('/api/v10', '')
      if (path.startsWith('/cdn/')) {
        res.writeHead(files[path] ? 200 : 404)
        return res.end(files[path])
      }
      // like Discord, webhooks can be used from any web page
      if (path.startsWith('/webhooks/')) res.setHeader('access-control-allow-origin', '*')
      const [status, value] = answer(req.method, path, req.headers, Buffer.concat(parts))
      res.writeHead(status, { 'content-type': 'application/json' })
      res.end(value === undefined ? undefined : JSON.stringify(value))
    })
  })
  .listen(port, '127.0.0.1')
