# SharD

Your digital life. Piece by piece.

SharD is a Drive and Photos style app that splits files into encrypted
pieces, stores them in your own Discord server through your own bot, and
rebuilds them byte for byte on download. Since 0.5.0 SharD is written in
Rust (`rust/`); the React UI is in `frontend/`. Data, keys, links and the
direct-transfer protocol are the same as the Python builds (0.1 to 0.4), so
updating keeps everything. The full build specification is
`SharD_Project_Specification.md` (kept outside this repo).

## Status

- **Albums and playlists from YouTube (0.9.0):**
  Import now takes a YouTube Music album link (`music.youtube.com/playlist?list=OLAK5uy_…`
  or `/browse/MPREb_…`), any YouTube playlist, or a single song or video.
  A whole album downloads one song after another (up to 300 items; songs
  that aren't available are skipped) and each song goes to Transfers as
  soon as it's ready, so it's backed up to your Discord while the rest
  download. Songs are filed into `Music/Artist/Album` folders (or the
  chosen folder), named `01 - Song.m4a`, and tagged with title, artists,
  album, album artist, track number and year, with the album cover; the
  tags go in the file list backup and, with FFmpeg, inside the files too.
  A playlist gets its own folder and a SharD playlist in Music. Importing
  the same album again reuses its folders and adds new versions. Turn off
  "File songs into Music › Artist › Album" to keep the old behaviour.
- **Videos, music and YouTube import (0.7.0):**
  **Videos** lists every video with Continue watching; the new player
  plays while it streams like a torrent client (pieces under the play head
  first, about 32 MB read ahead in order, from this PC's own copy, then
  another of your PCs, then Discord), with a live piece map, seeking,
  speeds, picture in picture, full screen and resume. **Music** reads
  titles, artists, albums, track numbers, running time and cover art from
  MP3 (ID3), M4A, FLAC, Ogg/Opus and WAV, and has Songs, Albums, Artists,
  Playlists (backed up), a queue, shuffle, repeat and gapless play; closing
  the window while music plays keeps it playing, with Play/Pause, Next and
  Previous in the tray. **Import** backs up a YouTube video or song: paste
  a link, pick quality or audio only (M4A, Opus, MP3), and yt-dlp downloads
  it on this PC, then SharD stores it like any upload. yt-dlp (and optional
  FFmpeg and Deno) are separate programs SharD finds on the PC or fetches
  from their own GitHub releases on request, checked against GitHub's
  SHA-256; only YouTube links are accepted (videos, and since 0.9.0
  playlists and albums).
- **Themes (0.6.0):** Settings > Appearance has eight looks: Monochrome (true
  black, the default) and Whitespace, its light edition; Classic, Luna and
  Aero, which draw a period window (title bar, working menus, status bar,
  original pixel or glossy icons); Minimalistic and Apple (liquid glass); and
  a Discord-style look. All CSS, no images.
- **Rust rewrite (0.5.0):** the whole app in Rust. Starts in about 0.05 s
  (Python: 1.8 s), uses about 11 MB of memory while idle (Python: 61 MB) and
  about 1 MB in the tray with the window closed, a 12.7 MB exe (Python:
  31.5 MB), twice as fast encryption and local rebuilds. Measurements:
  `rust/BENCHMARKS.md`. Transfers over Discord are about as fast as before
  (Discord and the network set that speed).

- **Phase 1, core engine:** done.
- **Phase 2, storage abstraction:** done.
- **Windows test build (`SharD.exe`):** uploader, Drive and Photos views with
  cached thumbnails, a viewer that rebuilds the full file only when opened,
  right-click Download / Rename / Move / Check integrity / Move to trash, transfer progress, and
  themes.
- **Discord storage (testing):** each install connects its own bot and server
  in the guided setup; no token is built into the .exe.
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
  speed and time left in Transfers.
- **Version history:** uploading a file with the same name into the same
  folder keeps the old copy (last 10). Right-click, **Version history** to
  open, download, restore or delete older versions.
- **Photos:** Library sorted by date taken (from the photo's EXIF data) with
  a timeline scrubber, Favorites, Albums, and a Duplicates finder (identical
  files and the same picture at another size).
- **No hidden metadata:** location, camera, author, dates and editing details
  are removed from photos and videos before they are encrypted, without
  compressing them again. The date taken stays in your own file list. Turn it
  off under **Settings > Privacy**.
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
  example before installing a new build), use **Quit SharD** in the tray.
- **Light in the background:** in the tray SharD uses a few MB of memory
  and close to no CPU. Closing the window ends the browser view completely
  (opening it again takes a second or two), SharD drops to low priority and
  Windows efficiency mode while nothing is transferring, and memory used by a
  transfer is handed back when it ends.
- **QuickSharDs (files sent to you):** **Sharing**, **Receive files** (or
  right-click a folder, **Receive files here**) makes a link you can send to
  anyone. They open it in a browser, on a phone too, and drop their files in;
  they don't need SharD and can't see anything you have. Files are encrypted
  in their browser, wait in a private channel of your own server, and land in
  the folder you chose while SharD is running. A link lasts 1 to 30 days, can
  have a password and a size limit, and can be turned off at any time. See
  `docs/QUICKSHARDS.md`.
- **Share links:** right-click a file, **Share link**. Anyone with SharD can
  open it under **Sharing**, preview it and add it to their own SharD. Links
  can be revoked any time and end automatically after the days you pick
  when making them (1 to 30). A link can hold a folder or several items, and
  can be locked with a password or made for one person only (their SharD ID,
  under Sharing). See `docs/SHARING_PLAN.md`.
- **Direct transfers (0.4.0):** when another PC that has the file is on,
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
  `AnasuryaNalinkanth/SharD`; if it is newer, a banner offers **Update now**.
  An installed copy downloads `SharD-Setup.exe`, checks its SHA-256 and runs
  it silently (SharD quits, setup replaces it and starts it again); a bare
  portable `SharD.exe` (0.7.0 and older) downloads `SharD.exe` and swaps
  itself as before. **Check for updates** in
  the sidebar asks again. Version: `version` in `rust/Cargo.toml`.
- **File index:** since 0.10.0 the file list is a SQLite database
  (`index.db`, SQLite compiled into SharD.exe) instead of one JSON file per
  file; the first start moves an existing list over and keeps the old folder.
  Since 0.11.0 folders, albums, playlists, recents and backup references live
  there too, and listings are database queries. New kinds of data always go
  in this database. See [docs/SQLITE_PLAN.md](docs/SQLITE_PLAN.md).
- **macOS (0.12.0):** the same app for Mac, Apple silicon and Intel, living in
  the menu bar. See [Install on a Mac](#install-on-a-mac).
- **Android:** the same core and interface as an app for phones, tablets and
  Chromebooks. See [Install on Android](#install-on-android).
- **Not yet:** Linux, iOS.

SharD never uses self-bots, never asks for or stores a Discord account token,
and never acts as the user's Discord account. Storage goes through a bot the
user adds to their own server.

| Piece | File |
|---|---|
| Encryption, keyring, recovery key | `rust/src/crypto.rs` |
| Manifests and the manifest store | `rust/src/manifest.rs` |
| Storage adapters (local, Discord, webhooks, rate limits) | `rust/src/storage/` |
| Splitter, verified rebuild, range streaming | `rust/src/engine/` |
| Library: folders, trash, versions, albums, duplicates | `rust/src/library/mod.rs`, `folders.rs`, `albums.rs` |
| Durable transfers, folder sync, key change | `rust/src/library/transfers.rs`, `sync.rs`, `rekey.rs` |
| File-list backup and activity log | `rust/src/library/backup.rs`, `activity.rs` |
| Share links and link keys | `rust/src/sharing/` |
| QuickSharDs: receiving, and the page senders open | `rust/src/sharing/receive.rs`, `web/send/` |
| Direct PC-to-PC transfers | `rust/src/peer/` |
| Music tags, playlists, YouTube import (yt-dlp) | `rust/src/media/` |
| Sign in with Discord, local HTTP API | `rust/src/app/` |
| Updates | `rust/src/updates.rs` |
| Setup wizard (Inno Setup) | `installer/SharD.iss`, `build.ps1` |
| Mac app and disk image | `installer/macos/`, `build-macos.sh` |
| Android app | `android/`, `rust/android/`, `frontend/src/phone.ts`, `build-android.sh` |
| iPhone and iPad app | `ios/`, `rust/ios/`, `frontend/src/phone.ts`, `build-ios.sh` |
| Tray, window, single instance, start at sign-in | `rust/src/desktop/`, `rust/src/main.rs` |
| UI (React, TypeScript, Vite, Tailwind) | `frontend/src` |

## Install on Windows

Download `SharD-Setup.exe` from the
[latest release](https://github.com/AnasuryaNalinkanth/SharD/releases/latest)
and run it. Windows SmartScreen may warn because the build is unsigned:
choose **More info**, then **Run anyway**.

- Installs for your Windows account only, to
  `%LOCALAPPDATA%\Programs\SharD`, with no admin prompt (that is also why
  updates install without one).
- Adds SharD to the Start menu, and to the desktop if you tick the box.
- **Select Components** lists what SharD needs and can use. Choose **Full**
  (default), **SharD only**, or **Custom** to tick items one by one:
  - **SharD** (always).
  - **Microsoft Edge WebView2 Runtime** (always; the only requirement): the
    label says whether this PC already has it (Windows 11 and up-to-date
    Windows 10 do); setup installs it only if missing.
  - **YouTube import tools**, each optional: yt-dlp (about 24 MB), FFmpeg
    (about 150 MB) and Deno (about 45 MB), downloaded from their own GitHub
    releases and SHA-256 checked. One already on the PC is skipped. SharD can
    also get them later, in Import.
- Needs Windows 10 (1809 or newer) or 11, 64-bit. No Visual C++
  Redistributable, .NET, Python or Node: the C runtime is built into
  SharD.exe.
- Uninstall from **Settings > Apps > Installed apps > SharD**. Your data in
  `%LOCALAPPDATA%\SharD` is never touched by setup or the uninstaller, so a
  reinstall picks up where you left off.
- If SharD is running, setup asks you to quit it from the tray first.
- **Start with Windows** is set by SharD on its first start. If an older
  portable `SharD.exe` had it on, setup points it at the installed copy.
  The old portable `SharD.exe` can be deleted afterwards.

Releases ship the setup only. The one exception is the first release with
the setup (0.8.0), which also carries a bare `SharD.exe` so 0.7.0 and older
copies, which only know that asset, can update themselves one last time.

## Install on a Mac

Needs macOS 13.3 or newer, on Apple silicon or Intel.

1. Download `SharD-macOS.dmg` from the
   [latest release](https://github.com/AnasuryaNalinkanth/SharD/releases/latest),
   open it and drag **SharD** into **Applications**.
2. Open SharD from Applications. macOS says it can't check the app, because
   SharD has no Apple Developer ID (that costs $99 a year). Choose **Done**.
3. Open **System Settings > Privacy & Security**, scroll down to the message
   about SharD and choose **Open Anyway**, then confirm. This is needed once;
   SharD's own updates don't ask again.

Good to know:

- SharD lives in the **menu bar**. Closing the window (Cmd+W) leaves uploads
  and folder sync running; **Quit SharD** in the menu or Cmd+Q stops it.
- **Open at login** is on after the first start, as on Windows. Turn it off in
  the menu bar icon's menu, or under System Settings > General > Login Items.
- macOS asks once before SharD reads Desktop, Documents or Downloads (folder
  sync) and before it finds your other computers on the network (direct
  transfers). Without a paid signature macOS can ask again after an update.
- Your data is in `~/Library/Application Support/SharD`, logs in its `logs`
  folder. Wherever these docs say `%LOCALAPPDATA%\SharD`, that is the place
  on a Mac.
- To remove SharD: turn off Open at login, quit it, and drag it from
  Applications to the Trash. Your data stays until you delete that folder.

## Install on Android

Needs Android 8 or newer with an up-to-date Android System WebView (the Play
Store keeps it current).

1. On the phone, download `SharD-Android.apk` from the
   [latest release](https://github.com/AnasuryaNalinkanth/SharD/releases/latest)
   and open it.
2. Android asks whether your browser may install apps: allow it, go back, and
   choose **Install**.

Good to know:

- **Sign-in works as on a PC,** with the same Discord application, redirect
  address and bot. To see files you stored from another device, connect the
  same bot and server, then add that device's recovery key in Settings.
- **Touch and hold** a file for its menu. Downloads go to **Downloads/SharD**.
- Transfers and music go on while you use other apps or the screen is off,
  with a notification. Android 15 stops background transfers after six hours a
  day; they continue the next time you open SharD.
- Folder sync and YouTube import are not in the Android app: Android doesn't
  let an app watch other folders or run yt-dlp.
- Your files, keys and bot token stay in the app's private storage and are left
  out of Android's backups, so save your recovery key. Uninstalling SharD
  deletes them, including files kept only on this phone.
- An update is downloaded by your browser, and Android asks before installing it.

## Install on an iPhone or iPad

Needs iOS 16.4 or newer, a computer for the first time, and any free Apple ID.
SharD isn't in the App Store, because that costs $99 a year. Apple lets everyone
install apps with a free Apple ID instead, under its own rules: **the app stops
opening after 7 days unless it is renewed** (your files stay), and one Apple ID
can have three such apps at a time.

1. Download `SharD-iOS.ipa` from the
   [latest release](https://github.com/AnasuryaNalinkanth/SharD/releases/latest).
2. Install it with a tool that signs it with your Apple ID, such as
   [SideStore](https://sidestore.io) (set up once with a computer, then it renews
   on the phone) or [Sideloadly](https://sideloadly.io) (from a PC or Mac over
   USB, each time). These aren't made by SharD.
3. Allow it on the phone: **Settings > General > VPN & Device Management** > your
   Apple ID > **Trust**, and turn on **Settings > Privacy & Security > Developer
   Mode**.

Good to know:

- **Don't delete SharD when it stops opening; renew it.** Deleting it deletes its
  files and keys. Save your recovery key.
- **Touch and hold** a file for its menu, and swipe from the left edge to go back.
  Downloads are in the Files app under **On My iPhone > SharD**.
- Music goes on with the screen off. Transfers don't: iOS gives an app about half
  a minute after you leave it, so keep SharD open while it uploads or downloads.
- Folder sync and YouTube import are not in the iPhone app; iOS doesn't allow them.

## First start

The first screen is **Sign in with Discord**. One-time setup is in
`docs/SETUP.md`: create a Discord application, add the redirect
`http://127.0.0.1:53134/auth/callback`, paste its Application ID, sign in.
Your files are stored in `%LOCALAPPDATA%\SharD\users\<discord id>` (outside
OneDrive), and logs go to `%LOCALAPPDATA%\SharD\logs\shard.log`. If something
goes wrong, see `docs/RECOVERY.md`.

## Build the .exe and the setup

Requires Rust (stable, MSVC) with the Visual Studio C++ build tools,
Node.js, and Inno Setup 6.3+ (free:
`winget install --id JRSoftware.InnoSetup -e --scope user`). From the
`SharD` folder:

```powershell
powershell -ExecutionPolicy Bypass -File .uild.ps1
```

This builds the UI, compiles SharD (the UI is built into the exe), writes
`dist\SharD.exe`, and builds the setup wizard `dist\SharD-Setup.exe` from
`installer\SharD.iss` (`-NoInstaller` skips that step). It downloads
Microsoft's WebView2 bootstrapper once into `build\installer\` and refuses it
unless its Authenticode signature is valid and from Microsoft.

On a Mac, with Rust, Node.js and Apple's command line tools
(`xcode-select --install`):

```bash
./build-macos.sh            # one app for both chips; --native for this Mac only
```

This writes `dist/SharD-macOS.dmg` (the download) and `dist/SharD-macOS.zip`
(what the updater fetches). The app is signed "ad hoc": free, and enough for
macOS to run it, but not to skip the first-start approval.
`installer/macos/smoke-test.sh` installs and uses the result on GitHub's Macs.

For Android, on Linux or a Mac, with Rust, Node.js, Java 17+ and the Android SDK
with an NDK:

```bash
./build-android.sh            # every kind of phone; --emulator for this computer's emulator
```

This writes `dist/SharD-Android.apk`. The app is plain Java with no libraries;
`installer/try/android.mjs` uses it on an emulator in the Release build
workflow. Android only updates an app with one signed by the same key, so
releases must always be signed with SharD's own: the repository secrets
`ANDROID_KEYSTORE_BASE64` (a keystore whose key is called `shard`) and
`ANDROID_KEYSTORE_PASSWORD`. **Keep a copy of both; a lost key means everyone has
to reinstall.** Without them the workflow signs with a throwaway key.

For iPhone and iPad, on a Mac with Rust, Node.js and Xcode:

```bash
./build-ios.sh                # --simulator for Apple's simulator on this Mac
```

This writes `dist/SharD-iOS.ipa`, unsigned: the tool that installs it signs it.
The app is one Swift file on Apple's own frameworks, compiled without an Xcode
project; `installer/try/ios.mjs` uses it in the simulator in the Release build
workflow.

To release: raise `version` in `rust/Cargo.toml`, build, and publish a
GitHub release tagged `v<version>` with `SharD-Setup.exe`, `SharD.exe`,
`SharD-macOS.dmg`, `SharD-macOS.zip`, `SharD-Android.apk` and `SharD-iOS.ipa` from the Release build workflow attached
(installed copies update by running it silently). For 0.8.0 only, also
attach `dist\SharD.exe` so 0.7.0 copies can still update; after that,
portable copies are moved to the installed layout by the setup wizard.
Copies offer the update on their next launch. Neither exe is committed to
git any more.

## Develop

```powershell
cd frontend; npm ci; npm run build; cd ..
ust
cargo run --release              # app window and tray
cargo run --release -- --browser # in your browser instead
```

## Tests

```powershell
cd rust
cargo test
```

The tests run against a fake Discord on a local port and write only to
temporary folders.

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

The app window only ever shows SharD: web links open in the browser. Requests
that don't name 127.0.0.1 or localhost are refused.

Files that came from other people (share links, QuickSharDs) are treated with
care when you download them: SharD warns about ones that can run code, has
Windows' installed antivirus check them, and marks them as coming from the
internet. It never blocks a download; you decide. Your own files are not scanned.

Known limits: the encryption key and the bot token are stored unencrypted in
SharD's data folder, so anything running as you can read them. Whoever has a
share link can also delete it or post to its channel, because Discord webhooks
allow that; they can't change what it delivers without SharD noticing. Updates
are checked against the checksum GitHub publishes, not a separate signature.

## Configuration

Power users can override `CHUNK_SIZE_BYTES`, `LOCAL_OBJECT_LIMIT_BYTES`,
`DISCORD_MAX_UPLOAD_BYTES`, `SHARD_PORT` and `SHARD_DATA_DIR` with
environment variables. The defaults are what the app needs.

## Development log

See `docs/DEVLOG.md`. Setup: `docs/SETUP.md`. Recovery: `docs/RECOVERY.md`.
What's next: `docs/ROADMAP.md`. File sharing plan: `docs/SHARING_PLAN.md`.

## License

SharD is open source under the [MIT License](LICENSE).

## Code signing policy

Releases are not code-signed yet, so Windows SmartScreen shows "Unknown
publisher" the first time: choose **More info**, then **Run anyway**. On a
Mac, approve SharD once in System Settings (see above). Each
release lists the SHA-256 of its files (GitHub shows it next to each asset).

- Releases are built from this repository's source by the
  [Release build](.github/workflows/release-build.yml) GitHub Actions workflow.
- Committers and reviewers:
  [AnasuryaNalinkanth](https://github.com/AnasuryaNalinkanth)
- Release approver:
  [AnasuryaNalinkanth](https://github.com/AnasuryaNalinkanth)
- SharD's own code is MIT. yt-dlp, FFmpeg and Deno are never bundled: they are optional, downloaded from
  their own projects' GitHub releases on request.

### Privacy

SharD has no account with us, no telemetry and no analytics. It talks only to:

- **Discord** (`discord.com`, `cdn.discordapp.com`): sign-in through
  Discord's own OAuth page and your own bot, server and webhooks, which hold
  your files as encrypted pieces. Nothing is readable without your keys.
- **GitHub** (`api.github.com`, `github.com`): checking for and downloading
  SharD updates, and, when you ask, yt-dlp, FFmpeg and Deno.
- **YouTube**, only through yt-dlp when you import a link you pasted.
- **Your other PCs and share-link recipients**, directly, for direct
  transfers, with public STUN servers (`stun.cloudflare.com`,
  `stun.l.google.com`) used only to learn the PC's public address.

Everything else (files, keys, settings, logs) stays on your PC in
`%LOCALAPPDATA%\SharD` (on a Mac, `~/Library/Application Support/SharD`).
Setup asks before installing anything and comes with
an uninstaller in Settings > Apps.
