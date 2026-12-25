# Recovering SharD

## Where things live

Everything is in `%LOCALAPPDATA%\SharD` (outside OneDrive). On a Mac that
folder is `~/Library/Application Support/SharD`; the rest is the same:

| Path | What |
|---|---|
| `app.json` | The Discord Application ID used for sign-in (public, not a secret) |
| `session.json` | Which Discord user is signed in (user ID only) |
| `users\<discord id>\profile.json` | Your Discord name, ID and avatar hash |
| `users\<discord id>\index.db` (+ `index.db-wal`, `index.db-shm`) | The file list (since 0.10.0): how to rebuild each file from its pieces, in a SQLite database. Keep the three files together; don't put this folder in OneDrive or another sync tool |
| `users\<discord id>\manifests.pre-sqlite-0.10.0\` | The old JSON file list (0.9.0 and older), kept untouched after 0.10.0 moved it into `index.db` |
| `users\<discord id>\index.db` tables `folders`, `collections`, `recents`, `backup_refs` | Since 0.11.0: your folders, photo albums, music playlists, recently opened files and which `#shard-index` entry holds what (each file's row says which folder it is in and whether it is in the trash) |
| `users\<discord id>\folders.json.pre-sqlite-0.11.0` (and `albums`, `playlists`, `recents`, `catalog_refs`, `catalog_refs.dirty`) | The old JSON copies of those tables (0.10.0 and older), kept untouched after 0.11.0 moved them into `index.db` |
| `users\<discord id>\keys\` | Encryption master keys. **Losing these loses your files** unless you saved the recovery key |
| `users\<discord id>\storage\`, `thumbnails\` | Local pieces and thumbnails |
| `users\<discord id>\config.json` | Storage choice, and your storage bot's token locked to your Windows account (on a Mac it is in the login Keychain, as "SharD bot token"). On another computer, or after an administrator reset your Windows password, SharD asks for the token again: copy or reset it on your bot's page at discord.com/developers. No files are lost |
| `users\<discord id>\transfers\` | Unfinished uploads and saves (they continue on next launch). Cancel them in Transfers rather than deleting this folder, so stored pieces are cleaned up |
| `logs\shard.log` | Log |

No Discord account token, password or OAuth access token is stored anywhere.

## The file list (index.db)

0.10.0 moves the file list from one JSON file per file (`manifests\`) into
`index.db` the first time it opens a profile. It checks every entry it wrote
against the JSON before it commits; if anything differs, nothing changes and
SharD keeps using the JSON for that run (see `logs\shard.log`). After a
successful move the old folder is renamed to `manifests.pre-sqlite-0.10.0`,
never deleted.

- **`index.db` lost or damaged:** with SharD closed, delete `index.db`,
  `index.db-wal` and `index.db-shm`, then either rename
  `manifests.pre-sqlite-0.10.0` back to `manifests` (SharD moves it in again
  on start; files added since 0.10.0 then come back from `#shard-index`), or
  restore the list from `#shard-index` as in "New PC, or the PC was wiped" below.
- **Going back to 0.9.0 or older:** the old build doesn't read `index.db` and
  shows an empty library. Rename `manifests.pre-sqlite-0.10.0` back to
  `manifests` first (files added since 0.10.0 can be restored from
  `#shard-index`, whose format did not change). Opening 0.10.0 again later
  merges any JSON files back in; entries already in `index.db` are kept.
- **0.11.0: folders, albums, playlists, recents.** The first start of
  0.11.0 moves `folders.json`, `albums.json`, `playlists.json`,
  `recents.json`, `catalog_refs.json` and `catalog_refs.dirty.json` into
  `index.db` the same way (one step, read back and compared first, the old
  files renamed to `<name>.pre-sqlite-0.11.0`; on any problem nothing
  changes and they stay in use, see `logs\shard.log`).
- **Going back to 0.10.0 after 0.11.0:** 0.10.0 says the file list "was
  made by a newer SharD" and won't open it. Prefer reinstalling 0.11.0. If
  you must go back: with SharD closed, make a copy of the whole
  `users\<discord id>` folder, rename each `*.pre-sqlite-0.11.0` file back
  (drop the suffix), then open `index.db` in a SQLite tool and run
  `UPDATE meta SET value = '1' WHERE key = 'schema_version';`. Folder,
  album and playlist changes made under 0.11.0 are then lost (the files
  themselves are not).

- **Next version: who sent a file** ("Shard by") is new in `index.db`
  (schema 3), added on the first start. 0.11 to 0.13 then say the file list
  "was made by a newer SharD". To go back, close SharD, copy the
  `users\<discord id>` folder, and run
  `UPDATE meta SET value = '2' WHERE key = 'schema_version';` on `index.db`.

## Can't sign in

- **Lost or wrong Application ID:** on the sign-in screen use **Change Discord
  application**, or delete `app.json` and restart SharD.
- **Port in use / redirect errors:** see the troubleshooting table in
  [SETUP.md](SETUP.md).
- **Stuck signed in as the wrong account:** sign out from the sidebar, or
  delete `session.json`. Your files stay in `users\<id>`.
- **Discord application deleted:** create a new one (SETUP.md step 1) and enter
  its ID. Your SharD data is tied to your Discord *user* ID, not to the
  application, so signing in again reopens the same files.

## New PC, or the PC was wiped

You need the **recovery key** (Settings, **Show recovery key**; write it
down somewhere safe now) and your storage bot's Discord server.

1. Install SharD, sign in with the **same Discord account**.
2. Storage: connect the same bot to the same server.
3. Storage, **Restore files from another PC**: paste the recovery key, press
   Restore.

SharD reads the encrypted catalog in `#shard-index` and rebuilds the file list,
with your folders (empty ones too), file names, where each file was and what
was in the trash.
Files stored only on the old PC (local storage) cannot be recovered this way.

The activity log comes back too (Security → Activity), merged with anything
the new PC has logged already.

## Changing the encryption key

Security → **Change encryption key**. Do this if your recovery key may have
been seen by someone else, or on a schedule if you like.

What happens:

1. SharD makes a new key and shows its **new recovery key once**. Save it,
   then type its last 4 characters to prove you have it. Nothing has changed
   yet; you can still cancel.
2. Each file's own content key is unlocked with the old key and locked again
   with the new one. The pieces on Discord are not uploaded again, so this
   takes seconds even for a big library.
3. The file-list backup in `#shard-index` (files, folders, albums, activity) is
   uploaded again, sealed with the new key, and the old entries are deleted.
4. The old key is deleted from this PC. **From now on the old recovery key
   opens nothing**: it can't read the new backup or the new file keys.

It is crash-safe. The new file keys are written to a temporary file and
checked before any manifest changes; manifests are then swapped one at a time
(rows in `index.db` since 0.10.0),
and both keys stay on the PC until the new backup is confirmed uploaded. If
SharD closes or crashes part way, it continues where it stopped the next time
it opens (Security shows the progress). If Discord can't be reached during
step 3, the change stops with the old key still kept; press **Try again**.
Transfers pause during the change and continue afterwards.

Things to know:

- **Other PCs** signed in to the same library with the old key can't read
  files changed after this point. Restore on them with the new recovery key.
- **Your SharD ID changes** (it comes from your key). People who share with
  you "to one person" need your new ID; links sent to the old ID can't be
  opened any more. Links you made keep working: they have their own keys.
- **Full re-encrypt** (an option on the same screen) also gives every file a
  new content key and uploads every piece again, then deletes the old
  pieces. Use it if someone may have copied your old file list *and* had the
  old recovery key: re-wrapping alone can't take back what they already
  copied. It is as slow as uploading the whole library again, shows progress,
  and resumes after a restart.
- Entries in `#shard-index` that Discord still keeps after deletion are out
  of SharD's control; the full re-encrypt is the answer to that too.

## Files before sign-in

Files added in builds older than Discord sign-in were kept directly in
`%LOCALAPPDATA%\SharD`. The first account to sign in takes them over (they move
into `users\<id>`). If the wrong account signed in first, sign out, close
SharD, and move that `users\<id>` folder's contents to the right account's
folder.

## Removing SharD's access in Discord

Discord → User Settings → **Authorized Apps** lists the application you signed
in with. **Deauthorize** removes it; SharD keeps working on this PC until you
sign out, and asks you to authorize again next sign-in. To remove the storage
bot, kick it from your server or reset its token in the Developer Portal.
