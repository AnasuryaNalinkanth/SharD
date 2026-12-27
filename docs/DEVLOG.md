# SharD development log

## 2026-11-27 · Phase 1: core engine

**Scope (spec section 19):** Python backend scaffold, local storage adapter,
bounded binary split and reconstruction, SHA-256 checks, simulated object cap,
tests. No OAuth, database, API, encryption or remote providers.

### Built
- `StorageAdapter` interface: capabilities, `put`, `get`, `delete`, `health_check`.
  References are opaque.
- `LocalStorageAdapter`: UUID hex refs (anything else is rejected, which blocks
  path traversal), atomic writes (temp file, fsync, rename), simulated per-object
  cap, deterministic `FaultPlan` (fail put/get or corrupt get on given call numbers).
- `split_file`: reads one chunk at a time, hashes each chunk and the whole file,
  reads back each stored chunk to verify it, and deletes already-stored chunks
  if anything fails.
- `Manifest`: version, filename, size, SHA-256, chunk size, provider, ordered
  chunk entries (sequence, offset, length, SHA-256, ref), encryption scheme
  (`none` for now) and key ref. `validate()` rejects missing, duplicated,
  reordered or inconsistent entries. JSON round-trip.
- `reconstruct_file`: verifies each chunk's length and hash, writes to a temp
  file, checks total size and full SHA-256, then moves it into place. A failed
  restore leaves no file at the destination and no temp file.
- Runtime dependencies: none (standard library). Dev: pytest 9.2.0.

### Test results (Windows 11, Python 3.11.5)
- Regular suite: 66 passed, 1 skipped (the opt-in 1 GB test), 1.6 s.
- 1 GB test (`SHARD_RUN_LARGE=1`), 10,000,000-byte chunks, 20,000,000-byte cap:
  passed. 100 chunks, SHA-256 matched. Generate 3.6 s, split+store+verify 4.6 s
  (216 MB/s), reconstruct+verify 2.1 s (480 MB/s). Python heap peak 19.1 MiB,
  process peak RSS 57.9 MiB. Temp disk at peak about 3 GB (source, chunks,
  restored copy).

### Known limitations
- Read-back verification after each put doubles reads during upload; it can
  become optional once providers report their own checksums.
- Orphan cleanup is best effort within one call; crash recovery and
  reconciliation are Phase 2/7 work.
- Settings are read from the process environment only; no `.env` loader yet.
- No disk-space check before splitting or reconstructing yet (Phase 5).

## 2026-11-27 · Phase 2: storage abstraction

**Direction from the user:** official Discord OAuth2 login (no token capture,
no self-bot); later a server-side SharD bot owning its own server/channels for
storage, gated by the spec's policy check; a Windows .exe test build first,
Android and iOS later; an uploader and a viewer with cached thumbnails that
fetches full files only on open or download.

### Built
- `TransientStorageError` vs permanent `StorageError`; `RetryPolicy` and
  `call_with_retries` (exponential backoff, transient errors only). Split,
  restore and scan all retry.
- `FaultPlan` extended: lost acknowledgement after a successful write (creates a
  duplicate on retry), latency injection. Call counters are public.
- `ManifestStore`: one JSON manifest per file id, atomic writes, id validation.
- `scan_file`: health report (missing, corrupt, unreadable chunk sequences)
  without writing anything to disk.
- `reconcile`: removes orphaned chunks, half-written `.tmp` objects and
  manifests, and leftover staging `.part` files. Must run with no upload in
  flight (startup).
- `FileEngine`: store, restore, check, list, delete. A file becomes visible only
  after its chunks are stored and verified and its manifest is saved; delete
  removes the manifest first so a crash leaves only orphans.
- `MANIFEST_ROOT` setting.

### Test results (Windows 11, Python 3.11.5)
- Regular suite: 90 passed, 1 skipped (1 GB opt-in), 1.7 s.
- 1 GB test re-run: passed. Split+store+verify 3.4 s, reconstruct+verify 1.7 s,
  Python heap peak 28.7 MiB, process peak RSS 63.7 MiB.

### Known limitations
- Reconciliation has no in-flight upload protection yet (Phase 7 durable jobs).
- Manifests are JSON files until the database lands (Phase 3).
- Health scan reads every chunk in full; providers with server-side checksums
  could do it cheaper.

## 2026-11-27 · Windows test build (SharD.exe)

Pulls a minimal slice of roadmap phases 3 and 6 forward, at the user's request,
so they can test on PC. No database or login yet.

### Built
- `Library` (engine + thumbnails + display metadata), `ThumbnailCache`
  (Pillow, 320 px WebP, pixel limit, EXIF orientation, derived assets stored
  separately and deleted with the original).
- FastAPI app on 127.0.0.1 with a per-launch token (header or `?t=`), no CORS,
  `nosniff`. Routes: health, list, raw-body streaming upload with size limit
  and disk-space check, thumbnail, verified content (rebuilt to staging,
  streamed, then deleted), integrity check, delete.
- React/TypeScript/Vite/Tailwind UI using the spec's tokens and Inter: Drive and
  Photos (month-grouped) views, grid/list, search, drag-and-drop and multi-file
  upload with progress, transfer states, viewer (thumbnail first, full image on
  open, arrow-key navigation), right-click menu, light/dark theme saved locally.
- `shard_desktop.py`: starts the server and a pywebview (WebView2) window; the
  native Save dialog writes a verified copy directly. Data in
  `%LOCALAPPDATA%\SharD`. `build.ps1` produces a one-file `dist\SharD.exe`.

### Bugs found while testing the .exe (fixed)
- Windowed .exe has no console, which crashed uvicorn's logging; output now goes
  to a log file.
- pywebview walked the whole library object graph through the js_api object and
  starved the server thread; the bridge object now holds only methods.

### Test results
- 106 passed, 1 skipped. UI checked in a browser against the real backend:
  grid, viewer, right-click menu, integrity toast, Photos view, light theme.
- `SharD.exe` (23.5 MB) launched: window "SharD" opened, server answered (401
  without token, page 200), WebView2 connected to it.

### Known limitations
- Video/audio/PDF have no inline preview; download to open. Video thumbnails
  need FFmpeg (not bundled).
- Every open/download rebuilds the file into staging; large files take a moment.
- The one-file .exe unpacks itself on each start (a few seconds).

### Next
1. ~~First Windows .exe test build~~ (done above): FastAPI backend + React UI in a desktop
   window, local storage, uploader and thumbnail viewer (pulls roadmap phases
   3 and 6 forward in minimal form).
2. Discord OAuth2 login (Phase 4).
3. Discord bot storage adapter, only after the user confirms permitted use and
   verified limits.

## 2026-11-27 · Discord storage (testing)

**User decision:** test with Discord storage now; the .exe is how SharD will
be distributed to everyone. Therefore no bot token is built into the .exe:
each install connects the user's own bot and server (stored in
`%LOCALAPPDATA%\SharD\config.json`). A shared, hosted bot is a later option.

**Checked 2026-11-27:**
- docs.discord.com/developers/reference: default upload limit is 20 MiB per
  file (changelog 3 Sep 2026 raised it from 10 MiB); may be higher with Boosts.
- Rate limits: 50 requests/s global per bot, plus per-route 429s.
- Discord Developer Policy (effective 8 Jul 2024): no clause explicitly bans
  storing files; it requires respecting API limits and not sending sensitive
  data (health, financial). Discord has publicly recommended a proper storage
  service for file storage and made attachment URLs expire. Developer Terms
  page could not be fetched (403), so it is unread.

### Built
- `DiscordStorageAdapter` (HTTPX, bot token only): one chunk per message in
  #shard-storage, refs `channel:message`, fresh signed CDN URL fetched per
  read, token never sent to the CDN or shown in repr, 429 handling, 5xx and
  network errors transient, 401/403 explained, listing for reconciliation.
- `DiscordSetup`: verify token, invite link with minimal permissions, list the
  bot's servers, find or create #shard-storage.
- Engine routes reads/deletes by each manifest's provider, so files stored
  locally before switching keep working. Remote reconciliation is opt-in only.
- Settings API and Storage screen in the app: paste token, invite bot, pick
  server, connect (does a real upload/download/delete test before switching).

### Tests
- 129 passed, 1 skipped (1 GB opt-in). Discord tests run against an in-memory
  fake API (`tests/fake_discord.py`); no real token or network.
- UI checked in a browser; a dummy token returns "Discord did not accept this
  bot token" from the real API.
- Rebuilt `SharD.exe` (26.7 MB): window opens, server answers.

### Not yet verified
- A live upload to a real bot and server (needs the user's bot token).

### Known limitations
- Chunks are not encrypted yet; Discord can read them. Encryption (Phase 5) next.
- The file list (manifests) and thumbnails live only on the user's PC; losing
  the PC loses the ability to rebuild files from Discord. Manifest backup to
  Discord is a follow-up.
- Uploads are sequential, one 10 MB piece per message.

## 2026-11-27 · Encryption and file-list backup (Phase 5 slice)

### Built
- `services/encryption.py`: AES-256-GCM (`cryptography` 50.0.2). Keyring of
  master keys in `%LOCALAPPDATA%\SharD\keys`; per-file random data key wrapped
  with the master key and bound to the file id; each piece stored as
  nonce || ciphertext || tag with associated data binding file id + sequence.
  Overhead (28 bytes per piece) is counted against the provider cap.
- Recovery key (64 hex chars) shown in the Storage screen. Adding a recovery
  key to another install makes that key's files readable there.
- Old unencrypted files stay readable. Encryption is on by default
  (`ENCRYPT_CHUNKS=0` turns it off for debugging).
- `services/backup.py`: every file stored on Discord gets an encrypted catalog
  entry (manifest + thumbnail + upload time) in #shard-index. Deleting a file
  deletes its entry. Failed backups don't fail the upload; they're retried on
  the next start. Restore reads #shard-index with the keys this PC has.
- Connect now creates #shard-storage and #shard-index.

### Tests
- 156 passed, 1 skipped (1 GB opt-in). New: tamper, swap, cross-file move,
  wrong/missing key, recovery-key restore, new-PC restore end to end via the
  API against the fake Discord, backup entries contain no plaintext names.
- 1 GB opt-in, now encrypted: passed. Split+encrypt+store+verify 5.7 s,
  decrypt+reconstruct+verify 4.2 s, Python heap peak 47.7 MiB, RSS 94.4 MiB.
- SharD.exe rebuilt (30.3 MB): launches, creates a keyring, server answers.

### Known limitations
- Master keys are plain files protected only by Windows user permissions
  (no DPAPI or passphrase yet).
- Not yet tried against a real Discord bot.

## 2026-11-27 · Sign in with Discord (Phase 4 slice)

**Boundary (user and coordinator):** official OAuth2 only. No self-bots, no
capturing or storing the user's Discord account token, no acting as the
user's account. Storage still goes through the user's own bot.

**Checked 2026-11-27** (discord.com/.well-known/openid-configuration and
docs.discord.com/developers/topics/oauth2): token endpoint auth methods
include `none`, allowed for an authorization-code exchange that sends an S256
PKCE `code_verifier` with `client_id`; `S256` is the only challenge method;
the token endpoint accepts form bodies only; the redirect carries `iss`, which
should be checked. Not stated in the docs: whether `http://127.0.0.1` redirects
are allowed (Discord's portal accepts them in practice; to be confirmed on the
user's first real sign-in).

### Built
- `core/discord_oauth.py`: authorization-code + PKCE (no client secret in the
  .exe), `identify` scope only, one-time `state` (10 min), `iss` check. The
  access token reads `/users/@me` once and is then revoked; nothing but the
  profile is kept. (The half-finished version from the previous thread also
  asked for `guilds` and stored access/refresh tokens; both removed.)
- `core/app_state.py`: the app's own session (`session.json` = user id),
  per-Discord-user library under `users/<id>`, resume on start, sign out keeps
  data, files from before sign-in move to the first account that signs in.
  Application ID entered on the sign-in screen, saved in `app.json`.
- `api/auth.py`: `/api/auth/me`, `/client-id`, `/start`, `/logout` (behind the
  per-launch token) and `/auth/callback` (state-protected, HTML-escaped page).
- `UserConfig.settings_for`: builds each user's Settings without touching
  `os.environ`, so a second account on the same launch can't inherit the first
  account's bot.
- `shard_desktop.py`: fixed port 53134 (`SHARD_PORT`) so the redirect
  `http://127.0.0.1:53134/auth/callback` can be registered; if the port is
  taken the sign-in screen says so. `/api/health` answers while signed out
  (the launcher's startup probe used to wait 5 s for nothing).
- UI: `components/SignIn.tsx` first-launch screen (one-time Application ID
  setup with copyable redirect, Sign in with Discord opens the browser, the
  window waits and continues by itself), user name/avatar and Sign out in the
  sidebar.
- Docs: `docs/SETUP.md`, `docs/RECOVERY.md`, README, `.env.example`.

### Tests
- 171 passed, 1 skipped (1 GB opt-in). New `tests/test_auth.py` (15 tests)
  against an in-memory fake of Discord's OAuth endpoints that really checks
  the PKCE verifier: round trip, no secret sent, token revoked and absent from
  disk, replayed and forged `state`, wrong `iss`, user cancel, failed
  exchange, HTML escaping, sign out and resume, legacy files migration,
  Application ID entry, busy port, per-user bot isolation.
- UI checked in a browser against the real backend: setup screen, Sign in
  button, start URL (`scope=identify`, S256, redirect on 127.0.0.1:53134),
  forged callback rejected, signed-in sidebar, sign out back to the sign-in
  screen.
- `SharD.exe` rebuilt (30.3 MB): window "SharD" opens, page 200, `/api`
  without token 401, forged callback 400.

### Live check (reported by the user, 2026-11-27)
- A real sign-in on discord.com went through, and a real picture upload
  through the user's own bot worked.

### Known limitations
- One SharD at a time (fixed port).
- Signing in with a different account on the same PC shows that account's own
  empty library; nothing is shared between accounts.

## 2026-11-27 · Reliability: resume, retries, cancel (roadmap item 1)

**Goal:** a dropped connection or a closed app must not ruin a big transfer.

### Built
- `services/transfers.py`: durable transfer jobs. Each job is a JSON file in
  `users/<id>/transfers/`, rewritten after every stored piece. One worker
  thread runs one job at a time (flat memory and disk use).
  - **Upload:** the window hands the bytes to SharD (`POST /api/files?background=1`
    answers 202 with the job), the job keeps a local copy (`<job>.src`) until the
    file is stored, and records each stored and verified piece plus the file's
    wrapped key. After a crash or restart it continues from the next piece; the
    source is only re-read to rebuild the whole-file hash.
  - **Download (Save in the desktop app):** the partial file is its own
    checkpoint. On resume every piece already in it is re-checked against the
    manifest's per-piece SHA-256 and kept; fetching starts at the first missing
    or bad piece. The file only appears at the chosen place after the full
    size and SHA-256 match.
  - **Retries:** the engine's quick per-piece retries (3 tries) stay; on top,
    a transient error (network, Discord 5xx, rate limit) puts the whole job in
    "retrying" with waits of 5, 10, 20, 40, 60, 60, 60 s. After 8 tries it is
    "failed" but keeps its progress; Retry continues where it stopped.
  - **Cancel:** works while waiting, running, retrying or failed. A running job
    stops after the current piece. A cancelled upload deletes the pieces it
    stored; a cancelled download deletes its partial file.
  - Signing out or switching account pauses the worker; jobs resume at next
    sign-in. Startup cleanup keeps pieces of unfinished uploads (they have no
    manifest yet) instead of treating them as orphans.
- `split_file`: can resume (`done`, `wrapped_key`), reports each stored piece
  (`on_chunk`), can be stopped (`check`), and with `cleanup_on_error=False`
  keeps checkpointed pieces on failure (pieces stored but not checkpointed are
  still deleted).
- `reconstruction.restore_resumable` + `move_into_place`.
- API: `GET /api/transfers`, `POST /api/transfers/{id}/cancel`,
  `POST /api/transfers/{id}/retry`, `POST /api/transfers/clear`. Plain
  `POST /api/files` (without `background`) still waits and answers 201.
- UI (`components/Transfers.tsx`): uploads and saves both listed, with bytes
  done, piece N of M, "Connection problem, retrying in Ns", Cancel (X), Retry,
  and Discard for failed jobs. The list polls once a second only while a job
  is active, and shows jobs resumed from last time on launch.

### Tests
- 182 passed, 1 skipped (1 GB opt-in). New `tests/test_transfers.py` (11):
  background upload via the API, resume after the app closes mid-upload (only
  the missing pieces are sent; startup cleanup keeps the stored ones),
  transient errors retried for the whole transfer with no leftover duplicates,
  give up then Retry continues, cancel a running upload (all its pieces
  deleted), cancel a failed upload, download job and cancel, download of a
  deleted file, restore resuming from a partial file with a damaged piece and
  trailing junk, provider removed, lost local copy. Encryption is on in all of
  them.
- In a browser against the real backend with slow local storage and injected
  failures: killed the server mid-upload (8 of 12 pieces done), restarted, the
  upload continued from piece 9 and the downloaded file was byte-identical;
  "retrying in Ns (try 3)" shown and the upload completed; cancelling a waiting
  and a running upload left exactly the pieces of the finished files.
- `SharD.exe` rebuilt (30.3 MB); starts, page 200, `/api/transfers` answers
  (401 signed out, as expected).

### Known limitations
- The hand-off from the window to SharD ("Preparing") cannot resume: if the app
  closes during it, pick the file again. It is a local copy, so it is fast.
- Cancel takes effect after the current piece (up to 10 MB to Discord).
- Deleting a cancelled upload's pieces on Discord is best effort; if Discord is
  unreachable they stay in the channel (remote cleanup is opt-in).
- Resumable downloads cover Save in the desktop app. The viewer and the
  browser-mode download still rebuild in one go (with per-piece retries).
- Not yet tried live against Discord with a pulled network cable.

## 2026-11-27 · Previews: PDF, video and audio (roadmap item 2)

### Built
- **Range streaming** (`services/streaming.py`, `GET|HEAD /api/files/{id}/stream`):
  answers HTTP `Range` requests (`bytes=a-b`, `a-`, `-n`; 206 with
  `Content-Range`, 416 past the end, 200 for the whole file). Only the pieces
  covering the range are fetched, decrypted and checked against their SHA-256
  in the manifest. The first piece is fetched before headers are sent, so a
  missing or corrupt piece is a proper 500/502, not a silently cut stream.
- **Piece cache:** decrypted, verified pieces stay in memory (64 MB, least
  recently used out, per signed-in library, cleared on delete and sign-out).
  Players re-read headers and the MP4 index and seek back and forth; these
  come from the cache. The next piece is read ahead in the background (2
  workers) so playback over Discord doesn't stall at each 10 MB boundary.
- **Viewer** (`components/Viewer.tsx`): video and audio play from the stream
  (video uses its thumbnail as poster; arrow keys go to the previous/next
  photo or video); PDF and plain text open in the WebView's own viewer
  (pages, zoom, search, print) reading byte ranges. Images unchanged (cached
  thumbnail, then the verified full copy). Formats the WebView can't play
  show a clear message and Download.
- **Video and PDF thumbnails without new native tools:** the app draws a video
  frame (about 10% in, at most 3 s) with the WebView's own decoder, or page 1
  of a PDF with pdf.js, and sends it with `PUT /api/files/{id}/thumbnail`;
  the backend decodes it with Pillow and re-encodes the usual 320 px WebP
  (5 MB limit, videos and documents only). At upload this reads the local
  file, so nothing is fetched back; files uploaded earlier get one the first
  time they are opened. Video tiles get a small play badge.
- **Hardening:** `/content` (inline) and `/stream` only send a file's real type
  for video, audio, PDF, plain text/CSV and common raster images. HTML, SVG
  and anything else go out as `application/octet-stream`, so a stored page
  can't run with the app's origin (and its token). Download keeps the real
  type as an attachment.
- `.mjs` is served as JavaScript (Windows' registry maps it to text/plain,
  which module workers refuse).
- New dependency: `pdfjs-dist` 6.5.438 (front end only, Apache-2.0, free),
  legacy build so it also runs on older WebView2 runtimes. Loaded only when a
  PDF thumbnail is made; adds about 1.8 MB to the .exe. No FFmpeg.

### Tests
- 200 passed, 1 skipped (1 GB opt-in). New `tests/test_previews.py` (18 with
  plain and encrypted variants): range parsing, a range fetches only its
  pieces (plus one read-ahead), ranges across pieces and served again from
  the cache, whole file / suffix / 416 / HEAD / token / unknown file, corrupt
  piece answered as an error, empty file, HTML and SVG never served as a
  page, viewer-made thumbnails (accepted, re-encoded, rejected for wrong
  kinds, junk and oversize), delete clears cached pieces, cache stays within
  its byte limit.
- In a browser against the real backend (encrypted local storage, 256 KB
  pieces): uploaded a 1.9 MB WebM, a 30-page 1.4 MB PDF and an MP3. The
  video got a frame thumbnail during upload, played, and seeked to 0:15
  straight away; the PDF opened in the built-in viewer (1/30 pages) and got a
  page-1 thumbnail the first time it was opened; the MP3 played.
- `SharD.exe` rebuilt (30.9 MB); starts, page 200, the pdf.js worker is
  served as `text/javascript`, `/stream` requires the token.

### Known limitations
- A streamed preview checks each piece but not the whole-file SHA-256 (the
  whole-file check still runs on Download). The PDF viewer's own download and
  print buttons save from the stream, so use SharD's Download for a fully
  verified copy.
- Playback depends on the WebView's codecs: MP4 (H.264/AAC), WebM, MP3, WAV,
  Ogg work; MKV, AVI, HEVC and similar show "can't be played" and need
  Download. No transcoding (that would need FFmpeg).
- A video whose index (moov atom) is at the end of a large file needs the
  last piece before it can start; over Discord that is one extra 10 MB fetch.
- Not yet tried in the packaged app against real Discord (tested with local
  storage in Chromium, which has no H.264; the WebView2 in SharD.exe does).
- Thumbnails made at upload are lost if the app closes before the upload
  finishes; the file then gets one when first opened.

## 2026-11-27 · File management

**Scope (roadmap item 3):** folders (create, nest), rename, move, a trash you
can restore from and empty, and search by name, type, date and folder. The
encrypted file-list backup in #shard-index follows all of it.

### Built
- **Folders:** `services/folders.py`, one `folders.json` per user next to the
  manifests (id, name, parent, times, trashed). Nesting up to 32 levels; a
  folder can't move into itself or below itself; nothing new can go into a
  folder that is in the trash. Folders hold no pieces.
- **Files point at folders** through two new manifest fields, `folder_id`
  ("" = top level) and `trashed_at`. They default to empty, so older manifests
  and backup entries load unchanged. A file whose folder no longer exists
  shows at the top level.
- **Rename / move** rewrite only the manifest (pieces and their encryption are
  untouched: a piece's AAD is the file id and sequence, not the name) and keep
  the upload time.
- **Trash:** Delete in the app now moves to the trash; pieces stay until
  **Empty trash** or **Delete forever**. Trashing a folder hides everything
  under it; restoring it brings the subtree back. Restoring a file whose folder
  is gone or still in the trash puts it at the top level. If some pieces can't
  be deleted while emptying (storage offline), those files stay in the trash.
- **Search:** `GET /api/files` takes `q` (every word must appear in the name
  or folder path, any case), `kind` (comma list), `since` / `until` (day or ISO
  time), `folder` (`root` or an id, with `recursive`) and `trash`. The UI has a
  type filter, a date filter (today, 7 / 30 days, year) and "Everywhere / In
  this folder"; results show which folder each file is in. Matching folders
  are listed too.
- **New routes:** `PATCH /api/files/{id}`, `POST /api/files/{id}/trash|restore`,
  `POST /api/trash/empty`, `GET|POST /api/folders`,
  `PATCH|DELETE /api/folders/{id}`, `POST /api/folders/{id}/trash|restore`.
  Uploads take `?folder=`; a background upload whose folder disappears while
  it runs lands at the top level. `DELETE /api/files/{id}` is still the
  permanent delete.
- **UI:** folder tiles and a breadcrumb path in Drive, New folder, right-click
  Rename / Move to… (folder picker) / Move to trash on files and folders, a
  Trash view with Restore, Delete forever and Empty trash. Uploads and
  drag-and-drop go into the open folder.
- **Index backup (`services/backup.py`):** a rename, move or trash rewrites
  that file's entry (the manifest carries the folder and trash state). The
  folder table is one more encrypted entry (`kind: "folders"`), rewritten on
  every folder change. Entries now carry `saved_at`; restore keeps the newest
  entry per file, so an old copy that couldn't be deleted never wins. A backup
  that fails is marked out of date (`catalog_refs.dirty.json`) and rewritten by
  the next sync; folders made before Discord was connected are backed up on
  connect. Restore on a new PC brings back folders (including empty ones),
  names, places and trash state.

### Tests
- 213 passed, 1 skipped (1 GB opt-in). New `tests/test_file_management.py`
  (13): nested folders and listing, loops and bad ids rejected, rename + move
  keep content and upload time, trash / restore / empty (pieces kept until
  emptied), trashed folder hides and restores its subtree, restore to top
  level when the folder is gone, delete folder for good, search by words,
  folder path, type, date and folder scope, background upload into a folder,
  new PC gets folders + new names + trash state from the index, a failed
  rename backup is retried and the newest entry wins, empty trash removes
  index entries.
- In a browser against the real backend (local storage): opened nested
  folders through the breadcrumb, searched "png" across folders with paths
  shown, moved a file with the folder picker, trashed and restored a folder,
  renamed a file (the extension kept).
- `SharD.exe` rebuilt (32.4 MB); starts, page 200, the new `/api/folders`
  route requires the token.

### Known limitations
- The trash is never emptied automatically (no 30-day purge yet).
- No multi-select or drag-to-move yet; one item at a time from the menu.
- Folder names don't have to be unique (like Google Drive).
- Restore on a PC that already has the library doesn't pull newer names or
  places from another PC; SharD is not a live sync between PCs.
- An older SharD.exe can't read manifests written by this version (they have
  the two new fields).
- Search scans the manifests on each request; fine for thousands of files,
  the planned database would be needed for much larger libraries.

## 2026-11-27: private SharD channels (sharing groundwork)

- `DiscordSetup.ensure_storage_channel` now creates `#shard-storage` and
  `#shard-index` with permission overwrites: `@everyone` (role id = server id)
  denied View Channel; the bot member allowed View Channel, Send Messages,
  Attach Files, Read Message History. Needs only Manage Channels, so the
  invite link is unchanged.
- Existing channels are not touched (would need Manage Roles). Connect returns
  `not_private`, and the Storage screen explains how to switch them to
  Private Channel in Discord, adding the SharD bot.
- Fake Discord keeps `permission_overwrites`. Tests: 3 new or extended in
  `test_discord.py`; full suite 215 passed, 1 skipped.
- `SharD.exe` not rebuilt: PyInstaller couldn't overwrite `dist\SharD.exe`
  because the app was open.
- Sharing plan: docs/SHARING_PLAN.md (links-first update in section 9).

## 2026-11-27: share links (webhook per link)

- User chose webhook links that last until revoked, revoked automatically
  after 30 days, with a "transfer" option that copies the file into the
  recipient's own server and account.
- **Owner (`services/sharing.py`, `storage/discord_links.py`):** Share link
  makes a private `#shard-link-xxxxxxxx` channel (only the bot can see it)
  and a webhook in it. Each piece is read and decrypted with the owner's key,
  re-encrypted with a fresh 256-bit link key (`FileCipher`, AAD bound to the
  share id and piece number) and posted through the webhook. A sealed bundle
  (name, size, SHA-256s, piece message ids, thumbnail, owner name, expiry)
  follows. Link: `shard://link/<webhook id>/<token>/<bundle id>#<key>`.
  Records in `shares.json`. A failed creation deletes its channel.
- **Revoke:** delete the webhook (link dies at once), then the channel;
  failed channel deletes are retried. Expiry: 30 days; a sweep runs at
  startup, hourly while open, and when the Sharing screen loads. The
  recipient's SharD also refuses a bundle past its expiry.
- **Recipient:** `POST /api/links/open` fetches the bundle with the
  webhook token only (no bot token is ever sent), checks it, and lists it
  under Shared with me (`received_links.json`, thumbnails re-encoded).
  Preview streams through the usual `RangeReader` (link key wrapped under the
  recipient's own master key in a manifest built on the fly). Add to my
  SharD rebuilds and verifies the whole file, then queues a normal upload
  job to the recipient's own storage with their own key.
- Bot invite permissions gain Manage Webhooks (`1 << 29`); a bot without it
  gets a message saying to re-invite. Stream route logic moved to
  `range_response` for reuse.
- UI: Share link in the file menu (dialog with link, Copy, expiry date),
  Sharing in the sidebar (open a link, Shared with me with Preview / Add to
  my SharD / remove, Links you made with Copy / Revoke).
- Tests: `tests/test_sharing.py` (7) with two libraries on one fake Discord
  that now has channel delete and webhooks: preview + transfer round trip,
  pieces never in plaintext, private link channel, no auth header on webhook
  calls, revoke keeps the transferred copy, 30-day expiry both sides, wrong
  key, missing Manage Webhooks cleans up, local-only owner told to connect,
  HTTP routes. Full suite 222 passed, 1 skipped. Checked in a browser
  against the fake: share dialog, open, image preview, add, revoke.
- `SharD.exe` rebuilt (32.4 MB).

### Known limitations
- Not yet tested against real Discord.
- Expiry is enforced by the owner's SharD; if it isn't opened after day 30,
  the link keeps working until it is (the recipient's SharD refuses it).
- Making a link copies the whole file (as long as an upload) in one request,
  not a resumable job.
- Links aren't in the #shard-index backup, so a new PC can't revoke links
  made on the old one (deleting the `shard-link-` channel in Discord does).
- A link holder could also post into or delete messages in that link's
  private channel (webhook token trade-off, accepted).
- Pieces already viewed stay in the viewer's memory cache after a revoke
  until SharD closes.

## 2026-11-27: choose how long a share link lasts

- The Share link dialog now asks first: 1, 3, 7, 14 or 30 days, or any
  number from 1 to 30, with the end date shown, then **Create link**.
- `POST /api/files/{id}/share` takes `{"days": 1..30}` (default 30, 422
  outside the range); `Sharing.create(days=...)` checks it too. The bundle's
  `expires_at` follows it, so both the owner's sweep and the recipient's
  SharD use the chosen date.
- Test added (`test_expiry_days_can_be_chosen`); 223 passed, 1 skipped.
  Checked the dialog in a browser against the fake Discord.

## 2026-11-27: fix "Add to my SharD" not showing in Drive

- Bug (reported by the user): after Add to my SharD, the copy didn't appear
  in the recipient's Drive. The Sharing screen refreshed the file list right
  after queuing the upload job, before it finished, and never told the app
  about the job, so nothing polled it or refreshed Drive when it was done
  (and a failed job showed no error).
- Fix: the Sharing screen hands the job to the app (`trackJob`), the same
  path normal uploads use: it shows in Transfers, Drive refreshes when it
  finishes, and a failure shows a message. Checked in a browser against the
  fake Discord; 223 passed.

## 2026-11-27: updates from GitHub releases (v0.1.2)

- `app/__init__.py` has `__version__` (0.1.2); a release tag `v<version>` is
  compared against it.
- `services/updates.py`: `GET https://api.github.com/repos/AnasuryaNalinkanth/SharD/releases/latest`
  (no token, cached 10 minutes). Install downloads the `SharD.exe` asset
  (HTTPS, only from github.com / *.githubusercontent.com), requires and checks
  GitHub's SHA-256 `digest` and the size, renames the running exe to
  `SharD.old.exe`, moves the new one in (rolls back on failure), pauses
  transfers, starts the new exe through a detached `cmd` after a ~3 s wait
  (`ping`; `timeout` fails without a console, measured) and exits. The next
  start deletes `SharD.old.exe`. Run from source, it only links to the
  release page.
- Routes: `GET /api/updates[?fresh=1]`, `POST /api/updates/install`
  (behind the app token).
- UI: banner on launch when a newer release exists (What's new, Update now
  or Download, dismiss); **Check for updates** in the sidebar.
- Tests: `tests/test_updates.py` (10) with a fake GitHub: version compare,
  check, install swaps and restarts, bad checksum / missing checksum /
  foreign download host refused with the exe untouched, routes need the
  token. 233 passed, 1 skipped. Built exe started headless reports 0.1.2 and
  reached the real GitHub API.
- Known limits: v0.1.0/v0.1.1 have no updater, so they must download v0.1.2
  by hand once. The update trusts whatever is published as the latest
  release in that repository. If SharD.exe sits in a folder the user can't
  write to, it points to the releases page instead.

## 2026-11-27: "re-add your bot" check (v0.1.3)

- `DiscordSetup.permission_check(server)`: reads the bot's own member entry
  and the server's roles, ORs the permissions of `@everyone` and the bot's
  roles (Administrator counts as everything) and lists what
  `BOT_PERMISSIONS` needs but the bot lacks. A bot that left the server is
  reported too. Answer includes the invite link with the server preselected.
- `GET /api/settings/discord/permissions` (local-only libraries answer
  `configured: false`).
- UI: on launch and on **Check for updates**, a banner says the bot needs to
  be re-added (with what's missing) and has **Re-add bot**, which opens the
  invite link. Files and settings are untouched by re-adding.
- Tests: permission check (all present, Manage Webhooks missing,
  Administrator, bot not in server) and the route; 235 passed, 1 skipped.
- Version 0.1.3.

## 2026-11-27: Drive usability and version history (feature round, batches 1 and 2)

### Built
- **Multi-select:** a check mark on every file and folder (shown on hover, and
  on all of them once one is picked); Ctrl-click and Shift-click (range) work
  too. With something selected, a plain click adds or removes. Ctrl+A selects
  everything in view, Esc clears, Delete moves the selection to the trash.
  Works in Drive, Recent, Starred, Photos and Trash.
- **Bulk actions** (bar above the list): Download, Move, Star / Remove star,
  Trash; in the trash Restore and Delete forever; Share when one file is
  selected (several files in one link comes with folder links).
  `POST /api/bulk {action, files, folders, folder_id}` does each item on its
  own (one failure doesn't stop the rest) and reports `{done, failed}`.
  File-list backup entries are marked and rewritten in one catch-up pass in
  the background instead of one Discord post per item while you wait.
- **Drag to move:** drag files or folders (or the whole selection) onto a
  folder, a breadcrumb, or **Drive** in the sidebar. Internal drags use their
  own data type, so they never look like an upload.
- **Download a folder / several items as .zip:** right-click a folder,
  **Download as .zip**, or select several items and **Download**. A new
  transfer kind `zip`: each file is rebuilt and verified, then added to the
  zip (photos, video, audio and archives stored as-is, other files
  compressed). Shows in Transfers with progress and Cancel. Needs the desktop
  app (native Save dialog); an interrupted zip starts over from the first file.
- **Starred:** star a file from the right-click menu or the selection bar;
  **Starred** view in the sidebar; a star badge on the card. Stored in the
  manifest (`starred`), so it is in the encrypted file-list backup.
- **Recent:** files opened in the viewer or uploaded lately, newest first (up
  to 100). Opening is recorded on this PC only (`recents.json`), not backed up.
- **Storage meter:** sidebar bar plus a **Storage usage** card on the Storage
  page: total, split by type, older versions and trash, and where it is
  stored (this PC, or each Discord channel; the current server is named).
  On this PC the bar fills against the disk. Discord sets no fixed total
  limit for bot uploads, so there the bar only shows the split.
  `GET /api/storage/usage`.
- **Version history:** uploading a file whose name matches a file already in
  the same folder (ignoring case, not in the trash) keeps the old one as an
  older version instead of a duplicate. The new copy inherits the star.
  Right-click, **Version history** lists versions (open, download, restore,
  delete). Restoring swaps: the old copy becomes current (same name, folder,
  star) and the newer one joins the history. The last 10 older versions are
  kept; older ones are deleted. Deleting a file for good, or emptying the
  trash, deletes its versions too. Versions are ordinary stored files with
  `version_of` set in the manifest, so they are backed up and restored on a
  new PC like any file. Routes: `GET /api/files/{id}/versions`,
  `POST /api/versions/{id}/restore`. An older version can be opened and
  downloaded but not renamed, moved, starred or trashed.

### Tests
- `tests/test_drive_extras.py` (9): stars and the starred filter, recents,
  usage split, bulk move/star/trash/restore/delete with failures, zip job
  (folder tree, trashed file left out, duplicate names renamed), version
  history (re-upload, star carried, restore swap, cap, delete cascade, trashed
  file not superseded). 244 passed, 1 skipped.
- UI checked in a browser against a local library: select, bulk star, drag a
  photo onto a folder, version history restore, Recent, storage card.

### Known limitations
- Recents are per PC.
- A same-name upload always becomes a new version; there is no "keep both"
  prompt (rename the file first to keep both).
- Folders can't be starred yet.

## 2026-11-27: Photos (feature round, batch 3)

### Built
- **Tabs in Photos:** Library, Favorites, Albums, Duplicates.
- **Date taken:** when a photo is uploaded, its EXIF DateTimeOriginal (or
  DateTime) is read with Pillow and kept in the manifest as `taken_at`
  (OffsetTimeOriginal is used when present, otherwise this PC's time zone).
  Photos are grouped and sorted by date taken, falling back to the upload
  date. Photos uploaded before this version keep the upload date.
- **Timeline scrubber:** a rail on the right of Library and Favorites with the
  years marked; hover shows the month, click or drag jumps there. Each month
  gets space in proportion to how many photos it holds.
- **Favorites:** the same flag as Starred in Drive (one concept, shown as
  Favorite in Photos), so it is backed up and shows in both places.
- **Albums:** create (empty, or from a selection with **Add to album**),
  rename, delete (the photos stay), add, and **Remove from album**. A photo can
  be in many albums. Trashed photos are hidden in albums; deleted ones leave
  them; a new version of a photo takes its place. The album table is one more
  encrypted entry in #shard-index (`"kind": "albums"`), restored on a new PC
  (the restore result now counts `albums`). `services/albums.py`,
  `api/photos.py`: `GET/POST /api/albums`, `GET/PATCH/DELETE /api/albums/{id}`,
  `POST /api/albums/{id}/files {add, remove}`.
- **Duplicates:** `GET /api/duplicates` groups photos and videos that are
  identical (same SHA-256) or look the same (equal 64-bit difference hash of
  the thumbnail, so resized or re-saved copies match; one-colour images are
  ignored). Each group has **Keep newest, trash the rest**, and items can be
  selected and trashed by hand. Hashes are cached in memory.
- Backup code generalised: folders and albums are both "tables"
  (`backup_table`), with the same dirty-tracking and newest-wins restore.

### Not built, and why
- **Map view:** needs EXIF GPS plus map tiles; free tile servers have usage
  policies that don't suit an app, and a paid tile service adds cost. Left out.
- **Grouping by faces or objects:** needs a machine-learning model (a large
  download and heavy CPU), so left out to keep SharD small and free.
- Videos have no "date taken" yet (would need parsing the MP4 header); they
  use the upload date.

### Tests
- `tests/test_photos.py` (6): album lifecycle, bad album requests, album
  follows a new version, EXIF date (with and without offset, missing, bad),
  duplicates (identical, similar across PNG/JPEG and sizes, flat images
  ignored, non-media left out unless asked), and a second PC restoring
  albums, stars, versions and dates from the backup. 250 passed, 1 skipped.
- UI checked in a browser against a local library: timeline grouping and
  scrubber jump, Duplicates groups, Add to album from a selection, album
  view, Remove from album.

## 2026-11-27: Sharing extras and playback (feature round, batches 4 and 5)

### Built: sharing
- **Folder and multi-item links:** right-click a folder, **Share link**, or
  select several items and **Share**. The link is a snapshot of what is in
  them now (up to 1000 files; very large selections are refused before any
  upload because the sealed file list must stay under ~6 MB). Bundle
  version 2 lists every file with its path and its own cipher id; version 1
  (single-file) bundles from v0.1.3 still open. `POST /api/shares {files,
  folders, days, password?, to?}`.
- Recipient: a multi-file link shows its file list (preview or add each
  file), and **Add all to my SharD** makes a folder named after the link,
  with the link's subfolders, and one background upload per file.
  `POST /api/links/{id}/save` (all, or `{"index": n}`),
  `/stream?i=n`, `/thumbnail?i=n`.
- **Password links:** the link key after `#` is locked with
  scrypt (N=2^15, r=8, p=1) + AES-256-GCM (`p.` links). Opening asks for the
  password (`X-SharD-Needs: password`); after that the unlocked link is kept
  on that PC only. The owner's list never stores the raw key for these.
  Minimum 8 characters, since anyone holding the link can guess offline.
- **Links for one person (the stricter, named share):** each user has a
  **SharD ID** (`shard://id/...`, an X25519 public key) shown under Sharing
  with a fingerprint to compare. It is derived from the master key, so
  nothing new is stored or backed up, and links sent to it still open on a
  new PC once the recovery key is added (opening tries every key on the PC).
  A `r.` link seals the link key to that ID (X25519 + HKDF-SHA256 +
  AES-256-GCM): only that person's SharD can open it, even if the link is
  forwarded or leaks. People you share with are remembered (`contacts.json`,
  `GET/POST/DELETE /api/contacts`). This uses the existing webhook links, so
  it needs no bot invite on either side (the plan's "invite their bot"
  version is not needed for this).
- New file `services/link_keys.py`; no new dependencies (all in
  `cryptography`).

### Built: playback (batch 5)
- Checked what is possible without new heavy or paid pieces. Edge WebView2
  plays MP4/H.264, WebM (VP8/VP9/AV1) and many MKV files whose codecs it
  knows; HEVC/H.265 only when the PC has hardware support and the HEVC
  extension. AVI, WMV, MPEG-PS/TS, FLV and similar cannot be played by it at
  all. Making those play inside SharD would need FFmpeg (a native tool, ~80
  MB) or ffmpeg.wasm (~30 MB, slow, needs the whole file in memory), so it
  was left out.
- Instead: the viewer still tries MKV and HEVC; for formats it can never play
  (by extension) it skips straight to the explanation; and in the app there
  is **Open in my video player**: a verified, decrypted copy is rebuilt in
  `%LOCALAPPDATA%\SharD\open` and opened with the PC's default app (Films &
  TV, VLC...). Only videos, music and pictures can be opened this way (never
  documents or programs, which could run code). Copies are deleted after a
  day. `Library.copy_for_player`, bridge `open_in_app`.

### Tests
- `tests/test_sharing_extras.py` (6): folder link keeps structure and Add all
  rebuilds it, mixed selection, password link (short, missing, wrong,
  right; no raw key stored), link for one person (stranger refused, friend
  opens, ID stable, contact name), person link opens on a new PC with the
  recovery key, old v1 bundles, routes (locked header, index bounds, save
  one / all, contacts). Plus `copy_for_player`. 257 passed, 1 skipped.
- UI checked in a browser: Share dialog for a mixed selection with the
  three "who can open it" choices; Sharing screen sections. Creating links
  needs Discord, so link creation itself was tested only against the fake
  Discord in the test suite.

### Known limitations
- Folder links are snapshots; files added later aren't in the link.
- A decrypted copy opened in another player sits unencrypted on this PC for
  up to a day.
- Links still carry the webhook token (the trade-off in SHARING_PLAN section 9).

## 2026-11-28: release v0.2.0

- Version 0.2.0 with the whole feature round (Drive extras, version history,
  Photos, sharing extras, open in video player). Root `SharD.exe` updated and
  published as GitHub release v0.2.0, so 0.1.2+ installs offer the update.

## 2026-11-28: Folder sync (desktop backup of a chosen folder)

### Built
- **Folder sync** screen: choose a folder on the PC (native folder picker in
  the app; a path box in browser mode). SharD makes a Drive folder with the
  same name and mirrors the subfolders.
- One-way backup (PC to SharD), `services/folder_sync.py`: a scan walks the
  folder with the standard library (no watcher library or service) and
  compares size and modification time with `sync.json`. New files are
  uploaded, changed files are uploaded again (the old copy goes to version
  history), files deleted on the PC are moved to the SharD trash (never
  deleted for good). Uploads are normal durable transfer jobs (resume,
  retry, cancel, one at a time); each file is copied to the transfer folder
  first, so the original can keep changing.
- Scans run when SharD opens (catching up on everything changed while it was
  closed) and every minute while it is open; **Sync now**, **Pause /
  Resume** and **Stop syncing** (keeps what is in SharD) per folder. Status
  shows files tracked, uploads pending, last check, errors (folder missing,
  SharD folder trashed) and recent activity.
- Skipped: files changed in the last 5 seconds (still being written; next
  scan), Office lock files (`~$...`), temp/partial downloads, desktop.ini,
  Thumbs.db, symlinks. Folders that overlap another synced folder or SharD's
  own data folder are refused.
- Routes: `GET/POST /api/sync`, `PATCH/DELETE /api/sync/{id}`,
  `POST /api/sync/{id}/run`. Bridge: `pick_folder`.

### Tests
- `tests/test_folder_sync.py` (6): first backup with subfolders and skipped
  files, no-op rescan, change becomes a version, delete goes to trash, file
  still being written waits, catch-up after a restart, pause/resume, remove
  keeps files, bad/overlapping/own-data folders refused, missing folder and
  trashed target reported, routes. 263 passed, 1 skipped.
- UI checked in a browser: add a folder, Sync now, status and activity.

### Known limitations
- One way only; edits in SharD don't reach the PC.
- A renamed or moved file is seen as deleted + new, so it is uploaded again
  (the old copy goes to the trash).
- Scans by polling (every minute); a very large folder costs a directory walk
  each minute, no file contents are read unless something changed.
- Sync settings are per PC (`sync.json`), not in the #shard-index backup.

## 2026-11-28: release v0.2.1

- Version 0.2.1 adds Folder sync. Root `SharD.exe` updated and published as
  GitHub release v0.2.1.

## 2026-11-28: tray mode and live folder sync (0.2.2)

### What changed
- **Close to tray.** Closing the window hides it; the local server,
  transfers and folder sync keep running. A tray icon (`pystray`, new file
  `backend/desktop_tray.py`) offers Open SharD (also a double-click), Sync
  now, Pause sync (checkmark), Start with Windows (checkmark, .exe only) and
  Quit SharD. The first hide of each run shows a one-time notification
  saying SharD is still running. If the tray can't start, closing quits as
  before.
- **Single instance.** Launching SharD while it runs (for example in the
  tray) signals a named Windows event (`Local\SharD-show-window`) and the
  running copy shows its window; the new launch exits. No port or HTTP
  route involved, so the old "Port 53134 is in use" message no longer
  appears for a second launch.
- **Start with Windows.** An `HKCU\...\CurrentVersion\Run` value `SharD`
  = `"<path to SharD.exe>" --tray` (no admin rights). `--tray` starts with
  the window hidden. Toggle from the tray menu or the checkbox on the Folder
  sync page (bridge: `get_autostart` / `set_autostart`). Off by default.
  Hidden when running from source.
- **Live folder sync.** `FolderSync` runs a `watchdog` observer
  (ReadDirectoryChangesW) with one recursive watch per unpaused synced
  folder. A change marks that folder dirty; it is scanned once quiet for
  `DEBOUNCE` = 6 s (just over the 5 s "still being written" window), or at
  most `MAX_DELAY` = 30 s after its first change if it never goes quiet.
  Temp/lock file names are ignored. The full scan every 60 s stays as the
  fallback (network drives, a drive plugged back in, missed events), and
  watches are re-checked after every pass (added, removed, paused, folder
  gone or back). Without `watchdog` installed it falls back to polling only.
- **Pause all.** `paused_all` in `sync.json` (survives restarts); the tray's
  Pause sync and a Resume banner on the Folder sync page.
  Routes: `GET/PUT /api/sync/state`.
- New pinned deps: `watchdog==7.1.1` (runtime, no transitive deps),
  `pystray==0.19.5` + `six==1.17.0` (build). `build.ps1` collects the
  watchdog observers and pystray's Win32 backend.

### Tests
- `tests/test_folder_sync.py` (+4): debounce waits for quiet but not past
  `MAX_DELAY`; pause all (also across a restart); a real watcher picks up a
  new file with the periodic scan set to an hour, and a paused folder's
  watch is dropped; `/api/sync/state` routes. 267 passed, 1 skipped.
- Smoke test from source: `--tray` starts hidden with the tray icon; a second
  launch prints "already running; showed its window" and exits while the
  first keeps running.

### Known limitations
- Quitting from the tray is the only way to stop SharD fully; Windows locks
  `SharD.exe` while it runs (the in-app updater already handles this).
- A watcher can't see changes on some network shares; those rely on the
  60 s scan.

### Follow-up: Start with Windows on by default
- The first time the .exe runs (no `autostart-default-applied` marker in the
  data folder) it turns Start with Windows on; after that SharD never turns
  it back on by itself, so switching it off sticks.
- New shared checkbox (`frontend/src/components/Autostart.tsx`) on the
  sign-in screen, the Storage settings page and Folder sync. It waits for
  the `pywebviewready` event, since the bridge can arrive after the sign-in
  screen renders.
- Task Manager: disabling SharD under Startup apps writes an odd first byte
  to `HKCU\...\Explorer\StartupApproved\Run\SharD`; SharD reads that,
  so its checkbox shows off. Turning it on in SharD writes the enabled flag
  back. The exe now carries version info (`packaging/make_version.py`,
  `--version-file`), so Task Manager lists it as "SharD" with publisher
  "SharD".
- `tests/test_desktop_tray.py` (3, using a test value name so the real entry
  is untouched): from source has no autostart; on/off and Task Manager
  disable; default on only once. 270 passed, 1 skipped.

## 2026-11-28: release v0.2.2

- Version 0.2.2 adds tray mode, live folder sync and Start with Windows.
  `main` fast-forwarded to the work branch; root `SharD.exe` published as
  GitHub release v0.2.2.

## 2026-11-28 · SharD 0.3.0: activity log, key change, faster transfers, UI refresh

Version bumped to 0.3.0 in the code. Not tagged or released.

### Activity log
- `services/activity.py`: security-relevant events recorded as they happen:
  sign-in/out, bot connect/reconnect, upload, download (and .zip), trash,
  restore, delete, empty trash, share link create/revoke/expire, opening a
  link someone sent, saving from a link, folder sync start/stop/pause,
  recovery key shown/added, file list restored, key change, app updated
  (noticed at startup when the version changed). Folder sync's own uploads
  aren't logged one by one (the Sync page lists them). SharD can't observe a
  recipient opening one of your links, so that isn't logged.
- Stored in `users\<id>\activity\` as one line per entry, each sealed with
  the master key (AES-256-GCM, same scheme as the index backup, own
  associated data `shard:activity:v1`). Append-only; two files of 2,500
  entries rotate, so the last 5,000 are kept. Unreadable lines (a key the PC
  doesn't have) are skipped and counted.
- Backed up as one more table entry in #shard-index (`"kind": "activity"`),
  batched 30 s after the last change; restore merges every copy by entry id.
- `GET /api/activity` with `type`, `category`, `since`/`until`
  (YYYY-MM-DD, local), `q`, `limit`, `before` (paging).
- UI: Security > Activity, a timeline grouped by day with filter chips, a
  date range and search.

### Change encryption key
- `services/rekey.py` + `api/security.py`. Make a new key (its recovery key
  is shown once), confirm by typing its last 4 characters, then: re-wrap
  every file's content key under the new master key (written to a temp
  file and verified first), swap manifests one by one (only if unchanged
  meanwhile), switch the primary key, re-seal the activity log, upload every
  #shard-index entry again under the new key, delete entries still sealed
  with an old key, then delete the old key files. Unfinished upload jobs are
  re-wrapped too; transfers pause during the change.
- Journaled in `keys\change\journal.json`; resumes at startup and after a
  failure ("Try again"). Old keys and old wrapped keys are kept until the
  new backup is confirmed uploaded.
- Optional full re-encrypt: new content key per file, every piece uploaded
  again (read-back checked), checkpoint per piece, old pieces deleted after
  the new manifest is saved.
- The SharD ID is derived from the master key, so it changes; documented in
  RECOVERY.md and SHARING_PLAN.md.

### Faster transfers
Profiled first with `tools/bench_transfers.py`: the real adapter, engine and
encryption over a simulated connection (`tests/sim_network.py`: 120 ms per
request, 6 MB/s per upload connection, 25 MB/s total up, 12 MB/s per
download, 60 MB/s total down, Discord-style limit of 5 messages per 5 s per
channel). These are assumptions about a home connection, not measurements
of Discord. 100 MB random file:

| | Before | After |
|---|---|---|
| Upload | 29.1 s (3.4 MB/s) | 9.9 s (10.1 MB/s) |
| Download | 11.0 s (9.1 MB/s) | 3.8 s (26.3 MB/s) |
| API requests | 30 | 6 |

Before, the time was all network, one piece at a time: 18.0 s sending, 10.8 s
in the read-back check (message lookup + CDN fetch each). Encryption was
0.07 s. Changes:
- Pieces are one full attachment (20 MiB minus the 28 encryption bytes,
  was 10 MB), so half the requests. Older files keep their piece size.
- Up to 4 pieces move at once (adaptive 1-8: halves on a 429, grows after
  clean requests), while the next piece is hashed and encrypted; memory
  stays at about workers + 1 pieces. Checkpoints stay in order, so resume
  and cancel work as before; pieces sent but not checkpointed are deleted on
  failure.
- Rate limits: per-route buckets from `X-RateLimit-Remaining` /
  `Reset-After`, 429 `retry_after` (and `global`) respected, instead of
  sleeping after the fact.
- One keep-alive connection pool shared by all threads.
- The read-back check uses the link Discord returns with the upload.
- Downloads: pieces fetched in parallel and written at their offsets; links
  for many pieces come from one list call per 100 messages and are refreshed
  when stale (403/404). The partial file is still the checkpoint.
- Video/audio: the piece played, the next two and the last piece are
  fetched ahead; the piece cache is 160 MB.
- Transfers report speed (20 s average) and time left.

### UI refresh
- Tokens: six named colours (paper, ink, stone, lagoon, brick, amber) with
  light and dark values; follows Windows unless the person picks a theme.
- Type: IBM Plex Sans (interface) and IBM Plex Mono (sizes, speeds, years,
  recovery keys), bundled with fontsource. Inter removed.
- Photos timeline is the loud part: large pinned month names with the year
  in mono, pictures edge to edge. The rest is flatter and quieter.
- Long grids and lists render only the rows near the screen past 150 items;
  off-screen months skip layout; thumbnails decode lazily; skeletons only
  while the file list first loads; star, rename and move update at once and
  roll back on error.
- Before/after screenshots in `screenshots/ui-refresh/` (from
  `tools/demo_server.py`, a made-up local library).

### Tests
- New: `test_activity.py` (8), `test_key_change.py` (8), `test_speed.py` (7),
  plus activity cases in sharing and folder sync. Existing tests adjusted
  where behaviour changed (activity entry in #shard-index counts, pieces
  written at offsets, read-ahead count, default piece size).
- Result: 295 passed, 1 skipped (the 1 GB test), 0 failed.

### Known limitations
- Speed numbers are from the simulated network; real Discord numbers depend
  on the connection and Discord's current limits.
- Bigger pieces mean the first frame of a video waits for up to 20 MB.
- Keyboard focus in a windowed list can move past the drawn rows.
- A key change makes the old SharD ID stop working for "only this person"
  links sent to it.

### 0.3.0 build
- `build.ps1` rebuilt `dist\SharD.exe` (31.4 MB, file version 0.3.0). Smoke
  test: started headless on a spare port with a temporary data folder; the
  app page answered 200. Not tagged or published; the root `SharD.exe` is
  still 0.2.2.

## 2026-11-28: release v0.3.0

- Root `SharD.exe` replaced with the 0.3.0 build; `main` pushed and
  published as GitHub release v0.3.0 (asset `SharD.exe`, SHA-256
  `7a01642e932287551f8caf6fc872f303138e7348368949109194cc96cc57a670`).

## 2026-11-28 · Low CPU and RAM in the background

Goal: SharD lives in the tray and starts with Windows, so it should barely
register. Measured first, then changed what the numbers pointed at.

### Measured (before)
- 0.3.0 `SharD.exe --tray` (the person's own copy, idle): 245 MB committed,
  73 MB working set, 7 processes, 0.18% of one core. Same build from source
  with no window shown: 222 MB, of which the hidden WebView2 browser
  processes were about 127 MB and pywebview's .NET runtime about 48 MB. The
  server alone (`--headless`): 46 MB.
- Backend idle was already event-driven (the sync loop sleeps until the
  watcher fires or the fallback scan is due, the transfer worker waits on a
  condition), so CPU was low; memory was the problem. The one recurring cost
  was the fallback full scan of every synced folder each minute.
- Transfers (200 MB file, pieces kept on disk so only SharD's own buffers
  count, 0.25 s per request, Discord's adaptive 4 to 8 parallel): upload peak
  220 MB, download peak 220 MB.

### Changed
- **The window is its own process.** `SharD.exe --window` runs only while the
  window is open; closing it ends the process, so WebView2 and .NET hand back
  everything. Started with Windows (`--tray`), no window process exists until
  Open. The onefile child reuses the running copy's unpacked files (no second
  unpack), gets the URL and token on stdin (not the command line), and closes
  itself if the main process goes away (update restart, crash). Open while it
  is open brings it forward; Quit asks it to close (named events, no polling).
  Its save/zip/open buttons do the dialog in the window and the library work
  through new token-protected `/api/desktop/*` routes (desktop app only).
- **Background power mode** (`app/core/power.py`): with the window closed
  SharD runs at below-normal priority, and in Windows efficiency mode
  (EcoQoS) whenever no transfer is moving. A transfer turns efficiency mode
  off so speed is unchanged; when the last one ends, garbage is collected and
  unused memory is returned to Windows.
- **Transfer buffers:** the upload window follows the adaptive limit (pieces
  no longer wait in memory for a slot), the read-back check hashes the piece
  as it streams from Discord's CDN instead of holding a second copy, and
  decryption reads the ciphertext through a memoryview instead of copying it.
- **Folder sync fallback scan** every 15 minutes instead of every minute
  while the watcher covers every synced folder; back to every minute as
  soon as some folder can't be watched (network drive, drive unplugged).
- A non-default `SHARD_DATA_DIR` is its own instance (own show-window event)
  and leaves the real Start with Windows entry alone.

### Measured (after)
| | before | after |
|---|---|---|
| Tray idle, exe, committed memory | 245 MB (7 processes) | 64 MB (2 processes) |
| Tray idle, exe, working set | 73 MB | 14 to 34 MB |
| Tray idle CPU (one core) | 0.18% | 0.05 to 0.13% |
| Window open, committed | about 250 MB | about 290 MB (same WebView2) |
| Open from tray to window shown | instant (was preloaded) | about 1.8 s exe, 1.0 s source |
| Upload peak buffers, 200 MB | 220 MB | 140 MB, same time (2.3 s sim) |
| Download peak buffers, 200 MB | 220 MB | 162 MB, same time (1.3 s sim) |

Window-open memory is about the same as before; the saving is all the time
the window is closed, which for a tray app is most of the time. The cost is
that opening the window now starts WebView2 fresh (about 1 to 2 s).

Not done: lazy imports (the server's 46 MB is FastAPI, pydantic and httpx,
all needed at start); a memory cap that lowers parallelism (would cost
speed).

### Tests
- New `test_low_footprint.py` (9): desktop routes (token, download and zip
  jobs, errors), window front/close signals, power is a no-op unless the
  desktop app enables it, transfers report busy/idle, streamed read-back and
  the adaptive window, and the fallback scan interval. Plus a streamed read-back case in `test_speed.py`.
- Result: 305 passed, 1 skipped (the 1 GB test).
- `dist\SharD.exe` rebuilt (31.4 MB) and measured above with a scratch data
  folder; not released, root `SharD.exe` unchanged.

## 2026-11-28: release v0.3.1

- Root `SharD.exe` replaced with the 0.3.1 build (the running 0.3.0 copy was
  renamed aside to `.SharD-0.3.0-old.exe`); `main` pushed and published as
  GitHub release v0.3.1 (asset `SharD.exe`, SHA-256
  `fc54b3f3b1e3c05f3c081747a6f69e51ce39a00d1a90a5396767b8424d71b726`).

## 2026-11-29 · Direct transfers (peer to peer)

**Ask:** torrent-like piece transfer between SharD PCs, over the LAN and over
the internet with UDP hole punching, signaling through the user's own
Discord bot, free public STUN only, no paid relay or TURN, Discord as the
fallback whenever a direct connection fails, pieces encrypted end to end and
peers authenticated. For syncing your own PCs and for share recipients
pulling from the sharer's PC while it's online.

### Built (`backend/app/peer/`)
- `stun.py`: STUN Binding client (RFC 5389, XOR-MAPPED-ADDRESS), asking
  stun.l.google.com, stun1.l.google.com and stun.cloudflare.com at once on
  the same socket that will carry the transfer. No new dependencies.
- `crypto.py`: who may connect is a pre-shared key. Own PCs: HKDF of the
  master key (`MasterKey.derive`), so any PC with the recovery key and nobody
  else. Share link: HKDF of the link key and share id; the sharer keeps only
  that derived `peer_key` in `shares.json` (new links), never the link key of
  a password or one-person link. Handshake: ephemeral X25519 both ways, the
  PSK as HKDF salt over the transcript, and a server key confirmation, so a
  PC without the PSK can't complete it and every session has fresh keys.
  Signaling notes are AES-GCM sealed with a key derived from the same PSK.
- `transport.py`: one UDP socket (any port, only open while needed). The
  serving PC sends PUNCH packets to the asking PC's addresses; the asking PC
  sends HELLO to every address it got (LAN and public) and takes the first
  REPLY that passes the key check. After that, AES-256-GCM packets (header as
  associated data, per-direction counter as nonce) carry a reliable stream:
  1150-byte segments, cumulative + selective ACKs, fast retransmit, RTO with
  backoff, slow start and halving on loss, keepalive pings, 30 s idle timeout.
- `protocol.py`: one piece request at a time per link (file, offset, length,
  SHA-256). The serving PC reads from its local copy and checks the SHA-256
  before sending; the asking PC checks it again.
- `signaling.py`: offer and answer are one Discord message: the asking PC
  posts a sealed offer, the PC that has the file edits the same message to
  add its sealed answer, and the note is deleted afterwards. Own PCs use a
  private `#shard-peers` channel (created on first use, only the bot can see
  it); share recipients use the link's webhook (`post_text`, `read_text`,
  `edit_text`, `delete_message` added to `WebhookClient`), and the sharer's
  bot answers through the same webhook.
- `service.py` (`library.peer`): what this PC can serve (synced folders whose
  file still has the synced size and modification time, plus files it
  downloaded, recorded in `peer_seeds.json`); a listener that every 15 s
  makes one channel-list request and only reads notes in a channel whose
  last message changed; `own_source` / `link_source` for downloads.
- Downloads: `fetch_pieces` asks the peer source first for each piece. The
  first ask starts finding a peer in the background and returns None, so the
  download continues from Discord meanwhile; once linked, a free link takes
  the next piece while Discord workers keep fetching others. Any error,
  timeout or mismatching piece drops the link and that piece comes from
  Discord. Used by download jobs, .zip jobs, Open in my video player and
  Add to my SharD (share links). Transfers shows "x MB directly from <PC>".
- UI: **Folder sync > Direct transfers** with two switches (between my PCs;
  let people I share with download from this PC), both on by default, and
  what was received and sent. `GET/PUT /api/peer`; changes go in the
  activity log.

### Measured (this PC)
- Public address from Google's STUN server: works.
- 20 MB over the stream: 24.5 MB/s on loopback, 25.0 MB/s through the LAN
  address (both ends on this PC). With 1% simulated packet loss 9.7 MB/s;
  with 5%, 1 MB/s (still correct).
- Not measurable here: hole punching through two real routers. It works with
  most home routers; routers that give every destination a different port
  (symmetric NAT, some mobile and office networks) usually can't be punched,
  and then Discord is used.

### Tests
- New `test_peer.py` (19): handshake and wrong-PSK rejection, sealed
  signals, STUN parsing and a local STUN server, the stream with 3% loss,
  dead addresses, unexpected hellos; two libraries of one user through the
  fake Discord (link comes up, pieces and a whole download come directly,
  the note is deleted, the download job reports direct bytes and the copy
  becomes a seed); no other PC (plain Discord, no re-ask for 5 minutes); a
  PC without the file stays quiet; an edited local copy is not served; a bad
  piece drops the link; a share-link holder can only ask for that link's
  files; the switches; a password link's recipient pulling from the owner.
- Fake Discord gained text messages, edits (bot and webhook), webhook
  message delete and `last_message_id`.
- Result: 324 passed, 1 skipped (the 1 GB test).

### Known limits
- One peer at a time per download (no pulling from several PCs at once).
- IPv4 only. Previews in the viewer still stream from Discord.
- A share recipient learns the sharer's public IP address while pulling from
  their PC (and the other way round); the second switch turns that off.
- Links made before this version: plain links work (their key is kept);
  password and one-person links have no peer key and stay Discord-only.

## 2026-11-29: release v0.4.0

- Root `SharD.exe` replaced with the 0.4.0 build (the running 0.3.1 copy was
  renamed aside to `.SharD-0.3.1-old.exe`); `main` pushed and published as
  GitHub release v0.4.0 (asset `SharD.exe`, SHA-256
  `6637e51e06bc747a8334d019e6af2c0c973332c84b2636f08a0bcb764a7c9e2c`).

## 2026-11-29: Rust rewrite (0.5.0)

The whole app is rewritten in Rust (`rust/`) and the Python backend is
removed. The React UI is unchanged: the Rust server answers the same API
routes, and the window process provides the same `window.pywebview.api`
bridge (save dialogs, folder picker, open in app, Start with Windows).

### Same data, same protocols
- Manifests, keyring, index backup entries (`SHDX1`), activity lines
  (`SHDA1`), share links and bundles (`SHDL1`), link keys (password and
  person), transfer jobs, `sync.json`, and the direct-transfer handshake and
  packets are byte-compatible with 0.4.0. Checked by tests that ran the
  Python build: a Python-made library restored byte-identical in Rust,
  Rust's writes restored in Python, and a Python PC served pieces to a Rust
  PC over UDP.
- Same data folder (`%LOCALAPPDATA%\SharD`), port 53134, Start with Windows
  entry, single-instance event and exe name, so the 0.4.0 updater installs
  0.5.0 like any other update and everything carries over.

### Built
- Engine: AES-256-GCM through ring (3.9 GB/s encrypt, 3.3 GB/s decrypt here;
  Python 1.8 / 1.7), in-place encryption, pieces read and encrypted while
  earlier ones upload. Manifests are kept in memory instead of re-read from
  disk on every list.
- HTTP server: axum on tokio; Discord through reqwest with the Windows TLS
  stack. Window: wry (WebView2) in its own process; tray: tray-icon.
- A bug found while porting the tests and fixed: a piece checkpointed just
  before the app closed could be deleted on the way out.
- Similar-photo duplicates now also match when re-encoding flips a bit or
  two of the picture hash.

### Measured (`rust/BENCHMARKS.md`)
- Start 44 ms (Python 1,844 ms), idle 11 MB (61 MB), peak during a 400 MB
  upload and download 32 MB (122 MB), local rebuild 272 MB/s (133 MB/s),
  list of 300 files 27 ms (117 ms), exe 12.7 MB (31.5 MB). Tray with the
  window closed: about 1 MB. Discord transfer speed is unchanged.

### Tests
- `cargo test`: 117 tests (engine, Discord over a fake server, API, transfers,
  key change, sharing, direct transfers, sign-in, folder sync with the
  watcher, backup and restore across PCs, activity, photos, previews,
  updates).

## 2026-11-29: Themes (0.6.0)

### Built
- Settings > Appearance (the Storage page is now Settings): System default,
  Default light, Default dark, Classic, Luna, Aero, Minimalistic, Apple,
  Monochrome and a Discord-style look. The choice is kept in localStorage and
  applied before the first paint.
- Every non-default look hides the Windows frame and draws its own
  (`RetroFrame.tsx`): title bar with working minimise, maximise and close,
  drag and edge resize through new `window_*` bridge calls in the window
  process; menu bar and status bar for the period looks; a glass dock for
  Apple. Signing out gives the Windows frame back.
- Classic, Luna and Aero use original icons drawn for SharD
  (`RetroIcons.tsx`): one 32-unit drawing per icon, painted as 16-colour pixel
  art for Classic and with gradients for Luna and Aero.
- All looks are CSS in `themes.css`; Apple is the only one that uses
  backdrop blur (on a few panels). Motion respects reduced-motion.
- Tried and dropped on review: Skeuo, Neon, HUD and Holo.

### Tests
- `cargo test`: 115 passed. UI checked with screenshots of each look against
  mocked data (`screenshots/themes/`).

### Known limitations
- The self-drawn frame was checked in the browser, not by hand in the
  desktop window before release.

## 2026-11-29: Videos, music and YouTube import (0.7.0, not released)

### Built
- **Torrent-style streaming** (`engine/streaming.rs`, `Library::play_reader`):
  video and audio pieces come from this PC's own unchanged copy first (read
  from disk, checked against the piece SHA-256; synced folders and earlier
  downloads count), then from another of the user's PCs over the direct
  link, then from Discord. The piece under the play head is fetched first
  and about 32 MB is read ahead in order (2 to 6 pieces, side by side).
  `GET /api/files/{id}/pieces` is the piece map (in memory, on the way,
  where pieces came from), drawn above the player's timeline.
- **Video player** (`VideoPlayer.tsx`): own controls in every theme,
  buffered ranges and piece map, hover times, 0.5x to 2x, picture in
  picture, full screen (the window too, through `window_fullscreen`),
  keyboard (Space/K, J/L, arrows, 0-9, comma/period frame steps, < >, M, F)
  and resume where you stopped (per PC). **Videos** view: Continue watching
  and all videos.
- **Music tags** (`media/tags.rs`): a small reader written for SharD (no new
  crate): ID3v2.2/2.3/2.4 (unsynchronisation, extended headers, UTF-16,
  APIC/PIC covers) and ID3v1, MP3 running time (Xing/Info, VBRI, else CBR),
  MP4/M4A atoms (moov anywhere, mvhd/mehd, ilst, covr), FLAC (STREAMINFO,
  Vorbis comments, PICTURE), Ogg Vorbis/Opus (comments across pages, last
  granule) and WAV (fmt/data, LIST INFO). Every size is checked and capped
  (16 MB of tags, 8 MB cover); a fuzz test mutates samples 1,600 times.
  Tags are read at upload from the local file; songs stored before 0.7 are
  read by a background scan that fetches only the pieces holding the tags
  (at most 6 per file). Tags live in the manifest (`media`, ignored by older
  builds), so they travel with the encrypted file-list backup; the cover
  becomes the file's thumbnail.
- **Music** (`Music.tsx`, `player.ts`): Songs (search, sort), Albums,
  Artists, Playlists (stored like photo albums in `playlists.json`, backed
  up as a `playlists` table), queue with reorder, shuffle, repeat all/one,
  volume, Media Session (media keys). Gapless: the next song is loaded in a
  second element and started at the end of the current one by a timer
  aimed 12 ms early, with `ended` as the fallback. Opening a song in Drive
  plays it in the bar with the songs around it.
- **Background play from the tray**: while music plays, closing the window
  hides it (the window process stays; `player_playing` over the bridge).
  The tray menu shows what is playing with Play/Pause, Next track and
  Previous track (three named events into the window process). Three
  minutes after the music stops while hidden, the window closes for real
  and WebView2 gives its memory back.
- **YouTube import** (`media/ytdlp.rs`, `Import.tsx`): paste a link, choose
  Video (best, 4K to 360p) or Audio only (M4A as sent, or Opus/MP3 with
  FFmpeg) and a folder. yt-dlp runs as a child process (no console window,
  `--ignore-config --no-playlist`, a size limit, the link after `--`) in a
  work folder under staging; its progress lines drive the progress bar.
  The result goes through a normal upload job (resumable, encrypted,
  "Imported ... from YouTube" in the activity log); the video thumbnail
  becomes the file's thumbnail (cropped square for songs). Links are
  rewritten to `https://www.youtube.com/watch?v=ID` from an 11-character
  id, so nothing else ever reaches yt-dlp.
- **Helpers**: yt-dlp, FFmpeg (yt-dlp's own Windows builds) and Deno are
  found in `%LOCALAPPDATA%\SharD\tools` or on PATH (Node.js on PATH also
  works as the JavaScript runtime), or fetched on request from each
  project's GitHub releases: GitHub hosts only, size-capped, and checked
  against the SHA-256 GitHub publishes for the asset; from a zip only the
  named files are taken out. `--js-runtimes` is passed only to yt-dlp
  2025.11 or newer.

### Checked
- Real files made with FFmpeg on this PC (MP3 with ID3v2.3 and a cover, M4A
  with covr, FLAC, H.264 MP4) through the real server: tags, track numbers,
  running times and covers all read correctly; the MP4 streamed and played
  with seeking.
- UI checked with screenshots in nine looks (`screenshots/media/` has a
  few); two fixes came out of it (the queue panel is no longer an `aside`,
  which the retro looks style as the sidebar; helper rows stack in narrow
  columns).

### Tests
- `cargo test`: 131 passed (new: tag reader units and fuzz, yt-dlp link and
  argument rules, output picking and naming, square covers;
  `tests/media.rs`: tags at upload and by scan, playlists, streaming from
  the local copy with the piece map, a whole import with a stand-in
  yt-dlp, and yt-dlp's error coming back readable).

### Known limits
- Not tried by hand in the desktop window: background play and the tray's
  music items (SharD has to be quit from the tray and the new build
  started).
- No real YouTube download was made while building (a stand-in yt-dlp
  covers SharD's side). An import isn't resumed after SharD closes (the
  upload it hands over to is).
- Gapless is a timed handoff (a few ms), not audio stitched in Web Audio.
  Resume positions are per PC. Share-link files still stream from Discord
  only.

## 2026-11-29: release v0.7.0

- Root `SharD.exe` replaced with the 0.7.0 build (the running 0.6.0 copy was
  renamed aside to `.SharD-0.6.0-old.exe`); `main` pushed and published as
  GitHub release v0.7.0 (asset `SharD.exe`, SHA-256
  `5b6ed9b266c3aece9d96c15971732be87be31b3b120a6fad9b4f57355dbe20de`).

## 2026-11-29: setup wizard (0.8.0)

Releases move from a bare `SharD.exe` to a standard Windows setup,
`SharD-Setup.exe`, built with Inno Setup (free) from `installer/SharD.iss`
by `build.ps1`.

- **Where:** per user, `%LOCALAPPDATA%\Programs\SharD` (Inno `{autopf}` with
  `PrivilegesRequired=lowest`). No admin prompt, the updater can replace
  files there without UAC, and it matches the per-user HKCU Run entry.
  Program Files was ruled out because every update would then need admin.
- **Wizard:** Start menu entry always, desktop shortcut as an unticked
  checkbox, optional "download the YouTube import tools" (runs
  `SharD.exe --get-media-tools`, which reuses the yt-dlp module's GitHub +
  SHA-256 fetch for whatever is missing), launch at the end. Uninstaller
  registered in Settings > Apps.
- **WebView2:** installed only if the EdgeUpdate `pv` value is missing
  (HKLM 32/64 and HKCU). The Microsoft Evergreen bootstrapper is bundled;
  `build.ps1` downloads it once into `build\installer\` and refuses it unless
  its Authenticode signature is valid and from Microsoft Corporation.
- **Data:** `%LOCALAPPDATA%\SharD` is never touched, including on uninstall
  (the uninstaller says where it was kept).
- **Running copy:** every SharD process (app and window) now holds the
  `Local\SharD-running` mutex (`winapi::hold_running_mutex`, skipped when
  `SHARD_DATA_DIR` is set). Setup and the uninstaller ask you to quit
  SharD from the tray while it exists; silent runs wait up to 60 s.
  Restart Manager is off (`CloseApplications=no`).
- **Start with Windows:** SharD still sets it on its first start. After
  install, if the Run value points at any SharD (an old portable exe), setup
  repoints it to `"{app}\SharD.exe" --tray`; an "off" choice is left alone.
  Uninstall removes the Run and StartupApproved values only if they point
  into the install folder. `refresh_autostart` also repoints on start.
- **Updater (`updates.rs`):** an installed copy (`unins000.exe` next to the
  exe) downloads the `SharD-Setup.exe` asset (same GitHub-only, size-capped,
  SHA-256-required rules), stages it as `SharD-update-setup.exe`, starts it
  with `/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /SP- /UPDATE` and exits.
  Setup waits for the mutex, installs, and starts SharD again. A portable
  copy swaps in the `SharD.exe` asset as before; if a release has none it
  opens the setup wizard (`/SP- /UPDATE`), which moves it to the installed
  layout. The next start deletes the staged setup. `Restart` now gets a
  `Relaunch` (`Exe` or `Setup`).
- **Release assets:** the setup only. 0.8.0, the first with the setup, also
  carries `SharD.exe` because 0.7.0 copies only look for that name.
- **Git:** root `SharD.exe` removed from the tree and ignored (the local file
  stays). Its old versions are still in history; removing them needs a
  history rewrite and a force push, so that waits for the user.

### Tests
- `cargo test`: 132 passed (new: `updates_installed_copies_run_the_setup`:
  installed copy runs the silent setup and leaves SharD.exe alone, refuses a
  release without the setup, portable copy falls back to the wizard or swaps
  the exe; staged setup cleaned up on next start).

### Known limits
- Unsigned, so SmartScreen warns on the setup too (code signing costs money).
- Tried on this PC (Inno Setup 6.7.3, setup 7.7 MB): silent install with the
  desktop shortcut put SharD.exe and the uninstaller in
  `%LOCALAPPDATA%\Programs\SharD`, created Start menu and desktop shortcuts
  and the Apps entry (version 0.7.0, the Cargo version); WebView2 was
  already present so it was skipped. A `/UPDATE` run waited while the
  `Local\SharD-running` mutex was held, carried on within a second of its
  release, repointed a Run value from the old portable exe to the installed
  one, and started the installed SharD, which opened the existing data
  signed in. Not tried: the interactive wizard pages, uninstall, the
  media-tools download, and a real update from a GitHub release.
- Testing note: commands run from the Claude desktop app's shell live inside
  its MSIX package, so their HKCU registry writes are virtualized (files are
  not). The first test installs registered the uninstaller only in that
  private hive, so Settings > Apps didn't list SharD. The wizard started
  through `explorer.exe` (outside the package) registered it for real, and
  SharD 0.7.0 then showed in Settings > Apps > Installed apps.

## 2026-11-29: release v0.8.0

- Version 0.8.0 in `rust/Cargo.toml`; `cargo test` 132 passed; built with
  `build.ps1`. Published as GitHub release v0.8.0 with two assets:
  `SharD-Setup.exe` (SHA-256
  `8c4d5343b29519493da137adda9dd828648c716f25f5562c80664f557fcb8ad5`) and,
  for this release only, `SharD.exe` so 0.7.0 copies can update
  (`673ea95f81d67734da950642ebc74b9bfb1480e061edf96ade1d0d4739783e86`).
- The old `SharD.exe` versions stay in git history on purpose (the user's
  choice); the exe is just no longer in the tree.

## 2026-12-07: albums and playlists from YouTube (0.9.0)

**Ask:** paste a YouTube Music album or track link and have it backed up in
SharD, organized.

### Built
- `media/ytdlp.rs`: `youtube_link` accepts a single video (as before), a
  playlist (`/playlist?list=`) or a YouTube Music album (`OLAK5uy_`
  playlist or `music.youtube.com/browse/MPREb_…`), rewritten to a canonical
  link. A watch link that also names a list is that one song. Mixes (`RD…`)
  and private lists (`WL`, `LL`, `LM`) are refused, as are ids starting
  with `-`. The link still goes after `--`.
- One yt-dlp run per list: `--yes-playlist --ignore-errors -I :300
  --no-write-playlist-metafiles`. A new `--print after_move:SHARDF
  %(.{…})j` line hands SharD each finished file with its tags, so every
  song goes to Transfers (and so to Discord) as soon as it's ready, while
  the rest download. The file path must be inside the import's work folder.
- `--no-quiet` added for every import: `--print` implies quiet, so the
  0.7.0 importer never saw yt-dlp's progress lines (the bar sat at 0 until
  the end). Found while testing with the real yt-dlp.
- Organizing (on by default, "File songs into Music › Artist › Album"):
  album songs go to `Music/<album artist>/<album>` (or under the chosen
  folder), named `01 - Song.m4a`; a playlist goes to `Music/<playlist>` and
  also becomes a SharD playlist; a single song with an album goes to its
  album folder. `Library::folder_path` reuses folders of the same name, so
  a second import of an album adds new versions instead of duplicates.
- Tags: `Library::tag_hints` holds what yt-dlp knew (title, artists, album,
  album artist, track number = album position, year); they are merged over
  the file's own tags when the upload is stored, so they reach the
  #shard-index backup even without FFmpeg. With FFmpeg the track number is
  also written into the file (`--parse-metadata playlist_index:%(track_number)s`).
  The song's square-cropped thumbnail is its cover.
- Import view: one box for videos, songs, playlists and albums; a YouTube
  Music or album link switches to Audio only; album/playlist jobs show
  "Track 3 of 12: Song", where the files went, and "11 of 12 handed to
  Transfers (1 unavailable)". Cancelling keeps the songs already handed over.

### Tests
- `cargo test`: all suites pass (lib 39, media 5 + 1 ignored). New:
  `list_links`, `list_arguments_and_tags` (unit) and
  `youtube_album_import_is_filed_and_tagged` (stand-in yt-dlp: album with
  one unavailable song, folders, tags, cover, re-import reuses folders,
  playlist import makes a SharD playlist, organizing off).
  The `sync` suite hung once in the full run (file watcher under load) and
  passed on its own in 6 s; it doesn't touch this change.
- Ignored `real_album_import` against the real yt-dlp 2026.08.19 and a real
  YouTube Music album page (a royalty-free library album): three songs
  downloaded in about 30 s, filed in `Music/Royalty Free Music/Royalty Free
  Music Library V2 (50 Songs)`, cancel kept them, and the stored song read
  back as title "The Chill Zone", artist and album artist "Royalty Free
  Music", track 1, year 2015, 267 s, with a cover.
- `npm run build` and `build.ps1`: `dist\SharD.exe` 13.9 MB, `dist\SharD-Setup.exe` 7.7 MB.

### Known limits
- Not tried in the desktop window yet, and not against real Discord.
- A re-import downloads every song again (they become new versions).
- Multi-disc albums are numbered straight through (YouTube gives no disc number).
- First try in the app failed with "yt-dlp: [WinError 448] ... untrusted
  mount point: ...\OpenAI\Codex\bin": a junction on the Windows PATH that
  Windows won't let yt-dlp's process open. SharD now hands yt-dlp a PATH
  without junctions, symlinks or folders it can't open (`usable_path`);
  FFmpeg and the JS runtime are passed by full path, so nothing needed is
  lost. New unit test `path_without_links`.

## 2026-12-07: release v0.9.0

- Version 0.9.0 in `rust/Cargo.toml`; media tests pass; built with
  `build.ps1`. Published as GitHub release v0.9.0 with `SharD-Setup.exe`
  (SHA-256 `74ff537a4b8278fa536f15bb0a4a9d792e3178ff931342f73d58943268e86f28`).
- 2026-12-08: the user tested 0.9.0 on their PC (installed copy, real
  Discord) after the PATH fix and confirmed the YouTube Music album import
  works.

## 2026-12-09: no Visual C++ Redistributable needed

- SharD.exe (0.9.0 and older) imported `VCRUNTIME140.dll` and
  `VCRUNTIME140_1.dll`, so a PC without the Visual C++ Redistributable
  couldn't start it. `rust/.cargo/config.toml` now links the C runtime
  statically (`+crt-static`): the exe imports only Windows' own DLLs (the
  Universal CRT is part of Windows 10 and 11). No redistributable to ship,
  download or install; the exe grew from 13.8 to 14.0 MB.
- Checked: import table of the release build, a headless start answering
  HTTP 200, `cargo test` 136 passed (1 ignored).
- With WebView2 already handled by the setup, SharD itself needs nothing
  else installed. yt-dlp, FFmpeg and Deno stay optional (ROADMAP item 6
  plans bundling them).

## 2026-12-09: requirements as setup components

- The setup's tick box for media tools became a **Select Components** page
  (Inno `[Types]`/`[Components]`): SharD (fixed), Microsoft Edge WebView2
  Runtime (fixed; its label, `{code:WebView2Label}`, says "already on this
  PC" or "will be installed"), and YouTube import tools with yt-dlp, FFmpeg
  and Deno as separate ticks. Types: Full (default), SharD only, Custom.
- `SharD.exe --get-media-tools ytdlp,ffmpeg` fetches only the listed tools
  (no list = all three; ones already present, own copy or PATH, are
  skipped). Setup passes the ticked ones and skips the step on `/UPDATE`.
- Checked: setup compiles; with PATH cleared, `--get-media-tools ytdlp`
  fetched only yt-dlp (23.6 MB, checksum verified) into a scratch data
  folder; `cargo test` 136 passed. The wizard page itself not clicked
  through yet.

## 2026-12-09: MIT license, CI build, code signing policy

- Added `LICENSE` (MIT, the user's choice) and `license = "MIT"` in
  `rust/Cargo.toml` and `frontend/package.json`. The repo was public but had
  no license, so it wasn't legally open source.
- `.github/workflows/release-build.yml`: on a `v*` tag or by hand, GitHub's
  Windows runner runs the tests and `build.ps1` (Inno Setup from
  Chocolatey) and uploads `SharD.exe` and `SharD-Setup.exe` as an artifact.
  Publishing stays manual.
- README: License, Code signing policy (SignPath Foundation's required wording,
  roles, marked as applied-for) and a privacy statement listing every host
  SharD talks to.
- Why: SmartScreen's "Unknown publisher" warning. SignPath Foundation signs
  OSI-licensed projects for free; the certificate names "SignPath Foundation"
  as publisher. Still to do: the user enables 2FA on GitHub and SignPath,
  applies at signpath.org/apply, and once accepted the workflow gets the
  SignPath signing step (their GitHub Action) with an approval per release.

## 2026-12-11: SignPath Foundation declined

- SignPath Foundation turned the application down for now: the free program
  needs public signals first (stars, forks, contributors, articles or
  discussions, sustained activity). Reapplying later is welcome; a paid
  SignPath subscription is the other route they offered.
- README's Code signing policy no longer carries their credit line; it says
  releases are unsigned and how to get past SmartScreen. The CI build stays.

## 2026-12-11: file index on SQLite (0.10.0, stages 1, 2 and 5 of SQLITE_PLAN)

Built in a cloud session from the GitHub repo (the user's PC was offline);
Windows exe from the GitHub Actions workflow.

- **Stage 1:** `rusqlite` 0.44 with `bundled` (SQLite compiled in, no DLL;
  default features off). New `index_db.rs`: `index.db` next to `manifests`
  (`<name>.index.db` for other folder names, so tests can keep stores side by
  side), WAL, `synchronous=NORMAL`, `foreign_keys`, `secure_delete`, a
  `schema_version` row (a newer schema is refused with a "update SharD"
  message), `files` + `chunks` tables as in the plan. `ManifestStore` keeps
  its API and RAM cache; the backend is the database or (fallback) the JSON
  folder. `save()` still sets the upload time to now, `save_keep_time()` and
  `set_mtime()` keep/set `created_at`. New `save_many()`: one transaction.
  Restore from `#shard-index` now uses it, so a failure halfway restores
  nothing. Backup wire format unchanged (still `Manifest::to_json()`), so
  0.9.0 and 0.10.0 backups restore into each other. The legacy pre-sign-in
  move also carries `index.db`.
- **Stage 2:** `migrate_json()` on open when `manifests/` holds `*.json`:
  parse with the existing validator, insert in one transaction (mtime as
  `created_at`), read every row back and compare all fields (floats
  bit-for-bit), write `meta` (time, count, unreadable count), commit, then
  rename the folder to `manifests.pre-sqlite-0.10.0` (`-2`, `-3` if taken).
  Any mismatch rolls back, deletes the index if this run created it, and the
  profile stays on JSON until the next start. Entries already in the index
  are never overwritten by a JSON copy (crash between commit and rename, or
  files saved by 0.9.0 after a downgrade). Unreadable JSON files are logged
  and stay in the renamed folder.
- **Checked:** the window process (`--window`) never opens a library, and
  the updater only offers strictly newer versions, so it can't roll a user
  back to 0.9.0 by itself.
- **Tests:** new unit tests for every-field round-trip, rollback, newer
  schema, migration (with an unreadable file), failed read-back staying on
  JSON then succeeding next start, crash before the rename. `cargo test` on
  Linux: all suites pass (48 lib tests + integration suites).
- **Not tested yet:** the move on the user's real library (41 manifests on
  DisPC). Next: run 0.10.0 against a copy of `users/<id>` first, compare the
  file list, then the real profile.
- **Stage 5:** version 0.10.0, docs (README, ROADMAP, RECOVERY, CHANGELOG, this file,
  SQLITE_PLAN). Not released; release when the user asks.
- 2026-12-12: tested on the user's PC (DISPC2). On a copy of the real
  profile, 40 of 40 manifests moved, every field and upload time identical,
  no warnings; first open 40 ms, later opens 2.6 ms; `index.db` 76 KB vs
  49 KB of JSON. Then the real profile: 0.10.0 installed over 0.9.0 from the
  CI build, log "Moved 40 file manifests into the file index (0 already
  there, 0 unreadable)", the user confirmed the library looks right.
  Added `CHANGELOG.md`.

## 2026-12-18: everything in the database (0.11.0, SQLite stages 3 and 4)

Built in a cloud session; Windows exe from the GitHub Actions workflow.

- **Schema 2** (`index_db.rs`): `folders`, `collections` +
  `collection_files` (kind "album" / "playlist", open to future kinds),
  `recents`, `backup_refs` (reference + dirty mark per key).
- **Stage 3** (`library/tables.rs`): `migrate_side_files` moves the six side
  JSON files in one transaction with a read-back check and per-file `meta`
  rows, then renames them to `*.pre-sqlite-0.11.0`. Failure: rollback, all
  side tables stay on JSON this run (`Persist::Json`). `FolderStore`,
  `AlbumStore`, `RecentStore` and the new backup `RefStore` work on either
  backend and write only touched rows.
- **Stage 4:** `ManifestStore::select(FileFilter)`, `version_counts()`,
  `version_count()`, `storage_refs()` replace `items()` scans in listings,
  search, versions, albums, zip, delete/empty trash, music, key change and
  the orphan clean-up. The whole-library RAM cache is now JSON-fallback
  only; SQLite profiles keep a 256-entry cache for `get()`.
- **Rule** (user, 2026-12-18): future kinds of data, media types included,
  go in `index.db` and migrate automatically. Written down in SQLITE_PLAN.md
  section 10 and at the top of `index_db.rs` / `tables.rs`.
- **Tests:** unit tests for the move (all six files, failed read-back keeps
  JSON then succeeds, crash before rename doesn't undo later changes),
  backup refs/marks, folders and playlists on both backends;
  `tests/sqlite.rs` builds a real 0.10.0 layout (schema 1 + JSON files),
  opens it with 0.11.0 and checks every listing is identical, then changes
  survive a restart; query vs in-RAM filter agree on 5,200 files.
- **Not tested yet:** the move on the user's real library.

## 2026-12-23 · 0.12.0: SharD for macOS

**Scope:** the Windows app as a Mac app, with nothing left out, at no cost.

### Built
- `SharD.app`, one universal program (arm64 and x86_64), macOS 13.3 or newer
  (the first with WebKit 16.4, which the interface needs). `build-macos.sh`
  makes the disk image and the update zip; the Release build workflow runs it.
- **Same two processes as on Windows.** The menu bar app (no Dock icon) holds
  the server and folder sync; the window is its own process with a Dock icon
  and WebKit, gone when closed. They talk over the window's stdin and stdout
  (`desktop/host_macos.rs`) instead of Windows named events.
- **Single instance:** a lock file in the data folder plus a socket that asks
  the running copy to show its window. Opening SharD.app again from Finder
  arrives as macOS's "reopen" event.
- **Open at login:** a LaunchAgent (`desktop/macos.rs`), on by default once,
  like Start with Windows. It follows the app if it is moved.
- **Updates:** `SharD-macOS.zip`, checked against GitHub's SHA-256, unpacked
  next to the app, `codesign --verify`, two renames, reopened after exit; the
  old app is put back if anything fails. From the disk image SharD asks to be
  moved to Applications first, since it can't update itself there.
- **Quiet in the background:** App Nap is off (it would stall folder sync);
  instead SharD lowers itself to background priority while the window is
  closed and nothing is transferring.
- **YouTube tools:** yt-dlp's Mac build, Deno's, and static FFmpeg builds
  from the Shaka project (yt-dlp's FFmpeg builds have no Mac version).
  Homebrew and MacPorts folders are searched too, because an app opened from
  Finder doesn't get the shell's PATH.
- The menus a Mac app needs: without an Edit menu, Cmd+C and Cmd+V do
  nothing in a web view.

### Found on the way
- WebKit in an app window has no `confirm()`: it answers "No" without showing
  anything, so Sign out, Empty trash, Delete, Revoke and Update would have
  silently done nothing. All twelve now use SharD's own box
  (`components/Ask.tsx`), on Windows too.
- The folder watcher needs its macOS part (FSEvents) switched on in
  `Cargo.toml`.
- The YouTube import tests ran only on Windows; they now run everywhere.

### Known limitations
- No Apple Developer ID or notarization ($99 a year), so the first start
  needs **Open Anyway**, and macOS can ask for folder permissions again after
  an update.

## 0.12.1: Discord sign-in help (2026-12-23)

Report from a real Mac: Discord answered "Invalid OAuth2 redirect_uri" after
**Sign in with Discord**. The address SharD hands to the Mac's browser was
checked on GitHub's Macs (`open` passes it on unchanged), so the application
whose ID was entered most likely lacks the return address. The setup screen
invited that: it cut the address off, and nothing in SharD explained Discord's
message. Both are fixed, with a link straight to the application's OAuth2 page.

## 0.13.0: setup that finishes (2026-12-24)

Report: people finished the first sign-in, thought they were done, and never
found the bot setup in Settings, so their files stayed on one computer.

### Built
- `components/Onboarding.tsx`: sign in, connect storage, save the recovery key,
  with the same progress line on every screen. It replaces the app inside the
  window (retro frames included) while it is open. Settings and the reminder
  open the same guide, so there is one way to connect a bot, not two.
- After the invite opens, SharD asks Discord every 3 seconds (up to 10 minutes)
  which servers the bot is in and connects to the new one.
- How far setup got is the `setup` row in `index.db`'s `meta` table, set with
  `PUT /api/settings/setup`: `later`, `local`, `key` or `done`. No row and no bot
  token means nobody was asked yet, which opens the guide.

### Tests
- `installer/try/fake-discord.cjs` stands in for Discord, so the packaged apps
  can go through the whole setup without an account.
- New `windows-try` job: the built SharD.exe in its own WebView2 window, from
  the first screen to a connected bot, then Empty trash. The Mac smoke test does
  the same setup in SharD.app and finds buttons by name instead of by place
  (`installer/macos/ui.swift`).

## 2026-12-25 · SharD for Android

The desktop design carries over whole: the Rust core runs its local server
inside the app's process (`rust/android`, two JNI functions) and a web view
shows the same React interface from it. `rust/src/app/server.rs` is the start-up
both the desktop programs and Android share. The Java shell (`android/`) has no
libraries, only the platform's own classes.

- **HTTPS:** rustls on the ring we already use, with Mozilla's authorities,
  because Android has no system TLS for native code. The desktops keep the
  system's.
- **Sign-in:** the browser on the phone returns to `127.0.0.1:53134` like on a
  PC. A foreground service keeps SharD from being frozen meanwhile.
- **Background work:** the same service runs while transfers or music do, holds
  a wake lock, and ends by itself.
- **Security:** plain HTTP is allowed to 127.0.0.1 only, the data folder is
  private and excluded from backups, and other apps can read only a file SharD
  just opened in them.
- **Left out:** folder sync (scoped storage) and YouTube import (Android refuses
  to run downloaded programs).

## SharD for iPhone and iPad (2026-12-25, not released)

- `rust/ios` is a static library with four C functions; `ios/SharD.swift` is the
  whole shell. `build-ios.sh` compiles it with `swiftc`, so there is no Xcode
  project to keep.
- **Free route (surya's decision):** no paid Apple account. The .ipa is unsigned
  and each person signs it with their own free Apple ID, for 7 days at a time.
- **Sign-in:** Discord opens in a browser on top of SharD
  (`SFSafariViewController`). In Safari itself, iOS would put SharD and the
  server that waits for Discord's answer to sleep.
- **Sleep:** iOS closes the listening socket of a sleeping app.
  `Server::listen_again` opens it again when SharD is back in front.
- **Touch and hold:** WebKit on iOS sends no `contextmenu`; `phone.ts` makes one.
- `installer/try/ios.mjs` drives the app in the simulator through a hook that is
  only compiled into the simulator build (`-D TRY`).

## 0.14.0: Monochrome by default, and Whitespace (2026-12-25)

### Built
- Monochrome is the starting look. Whitespace is its light edition: the same
  CSS (`.retro-mono`), whose greys are now `--m-*` tokens that each of the two
  sets for itself.
- Default light, Default dark and System default are removed. `savedTheme()`
  (`Appearance.tsx`) and the script in `index.html` move a saved `light` to
  Whitespace and everything else that no longer exists to Monochrome. System
  default was stored as "nothing saved", so it can't be told apart from a new
  install and becomes Monochrome too.
- The sidebar is grouped (`nav` in `App.tsx`; `.nav-head` in `themes.css`).
  Settings, Security, themes, updates and sign-out are in the account menu, and
  Upload became New. `ContextMenu` draws these menus and the right-click ones; a
  `'-'` among its items is a line.
- Every look now draws its own window, so the code for a look with the system's
  frame is gone. Signing out still gives the system's frame back.

### Tests
- `windows-try` checks the starting look and the move of old looks in the real
  window. The Mac smoke test goes through the app by button name and switches
  to Whitespace and Classic.

## 0.14.0: metadata removal (2026-12-25)

Request: remove metadata from photos and videos before encrypting them.

### Built
- `rust/src/media/strip/`: finds the format by content, never by name, and
  never decodes a picture. JPEG, PNG, GIF and WebP are written again without
  the metadata. TIFF, raw photos, MP4/MOV/HEIC/AVIF/JPEG XL, MKV/WebM, AVI and
  WMV are changed in place: metadata is zeroed and its space marked unused, so
  no offset moves and a large video isn't rewritten.
- For uploads it runs in `TransferManager::clean_source`, on SharD's own copy,
  before the first piece is encrypted. The date taken is saved in the transfer
  first; cleaning can run twice, so a crash in between loses nothing.
- GPS and motion tracks in MP4/MOV (GoPro, iPhone) are removed with their data.
- What stays: orientation, colour profile, animation, a motion photo's clip,
  rotation, 360° marker, chapters stored as a track, MKV track names and fonts.
- The switch is the `keep_metadata` row in `index.db`'s `meta` table
  (`GET`/`PUT /api/settings/privacy`). A transfer's `metadata` field says what
  happened: `clean`, `removed`, `partly`, `kept` or `off`.

### Tests
- `tests/strip.rs`, with files built in the test. The Windows and Mac try-outs
  upload a photo and a video with metadata and check what was stored.
- By hand: ExifTool's sample files from many cameras plus FFmpeg and libheif
  output. Every picture and sound frame that could be decoded was identical
  before and after. Randomly damaged files caused no crash.

### Known limitations
- Files stored earlier are not cleaned.
- Not cleaned: SVG, FLV, MPEG-TS/PS and Fuji RAF; details inside the video
  stream itself (some camcorders write GPS there); positions shown as
  subtitles (some drones); a GeoTIFF map's position.
- Raw photos keep the camera model, exposure and the maker's block, which can
  hold a serial number.
- The HDR gain map of a JPEG is dropped.
- With metadata gone, a folder-synced photo differs from the one on disk, so
  that copy can't be used for direct PC-to-PC transfers; Discord is used.

## QuickSharDs: files sent to you (2026-12-25)

Design, link and message formats, and limits: [QUICKSHARDS.md](QUICKSHARDS.md).

**Switched off for now (surya, 2026-12-25).** `QUICKSHARDS` in
`frontend/src/menus.ts` hides every screen, and `pages.yml` only runs by hand,
so the page isn't published. The backend stays, and does nothing without links.
To bring it back: set that to true, give `pages.yml` its push trigger again,
switch on GitHub Pages, and add it to README and CHANGELOG.

### Built
- `sharing/receive.rs`: makes the channel, webhook and key of a link, looks for
  files once a minute (only while a link is open), and stores them through the
  normal upload queue. Schema 3 (`receive_links`, `receive_items`), created
  automatically; links are also in the #shard-index backup.
- `web/send/`: the page senders open. No build step and no dependencies.
  `.github/workflows/pages.yml` publishes it with GitHub Pages.
- `components/QuickShards.tsx`: the section in Sharing and the new-link box.

- "Shard by" on files from someone else: `Manifest.shared_by`, a new column in
  `files` (also schema 3), `from_user` in share links, `SharedByLine.tsx`. Typed
  names are always marked unverified.

### Checked first
Discord answers webhook calls from any web page (tried from a page on another
site: the POST got through and its answer, rate-limit headers included, could be
read). Without that, senders would have needed SharD.

### Tests
- `rust/tests/receive.rs` runs the page's own `send.js` in Node against the fake
  Discord: contents, names and senders never reach Discord readable; password,
  limit and last day; damaged, swapped, missing and lying files refused without
  holding up good ones; Discord failing half way; a new PC.
- The Windows and Mac try-outs made a link in the packaged app and sent files
  from the real page, in Edge and in WebKit (Safari's engine). While it is
  switched off, both check that it doesn't show, and the Windows one makes its
  link through the API, to have files from someone else for the warnings.
- Not tested: real Discord.

## 0.14.0: files from other people (2026-12-25)

### Decisions (surya)
SharD warns, the person decides: nothing is blocked. It must not cost speed or
idle memory.

### Built
- A file is someone else's when it has `shared_by` (share links, QuickSharDs).
- `frontend/src/risk.ts`: `riskOf(name)` gives the kind of a file that can run
  something, and `downloadWarning(files)` the question asked before a download.
  Shared by every app that uses this interface.
- `rust/src/guard.rs`: `scan` asks the installed antivirus through AMSI, `mark`
  writes Zone.Identifier (Windows) or com.apple.quarantine (Mac). amsi.dll is
  loaded for one scan and freed again. Only downloads of those files get
  here, so the person's own files cost nothing.
- A flagged download becomes `held` in Transfers: Delete or Keep anyway.

### Limits
- Files over 256 MB are marked but not scanned.
- macOS has no way for an app to ask for a scan; XProtect checks marked apps
  when they first open.
- No antivirus sees inside a .zip with a password.
- If the antivirus deletes a file by itself, SharD can't overrule it.

## 0.14.1: the bot token is protected on disk (2026-12-25)

- `rust/src/vault.rs`: DPAPI on Windows, the login Keychain on a Mac, plain text
  as before where there is neither. `config.json` holds
  `discord_bot_token_sealed` ("dpapi:..." or "keychain:<item>") and an empty
  `discord_bot_token`.
- `UserConfig::open` moves an old plain token when a library opens. A sealed
  token is read back before the plain one is dropped; if anything fails, the
  file stays as it was and the next start tries again.
- The Mac goes through `/usr/bin/security`: the Keychain ties an item to the
  signature of the program that made it, and SharD has no Developer ID, so the
  Keychain API would ask for the person's password after every update.
- A token the computer won't give back (`token_lost`) is kept, and a bar asks
  for it again. Going back to 0.14.0 or older also means entering it again.
- Limit: malware running as the person can ask Windows or the Keychain too.
- The encryption key is still a plain file. Locking it the same way could cost
  someone their files after a Windows password reset, without the recovery key.

## 0.15.0: YouTube import from a phone (2026-12-25)

### Decision
Asked for by surya. yt-dlp can't run in the phone apps: iOS doesn't let an app
start programs, and on Android it would mean shipping Python and FFmpeg in the
app. So one of the person's own computers does it. No server, no cost.

### Built
- `rust/src/peer/errand.rs`. The phone leaves a sealed note in #shard-peers;
  only devices with the same recovery key can read or write one. A computer
  finds it in the check it already does every 15 seconds for direct transfers, so
  there is no new polling on computers.
- The computer claims the note by adding its answer, waits two seconds and
  looks again, so that two computers don't both do it. One without yt-dlp waits
  20 seconds for another before it says what is missing.
- The link is checked again by the computer (`youtube_link`), so a note can only
  start an import that the Import page would allow.
- "Done" means the files and their file list entries are on Discord. The phone
  then reads only the entries written after its request (`restore_since`).
- The note is the only record. A phone that was closed finds its own notes when
  SharD opens. Cancelling deletes the note, and the computer stops.
- The phone asks Discord every four seconds, only while a request is open.

### Limits
- Needs "Direct transfers between my PCs" on, on the computer.
- A request waits for up to a day. A computer that goes quiet for three minutes
  counts as gone, and the phone says so.
- Not tested: real Discord and real YouTube from a phone.

## 0.16.0: shrink videos (2026-12-27)

### Decision
Asked for by surya, after KingMrock's Video Shrink (MIT). Its way of working was
studied and written anew in Rust for SharD: no code was copied, no second app or
window, and it uses the FFmpeg that SharD already finds or downloads.

### Built
- `rust/src/media/shrink/plan.rs`: from a video's facts and the person's wishes to
  picture size, frame rate and bitrates. Under a size limit it gives up frames
  first and picture size next, so that each pixel keeps enough bits. A video that
  fits already is only copied, without its tags.
- `video.rs`: reads the facts, tries the graphics chips with a real short encode
  (NVIDIA, Intel, AMD, Apple), encodes in two passes on the processor, turns HDR into
  normal colors, weighs the result and tries again with less if it is too big. A chip
  that fails halfway hands over to the processor.
- `mod.rs`: the list on the page, one encoding at a time. Stored videos are rebuilt
  from their pieces into a work folder, which goes when the video leaves the list,
  on sign-out or after a day.
- **Copy file** gives the file itself: CF_HDROP on Windows, NSPasteboard on a Mac.
- Phones have no FFmpeg, so `phone.rs` asks the app around SharD instead: the plan,
  the size check and the retries are the same Rust code, and the encoding is
  Android's MediaCodec (`Shrinker.java`) or Apple's AVFoundation
  (`ios/Shrinker.swift`). No added libraries.
- FFmpeg reads only files, and only video formats: a playlist renamed to .mp4 can't
  make it open other files or addresses.
- The list lives in memory; only the last choices are kept (in the window's own
  storage), so there is nothing to migrate.

### Limits
- The copies are unencrypted on this computer while they are on the list.
- A video in SharD has to be downloaded whole before it can be shrunk.
- GitHub's Windows computers have no graphics chip, so NVIDIA, Intel and AMD
  encoding is not tested there; the processor is used when a chip fails.
- Phones: an HDR video needs Android 12 and a chip that converts colors, and what
  can be read depends on the phone (an iPhone doesn't open MKV). The chip is less
  exact than FFmpeg, so a tight limit can take more tries. No AV1.
- An iPhone stops the chip when another app is in front: SharD starts that video
  again when it is back.

## 0.16.1: shrinking fits the first time (2026-12-27)

A 22-minute video for 20 MB came out at 21.2 MB on an RTX 5060 Ti and was made
again; an Android phone did the same. Four things took more than planned:
- **NVENC.** With `-maxrate` at 1.5 times the average it spends the peak: 10% over
  at 86 kbit/s, 6% at 4 Mbit/s. At 1.0 it is within 1%, with the same SSIM. So it
  gets no peak when there is a limit, and every chip is asked for 3% less.
- **Sound.** FFmpeg's AAC gave 33 to 39 kbit/s for 24. `Engine::sound` makes it
  first and `Plan::heard` gives the picture the rest; a retry reuses it.
- **The .mp4 index.** With picture and sound taking turns it is about 1100 bytes a
  second, not 890 (`index_bytes`).

- **A chip's least.** Apple's spends a minimum on each picture (480p with noise: over
  twice what was asked). Two 8 second pieces now show that first, and the
  processor takes over (`goes_that_low`).

Phones: `Keeper` (Shrinker.java, Shrinker.swift) looks at the size every few
seconds and changes the encoder's bitrate for the rest. When even its least is far
too much it stops after a tenth and SharD takes a smaller picture. On iPhone this
needs a VTCompressionSession: AVAssetWriter's own encoder can't be changed on the way.

`tries` in the API says how often a video was encoded; the try-outs check it is 1
with a 20 second video (`installer/try/longer.mp4`). Not measured: Intel and AMD.

## 0.16.2: a very tight limit on Android (2026-12-27)

In the 0.16.1 release build the Android try-out needed another try at its
tightest limit, so 0.16.1 was not published. The estimate of what 240p saves over
360p was too hopeful: measured, 240p takes 0.64 of it, not 0.54. So SharD tried
240p at 30 frames a second, which came out just over (300,434 of 298,950 bytes),
and found that out at 7.5 of 20 seconds. Now it uses the measured value, and
halves the frame rate at once when the smallest picture would only just do. A
test repeats the sizes measured there. Android and iPhone: 1 try at both limits.

## 0.16.3: the smallest size for a long video (2026-12-27)

surya's 22 minute video was refused with "too long for that size". The corrected
index size in 0.16.2 left less for the picture, so limits from about 13.9 to
14.3 MB (14.4 to 15.1 at 60 frames a second) were refused that 0.16.0 took. Now
the least for a picture is 45 kbit/s instead of 50, SharD halves the frame rate
once more before refusing, and the message names the smallest whole number of
megabytes that works: 13 MB for that video. Below that phones' encoders can't
follow.

The same video then failed at 20 MB on surya's Moto G40 (Snapdragon 732G) after
about 20 minutes: "This video doesn't get under 20 MB". Its chip has a least per
frame that is too much at 240p and 15 frames a second. Now the apps leave out
frames while encoding when a lower bitrate no longer helps (`Keeper.every`: the
chip down to 10 a second), judge by the last seconds instead of the average, and
don't pass the limit in the last moments. When that isn't enough, Android's own
encoder does it, down to 3 a second. SharD's log names the encoder and the frames.
Checked with a model of such an encoder and on GitHub's emulated phones; the Moto
itself has to show it.
