// How a file gets from this browser into someone's SharD. The other half is
// rust/src/sharing/receive.rs; keep both in step.
//
// Everything needed is in the link after "#", which browsers don't send to the
// server this page comes from. Files are encrypted here, each with a new key,
// and only the SharD that made the link can open them.

const API = 'https://discord.com/api/v10'
const PIECE = 8 * 1024 * 1024 // plus a few bytes, under Discord's 10 MB for one message
const LIST_SENDER = 'SharD list'
const PIECE_SENDER = 'SharD piece'
const PASSWORD_ROUNDS = 600_000
const TRIES = 6

const text = new TextEncoder()
const join = (...parts) => {
  const out = new Uint8Array(parts.reduce((n, p) => n + p.byteLength, 0))
  let at = 0
  for (const p of parts) {
    out.set(new Uint8Array(p.buffer ?? p, p.byteOffset ?? 0, p.byteLength), at)
    at += p.byteLength
  }
  return out
}
const random = (n) => crypto.getRandomValues(new Uint8Array(n))
const toBase64 = (bytes) => btoa(String.fromCharCode(...bytes)).replaceAll('+', '-').replaceAll('/', '_').replaceAll('=', '')
const fromBase64 = (s) => Uint8Array.from(atob(s.replaceAll('-', '+').replaceAll('_', '/')), (c) => c.charCodeAt(0))

/** Something the person can be told. `kind`: "bad-link", "password", "wrong-password", "off", "too-big", "stopped". */
export class SendError extends Error {
  constructor(kind, message) {
    super(message)
    this.kind = kind
  }
}

const aes = (raw, use) => crypto.subtle.importKey('raw', raw, 'AES-GCM', false, [use])
async function seal(key, data, extra) {
  const iv = random(12)
  return join(iv, await crypto.subtle.encrypt({ name: 'AES-GCM', iv, additionalData: extra }, key, data))
}

/** Can this browser do the encryption? (X25519: Chrome 133, Firefox 130, Safari 17.) */
export async function supported() {
  try {
    await crypto.subtle.generateKey({ name: 'X25519' }, true, ['deriveBits'])
    return true
  } catch {
    return false
  }
}

/** Read the part of the link after "#". */
export async function openLink(hash, password) {
  const bad = () => new SendError('bad-link', "This link isn't complete. Copy the whole link again, or ask for a new one.")
  const [version, body] = hash.replace(/^#/, '').split('.')
  if (!body || (version !== '1' && version !== '1p')) throw bad()
  let raw
  try {
    raw = fromBase64(body)
  } catch {
    throw bad()
  }
  if (version === '1p') {
    if (!password) throw new SendError('password', 'This link needs a password.')
    const base = await crypto.subtle.importKey('raw', text.encode(password), 'PBKDF2', false, ['deriveKey'])
    const key = await crypto.subtle.deriveKey(
      { name: 'PBKDF2', hash: 'SHA-256', salt: raw.slice(0, 16), iterations: PASSWORD_ROUNDS },
      base,
      { name: 'AES-GCM', length: 256 },
      false,
      ['decrypt'],
    )
    try {
      raw = new Uint8Array(await crypto.subtle.decrypt({ name: 'AES-GCM', iv: raw.slice(16, 28), additionalData: text.encode('shard:send-link:v1') }, key, raw.slice(28)))
    } catch {
      throw new SendError('wrong-password', "That password isn't right.")
    }
  }
  let v
  try {
    v = JSON.parse(new TextDecoder().decode(raw))
  } catch {
    throw bad()
  }
  if (!/^\d{1,20}$/.test(v.h) || !/^[\w.-]{20,120}$/.test(v.t) || typeof v.k !== 'string' || fromBase64(v.k).length !== 32) throw bad()
  return {
    hook: v.h,
    token: v.t,
    key: fromBase64(v.k),
    title: String(v.n ?? ''),
    owner: String(v.f ?? ''),
    expires: Number(v.x) || 0,
    limit: Number(v.m) || 0,
  }
}

const pause = (ms, signal) =>
  new Promise((resolve, reject) => {
    const t = setTimeout(resolve, ms)
    signal?.addEventListener('abort', () => (clearTimeout(t), reject(new SendError('stopped', 'Stopped'))), { once: true })
  })

/** One Discord message with one attachment; tried again when the connection drops. Returns its id. */
async function post(link, bytes, sender, { api = API, signal } = {}) {
  const filename = `shard-${[...random(16)].map((b) => b.toString(16).padStart(2, '0')).join('')}.bin`
  for (let tries = 1; ; tries++) {
    const form = new FormData()
    form.append('payload_json', JSON.stringify({ username: sender, attachments: [{ id: 0, filename }] }))
    form.append('files[0]', new Blob([bytes], { type: 'application/octet-stream' }), filename)
    let res
    try {
      res = await fetch(`${api}/webhooks/${link.hook}/${link.token}?wait=true`, { method: 'POST', body: form, signal, referrerPolicy: 'no-referrer', credentials: 'omit' })
    } catch {
      if (signal?.aborted) throw new SendError('stopped', 'Stopped')
    }
    if (res?.ok) {
      const msg = await res.json().catch(() => null)
      if (msg?.attachments?.[0]?.size === bytes.byteLength) return String(msg.id)
    } else if (res?.status === 429) {
      const wait = Number((await res.json().catch(() => ({}))).retry_after) || 1
      await pause(Math.min(wait, 60) * 1000 + 100, signal)
      tries-- // waiting for our turn isn't a failure
      continue
    } else if (res && [401, 403, 404].includes(res.status)) {
      throw new SendError('off', 'This link has been turned off. Ask for a new one.')
    } else if (res?.status === 413) {
      throw new SendError('too-big', "Discord didn't accept this file.")
    }
    if (tries >= TRIES) throw new SendError('network', "The connection keeps dropping. Check it, then try again.")
    await pause(Math.min(1000 * 2 ** (tries - 1), 15_000), signal)
  }
}

/** Encrypt and send one file. `onProgress(bytes sent)`. */
export async function sendFile(link, file, { from = '', onProgress, signal, api, piece = PIECE } = {}) {
  if (link.expires && Date.now() / 1000 > link.expires) throw new SendError('off', 'The last day to send files has passed. Ask for a new link.')
  const raw = random(32)
  const key = await aes(raw, 'encrypt')
  const count = Math.ceil(file.size / piece)
  const pieces = Array(count)
  let next = 0
  let sent = 0
  const stop = new AbortController()
  const either = signal ? AbortSignal.any([signal, stop.signal]) : stop.signal
  const worker = async () => {
    while (next < count) {
      const i = next++
      let data
      try {
        data = await file.slice(i * piece, (i + 1) * piece).arrayBuffer()
      } catch {
        throw new SendError('unreadable', "This file can't be read any more. Choose it again.")
      }
      const blob = await seal(key, data, text.encode(`shard:send-piece:v1|${i}|${count}`))
      pieces[i] = await post(link, blob, PIECE_SENDER, { api, signal: either })
      onProgress?.((sent += data.byteLength))
    }
  }
  try {
    await Promise.all([worker(), worker()])
  } catch (e) {
    stop.abort() // the other worker too
    throw e
  }

  // the list of pieces, sealed so that only the link's owner can read it
  const eph = await crypto.subtle.generateKey({ name: 'X25519' }, true, ['deriveBits'])
  const ephPublic = new Uint8Array(await crypto.subtle.exportKey('raw', eph.publicKey))
  const owner = await crypto.subtle.importKey('raw', link.key, { name: 'X25519' }, false, [])
  const shared = await crypto.subtle.importKey('raw', await crypto.subtle.deriveBits({ name: 'X25519', public: owner }, eph.privateKey, 256), 'HKDF', false, ['deriveKey'])
  const listKey = await crypto.subtle.deriveKey(
    { name: 'HKDF', hash: 'SHA-256', salt: join(ephPublic, link.key), info: text.encode('shard:send-list:v1') },
    shared,
    { name: 'AES-GCM', length: 256 },
    false,
    ['encrypt'],
  )
  const list = { v: 1, key: toBase64(raw), name: file.name, from, size: file.size, piece, pieces }
  const sealed = await seal(listKey, text.encode(JSON.stringify(list)), link.key)
  await post(link, join(text.encode('SHDS1'), ephPublic, sealed), LIST_SENDER, { api, signal })
}
