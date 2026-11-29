# SharD

Your digital life. Piece by piece.

SharD is a Drive and Photos style app that splits files into binary chunks
on the backend, stores them through an interchangeable storage adapter, and
rebuilds them byte for byte on download. The full build specification is
`SharD_Project_Specification.md` (kept outside this repo).

## Status

- **Phase 1, core engine:** done.
- **Phase 2, storage abstraction:** done.
- **Windows test build (`SharD.exe`):** uploader, Drive and Photos views with
  cached thumbnails, a viewer that rebuilds the full file only when opened,
  right-click Download / Rename / Move / Check integrity / Move to trash, transfer progress, and
  light/dark themes.
- **Discord storage (testing):** each install connects its own bot and server
  in the app's Storage screen; no token is built into the .exe.
- **Encryption and file-list backup:** AES-256-GCM per piece, recovery key,
  encrypted catalog in #shard-index.
- **Sign in with Discord (first-launch screen):** official OAuth2
  authorization-code flow with PKCE, `identify` scope only. Each Discord
  account gets its own library on the PC. See `docs/SETUP.md`.
- **Reliable transfers:** uploads and saves are durable jobs that resume after
  a crash or closed app, retry on connection problems with growing waits, and
  can be cancelled or retried from the Transfers screen.
- **Previews:** videos, audio, PDFs and text files open in the viewer without
  downloading the whole file first. The player asks for byte ranges and only
  the pieces covering them are fetched and checked. Videos and PDFs get
  thumbnails (a frame, or page 1) drawn by the app itself.
- **File management:** nested folders, rename, move, a trash with restore,
  delete forever and empty, and search by name, folder, type and date. The
  encrypted file-list backup keeps folders and trash state for a new PC.
- **Drive extras:** multi-select (check marks, Ctrl/Shift-click, Ctrl+A) with
  bulk download, move, star and trash; drag items onto a folder to move them;
  download a folder or a selection as a .zip; **Starred** and **Recent**
  views; a storage meter (sidebar and Storage page).
- **Activity log (0.3.0):** Security > Activity shows sign-ins, uploads,
  downloads, deletions, share links, folder sync and key changes by day,
  encrypted on the PC and backed up with the file list.
- **Change encryption key (0.3.0):** Security > Encryption key re-locks
  every file's key under a new master key and retires the old recovery key;
  an optional full re-encrypt uploads everything again. See
  `docs/RECOVERY.md`.
- **Faster transfers (0.3.0):** several pieces at once, Discord rate limits
  followed from its headers, full-size pieces, batched download links; live
  speed and time left in Transfers. `python -m tools.bench_transfers` in
  `backend` times it over a simulated connection.
- **Version history:** uploading a file with the same name into the same
  folder keeps the old copy (last 10). Right-click, **Version history** to
  open, download, restore or delete older versions.
- **Photos:** Library sorted by date taken (from the photo's EXIF data) with
  a timeline scrubber, Favorites, Albums, and a Duplicates finder (identical
  files and the same picture at another size).
- **Folder sync:** pick folders on your PC under **Folder sync** and SharD
  backs them up by itself (new and changed files uploaded, deletions moved to
  the trash) a few seconds after files change, with a full check every
  15 minutes as a fallback (every minute for folders the watcher can't
  follow, such as some network drives) and a catch-up when it opens.
- **Runs in the tray:** closing the window keeps SharD running in the system
  tray (uploads and folder sync carry on). The tray icon has **Open SharD**,
  **Sync now**, **Pause sync**, **Start with Windows** and **Quit SharD**.
  **Start with Windows** is on by default (SharD opens quietly in the tray
  when you sign in to Windows); turn it off with the checkbox on the sign-in
  screen, the Storage settings page or Folder sync, or under Task Manager >
  Startup apps. Opening SharD again shows the running copy. To close it completely (for
  example before replacing `SharD.exe`), use **Quit SharD** in the tray.
- **Light in the background (0.3.1):** in the tray SharD uses about 65 MB of memory
  and close to no CPU. Closing the window ends the browser view completely
  (opening it again takes a second or two), SharD drops to low priority and
  Windows efficiency mode while nothing is transferring, and memory used by a
  transfer is handed back when it ends.
- **Share links:** right-click a file, **Share link**. Anyone with SharD can
  open it under **Sharing**, preview it and add it to their own SharD. Links
  can be revoked any time and end automatically after the days you pick
  when making them (1 to 30). A link can hold a folder or several items, and
  can be locked with a password or made for one person only (their SharD ID,
  under Sharing). See `docs/SHARING_PLAN.md`.
- **Direct transfers (in testing):** when another PC that has the file is on,
  downloads also pull pieces straight from it, over the home network or over
  the internet (UDP hole punching), alongside Discord. Your PCs find each
  other through sealed notes in a private `#shard-peers` channel of your own
  bot; free public STUN servers tell each PC its public address. No relay,
  no TURN, no cost. Sessions are encrypted (X25519 + AES-256-GCM) and only
  PCs holding your recovery key can connect; every piece is checked against
  its SHA-256. People who open your share links can pull from your PC the
  same way while it's on. If the PCs can't reach each other (some routers
  block it), Discord is used as before. Two switches under **Folder sync >
  Direct transfers**. Windows may ask once whether SharD may use the network:
  allow it on private networks.
- **Playback:** videos the built-in player can't play (AVI, WMV, some MKV and
  HEVC) can be opened with **Open in my video player**, which hands a
  verified copy to the PC's default app.
- **Updates:** on launch SharD asks GitHub for the latest release of
  `AnasuryaNalinkanth/SharD`; if it is newer, a banner offers **Update now**
  (download, SHA-256 check, swap the exe, restart). **Check for updates** in
  the sidebar asks again. Version: `backend/app/__init__.py`.
- **Not yet:** database, Android, iOS.

SharD never uses self-bots, never asks for or stores a Discord account token,
and never acts as the user's Discord account. Storage goes through a bot the
user adds to their own server.

| Piece | File |
|---|---|
| Settings from env | `backend/app/core/config.py` |
| Storage adapter interface | `backend/app/storage/base.py` |
| Local adapter (object cap, fault injection, traversal-safe refs) | `backend/app/storage/local.py` |
| Splitter / verified reconstruction | `backend/app/services/chunking.py`, `reconstruction.py` |
| Manifest, manifest store | `backend/app/services/manifest.py`, `manifest_store.py` |
| Health scan, reconciliation, retries | `backend/app/services/health.py`, `reconcile.py`, `retry.py` |
| Engine facade | `backend/app/services/engine.py` |
| Durable transfers (resume, retry, cancel) | `backend/app/services/transfers.py` |
| Library and thumbnails | `backend/app/services/library.py`, `thumbnails.py` |
| Folders, trash, search | `backend/app/services/folders.py`, `library.py` |
| Albums, duplicates, date taken | `backend/app/services/albums.py`, `backend/app/api/photos.py`, `thumbnails.py`, `frontend/src/components/Photos.tsx` |
| Stars, recents, versions, usage, bulk actions, zip jobs | `library.py`, `transfers.py`, `backend/app/api/files.py` |
| Range streaming for previews (piece cache, read-ahead) | `backend/app/services/streaming.py` |
| Video frame / PDF page thumbnails (in the app) | `frontend/src/previews.ts` |
| Local HTTP API | `backend/app/main.py`, `backend/app/api/files.py` |
| Discord adapter and setup | `backend/app/storage/discord.py` |
| Storage settings API | `backend/app/api/settings.py`, `backend/app/core/user_config.py` |
| Sign in with Discord (OAuth2 + PKCE) | `backend/app/core/discord_oauth.py`, `backend/app/api/auth.py` |
| Signed-in user, per-user library, session | `backend/app/core/app_state.py` |
| Share links (owner and recipient) | `backend/app/services/sharing.py`, `backend/app/storage/discord_links.py`, `backend/app/api/sharing.py`, `frontend/src/components/Sharing.tsx` |
| Direct PC-to-PC transfers (STUN, hole punching, encrypted UDP stream, signaling) | `backend/app/peer/`, `backend/app/api/peer.py`, `frontend/src/components/DirectTransfers.tsx` |
| Update check and install | `backend/app/services/updates.py`, `backend/app/api/updates.py`, `frontend/src/components/Updates.tsx` |
| Desktop launcher | `backend/shard_desktop.py` |
| UI (React, TypeScript, Vite, Tailwind) | `frontend/src` (sign-in screen: `components/SignIn.tsx`) |

## Run the test build

Double-click `dist\SharD.exe`. Windows SmartScreen may warn because the build
is unsigned: choose **More info**, then **Run anyway**.

The first screen is **Sign in with Discord**. One-time setup is in
`docs/SETUP.md`: create a Discord application, add the redirect
`http://127.0.0.1:53134/auth/callback`, paste its Application ID, sign in.
Your files are stored in `%LOCALAPPDATA%\SharD\users\<discord id>` (outside
OneDrive), and logs go to `%LOCALAPPDATA%\SharD\logs\shard.log`. If something
goes wrong, see `docs/RECOVERY.md`.

## Build the .exe

Requires Python 3.11+ and Node.js. From the `SharD` folder:

```powershell
powershell -ExecutionPolicy Bypass -File .\build.ps1
```

This installs pinned dependencies, builds the UI, and writes `dist\SharD.exe`.

To release: raise `__version__` in `backend/app/__init__.py`, build, and
publish a GitHub release tagged `v<version>` with `SharD.exe` attached.
Installed copies offer the update on their next launch.

## Develop

```powershell
cd backend
python -m venv .venv
.\.venv\Scripts\python.exe -m pip install -r requirements-build.txt
cd ..\frontend; npm ci; npm run build; cd ..\backend
.\.venv\Scripts\python.exe shard_desktop.py            # app window
.\.venv\Scripts\python.exe shard_desktop.py --browser  # in your browser instead
```

## Tests

```powershell
cd backend
.\.venv\Scripts\python.exe -m pytest
```

Opt-in 1 GB integration test (needs about 3.5 GB free in your temp folder):

```powershell
cd backend
$env:SHARD_RUN_LARGE = '1'; .\.venv\Scripts\python.exe -m pytest tests/test_large.py -s; Remove-Item Env:SHARD_RUN_LARGE
```

All tests write only inside pytest's temporary directories.

## Security notes for the test build

The API listens on 127.0.0.1 only (fixed port 53134 so Discord can redirect
back) and every `/api` call needs a random per-launch token, so other programs
and websites on the PC cannot use it. The only route without that token is
`/auth/callback`, which accepts a sign-in only with a one-time `state` created
by this launch plus the matching PKCE verifier. The Discord access token is
used once to read the user's name and ID, then revoked; it is never saved.
Filenames are sanitised and storage ids are server-generated. Pieces are
encrypted with AES-256-GCM. The viewer only gets inline types it can show
safely (video, audio, PDF, plain text, common images); anything else, such
as HTML or SVG, is sent as plain bytes so a stored file can never run as a
page inside the app.

## Configuration

See `.env.example`. The chunk size (default 10,000,000 bytes) may not exceed
the simulated object cap (default 20,000,000 bytes). These are local
simulation values, not verified limits of any remote provider.

## Development log

See `docs/DEVLOG.md`. Setup: `docs/SETUP.md`. Recovery: `docs/RECOVERY.md`.
What's next: `docs/ROADMAP.md`. File sharing plan: `docs/SHARING_PLAN.md`.
