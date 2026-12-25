# QuickSharDs: files other people send to you

**Built, but switched off for now** (`QUICKSHARDS` in `frontend/src/menus.ts`).

The reverse of a share link. You make a link; whoever has it opens a web page
and sends files, which land in a folder of your SharD. Senders need a browser
from about 2025 or later (Chrome 133, Firefox 130, Safari 17), nothing else.

In the code it is called "receive": `rust/src/sharing/receive.rs`,
`/api/receive`, and the page in `web/send/`.

## How a file travels

1. **Making a link.** Your bot makes a private channel (`#shard-receive-…`) and a
   webhook that can only post there. SharD makes a new X25519 key pair for the
   link. The private key stays with you (`index.db` and the encrypted
   `#shard-index` backup).
2. **The link** is `https://anasuryanalinkanth.github.io/SharD/send/#1.<data>`:
   the webhook, the public key, your display name, the link's name, last day and
   size limit. Browsers never send what is after the `#` to the web server. With
   a password it is `#1p.<data>`, all of it sealed with AES-256-GCM under a key
   from the password (PBKDF2-SHA256, 600,000 rounds, which browsers have built
   in; share links use scrypt, which they don't).
3. **The page** encrypts each file with its own random key in pieces of 8 MiB
   (AES-256-GCM; each piece is bound to its place and the number of pieces) and
   posts them through the webhook. Last it posts a list: name, size, sender, key
   and piece ids, sealed to the link's public key with a one-time X25519 key.
   Discord sees sizes and times, not names or contents. A sender can't open
   other people's files.
4. **Your SharD** looks once a minute while it runs, and only while a link is
   open. It fetches and checks the pieces, decrypts them, queues a normal upload
   under your own key, and deletes the messages. Interrupted at any point, it
   carries on next time; until then the file waits in the channel.
5. **Turning off** (or the last day) collects what is waiting, then deletes the
   webhook and the channel. If something can't be collected SharD says so and
   asks before deleting it.

## What a stranger with the link can do

- Send files, up to the size limit. SharD never opens them by itself, cleans
  their names, and never lets them replace a file you have: a second `a.jpg`
  becomes `a (2).jpg`. The limit counts files SharD stores; what is over it is
  deleted from the channel and listed as not taken.
- With technical skill, use the webhook directly: fill that one channel, or
  delete the webhook, which only turns the link off. They can't read the channel.
- The sender's name is whatever they typed. Don't rely on it. SharD shows it as
  "Shard by: Priya" marked unverified, and never as a username (see below).

Whoever can change the published page could change what it does with files
before encrypting them. It is served from this repository by GitHub Pages, uses
no outside code, and its content rules allow connections to Discord only.

## Shard by

`Manifest.shared_by` (`files.shared_by` in `index.db`) says who a file came from.
The SharD that receives the file writes it:

- **Share links:** the `from_user` field of the link's file list, the Discord
  username the sharer's SharD is signed in with, if it is shaped like one. Shown
  as "Shard by: @nelly". Links without it fall back to the display name, marked
  unverified.
- **QuickSharDs:** the typed name, always marked unverified. A leading @ and
  invisible characters are removed. No name: "no name given".

Discord offers no proof of who someone is that a third person could check, so a
modified SharD could put another username in its own links. The tooltip says so.

## Limits

- Discord allows about 30 webhook messages a minute per channel, so around
  240 MB a minute for all senders of one link together.
- The page has to stay open while sending; a file interrupted by closing it
  starts over. Pieces of files that were never finished stay in the channel until
  the link is turned off.
- Dropped folders are sent as their files, without the folder names.
- If two computers restored from the same recovery key both run SharD, either may
  collect a file.
