# SharD roadmap

What's next, in priority order. Recorded 2026-11-27; items 1 to 3 are built.
History and test results are in [DEVLOG.md](DEVLOG.md).

## Where things stand

- 0.6.0 (2026-11-29): themes in Settings > Appearance (defaults, Classic, Luna, Aero, Minimalistic, Apple, Monochrome, Discord-style).
- 0.5.0 (2026-11-29): the whole app rewritten in Rust; the Python backend is gone. Same data and protocols, so updating keeps everything.

- **Sign in with Discord:** official OAuth2 (authorization code + PKCE,
  `identify` only) on the first-launch screen; per-account library on the PC.
- **Encryption:** AES-256-GCM per piece, recovery key, encrypted file-list
  backup in #shard-index.
- **Storage:** local, or the user's own Discord bot in their own server.
- **App:** Windows `SharD.exe` with Drive and Photos views, thumbnails, viewer
  for images, upload/download, integrity check, delete.
- Live-tested by the user against real Discord: sign-in and a picture upload
  through their own bot both worked.
- **Transfers:** uploads and saves resume after a closed app, retry on
  connection problems, and can be cancelled.
- **Previews:** video, audio, PDF and text stream into the viewer piece by
  piece; videos and PDFs have thumbnails.
- **File management:** folders, rename, move, trash with restore and empty,
  search by name, type, date and folder; all of it kept in the encrypted
  file-list backup.

## 1. Reliability (done 2026-11-27)

Built: durable upload and download jobs that resume after a crash or closed
app, whole-transfer retries with backoff shown as "retrying" in Transfers,
Cancel at any stage (deleting a cancelled upload's pieces), Retry for failed
jobs. Details and limits in DEVLOG. Possible follow-ups:

- Resume for the viewer and browser-mode downloads (today only Save).
- Live test against Discord with the network dropped mid-transfer.

## 2. Previews (done 2026-11-27)

Built: byte-range streaming that fetches and checks only the pieces a player
asks for (memory cache, read-ahead of the next piece), video and audio
playback, PDF and text in the WebView's viewer, video-frame and PDF-page
thumbnails drawn by the app (no FFmpeg). Details and limits in DEVLOG.
Possible follow-ups:

- (Done 2026-11-27: the user tested PDF, video and MP3 previews against real Discord in SharD.exe; all worked.)
- Formats the WebView can't play (MKV, AVI, HEVC) would need FFmpeg; skipped
  to keep the app small and free of native tools.
- Office documents (docx, xlsx) have no preview.

## 3. File management (done 2026-11-27)

Built: nested folders, rename, move (folder picker), trash for files and
folders with restore, delete forever and empty (pieces deleted only then),
search by words in name or folder path, type, upload date and folder. The
#shard-index backup carries folders, names, places and trash state, so a new
PC gets the same structure. Details and limits in DEVLOG. Possible follow-ups:

- Automatic trash purge after 30 days.
- (Done 2026-11-27: multi-select and drag-to-move, see section 5.)
- Live test of folder backup and restore against real Discord.

## 4. File sharing (share links built 2026-11-27)

Built: **Share link** on any file. The owner's bot makes a private channel and
a webhook for that link, posts the file re-encrypted with a fresh link key,
and the link (`shard://link/...`) carries the webhook and key. Anyone with
SharD can open it under **Sharing**, preview it, and **Add to my SharD**
(copied into their own storage with their own key). **Links you made** lists
links with Copy and Revoke; each link is revoked automatically after the
number of days picked when making it (1 to 30, default 30).
Design: [SHARING_PLAN.md](SHARING_PLAN.md) (section 9). Possible follow-ups:

- Live test against real Discord (bot must be re-invited once for Manage Webhooks).
- Record links in the #shard-index backup so a new PC can revoke them.
- (Done 2026-11-27: folder links, password links, links for one person; see section 5.)
- Resumable link creation for big files.

## 5. Feature round (started 2026-11-27)

In priority order. Details and test results in DEVLOG.

1. **Drive usability (done):** multi-select with bulk Download / Move / Star /
   Trash / Restore / Delete forever, drag to move, folder and multi-item
   download as .zip, Starred, Recent, storage meter (by type, versions,
   trash, and per Discord server/channel).
2. **Version history (done):** same-name re-upload keeps the old copy (last
   10), view / open / download / restore / delete versions.
3. **Photos (done):** albums, favorites (same flag as Starred), timeline by
   EXIF date taken with a scrubber, duplicate detection (identical and
   look-alike). Not built: map view (map tiles cost or have usage limits)
   and face/object grouping (needs a heavy ML model).
4. **Sharing extras (done):** folder and multi-item links (snapshots),
   password links, links only one person can open (sealed to their SharD ID).
5. **Playback (done, partly):** MKV and HEVC are tried in the viewer and play
   when the PC supports the codec; AVI/WMV/MPEG can't play inside SharD
   without FFmpeg (too heavy), so the app offers **Open in my video player**
   (a verified copy opened with the PC's default app).

6. **Folder sync (done 2026-11-28):** back up chosen PC folders into SharD
   automatically, one way, with catch-up after the app was closed, pause and
   activity. Possible follow-ups: two-way sync, detecting renames.
7. **Tray and live sync (done 2026-11-28):** closing the window keeps SharD
   in the system tray (Open, Sync now, Pause sync, Start with Windows, Quit);
   folder sync reacts to file changes through a watcher (debounced), with the
   periodic scan kept as a fallback; a second launch shows the running copy.

8. **0.3.0 (built 2026-11-28):** activity log (Security > Activity),
   Change encryption key (re-wrap or full re-encrypt, crash-safe), faster
   transfers (parallel pieces, rate-limit pacing, batched download links,
   speed and time left), and a UI refresh.

9. **0.3.1 (2026-11-28):** light in the background: the window is its own
   process that only exists while open (tray idle 245 MB to 64 MB), low
   priority and Windows efficiency mode while closed, smaller transfer
   buffers, folder sync fallback scan every 15 minutes while watched.

10. **0.4.0 (2026-11-29): direct transfers:** torrent-like
    piece transfer straight between PCs: your own PCs (same recovery key),
    and share-link recipients pulling from the sharer's PC while it's on.
    LAN and internet (UDP hole punching with free STUN), signaling through
    the user's own bot or the link's webhook, Discord as the fallback.
    Possible follow-ups: pull from several PCs at once, previews over the
    direct link, IPv6.

11. **0.7.0 (released 2026-11-29): videos, music, YouTube import.**
    Torrent-style streaming player with a piece map (own copy, then your
    PCs, then Discord), Videos view with resume; music library from file
    tags (ID3, MP4, FLAC, Ogg, WAV) with albums, artists, playlists, queue,
    gapless play and tray controls with background play; YouTube import
    through yt-dlp for personal backup. Possible follow-ups: subtitles,
    previews of share-link files over the direct link, sample-accurate
    gapless (Web Audio), lyrics, importing a whole playlist (done, item 13).

12. **0.8.0 (released 2026-11-29): setup wizard.** `SharD-Setup.exe`
    (Inno Setup, per user, no admin) with Start menu and optional desktop
    shortcuts, an uninstaller in Settings > Apps, WebView2 if missing and
    optional media tools; the updater runs the setup for installed copies
    and opens the wizard for portable ones (0.8.0 also carries `SharD.exe`
    so 0.7.0 copies can update once). The exe is no longer kept in
    git. Possible follow-up: code signing (costs money, so not now).

13. **0.9.0 (released 2026-12-07): albums and playlists
    from YouTube.** Paste a YouTube Music album, a playlist or a song; songs
    are filed into Music/Artist/Album, tagged (album, artist, track number,
    year, cover) and backed up one by one as they finish. Possible
    follow-ups: skip songs already in the library before downloading,
    multi-disc numbering, a Music "Import album" shortcut.

14. **0.10.0 (released 2026-12-18): file index on SQLite.**
    `users/<id>/index.db` (SQLite compiled into the exe) replaces one JSON
    file per manifest; existing profiles are moved over on first start with a
    read-back check and the old folder kept. Plan and later stages
    (folders/albums/playlists/recents/backup refs into the database, queries
    instead of whole-library scans): [SQLITE_PLAN.md](SQLITE_PLAN.md).
    Tested on the user's real library 2026-12-12.

15. **0.11.0 (released 2026-12-18): everything in the database.**
    Folders, photo albums, music playlists, recently opened files and backup
    references move from JSON files into `index.db` on first start (checked,
    old files kept, JSON stays in use on any failure). Listings, trash,
    versions and clean-up are database queries instead of whole-library
    scans. Rule from now on: every new kind of data (new media types
    included) lives in `index.db` and is moved in automatically
    ([SQLITE_PLAN.md](SQLITE_PLAN.md), section 10). Still to do: test the
    move on a copy of the real library, then the real one.

16. **0.12.0: macOS.** One universal `SharD.app` (Apple silicon and Intel,
    macOS 13.3+): menu bar app, WebKit window, Open at login (LaunchAgent),
    updates by swapping the app, Mac builds of the YouTube tools, a disk
    image. Built, tested and tried on GitHub's Macs. Possible follow-ups: an
    Apple Developer ID and notarization ($99 a year, so not now), media keys
    while the window is closed, a Homebrew cask.

17. **QuickSharDs (built 2026-12-25, switched off for now): receive files.** A link
    anyone can open in a browser to send files into a folder, encrypted in the
    browser. Design and limits: [QUICKSHARDS.md](QUICKSHARDS.md). Possible
    follow-ups: resume a large file after the page was closed, keep folders
    that were dropped as folders, a QR code for the link.

Not in this round: Linux. (Android and iPhone were built 2026-12-25.)

## Later

An installer that bundles everything SharD needs, then Linux and
iOS.

## Rules that stay

Official OAuth2 only. No self-bots, no capturing or storing a Discord account
token, no acting as the user's account. Storage goes through the user's own bot.
