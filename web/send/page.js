import { openLink, sendFile, supported } from './send.js'

const $ = (id) => document.getElementById(id)
const show = (id) => {
  for (const s of ['message', 'locked', 'send']) $(s).hidden = s !== id
}
const say = (title, more) => {
  $('message').querySelector('h1').textContent = title
  $('message').querySelector('p').textContent = more
  show('message')
}
const size = (n) => {
  const units = ['B', 'KB', 'MB', 'GB', 'TB']
  let i = 0
  while (n >= 1000 && i < units.length - 1) {
    n /= 1000
    i++
  }
  return `${i && n < 10 ? n.toFixed(1) : Math.round(n)} ${units[i]}`
}

let link
let sending = false
let awake
const files = [] // { file, state: waiting | sending | sent | failed, sent, row, stop }

function ready() {
  if (link.expires * 1000 < Date.now()) {
    say('The last day has passed', 'This link no longer takes files. Ask the person who sent it for a new one.')
    return
  }
  $('title').textContent = link.owner ? `Send files to ${link.owner}` : 'Send files'
  const until = new Date(link.expires * 1000).toLocaleDateString(undefined, { day: 'numeric', month: 'long' })
  $('about').textContent = `They go into “${link.title}”. Open until ${until}${link.limit ? `, up to ${size(link.limit)} in total` : ''}.`
  show('send')
}

async function open(password) {
  try {
    link = await openLink(location.hash, password)
    ready()
  } catch (e) {
    if (e.kind === 'password') show('locked')
    else if (e.kind === 'wrong-password') $('wrong').textContent = e.message
    else say("This link doesn't work", e.kind ? e.message : 'Copy the whole link again, or ask for a new one.')
  }
}

function draw(f) {
  const done = f.file.size ? Math.round((f.sent / f.file.size) * 100) : 0
  f.row.dataset.state = f.state
  f.row.querySelector('.status').textContent =
    f.state === 'waiting' ? size(f.file.size) : f.state === 'sending' ? `${done}% of ${size(f.file.size)}` : f.state === 'sent' ? 'Sent' : f.why
  f.row.querySelector('progress').value = f.state === 'sent' ? 100 : done
  const button = f.row.querySelector('button')
  button.hidden = f.state === 'sent'
  button.textContent = f.state === 'failed' ? 'Try again' : 'Remove'
  button.setAttribute('aria-label', `${button.textContent}: ${f.file.name}`)
}

function add(list) {
  for (const file of list) {
    const row = $('files').appendChild(document.createElement('li'))
    row.innerHTML = '<span class="name"></span><button type="button"></button><span class="status"></span><progress max="100" value="0"></progress>'
    row.querySelector('.name').textContent = file.name
    const f = { file, state: 'waiting', sent: 0, row, why: '', stop: new AbortController() }
    if (link.limit && file.size > link.limit) {
      f.state = 'failed'
      f.why = `Too big: this link takes ${size(link.limit)} in total`
    }
    row.querySelector('button').addEventListener('click', () => {
      if (f.state === 'failed' && !(link.limit && file.size > link.limit)) {
        Object.assign(f, { state: 'waiting', sent: 0, stop: new AbortController() })
        draw(f)
        void send()
        return
      }
      f.stop.abort()
      files.splice(files.indexOf(f), 1)
      row.remove()
      tell()
    })
    files.push(f)
    draw(f)
  }
  void send()
}

function tell() {
  const count = (s) => files.filter((f) => f.state === s).length
  const left = count('waiting') + count('sending')
  const n = (k) => (k === 1 ? '1 file' : `${k} files`)
  $('state').textContent = left
    ? `Sending ${n(left)}. Keep this page open until it's done.`
    : count('failed')
      ? `${n(count('failed'))} didn't go through.`
      : count('sent')
        ? `Done, ${n(count('sent'))} sent. You can close this page or add more.`
        : ''
}

async function send() {
  tell()
  if (sending) return
  sending = true
  awake = await navigator.wakeLock?.request('screen').catch(() => null) // a phone going to sleep would stop it
  for (let f; (f = files.find((x) => x.state === 'waiting')); ) {
    f.state = 'sending'
    draw(f)
    tell()
    try {
      await sendFile(link, f.file, {
        from: $('from').value.trim(),
        signal: f.stop.signal,
        onProgress: (sent) => {
          f.sent = sent
          draw(f)
        },
      })
      f.state = 'sent'
    } catch (e) {
      f.state = 'failed'
      f.why = e.kind ? e.message : 'Something went wrong'
    }
    draw(f)
    tell()
  }
  sending = false
  void awake?.release()
}

/** Files in what was dropped, looking inside folders. */
async function dropped(items) {
  const out = []
  const walk = async (entry) => {
    if (entry.isFile) out.push(await new Promise((ok, no) => entry.file(ok, no)))
    else if (entry.isDirectory) {
      const reader = entry.createReader()
      for (let some; (some = await new Promise((ok, no) => reader.readEntries(ok, no))).length; ) for (const e of some) await walk(e)
    }
  }
  const entries = [...items].filter((i) => i.kind === 'file').map((i) => i.webkitGetAsEntry())
  for (const e of entries) if (e) await walk(e)
  return out
}

$('locked').addEventListener('submit', (e) => {
  e.preventDefault()
  $('wrong').textContent = ''
  void open($('password').value)
})
$('pick').addEventListener('change', (e) => {
  add([...e.target.files])
  e.target.value = ''
})
addEventListener('dragover', (e) => {
  e.preventDefault()
  $('drop').classList.add('over')
})
addEventListener('dragleave', (e) => e.relatedTarget || $('drop').classList.remove('over'))
addEventListener('drop', (e) => {
  e.preventDefault()
  $('drop').classList.remove('over')
  if (!$('send').hidden) void dropped(e.dataTransfer.items).then(add)
})
addEventListener('hashchange', () => location.reload())

if (await supported()) void open()
else say('This browser is too old', "It can't encrypt your files. Update it, or open the link in a current Chrome, Edge, Firefox or Safari.")
