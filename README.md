# SharD

Your digital life. Piece by piece.

SharD is a Drive and Photos style app that splits files into encrypted
pieces, stores them in your own Discord server through your own bot, and
rebuilds them byte for byte on download. It runs on Windows, Mac, Android,
iPhone and iPad, and it's free.

![SharD's Drive in the Monochrome look](screenshots/themes/mono-drive.png)

> **SharD is in maintenance mode.** 0.16.0 (December 2026) is the last version
> with new features. From here on there are only bug fixes. Found a bug?
> [Open an issue](https://github.com/AnasuryaNalinkanth/SharD/issues).

**Install:** [Windows](#install-on-windows) · [Mac](#install-on-a-mac) ·
[Android](#install-on-android) · [iPhone and iPad](#install-on-an-iphone-or-ipad)

## Latest updates

Everything in each release is in the [changelog](CHANGELOG.md).

- **Shrink videos (0.16.0):** make a video small enough for Discord, WhatsApp or
  email on your own computer or phone, then paste or send it into the chat.
- **Android and iPhone apps (0.15.0):** the same SharD on phones and tablets,
  with the same encryption and the same bot, made for touch. They have been
  tried on emulated phones, but not yet on real ones, so save your recovery key
  before you rely on them.
- **YouTube import from your phone (0.15.0):** paste a link on the phone and one
  of your own computers downloads, encrypts and stores it.
- **Bot token locked to your computer (0.14.1):** Windows ties it to your Windows
  account, a Mac keeps it in your Keychain. It used to be saved as plain text.
- **YouTube import fixed on Macs (0.14.1):** yt-dlp, FFmpeg and Deno are each
  started once before SharD installs them, FFmpeg now comes from builds that run
  on every Mac SharD supports, and **Get what's missing** fetches all three.
- **Monochrome and Whitespace (0.14.0):** true black is the look SharD starts
  with, and Whitespace is its light edition.
- **Simpler menus (0.14.0):** a grouped sidebar, one **New** button, and
  Settings, Security and themes under your name.
- **Photos and videos lose their metadata (0.14.0)** before they are encrypted:
  location, camera, author, dates and editing details.
- **Warnings for risky files from other people (0.14.0),** with a check by your
  own antivirus on Windows.
- **"Shard by" (0.14.0):** files from a share link say who sent them.
- **Safer share links (0.14.0):** people who have a link can't change what it
  delivers to others.

## What it does

### Files

- **Drive:** nested folders, rename, move, drag to move, stars, recent files, and
  search by name, folder, type and date. Select several items to download, move,
  star or trash them together, or download a folder as a .zip.
- **Trash and version history:** deleted files can be restored until you empty
  the trash. Uploading a file with the same name into the same folder keeps the
  old copy (the last 10).
- **Previews:** videos, music, PDFs and text open without downloading the whole
  file first; only the pieces needed are fetched and checked. Videos the built-in
  player can't play (AVI, WMV, some MKV and HEVC) open with **Open in my video
  player**.
- **Reliable transfers:** uploads and downloads resume after a crash or a closed
  app, retry when the connection drops, and can be cancelled. Several pieces go
  at once, as fast as Discord allows.
- **Folder sync** (computers only): pick folders and SharD backs them up by itself
  a few seconds after something changes. It is a one-way backup; files you delete
  go to SharD's trash.

### Photos, videos and music

- **Photos:** a library sorted by date taken with a timeline, Favorites, Albums,
  and a finder for duplicates and near-duplicates.
- **Videos:** a player that streams while it downloads, with Continue watching,
  speeds, picture in picture and a live map of the pieces.
- **Music:** songs, albums, artists and playlists with tags and cover art, a
  queue, shuffle, repeat and gapless play. It keeps playing with the window closed.
- **Import from YouTube:** a video, a song, a playlist or a whole YouTube Music
  album, up to 300 items. Songs are filed into `Music/Artist/Album` with their tags
  and cover. The work is done by yt-dlp, with FFmpeg and Deno: separate programs
  that SharD finds on your computer or downloads when you ask, checked by SHA-256.
- **Shrink videos:** smaller copies that fit where you send them (Discord,
  WhatsApp, Messenger, email or any size), or by quality. Several at once, with
  trimming, picture size, frame rate, H.264, H.265 or AV1, and your graphics chip
  where it has a video encoder. **Copy file** puts the result on the clipboard to
  paste into a chat. It works on videos in SharD and on your computer, with FFmpeg;
  phones do it with their own video chip and **Share** the result with any app. Nothing
  is uploaded and the originals aren't touched.
- **No hidden metadata:** location, camera, author, dates and editing details are
  removed before a photo or video is encrypted, without compressing it again. The
  date taken stays in your own file list, so sorting still works, and the originals
  on your computer aren't touched. Raw photos keep the camera details they need, and
  Transfers says when a file could only be partly cleaned. Files stored before
  0.14.0 stay as they were. Turn it off under **Settings > Privacy**.

### Sharing

- **Share links:** right-click a file or folder, **Share link**. Anyone with SharD
  can open it under **Sharing**, preview it and add it to their own SharD. Links end
  after the days you pick (1 to 30) or when you revoke them, and can be locked with a
  password or made for one person only (their SharD ID). See
  [docs/SHARING_PLAN.md](docs/SHARING_PLAN.md).
- **"Shard by: @username"** shows who sent you a file, and stays with it.
- **Warnings for risky files:** before you download something from someone else that
  can run (programs, apps, scripts, shortcuts, Office files with macros), SharD
  names it and warns you. On Windows your own antivirus checks files from other
  people. SharD never blocks a download; you decide. Your own files are not scanned.
- **Direct transfers:** when another of your computers, or the person who shared a
  file, is online, pieces also come straight from there, over the home network or
  the internet. If the two can't reach each other, Discord does it all. While this
  is on, the other side can see your IP address. The switches are under **Folder
  sync > Direct transfers** (on phones, in **Settings**).

### Privacy and safety

- **Encryption:** AES-256-GCM on every piece, before it leaves your device.
- **Recovery key:** your encrypted file list is backed up to your own Discord
  server, and the recovery key brings everything back on a new device. See
  [docs/RECOVERY.md](docs/RECOVERY.md).
- **Change your encryption key** and see an encrypted **activity log** under
  **Security**.
- **Your own bot:** each person connects their own bot and server in a guided
  setup, and the token is locked to your computer.
- **Discord sign-in** goes through Discord's official page (OAuth2, `identify`
  only).

SharD never uses self-bots, never asks for or stores a Discord account token,
and never acts as the user's Discord account. Storage goes through a bot the
user adds to their own server.

### Looks and menus

- **Eight looks** in **Settings > Appearance**: Monochrome (the default) and
  Whitespace; Classic, Luna and Aero, with their own period windows; Minimalistic
  and Apple; and a Discord-style one.
- **The sidebar** has your files (Drive, Recent, Starred), media (Photos, Videos,
  Music), Sharing and Folder sync, then Transfers and Trash.
- **New** holds Upload files, New folder, Import from YouTube and Shrink videos. You
  can also drop files anywhere in the window.
- **Your name** at the bottom opens Settings, Security, themes, Check for updates and
  Sign out.

### In the background

- **Closing the window keeps SharD running** in the system tray (the menu bar on a
  Mac), so uploads, folder sync and music carry on. It uses a few MB of memory there.
  **Quit SharD** in its menu stops it completely.
- **Start with Windows** (on a Mac, **Open at login**) is on by default. Turn it off
  in the tray menu, in Settings or on the sign-in screen.
- **Updates:** SharD asks GitHub for a newer version when it starts and offers
  **Update now**. Each download is checked against GitHub's SHA-256.

## How it's built

SharD is written in Rust (`rust/`) with a React interface (`frontend/`), and the
phone apps run the same core. The file list is a SQLite database built into the app.
Versions 0.1 to 0.4 were written in Python; their data, keys and links still work.
Speed and memory measurements are in [rust/BENCHMARKS.md](rust/BENCHMARKS.md).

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
| Direct PC-to-PC transfers | `rust/src/peer/` |
| Music tags, playlists, YouTube import (yt-dlp) | `rust/src/media/` |
| Smaller copies of videos (FFmpeg) | `rust/src/media/shrink/`, on phones `Shrinker.java` and `ios/Shrinker.swift` |
| Sign in with Discord, local HTTP API | `rust/src/app/` |
| Updates | `rust/src/updates.rs` |
| Metadata removal | `rust/src/media/strip/` |
| Care with files from other people | `rust/src/guard.rs` |
| Bot token lock (DPAPI, Keychain) | `rust/src/vault.rs` |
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

`SharD.exe` in a release is only for updating older portable copies; you don't
need to download it.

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
- **Import from YouTube** is done by one of your computers, because a phone can't
  run yt-dlp. Paste the link on the phone; a PC or Mac with SharD running, yt-dlp,
  the same Discord server and the same recovery key does the rest, and the files
  appear on the phone. If no computer is on, the request waits for up to a day.
- Folder sync is not in the Android app: Android doesn't let an app watch other
  folders.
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
- **Import from YouTube** is done by one of your computers, as on Android (above).
- Folder sync is not in the iPhone app; iOS doesn't allow it.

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
powershell -ExecutionPolicy Bypass -File .\build.ps1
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
(installed copies update by running the setup silently). The names must stay exactly
the same, because the updaters look for them.
Copies offer the update on their next launch. Neither exe is committed to
git any more.

## Develop

```powershell
cd frontend; npm ci; npm run build; cd ..
cd rust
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

## Security notes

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

Files that came from other people (share links) are treated with
care when you download them: SharD warns about ones that can run code, has
Windows' installed antivirus check them, and marks them as coming from the
internet. It never blocks a download; you decide. Your own files are not scanned.

The bot token is locked to your Windows account (DPAPI) or kept in your Mac's
login Keychain, so a copy of the data folder doesn't give it away.

Known limits: the encryption key is stored unencrypted in SharD's data folder,
and malware running under your account could read both it and the bot token. Whoever has a
share link can also delete it or post to its channel, because Discord webhooks
allow that; they can't change what it delivers without SharD noticing. Updates
are checked against the checksum GitHub publishes, not a separate signature.

## Configuration

Power users can override `CHUNK_SIZE_BYTES`, `LOCAL_OBJECT_LIMIT_BYTES`,
`DISCORD_MAX_UPLOAD_BYTES`, `SHARD_PORT` and `SHARD_DATA_DIR` with
environment variables. The defaults are what the app needs.

## Development log

See `docs/DEVLOG.md`. Setup: `docs/SETUP.md`. Recovery: `docs/RECOVERY.md`.
Earlier plans and ideas: `docs/ROADMAP.md`. File sharing plan: `docs/SHARING_PLAN.md`.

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
- Shrink videos is modelled on [Video Shrink](https://github.com/KingMrock/video-shrink)
  by KingMrock (MIT), written anew for SharD.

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
