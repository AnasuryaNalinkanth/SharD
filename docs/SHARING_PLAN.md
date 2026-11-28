# File sharing: design plan

Status: **proposal, not built.** Written 2026-11-27 after reading the current
code (`services/encryption.py`, `storage/discord.py`, `services/backup.py`,
`services/manifest.py`, `core/app_state.py`). Nothing here changes the rules
in [ROADMAP.md](ROADMAP.md): official OAuth2 and the user's own bot only, no
self-bots, no account tokens, no acting as anyone's Discord account.

## 1. The two problems sharing has to solve

**A. The recipient must be able to decrypt.** Good news: the code already
has what we need. Every file has its own random 256-bit data key (DEK). The
DEK is stored in the manifest *wrapped* under the owner's master key
(`FileCipher.create`), and pieces are sealed with that DEK plus AAD
`shard:chunk:v1|<file_uid>|<sequence>`. So sharing a file means handing the
recipient **that one file's DEK** (plus the manifest), never the master key
or recovery key. Other files stay unreadable to them.

**B. The recipient must be able to fetch the pieces.** This is the hard
part. Pieces are Discord messages in the owner's `#shard-storage`, posted by
the owner's bot. Reading one needs a bot that can see that channel, because
the attachment's CDN link is signed and expires (about 24 hours; we never
store it, `get()` fetches the message for a fresh one each time). The
recipient's bot lives in the recipient's own server and can't see the owner's
channels.

Ways a recipient could fetch, and what each costs:

| Option | Owner online? | Verdict |
|---|---|---|
| Owner's PC serves pieces over the internet | Yes, always | **No.** The API is 127.0.0.1 only by design; opening it to the internet needs port forwarding or a relay server (costs money, big attack surface). |
| A SharD relay/cloud server | No | **No.** Not zero cost, and it would be a central service holding everyone's traffic. |
| Give the recipient the owner's bot token | No | **No, never.** It's full control of the owner's bot and server. |
| Recipient's bot is invited to the owner's server and can read **one share channel** | No | **Yes (Approach 1).** Plain bring-your-own-bot: the owner adds the recipient's bot with the normal OAuth2 bot invite, and it can see only the channel made for that recipient. |
| Owner's bot is invited to the recipient's server and posts a copy there | Only while sending | Possible ("send a copy"), but no revocation at all, and the recipient has to grant a stranger's bot write access. Kept as a later option. |
| Link that carries signed CDN URLs plus the key | No | **Yes, short-lived (Approach 2).** Works with no setup for the recipient, but the links die when Discord's signed URLs expire (~24 h). |

## 2. Approach 1 (recommended): share to a named person

"Share with @alex": a live share to one SharD user, with expiry and revocation.

### How it works

1. **Each user gets a sharing identity.** An X25519 key pair (already in the
   `cryptography` library, no new dependency). The private key is sealed
   into `#shard-index` as one more entry (`kind: "identity"`), so the recovery
   key brings it back on a new PC.
2. **Contact card.** The recipient presses *Copy my SharD contact* and sends
   it to the owner however they like (a Discord DM is the natural place). It
   contains their Discord user ID and name (from the OAuth sign-in), their
   bot's Application ID, their X25519 public key and a short fingerprint. The
   owner pastes it into *Add contact*.
   - Honest limit: Discord's `identify` scope gives no signed proof we can show
     to someone else, so the card is trusted because of *where it came from*
     (your DM with that person). SharD shows the fingerprint so both sides can
     compare it if they want to be sure.
3. **Owner invites the recipient's bot once.** SharD opens Discord's normal
   bot-invite page in the browser:
   `discord.com/oauth2/authorize?client_id=<recipient app id>&scope=bot&permissions=0&guild_id=<owner server>`.
   The owner presses Authorize. `permissions=0` means the bot gets nothing by
   itself. (The recipient's application must have **Public Bot** switched on
   in the Developer Portal, or only its creator can add it; SETUP.md will say
   so.)
4. **One private channel per contact.** The owner's bot creates
   `#shard-share-<name>`, denies `@everyone` View Channel, and allows only the
   recipient's bot View Channel + Read Message History.
5. **Sharing a file.** The owner's app downloads that file's pieces from
   `#shard-storage` and re-posts the **same encrypted bytes** into the share
   channel (no decrypt, no re-encrypt; Discord can't copy messages server
   side, so this is one download plus one upload). Then it posts a **share
   entry**: a JSON payload sealed to the recipient's public key (ephemeral
   X25519 → HKDF-SHA256 → AES-GCM). The entry holds the share id, owner
   name and ID, permissions, expiry, and for each file: the manifest with
   `storage_ref`s pointing at the copies, the raw DEK, and the thumbnail.
6. **Receiving.** The recipient's app lists the servers its own bot is in,
   finds `#shard-share-*` channels it can read, opens entries sealed to its
   key and shows them under **Shared with me**. On import it re-wraps the
   DEK under the recipient's *own* master key and stores the manifest
   locally, so the existing `FileCipher.open`, streaming previews and
   downloads work unchanged. `DiscordStorageAdapter.get` already takes the
   channel from each `channel:message` ref, so the recipient's bot reads the
   owner's share channel with no adapter changes.
7. **Revoking.** The owner's bot deletes that share's pieces and entry from
   the channel. Revoking a whole contact deletes the channel and the bot's
   access, and the owner can kick the bot from the server. Since the
   recipient never had access to `#shard-storage`, the file's DEK doesn't
   need rotating.
8. **Expiry.** The owner's app deletes expired shares when it's running (on
   launch and hourly). The recipient's app also hides anything past its
   expiry, but that is a courtesy only, see section 4.
9. **Owner's index.** Shares the owner made are recorded in `#shard-index`
   (`kind: "shares"`), so revoke and expiry still work from a new PC.

Why copy instead of letting the recipient's bot read `#shard-storage`? It
would make sharing instant, but the recipient could then see every piece
(encrypted, but count, sizes and timing leak), and revoking one file would
mean re-encrypting and re-uploading it with a new DEK. Copying keeps each
recipient's view to exactly what was shared, and revoke is a plain delete.
The cost is upload time equal to uploading the file once; Discord storage
itself is free.

### What the owner and recipient need

- Owner: Discord storage connected (local-only libraries can't share). Share
  channels are created private, which needs only Manage Channels.
- Recipient: SharD signed in, with their own bot connected (it's what reads
  the share channel). Neither needs to be online at the same time.

## 3. Approach 2: share by link (short-lived)

"Copy link": anyone with SharD and the link can open it, with no contact,
bot invite or storage setup on their side. Good for "send this to a friend
now".

1. The owner's app copies the pieces into a `#shard-links` channel (same
   re-post as above), then posts a **link bundle**: the manifest(s),
   thumbnails and each piece's message reference, sealed with a fresh random
   *link key*.
2. The owner's bot reads back the fresh signed CDN URLs for the bundle and
   pieces. The link is
   `shard://open/<bundle url, encoded>#<link key>`. The key sits in the part
   after `#`, which SharD never sends anywhere.
3. The recipient pastes the link into SharD (or clicks it, if we register the
   `shard://` handler). SharD fetches the bundle and pieces straight from
   Discord's CDN over HTTPS (no bot token needed for signed URLs), decrypts
   and shows a preview, with *Save* and *Add to my SharD* (re-encrypt under
   their own key and upload through their own bot).
4. **Expiry is built in:** signed CDN URLs stop working after about 24 hours.
   The owner can press *Refresh link* while their app is open to get a new
   link for the same share. **Revoke** deletes the messages; the CDN may
   keep serving a cached copy briefly.
5. **Optional passphrase.** Anyone who sees the link can open it, and links
   pasted into Discord chat are visible to Discord. A passphrase (scrypt,
   also in `cryptography`) wraps the link key; send it a different way.

To confirm while building: the exact signed-URL lifetime and that Discord's
CDN serves signed URLs without any auth header. Discord doesn't promise a
fixed lifetime, so the app must treat links as "valid for a day at most".

Links that last longer than a day aren't possible without someone being
online to refresh them or a server we'd have to run. That's the trade.

## 4. Scope options

| Option | Approach 1 (named) | Approach 2 (link) | Notes |
|---|---|---|---|
| View-only | Yes, cooperative | Yes, cooperative | **Cannot be enforced.** Whoever can preview a file has its key and bytes; SharD can hide Save and skip disk caching, but a screenshot, a modified app or a memory dump beats it. The UI will say "View only (asks SharD to hide Save)". |
| Download / Add to my SharD | Yes | Yes | Copies the recipient saves are theirs; revoking doesn't reach them. |
| Expiry | Any date; enforced when the owner's app runs | Hard limit ~24 h (Discord) | If the owner's PC is off at expiry, the share stays readable until it next starts. |
| Revocation | Yes, delete (instant for anything not yet saved) | Yes, delete (CDN cache may lag a little) | Same limit as Google Drive: can't unsend a copy. |
| Single file | Yes | Yes | |
| Folder | Snapshot first | Snapshot | A snapshot shares the files in the folder now. A **live** folder (new files appear for the recipient) needs the owner's app to sync new uploads into the share channel; a later step. |

## 5. Things to change or be careful about

- **Channel privacy (done 2026-11-27).** SharD now creates `#shard-storage`
  and `#shard-index` private: `@everyone` is denied View Channel and only the
  SharD bot is allowed in. Creating a channel that way needs only Manage
  Channels. Channels made by older versions are left alone, because changing
  an existing channel's permissions needs **Manage Roles**, a broad
  permission SharD doesn't ask for; the Storage screen tells the user to
  switch them to Private Channel in Discord instead. Share channels are new
  channels, so they can also be made private at creation without Manage
  Roles.
- **Manage Webhooks** (`1 << 29`) will be needed for stable share links (see
  the update below) and gets added to the invite link then.
- **Public Bot** must be on for the recipient's application. Default for new
  applications is on; SETUP.md should say so.
- Deleting a file forever should ask whether to also revoke its shares
  (default yes), because the share copies are separate messages.
- Rate limits: copying a 1 GB file is ~100 pieces, the same time as uploading
  it once. It runs as a normal durable transfer job (resume, retry, cancel).
- New dependencies: none. X25519, HKDF, AES-GCM and scrypt are all in
  `cryptography`, which SharD already uses.

## 6. Not doing (and why)

- A SharD server, relay or "SharD account": costs money and centralises data.
- Shares to people without SharD (a web page that decrypts in the browser):
  depends on Discord's CDN allowing cross-origin reads, which we haven't
  verified, and we'd have to host the page. Possible later as a static page,
  only if the CORS check passes.
- Discord DM notifications from the bot ("X shared a file with you"): bots
  can DM only users who share a server with them, and it adds a write path to
  someone's DMs. The contact card and **Shared with me** list are enough.
- Anything that reads the recipient's or owner's Discord account (friends
  lists, DMs) to find people: needs scopes or tokens SharD doesn't use.

## 7. Build order (once approved)

1. **Lock down channels** (done 2026-11-27): new `#shard-storage` and
   `#shard-index` are private; older ones get a warning with how to fix.
2. **Sharing identity and contacts:** X25519 key pair in the keyring and
   `#shard-index`; contact card copy/paste with fingerprint; contacts list.
3. **Named share, single file:** invite link for the contact's bot, private
   share channel, piece copy job, sealed share entry, **Shared with me** on the
   recipient side with preview, save and add-to-my-SharD.
4. **Revoke and expiry:** revoke one share / one contact, hourly expiry sweep,
   `kind: "shares"` index entry, delete-forever asks to revoke.
5. **Folder snapshots** for named shares.
6. **Share by link** (Approach 2), with optional passphrase and *Refresh
   link*.
7. Later: live folder shares, `shard://` link handler, browser-only viewer.

Each step ships with tests against `tests/fake_discord.py` (which will need
multiple bots and channel permissions) and a DEVLOG entry.

## 8. Decisions for you

1. **Start with named shares (Approach 1), links second?** Recommended:
   yes. Named shares can be revoked and last as long as you want; links are
   easier for the recipient but die within a day.
2. **Copy pieces into the share channel** (recommended) vs. giving the
   recipient's bot read access to `#shard-storage` (instant, but leaks
   metadata and revoking means re-uploading the file).
3. **View-only labelled as a request, not a guarantee.** OK to ship it that
   way?
4. **Lock down `#shard-storage` / `#shard-index` now**, as a small fix before
   sharing starts?
5. **Folders as snapshots** first, live folders later?

## 9. Update 2026-11-27: links first

The user prefers share links, as Google Photos does it: the link opens the
file in SharD, and **Save to my SharD** copies it into the recipient's own
Discord through their own bot. To make a link last longer than Discord's
~24 h signed URLs, the proposal is **one Discord webhook per share**, in its
own private channel:

- The link carries the webhook's id and token plus the share key (after `#`).
  SharD fetches the share's messages with the official
  `GET /webhooks/{id}/{token}/messages/{message_id}`, which returns fresh
  signed attachment URLs without any bot token.
- Revoke deletes the webhook (and the channel): the link dies everywhere at
  once. Expiry is the owner's app deleting it at the set time.
- Trade-off: the webhook token also lets the link holder post into, edit, or
  delete the webhook's messages in that one private channel. They can't read
  anything else, and what they can read is still encrypted. Each share gets
  its own channel so this power can't reach other shares (a server holds at
  most 500 channels, so about 490 live link shares).
- Fallback if the user declines: 1-day links (section 3).

**Decided and built 2026-11-27:** webhook links, 30-day automatic revoke,
Revoke in the Sharing screen, Add to my SharD as the transfer. Details in
DEVLOG.

## 10. Update 2026-11-27: folder, password and one-person links

Built on top of the webhook links (details in DEVLOG):

- **Folder / multi-item links** (snapshots, bundle version 2).
- **Password links** (section 3, point 5): scrypt-locked link key.
- **One-person links** instead of Approach 1's bot invites: each user has a
  SharD ID (X25519 key derived from their master key); the link key is sealed
  to it, so only that person's SharD can open the link. This gives the
  "stricter" property of named shares (a forwarded link is useless) without
  inviting anyone's bot or a separate channel per contact. Live folders
  remain a later step.
- **Key change (0.3.0):** because the SharD ID comes from the master key,
  changing the encryption key gives the user a new SharD ID. One-person links
  sent to the old ID can no longer be opened; contacts need the new ID.
  Links the user made are unaffected (each has its own link key). Share link
  create, revoke and expiry, and opening a link someone sent, are written to
  the activity log; a recipient opening your link is not observable.
