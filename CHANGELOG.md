# Changelog

What changed in each SharD release. The full story, with test results, is in
[docs/DEVLOG.md](docs/DEVLOG.md); what's next is in [docs/ROADMAP.md](docs/ROADMAP.md).

## 0.16.3 (2026-12-27)

- **Shrink videos:** long videos get smaller than before: SharD lowers the frame
  rate before it says a size can't be done, and then it names the smallest size
  that can. (0.16.2 refused some sizes that 0.16.0 accepted.)
- **On phones** a long video now fits where the phone's video chip doesn't go low
  enough: SharD leaves out frames where it has to, and goes on with Android's own
  encoder when that isn't enough. It used to end with "This video doesn't get
  under 20 MB" after a long wait.
- **On phones** the button that hands a finished video to another app is now
  called **Share** instead of Send.

## 0.16.2 (2026-12-27)

- **Shrink videos: fits the first time.** SharD often made a video twice because
  the first one came out a little over the limit. Now the sound is made first and
  the picture gets exactly what is left, NVIDIA cards keep to the size they are
  asked for, and phones correct the size while they work, and find a picture that
  fits a very tight limit in the first seconds. A second round is still possible
  with very tight limits.
- When that happens, SharD says "Adjusting to fit under 20 MB" instead of
  something that sounds like an error.
- (0.16.1 was built but not published; everything in it is here.)

## 0.16.0 (2026-12-27)

### Shrink videos (Windows, Mac, Android and iPhone)
- **Make a video small enough to send.** Choose where it goes (Discord 20 MB,
  Nitro Basic, WhatsApp, Messenger, email) or any size, and SharD works out the
  picture size, frame rate and quality that look best in it. Or shrink by quality.
- **Copy file** puts the result on the clipboard, ready to paste into the chat.
  You can also save it, or add it to SharD.
- Several videos one after another, with the time left, and trimming, sound off,
  picture size, frame rate, H.264, H.265 or AV1 under More options.
- Uses the graphics chip's video encoder where there is one, and the processor
  where there isn't.
- In the New menu, on the Videos page, and in the menu of any video. Videos from
  your computer can be dropped on the page; they are not added to SharD.
- Location and other tags are removed, HDR is turned into normal colors, and the
  original is never changed.
- On a computer it needs FFmpeg, the same one YouTube import uses.
- **On phones** it uses the phone's own video chip, with nothing to download, and
  **Send** hands the result to any app. H.264, and H.265 where the phone has it.
- Modelled on KingMrock's [Video Shrink](https://github.com/KingMrock/video-shrink).

## 0.15.0 (2026-12-25)

### SharD for Android
- **The same SharD on your phone:** Drive, Photos, Videos, Music, sharing,
  trash and security, with the same encryption and the same bot. Android 8 and
  newer, on phones, tablets and Chromebooks.
- **Made for touch.** The sidebar slides in from the menu button, touching and
  holding a file opens its menu (with Select), and Back closes what is open.
- Pick files with Android's own picker; downloads go to Downloads/SharD.
- Transfers and music go on in the background, and music has its buttons in the
  notification and on the lock screen.
- PDFs open inside SharD, and other files can be opened in another app.
- Not on Android: folder sync.

### SharD for iPhone and iPad
- The same app for iOS 16.4 and newer. Swipe from the left edge to go back;
  downloads are in the Files app under On My iPhone > SharD.
- Installed with a free Apple ID, which Apple makes you renew every 7 days (see
  the README).
- Music goes on with the screen off. Keep SharD open during uploads and
  downloads: iOS stops them soon after you leave.

### On both phones
- **Import from YouTube, done by one of your computers.** Paste a link on the
  phone and a PC or Mac with SharD running (same server, same recovery key, with
  yt-dlp) downloads, encrypts and stores it; then it appears on the phone. The
  request is an encrypted note in your own Discord server, deleted afterwards. It
  uses the same check for notes as direct transfers between your PCs, so it needs
  that setting on. If no computer is on, the request waits for up to a day.
- An app file (.apk, .ipa) from someone else gets a stronger warning before you
  download it, and SharD never opens or installs one itself.

## 0.14.1 (2026-12-25)

### Bot token, setup and transfers
- **Your bot token is no longer saved as plain text.** Windows locks it to your
  Windows account, and on a Mac it is in your Keychain. A token you saved before
  moves over by itself. If your computer can't open it later, SharD says so and
  asks for it again.
- **Cancelling a download always counts,** also while your antivirus is checking
  the file or in the instant its warning appears. Before, the cancel could be lost.
- **An upload started right after SharD opens stays in Transfers.** It could
  disappear from the list, though the file was stored.
- **Open the Bot page** during setup always opens your own application, also
  when you are quick.

### YouTube import on Macs
- **FFmpeg on a Mac now comes from Jellyfin's builds, made for macOS 12 and
  later.** The ones SharD used before had moved on to newer versions of macOS
  than SharD supports (13.3).
- **SharD starts each helper before installing it** and keeps the copy you had if
  the new one doesn't start. A copy that doesn't start is shown as such, with a
  button to get it again, instead of a tick.
- **"Get what's missing"** fetches yt-dlp, FFmpeg and Deno in one go,
  and Import says so when Deno is missing: YouTube usually needs it.
- A video with a long title was downloaded and then dropped without a word. Now
  it is stored.
- yt-dlp's messages are in SharD's log, to find out why an import failed.

## 0.14.0 (2026-12-25)

### A new look and simpler menus
- **Monochrome is the look SharD starts with,** and **Whitespace** is its new
  light edition: the same window in white, black and greys.
- **Default light, Default dark and System default are gone.** If you used
  Default light you get Whitespace; Default dark and System default become
  Monochrome. Any other look you picked stays as it is. Change it in
  Settings > Appearance.
- **The sidebar is in groups:** Files, Media, Share and sync, then Transfers and
  Trash. It has 10 items instead of 13.
- **Your name at the bottom opens a menu** with Settings, Security, themes, Check
  for updates and Sign out.
- **New replaces Upload** and holds Upload files, New folder and Import from
  YouTube. Dropping files anywhere still uploads them.
- Right-click menus are split into parts, and the menu bar in Classic, Luna and
  Aero has a Go menu for the pages.

### Security
- **A share link can't be changed by the people who have it.** Anyone holding a
  link could replace its file list for everybody else. The link's key now
  vouches for the list, and SharD refuses one that was changed. This protects
  links made from this version on, when both people have it; the links look
  the same and older versions still open them.
- **A crafted share link can't crash SharD** (serde_json, RUSTSEC-2026-0650).
- **The window never leaves SharD.** Web links inside a PDF open in your
  browser, and the page has a strict content security policy.
- "Open in my player" refuses SVG pictures and playlists, which can run code or
  load things from the internet.
- The local server answers only to 127.0.0.1 and localhost (DNS rebinding).
- A malformed file type in a share link no longer breaks its preview.

### Photos and videos lose their metadata
- **Location, camera, author, dates and editing details are removed from every
  photo and video before it is encrypted,** so nobody you share it with gets
  them. Uploads, folder sync, saved links and YouTube imports alike.
- Pictures and sound aren't touched: nothing is compressed again. Photos still
  show the right way up with the right colours, motion photos keep their clip,
  and the files on your computer stay as they were.
- Photos are still sorted by the date they were taken. SharD reads it first and
  keeps it in your own file list. Videos now get their recording date too.
- Works with JPEG, PNG, HEIC, AVIF, WebP, GIF, TIFF and JPEG XL, and with MP4,
  MOV, 3GP, MKV, WebM, AVI and WMV. Raw photos lose location and dates, but
  keep the camera details they are developed with. Transfers says so when a
  file could only be cleaned partly or not at all (SVG, FLV, MPEG, Fuji RAF).
- On by default; turn it off under **Settings > Privacy**.
- Files already in SharD stay as they are; upload them again to clean them.
- The extra HDR brightness that some phones add to a JPEG goes with the
  metadata; the normal picture is unchanged.

### Files from other people
- **A warning before you download something that can run.** Programs, apps
  (.exe, .apk, .dmg), scripts, shortcuts and Office files with macros that came
  through a link are named before they are saved. You decide.
- **Windows: your own antivirus checks them** (Defender or whichever you have).
  If it finds something, the download waits in Transfers for you to delete it or
  keep it anyway.
- **They are marked as coming from the internet**, so Windows and macOS show
  their own warnings when you open them.
- Your own files are never scanned, and nothing runs in the background. Files
  you added from links before this version aren't known to be someone else's.
- Invisible characters that make "photo.exe" look like a picture are removed
  from file names.

### Shard by
- **Files from someone else say who sent them.** "Shard by: @username" on files
  you add from a share link, with the sharer's Discord username.
- The line stays with the file, on a new computer too. Files you added before
  this update don't have it.

## 0.13.0 (2026-12-24)

### Setting up, from start to finish
- **SharD now takes you all the way.** Signing in used to drop you into an
  empty Drive that kept files only on your computer, with the bot setup hidden
  in Settings. Now three steps follow each other: sign in, connect your
  storage, save your recovery key.
- **Connecting the bot is guided.** One thing at a time, with buttons that open
  the right Discord page of your own application. Paste the token and SharD
  checks it; add the bot to your server and SharD notices, makes its private
  channels, tests them and moves on by itself.
- **You can skip it,** and SharD says so at the top of the window until you
  finish or choose to keep files on this computer. The same goes for a recovery
  key you haven't saved.
- The browser tab after signing in says there is one more step.
- **Settings** shows where new files go with one button to connect Discord (or
  change the bot or server), which opens the same guide.
- **Every choice can be changed later in Settings:** the Discord application you
  sign in with, the bot, the server, and Discord or this computer. Changing the
  server or going back to Discord uses the saved bot token, so you don't have to
  reset it.
- If you use SharD without a bot, the guide shows once after this update.

### Also
- Checking the bot no longer fails with "Could not reach Discord" when a
  connection drops for a moment; SharD asks again.
- In a low window the sidebar scrolls by itself instead of the whole window.
- Right-clicking an empty spot no longer opens the browser's menu (Back,
  Reload, Print). Text fields and selected text keep theirs.

## 0.12.1 (2026-12-23)

- **Clearer Discord sign-in setup.** The return address is shown whole instead
  of cut off, and while you sign in SharD explains Discord's "Invalid OAuth2
  redirect_uri" message, with the address to add and a button to the right page
  of your Discord application.
- Copy buttons have a second way to copy when the system refuses the first.

## 0.12.0 (2026-12-23)

### SharD for Mac
- **One app for every Mac** with macOS 13.3 or newer, Apple silicon or
  Intel: download `SharD-macOS.dmg`, drag SharD into Applications. The first
  start needs one approval in System Settings, because the app has no paid
  Apple signature: see [Install on a Mac](README.md#install-on-a-mac).
- Everything the Windows app does: sign-in, Drive, Photos, Music, Videos,
  sharing, direct transfers, folder sync and themes, with the same files,
  keys and links. A Mac and a Windows PC with the same recovery key are each
  other's direct-transfer partners.
- **Lives in the menu bar.** Closing the window (or Cmd+W) keeps uploads and
  folder sync going; the menu bar icon has Open, music controls, Sync now,
  Pause sync, **Open at login** and Quit. Cmd+Q quits SharD completely.
- **Updates itself** like on Windows: checked against GitHub's SHA-256 and
  the app's own signature, then swapped in and reopened.
- YouTube import finds yt-dlp, FFmpeg and Deno from Homebrew or MacPorts, or
  fetches the Mac builds.
- Folder sync skips Finder's own files (`.DS_Store`, `._…`, `.localized`).

### On Windows too
- Questions such as "Empty the trash?" now appear in SharD's own box, in your
  theme, instead of the browser's.

## 0.11.0 (2026-12-18)

### Everything in the database
- Your folders, photo albums, music playlists, recently opened files and
  backup bookkeeping now live in `index.db` with your file list, instead of
  six separate JSON files.
- **Automatic move on first start,** with the same safety as 0.10.0: all of
  it moves in one step, every entry is read back and compared before it is
  kept, and if anything differs nothing changes and SharD keeps using the
  old files, then tries again next start. The old files are renamed to
  `<name>.pre-sqlite-0.11.0`, never deleted.
- Each change (renaming an album, moving a folder, opening a file) now
  writes just that entry instead of rewriting a whole file.

### Performance
- Folder, trash, starred and version listings are database queries instead
  of a scan of your whole library held in memory, and SharD no longer keeps
  every file's details in RAM. In a test library of 5,200 files, one folder
  lists in about 3 ms and a file's version history in about 1 ms.

### For later features
- New kinds of data (new media types included) are stored in the same
  database and moved in automatically for everyone who updates. How:
  [docs/SQLITE_PLAN.md](docs/SQLITE_PLAN.md), section 10.
- Going back to 0.10.0 after updating needs manual steps: see
  [docs/RECOVERY.md](docs/RECOVERY.md).

## 0.10.0 (2026-12-18)

### File list on SQLite
- Your file list now lives in one database, `index.db`, instead of one JSON
  file per file. SQLite is built into SharD.exe: no extra DLL, nothing to
  install, still free.
- **Automatic move on first start.** Updating from 0.9.0 or older moves your
  existing list into the database by itself. Every entry is read back and
  checked against the original before anything is kept. If anything
  differs, nothing changes and SharD keeps using the old list, then tries
  again next start. The old folder is renamed to
  `manifests.pre-sqlite-0.10.0`, never deleted.
- **All or nothing.** Restoring your file list from `#shard-index` now
  happens in one step: a failure halfway leaves no half-restored library.
- **Safer at rest.** Deleted file names are wiped from the database file,
  not left behind in free space.
- Backups in `#shard-index` keep the same format, so 0.9.0 and 0.10.0
  backups restore into each other.
- Going back to 0.9.0 after updating: see [docs/RECOVERY.md](docs/RECOVERY.md).

### Performance
- Opening your library: about **2.6 ms** on a real 40-file library (about
  40 ms once, on the first start, while it moves the list over). Before,
  every start read and parsed each file's JSON separately, so start-up time
  grew with every file you added.
- Saving a change writes one database row instead of rewriting a whole file,
  and changes that touch many files at once (restore) are a single write.
- Lays the groundwork for indexed folder, trash and version listings, which
  matter once a library has thousands of files (planned, see
  [docs/SQLITE_PLAN.md](docs/SQLITE_PLAN.md)).

### Also new since 0.9.0
- SharD.exe no longer needs the Visual C++ Redistributable (the C runtime
  is built in).
- Setup has a **Select Components** page: SharD and WebView2, plus yt-dlp,
  FFmpeg and Deno each as their own optional tick.
- SharD is now open source under the MIT license, and release builds run on
  GitHub Actions.

## Earlier releases
- **0.9.0** (2026-12-07): YouTube Music albums, playlists and songs import
  into Music/Artist/Album with tags and cover art.
- **0.8.0** (2026-11-29): setup wizard (`SharD-Setup.exe`), uninstaller,
  one-click updates through the setup.
- **0.7.0** (2026-11-29): streaming video player, music player with albums,
  artists and playlists, YouTube import.
- **0.6.0** (2026-11-29): ten retro themes with their own window frames.
- **0.5.0** (2026-11-29): rewritten in Rust: starts in 44 ms instead of
  1.8 s, uses 11 MB of memory instead of 61 MB, and a smaller exe.
- **0.4.0** (2026-11-29): direct PC-to-PC transfers.
- **0.3.0** (2026-11-28): activity log, change encryption key, faster
  parallel transfers.
