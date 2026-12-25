// Sends files the way the QuickSharDs page does (the page's own send.js),
// to a stand-in for Discord: node send.mjs <api address> <link> <password or ""> <from> <file>...
import { openAsBlob } from 'node:fs'
import { basename } from 'node:path'
import { openLink, sendFile } from '../../web/send/send.js'

const [api, url, password, from, ...paths] = process.argv.slice(2)
if (!/^http:\/\/127\.0\.0\.1:/.test(api)) throw new Error('Only for a stand-in on this computer')
const link = await openLink(new URL(url).hash, password)
for (const path of paths) {
  const file = new File([await openAsBlob(path)], basename(path))
  await sendFile(link, file, { from, api, piece: Number(process.env.PIECE) || undefined })
}
console.log(JSON.stringify({ ...link, key: undefined, token: undefined }))
