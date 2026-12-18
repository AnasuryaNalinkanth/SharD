# File index on SQLite: plan

Status: **stages 1, 2 and 5 built (0.10.0, 2026-12-11, released
2026-12-18); stages 3 and 4 built (0.11.0, 2026-12-18).** What was built in
stages 3 and 4, and the rule for future kinds of data, are in sections 9
and 10 at the end. Written 2026-12-08 after reading the 0.9.0
code (`rust/src/manifest.rs`, `library/mod.rs`, `library/backup.rs`,
`library/folders.rs`, `library/albums.rs`, `library/rekey.rs`) and the data
folder on DisPC. Project rules still hold: zero cost, minimal dependencies,
performance and security first.

## 1. What the "index" is today

- `users/<id>/manifests/<file_id>.json`: one pretty-printed JSON file per
  stored file (name, size, sha256, chunk list with Discord storage refs,
  wrapped file key, folder, trash time, star, version_of, taken_at, music
  tags). The file's **modification time is the upload time**.
- `ManifestStore` (`manifest.rs`) parses every one of those files at first
  use and keeps them all in RAM; every listing (`items()`) clones the whole
  map and filters it in Rust (about 25 call sites in `library/mod.rs` and
  `library/rekey.rs`).
- Side tables as whole-file JSON: `folders.json`, `albums.json`,
  `playlists.json`, `recents.json`, `catalog_refs.json` (+ `.dirty.json`).
- Activity log: sealed (encrypted) lines in `activity/`. Not part of this plan.

On DisPC today: **41 manifests, 196 KB**. Writes are already atomic (temp
file + rename) and reads are already cached, so you will not feel a speed
change at this size. SQLite pays off at thousands of files (startup no longer
reads N files, RAM no longer holds every manifest, folder and trash listings
become indexed queries) and for multi-file changes that must all land or none
(empty trash, key change, restore), which today are N separate file writes.

## 2. Dependency

`rusqlite = { version = "0.40", features = ["bundled"] }`: SQLite compiled
into SharD.exe, no DLL, no server, free (public domain). Adds roughly 1 to
1.5 MB to the exe. Needs the C compiler the build already uses for `ring`.

## 3. Schema (`users/<id>/index.db`)

```sql
PRAGMA journal_mode = WAL;      -- crash-safe, readers never block the writer
PRAGMA synchronous = NORMAL;    -- safe with WAL, much faster than FULL
PRAGMA foreign_keys = ON;
PRAGMA secure_delete = ON;      -- deleted file names are zeroed, not left in free pages

CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
-- schema_version, migrated_from_json_at, migrated_count

CREATE TABLE files (
  id                TEXT PRIMARY KEY,          -- 32-hex file id
  original_filename TEXT NOT NULL,
  size_bytes        INTEGER NOT NULL,
  sha256            TEXT NOT NULL,
  chunk_size        INTEGER NOT NULL,
  provider          TEXT NOT NULL,
  version           INTEGER NOT NULL DEFAULT 1,
  encryption_scheme TEXT NOT NULL,
  key_ref           TEXT,
  wrapped_key       TEXT,
  file_uid          TEXT NOT NULL DEFAULT '',
  folder_id         TEXT NOT NULL DEFAULT '',
  trashed_at        REAL,
  starred           INTEGER NOT NULL DEFAULT 0,
  version_of        TEXT NOT NULL DEFAULT '',
  taken_at          REAL,
  media             TEXT,                      -- MediaTags as JSON, NULL = not read yet
  created_at        REAL NOT NULL              -- upload time (was the file mtime)
) STRICT;
CREATE INDEX files_folder  ON files(folder_id) WHERE version_of = '';
CREATE INDEX files_version ON files(version_of) WHERE version_of <> '';
CREATE INDEX files_trash   ON files(trashed_at) WHERE trashed_at IS NOT NULL;
CREATE INDEX files_key     ON files(key_ref);

CREATE TABLE chunks (
  file_id     TEXT NOT NULL REFERENCES files(id) ON DELETE CASCADE,
  sequence    INTEGER NOT NULL,
  offset      INTEGER NOT NULL,
  length      INTEGER NOT NULL,
  sha256      TEXT NOT NULL,
  storage_ref TEXT NOT NULL,
  PRIMARY KEY (file_id, sequence)
) STRICT, WITHOUT ROWID;

-- stage 3
CREATE TABLE folders (id TEXT PRIMARY KEY, name TEXT NOT NULL, parent TEXT NOT NULL DEFAULT '',
  created_at REAL, updated_at REAL, trashed_at REAL) STRICT;
CREATE TABLE collections (id TEXT PRIMARY KEY, kind TEXT NOT NULL CHECK (kind IN ('album','playlist')),
  name TEXT NOT NULL, created_at REAL, updated_at REAL) STRICT;
CREATE TABLE collection_files (collection_id TEXT NOT NULL REFERENCES collections(id) ON DELETE CASCADE,
  pos INTEGER NOT NULL, file_id TEXT NOT NULL, PRIMARY KEY (collection_id, pos)) STRICT;
CREATE TABLE backup_refs (key TEXT PRIMARY KEY, ref TEXT, dirty INTEGER NOT NULL DEFAULT 0) STRICT;
```

Notes: music tags stay one JSON column (always read together, rarely
queried). `Manifest::validate()` still runs on every save and load, so the DB
can't hold a manifest the old code would reject. The `Manifest` struct and
`to_json()` stay exactly as they are, because the Discord backup uses them.

## 4. One-time migration (automatic, keeps a backup)

Runs inside `ManifestStore::open` when `index.db` has no
`meta.migrated_from_json_at` and `manifests/` holds `*.json` files:

1. Read and validate every `manifests/*.json` with the existing parser; take
   each file's mtime as `created_at`. Unreadable files are logged and copied
   into the backup folder untouched, never dropped silently.
2. Insert everything in **one transaction**, then read it all back and
   compare with what was parsed (count and every field). Any mismatch:
   roll back, delete `index.db`, keep using JSON for this run, log the reason.
3. Commit, write `meta` (time, count), then rename `manifests/` to
   `manifests.pre-sqlite-0.10.0/` (rename, not delete; a later release can
   offer to remove it). Stage 3 does the same for the side JSON files.
4. Crash at any point: either the transaction never committed (JSON still in
   place, retried next start) or it committed and only the rename is left
   (retried next start, the `meta` row says it's done).

## 5. What changes, by module

| Module | Change |
|---|---|
| `Cargo.toml` | add `rusqlite` (bundled) |
| `manifest.rs` | `ManifestStore` keeps its public API (`save`, `save_keep_time`, `set_mtime`, `get`, `load`, `exists`, `delete`, `ids`, `items`, `reload`) but reads/writes `index.db`; connection in a `parking_lot::Mutex`. Small hot cache kept so callers don't change in stage 1. `path()` / `remove_stale_temp_files` go away or become no-ops |
| new `index_db.rs` | open + pragmas, schema with `meta.schema_version` upgrades, the JSON migration, a `transaction()` helper |
| `library/mod.rs` | stage 1: nothing. Stage 4: the ~13 `items()` scans become queries (`files_in_folder`, `trash`, `versions_of`, `version_counts`) |
| `library/rekey.rs` | stage 4: per-file rewrap becomes one transaction per batch; the `rewrapped.json` journal can stay (it also guards the Discord side) |
| `library/backup.rs` | no format change. `catalog_refs.json` + `.dirty.json` move to `backup_refs` in stage 3 |
| `library/folders.rs`, `albums.rs`, `recents` | stage 3: same API, table-backed |
| `engine`, `transfers`, `sharing`, `peer`, `media`, `app/api.rs` | no change (they go through `ManifestStore`) |
| tests | existing `ManifestStore` tests run against the DB; new tests for migration, rollback on mismatch, crash-retry |
| docs | this file, DEVLOG, ROADMAP, RECOVERY (where the index lives now) |

## 6. Discord #shard-index backup and recovery-key restore

**The wire format does not change.** A backup entry is still
`SHDX1 + key_id + sealed(json)` with the manifest inside as
`Manifest::to_json()` text, built from the row instead of the file. Restore
still opens each entry with the keyring (recovery key included), validates the
manifest and calls `store.save()` + `set_mtime()`, which now write rows.
So: backups made by 0.9.0 restore into 0.10.0, and backups made by 0.10.0
restore into 0.9.0. The restore itself becomes one transaction, so a failure
halfway leaves no half-restored library. I'll test both directions plus a
restore onto an empty profile with only the recovery key.

## 7. Staged rollout, a working build after each stage

Each stage ends with `cargo test`, a release build, and the app opening your
real library. Each stage is its own commit, so we can stop after any one.

1. **SQLite behind `ManifestStore`, new installs only** (about 45 min).
   Add rusqlite, `index_db.rs`, swap the store's backend. Existing profiles
   still use JSON in this stage (the DB is only used when `manifests/` is
   empty). Checkpoint: all tests pass, a fresh test profile uploads,
   downloads, trashes and restores from #shard-index.
2. **Migration** (about 30 min). Section 4. Checkpoint: run on a *copy* of
   your `users/<id>` folder first, compare the file list, then your real one.
   This is the stage that makes it a real switch; a natural place to stop
   for a session.
3. **Side tables** (about 30 min, optional). Folders, albums, playlists,
   recents, backup refs into the DB, migrated the same way.
4. **Queries instead of scans** (about 30 to 45 min, optional). Drop the
   whole-library RAM cache; listings, trash and version counts become SQL.
   Only matters at thousands of files.
5. **Release 0.10.0**: version bump, docs, installer build, release notes.

Stages 1, 2 and 5 are the minimum (about 1.5 to 2 hours with testing).
Stages 3 and 4 can be a later session.

## 8. Risks

- **Going back to 0.9.0 after migrating** would show an empty library (the
  old exe looks for `manifests/`). Nothing is lost: renaming
  `manifests.pre-sqlite-0.10.0` back restores it, and #shard-index can
  restore too. I'll check that the updater never installs an older version.
- **Two processes writing.** SharD is single-instance (`main.rs` hands off to
  the running copy); WAL handles readers. I'll confirm the window process
  never opens the store.
- **Data folder on a synced drive.** The DB lives in `%LOCALAPPDATA%\SharD`,
  not OneDrive, which is correct: SQLite and file-sync tools don't mix. Keep
  it that way (and `-wal`/`-shm` files sit next to `index.db`).
- **Privacy at rest is unchanged, not improved.** File names and storage refs
  are plaintext in the DB just as in the JSON today; file keys stay wrapped.
  `secure_delete` stops deleted names lingering. Encrypting the DB
  (SQLCipher) would pull in OpenSSL; not proposed.
- **Bigger exe, longer build** (~1 to 1.5 MB, ~30 s more for a clean build).
- **Bugs in the migration** are the main real risk; covered by the
  read-back check, the rollback, the kept folder and testing on a copy first.

## 9. Stages 3 and 4 as built (0.11.0)

**Schema 2** (`index_db.rs`, `SCHEMA_V2`), added on top of schema 1 on the
first start of 0.11.0:

```sql
CREATE TABLE folders (id TEXT PRIMARY KEY, name TEXT NOT NULL, parent TEXT NOT NULL DEFAULT '',
  created_at REAL NOT NULL DEFAULT 0, updated_at REAL NOT NULL DEFAULT 0, trashed_at REAL) STRICT;
CREATE TABLE collections (kind TEXT NOT NULL, id TEXT NOT NULL, name TEXT NOT NULL,
  created_at REAL NOT NULL DEFAULT 0, updated_at REAL NOT NULL DEFAULT 0, PRIMARY KEY (kind, id)) STRICT;
CREATE TABLE collection_files (kind TEXT NOT NULL, collection_id TEXT NOT NULL, pos INTEGER NOT NULL,
  file_id TEXT NOT NULL, PRIMARY KEY (kind, collection_id, pos),
  FOREIGN KEY (kind, collection_id) REFERENCES collections(kind, id) ON DELETE CASCADE) STRICT, WITHOUT ROWID;
CREATE INDEX collection_files_file ON collection_files(file_id);
CREATE TABLE recents (file_id TEXT PRIMARY KEY, opened_at REAL NOT NULL) STRICT;
CREATE TABLE backup_refs (key TEXT PRIMARY KEY, ref TEXT, dirty INTEGER NOT NULL DEFAULT 0) STRICT;
```

Differences from the sketch in section 3: `collections.kind` has no CHECK, so
a new kind of list (say video playlists) needs no schema change; `recents`
got its own table; backup marks ("dirty") and references share one table.

**Stage 3, the move** (`library/tables.rs`, `migrate_side_files`): runs on
every library open once the file index is in SQLite. For each of
`folders.json`, `albums.json`, `playlists.json`, `recents.json`,
`catalog_refs.json`, `catalog_refs.dirty.json` that exists:

1. Parse it with the same code the JSON stores used (so the same rows are
   kept or dropped as before).
2. In **one transaction for all six files**: insert what the database
   doesn't have yet, read every inserted row back and compare (floats
   bit-for-bit, album order included), write `meta.migrated:<file>`.
3. Commit, then rename each file to `<file>.pre-sqlite-0.11.0` (`-2`, `-3`
   if taken). Never deleted.
4. Any error or difference: roll back, log it, and this run keeps using the
   JSON files for all side tables (`Persist::Json`). Next start tries again.
   A crash after the commit leaves only renames to do: a file whose `meta`
   row is set is renamed without being read again, so a change made after
   the move is never undone by a leftover JSON file.

If the file index itself is still on JSON (the 0.10.0 move failed), the side
tables stay on JSON too.

The stores keep their API: `FolderStore` and `AlbumStore` (one per
collection kind) keep the small tree/lists in RAM and write only the rows a
change touched, in one transaction; `RecentStore` and the backup
`RefStore` read and write rows directly.

**Stage 4, queries instead of scans** (`ManifestStore::select`,
`index_db::FileFilter`): the whole-library RAM copy is gone for SQLite
profiles. `get()` keeps a small cache of the last 256 manifests (playback
asks for the same file over and over). Listings ask the database for just
what they need, using the partial indexes from schema 1: current copies,
starred, trashed, a set of folders (`json_each`), older versions of one
file, encrypted files. Version counts are one `GROUP BY`; the clean-up's
"which pieces are still used" is `SELECT DISTINCT storage_ref`. The checks
that depend on the folder tree (a file inside a trashed folder), names and
file kinds still run in Rust on the narrowed result. The JSON fallback runs
the same `FileFilter::matches` in RAM, and a test checks both give the same
answer.

Measured (debug build, Linux CI box, 5,200 files): listing everything
66 ms, one folder 3 ms, the versions of one file 1 ms.

Not done: per-batch transactions in the key change (`rekey.rs`); its
`rewrapped.json` journal already makes it safe to resume.

**Going back to 0.10.0** after 0.11.0 ran: 0.10.0 refuses the schema 2
database with "made by a newer SharD". See docs/RECOVERY.md.

## 10. Adding a new kind of data (rule from 2026-12-18)

Anything new that SharD keeps about a user's library (a new media type's
metadata, a new kind of list, per-file settings) goes in `index.db`, never in
a new JSON file, and reaches existing users automatically:

1. **Tables:** add a `SCHEMA_V<n>` block in `index_db.rs`, bump
   `SCHEMA_VERSION`, and add `if have < n { tx.execute_batch(SCHEMA_V<n>)? }`
   in `upgrade()`. Use `STRICT` tables and `CREATE ... IF NOT EXISTS`. Only
   add tables or columns with defaults; never change what an existing
   column means.
2. **Lists of files** (a new kind of playlist or album): no new table, just
   a new `kind` string for `collections` and an `AlbumStore` opened with it.
3. **Per-file tags** for a new media type: a JSON column next to `media`
   (read together, rarely queried), or real columns plus an index when
   listings filter or sort by them.
4. **If the data already lived in a JSON file:** add the file to
   `SIDE_FILES` in `library/tables.rs`, a parse arm in `parse`, an insert in
   `import_one` and a read-back check in `verify_one`. It then moves with
   the same guarantees: one transaction, read back before commit, old file
   renamed not deleted, JSON kept on any failure.
5. **Backups:** if it should come back on a new PC, add a table key to
   `TABLE_KEYS` in `library/backup.rs` (as `__playlists__` was).
6. **Tests:** a unit test for the store on both `Persist::Db` and
   `Persist::Json`, and an upgrade test like `tests/sqlite.rs` that builds
   the previous version's layout and checks nothing changed after the move.
