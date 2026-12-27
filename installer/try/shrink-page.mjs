/**
 * Shrinks a video in SharD's page on a phone and looks at the result. Used by
 * android.mjs and ios.mjs; `clip` and `hdr` are the files beside this one as
 * base64 (sideways.mp4: filmed sideways, red and green above blue and white,
 * with a tone and a title in its tags), and `long` is longer.mp4: 20 seconds,
 * calm and busy.
 */
export const shrinkInPage = (clip, hdr, long) => `(async () => {
  const headers = { 'X-SharD-Token': sessionStorage.getItem('shard-token'), 'Content-Type': 'application/json' }
  const api = async (method, path, body) => {
    const r = await fetch('/api/shrink' + path, { method, headers, body: body instanceof Uint8Array ? body : body && JSON.stringify(body) })
    const text = await r.text()
    if (!r.ok) throw new Error(path + ' ' + r.status + ' ' + text)
    return text ? JSON.parse(text) : null
  }
  const bytes = (b) => Uint8Array.from(atob(b), (c) => c.charCodeAt(0))
  const settled = async (id) => {
    for (let i = 0; i < 400; i++) {
      const item = (await api('GET', '')).items.find((x) => x.id === id)
      if (['ready', 'done', 'failed'].includes(item.state)) return item
      await new Promise((r) => setTimeout(r, 300))
    }
    throw new Error('never finished')
  }
  const look = async (id) => {
    const file = await (await fetch('/api/shrink/' + id + '/file', { headers })).blob()
    const raw = await file.text()
    const v = document.createElement('video')
    v.muted = v.playsInline = true
    v.src = URL.createObjectURL(new Blob([file], { type: 'video/mp4' }))
    await new Promise((ok, no) => { v.onloadeddata = ok; v.onerror = () => no(new Error('the result does not play: ' + v.error?.message)); v.load() })
    const seek = new Promise((ok) => (v.onseeked = ok)); v.currentTime = Math.min(1, v.duration / 2); await seek
    await v.play().catch(() => {}); await new Promise((r) => setTimeout(r, 300)); v.pause()
    const c = document.createElement('canvas'); c.width = c.height = 40
    const g = c.getContext('2d'); g.drawImage(v, 0, 0, 40, 40)
    const at = (x, y) => [...g.getImageData(x, y, 1, 1).data].slice(0, 3)
    return { bytes: file.size, width: v.videoWidth, height: v.videoHeight, seconds: v.duration, secret: raw.includes('SECRETplace'), corners: [at(10, 10), at(30, 10), at(10, 30), at(30, 30)] }
  }
  const status = await api('GET', '')
  const out = { ready: status.ready, codecs: status.codecs, problem: status.problem, runs: [] }
  const film = (await api('POST', '/upload?name=sideways.mp4', bytes('${clip}'))).id
  out.film = await settled(film)
  const wishes = [
    { limit: 120000 }, { quality: 'medium', sound: false }, { quality: 'low', side: 360, fps: 15, start: 1, end: 3 }, { limit: 50000000 },
    ...(status.codecs.includes('h265') ? [{ limit: 120000, codec: 'h265' }] : []),
  ]
  for (const w of wishes) {
    await api('POST', '/start', { ids: [film], wishes: w })
    await new Promise((r) => setTimeout(r, 200))
    const item = await settled(film)
    let seen
    try { seen = item.state === 'done' ? await look(film) : null } catch (e) { seen = { error: e.message } }
    out.runs.push({ w, state: item.state, error: item.error, plan: item.smaller?.plan, seconds: item.smaller?.seconds, seen })
  }
  await api('DELETE', '/' + film)
  // as people use it: a longer video for a size it can well have
  const longer = (await api('POST', '/upload?name=longer.mp4', bytes('${long}'))).id
  const { source } = await settled(longer)
  out.longer = []
  for (const share of [0.6, 0.35, 0.25]) {
    const limit = Math.round(source.bytes * share)
    await api('POST', '/start', { ids: [longer], wishes: { limit } })
    await new Promise((r) => setTimeout(r, 200))
    const item = await settled(longer)
    out.longer.push({ limit, state: item.state, error: item.error, bytes: item.smaller?.bytes, tries: item.smaller?.tries, fps: item.smaller?.plan.fps, size: item.smaller?.plan.width + 'x' + item.smaller?.plan.height, seconds: item.smaller?.seconds })
  }
  await api('DELETE', '/' + longer)
  const bright = (await api('POST', '/upload?name=hdr.mov', bytes('${hdr}'))).id
  out.hdr = await settled(bright)
  if (out.hdr.state === 'ready') {
    await api('POST', '/start', { ids: [bright], wishes: { quality: 'medium' } })
    await new Promise((r) => setTimeout(r, 200))
    out.hdr = await settled(bright)
  }
  await api('DELETE', '/' + bright)
  return out
})()`

export function judge(out, check) {
  console.log('      ' + JSON.stringify({ codecs: out.codecs, problem: out.problem, film: out.film.source, error: out.film.error }))
  check('the phone can shrink videos', out.ready && out.codecs.includes('h264'))
  check('it sees the video upright', out.film.source?.width === 720 && out.film.source?.height === 1280)
  const near = (a, b) => a.every((v, i) => Math.abs(v - b[i]) < 60)
  const colors = [[255, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 255]]
  for (const { w, state, error, plan, seconds, seen } of out.runs) {
    console.log('      ' + JSON.stringify({ w, state, error, seconds, seen }))
    const what = `shrink with ${JSON.stringify(w)}`
    check(what, state === 'done' && !seen.error)
    if (state !== 'done' || seen.error) continue
    check('  it fits', !w.limit || seen.bytes <= w.limit)
    check('  no tags', !seen.secret)
    if (w.codec === 'h265' && !seen.width) {
      console.log("skip    looking at it: this web view doesn't show H.265")
      continue
    }
    check('  upright, in the right colors', seen.height > seen.width && seen.corners.every((c, i) => near(c, colors[i])))
    check('  the planned size and length', Math.abs(seen.width - plan.width) <= 2 && Math.abs(seen.seconds - plan.duration) < 0.4)
  }
  for (const l of out.longer) {
    console.log('      ' + JSON.stringify(l))
    check(`a longer video fits in ${l.limit} bytes`, l.state === 'done' && l.bytes <= l.limit)
    // the last one is about as tight as SharD takes: getting there counts
    if (l !== out.longer.at(-1)) check('  at the first try', l.tries === 1)
  }
  console.log('      HDR: ' + JSON.stringify({ state: out.hdr.state, error: out.hdr.error, source: out.hdr.source }))
}
