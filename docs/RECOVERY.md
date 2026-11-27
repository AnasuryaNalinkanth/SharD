# Recovering SharD

## Where things live

Everything is in `%LOCALAPPDATA%\SharD` (outside OneDrive):

| Path | What |
|---|---|
| `app.json` | The Discord Application ID used for sign-in (public, not a secret) |
| `session.json` | Which Discord user is signed in (user ID only) |
| `users\<discord id>\profile.json` | Your Discord name, ID and avatar hash |
| `users\<discord id>\manifests\` | The file list: how to rebuild each file from its pieces |
| `users\<discord id>\folders.json` | Your folders (each file's manifest says which folder it is in and whether it is in the trash) |
| `users\<discord id>\keys\` | Encryption master keys. **Losing these loses your files** unless you saved the recovery key |
| `users\<discord id>\storage\`, `thumbnails\` | Local pieces and thumbnails |
| `users\<discord id>\config.json` | Storage choice and your storage bot's token |
| `users\<discord id>\transfers\` | Unfinished uploads and saves (they continue on next launch). Cancel them in Transfers rather than deleting this folder, so stored pieces are cleaned up |
| `logs\shard.log` | Log |

No Discord account token, password or OAuth access token is stored anywhere.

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

You need the **recovery key** (Storage screen, **Show recovery key**; write it
down somewhere safe now) and your storage bot's Discord server.

1. Install SharD, sign in with the **same Discord account**.
2. Storage: connect the same bot to the same server.
3. Storage, **Restore files from another PC**: paste the recovery key, press
   Restore.

SharD reads the encrypted catalog in `#shard-index` and rebuilds the file list,
with your folders (empty ones too), file names, where each file was and what
was in the trash.
Files stored only on the old PC (local storage) cannot be recovered this way.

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
