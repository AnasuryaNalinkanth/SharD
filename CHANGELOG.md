# Changelog

What changed in each SharD release. The full story, with test results, is in
[docs/DEVLOG.md](docs/DEVLOG.md); what's next is in [docs/ROADMAP.md](docs/ROADMAP.md).

## 0.10.0 (not released yet)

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
