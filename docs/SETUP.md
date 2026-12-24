# Setting up SharD

SharD needs two things from Discord, both from **your own** Discord
application in the Developer Portal. One application can do both jobs.

1. **Sign in with Discord** (who you are). Official OAuth2, `identify` scope.
2. **A storage bot** in a server you own (where file pieces go). You can skip
   it; without it, files stay only on this PC.

SharD never asks for your Discord password or account token, never logs in as
you, and never posts as you. Self-bots and account tokens are against Discord's
Terms and Developer Policy, and SharD will not support them.

## 1. Create the Discord application (once)

1. Go to <https://discord.com/developers/applications> and choose
   **New Application** (or open the one your storage bot already uses).
2. **General Information:** copy the **Application ID**. It is public.
3. **OAuth2 → Redirects:** add exactly

   ```
   http://127.0.0.1:53134/auth/callback
   ```

   and press **Save Changes**. The sign-in screen shows this address with a
   Copy button. If you changed the port with `SHARD_PORT`, use that port.
4. You do **not** need the client secret. SharD is a desktop app and uses PKCE
   instead, so never paste a client secret into SharD.

## 2. Sign in

1. Install SharD with `SharD-Setup.exe` from the latest release (or start a
   portable `SharD.exe`), then open it from the Start menu. On a Mac, see
   [Install on a Mac](../README.md#install-on-a-mac). The first screen
   is **Welcome to SharD**.
2. The first time, paste the Application ID and press **Save**. (It is stored
   in `%LOCALAPPDATA%\SharD\app.json`; **Change Discord application** on the
   sign-in screen replaces it.)
3. Press **Sign in with Discord**. Your normal browser opens Discord's own
   authorization page. Check that the address bar says `discord.com`, then
   press **Authorize**.
4. The browser shows "Signed in as …". Close the tab; the SharD window
   continues by itself within a couple of seconds.

SharD then keeps its own session (`%LOCALAPPDATA%\SharD\session.json`, which
holds only your Discord user ID), so you stay signed in across restarts. The
Discord access token is used once to read your name and ID, then revoked; it
is never written to disk. (On a Mac, `%LOCALAPPDATA%\SharD` is
`~/Library/Application Support/SharD` throughout.)

Each Discord account gets its own folder under
`%LOCALAPPDATA%\SharD\users\<discord id>`: file list, keys, thumbnails and
bot settings. Files added before sign-in existed move to the first account
that signs in. Sign out (the arrow next to your name) keeps your files.

## 3. Connect the storage bot

Right after the first sign-in SharD continues with **Connect storage**:

1. **Make a Discord server for your files.** In Discord press **+**, choose
   **Create My Own** and name it SharD. Bots can't create servers, so this part
   is yours.
2. **Paste your bot's token.** The button opens the **Bot** page of the
   application you signed in with; press **Reset Token**, then **Copy**. SharD
   checks the token as soon as you paste it.
3. **Add the bot to your server.** The button opens Discord's page; pick the
   server and press **Authorize** with every permission ticked. SharD notices
   the bot, creates the private channels #shard-storage and #shard-index, does
   a real upload, download and delete test, and switches over.

Then **save your recovery key**. If you already use SharD on another computer,
paste that computer's key on the same screen to bring its files here.

**Skip for now** keeps files only on this computer. A reminder at the top of
the window opens the setup again, and so does **Settings > Connect Discord**
(**Change bot or server** once connected; the bot token is kept, so only the
server has to be picked again). Files already on Discord sit in channels only
the current bot can see, so switching to a different bot means giving it access
to those channels in Discord first; SharD warns before switching. **Settings > Discord application** changes the
application used to sign in.

The bot token is a bot credential, not your account token. It stays in your
user folder's `config.json` and is only ever sent to discord.com.

## 4. Share links (optional)

Share links need the storage bot to have **Manage Webhooks**. Bots invited
before 2026-11-27 don't have it: press **Re-add bot** in the message at the top
of the window and authorize it for the same server (nothing is lost). The person
you send a link to only needs SharD and a sign-in; they don't need a bot to
open it, and their own storage (Discord or this PC) is where **Add to my
SharD** puts their copy.

A link works for anyone who has it until you revoke it or the days you
picked when making it (1 to 30) pass, so send it privately.

## Troubleshooting

| What you see | Fix |
|---|---|
| Discord says `Invalid OAuth2 redirect_uri` | The redirect in the Developer Portal must match `http://127.0.0.1:53134/auth/callback` exactly (no trailing slash, `127.0.0.1` not `localhost`), in the application whose ID you entered, and be saved. The sign-in screen has a button to that page. |
| "Port 53134 is in use" on the sign-in screen | Another SharD is already open. Close it (check the tray/Task Manager) and start SharD again. Or set `SHARD_PORT` and register that port's redirect too. |
| "This sign-in link expired" | Each sign-in link works once, for 10 minutes. Press Sign in with Discord again. |
| "Discord refused the sign-in (400/401)" | Usually a wrong Application ID or a redirect that isn't saved. Use **Change Discord application** and check step 1. |
| Nothing happens after Authorize | Make sure the browser tab reached `127.0.0.1:53134`. Firewalls don't affect it (it never leaves the PC). |

Logs: `%LOCALAPPDATA%\SharD\logs\shard.log`.
