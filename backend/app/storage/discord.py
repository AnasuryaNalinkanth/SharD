"""Discord storage adapter: each chunk is one attachment posted by a bot.

Uses the official bot API only (``Authorization: Bot <token>``). Never a user
token. The bot must be in the user's own server with View Channel, Send
Messages, Attach Files and Read Message History on the storage channel.

Storage references are ``<channel_id>:<message_id>``. Attachment URLs are never
stored: Discord signs them and they expire, so ``get`` fetches the message to
obtain a fresh URL each time.

Limits (checked 2026-11-27, docs.discord.com/developers/reference#uploading-files):
the default upload limit is 20 MiB per file; bots may make up to 50 requests
per second globally, plus per-route limits signalled with 429 responses.
"""

from __future__ import annotations

import re
import time
import uuid
from collections.abc import Iterator

import httpx

from app.storage.base import (
    ObjectNotFoundError,
    ObjectTooLargeError,
    ProviderCapabilities,
    StorageAdapter,
    StorageError,
    TransientStorageError,
)

API_BASE = "https://discord.com/api/v10"
DEFAULT_MAX_UPLOAD_BYTES = 20 * 1024 * 1024  # 20 MiB
USER_AGENT = "DiscordBot (https://github.com/shard-cloud, 0.1)"
FILENAME_RE = re.compile(r"^shard-[0-9a-f]{32}\.bin$")
_REF_RE = re.compile(r"^(\d{1,20}):(\d{1,20})$")
_SNOWFLAKE_RE = re.compile(r"^\d{1,20}$")
MAX_429_WAITS = 5


class DiscordAuthError(StorageError):
    """The bot token is wrong, or the bot lacks access to the channel."""


class DiscordStorageAdapter(StorageAdapter):
    def __init__(
        self,
        bot_token: str,
        channel_id: str,
        max_object_bytes: int = DEFAULT_MAX_UPLOAD_BYTES,
        client: httpx.Client | None = None,
        cdn_client: httpx.Client | None = None,
        timeout: float = 60.0,
    ) -> None:
        if not bot_token or bot_token.lower().startswith("bot "):
            raise ValueError("Pass the bare bot token (without the 'Bot ' prefix)")
        if not _SNOWFLAKE_RE.fullmatch(str(channel_id)):
            raise ValueError("channel_id must be a Discord channel ID (digits)")
        self.channel_id = str(channel_id)
        self._caps = ProviderCapabilities("discord", max_object_bytes, can_list=True)
        self._client = client or httpx.Client(timeout=timeout)
        self._client.headers.update({"Authorization": f"Bot {bot_token}", "User-Agent": USER_AGENT})
        # separate client so the bot token is never sent to the CDN
        self._cdn = cdn_client or httpx.Client(timeout=120, headers={"User-Agent": USER_AGENT})

    def __repr__(self) -> str:  # never show the token
        return f"DiscordStorageAdapter(channel_id={self.channel_id!r})"

    @property
    def capabilities(self) -> ProviderCapabilities:
        return self._caps

    # --- HTTP ---------------------------------------------------------------

    def _request(self, method: str, url: str, **kw) -> httpx.Response:
        """One API call, waiting out 429 rate limits. Network and 5xx errors
        raise TransientStorageError so the engine's retry policy applies."""
        for _ in range(MAX_429_WAITS + 1):
            try:
                resp = self._client.request(method, url, **kw)
            except httpx.TransportError as exc:
                raise TransientStorageError(f"Discord request failed: {type(exc).__name__}") from exc
            if resp.status_code == 429:
                time.sleep(_retry_after(resp))
                continue
            if resp.status_code >= 500:
                raise TransientStorageError(f"Discord returned {resp.status_code}")
            if resp.status_code in (401, 403):
                raise DiscordAuthError(
                    f"Discord refused the request ({resp.status_code}). Check the bot token "
                    "and that the bot can view, send messages and attach files in the channel."
                )
            if resp.status_code == 413:
                raise ObjectTooLargeError("Discord rejected the upload as too large")
            # pace ourselves when the bucket is empty
            if resp.headers.get("X-RateLimit-Remaining") == "0":
                time.sleep(min(float(resp.headers.get("X-RateLimit-Reset-After", "0") or 0), 60))
            return resp
        raise TransientStorageError("Discord kept rate limiting the request")

    def _ref_parts(self, ref: str) -> tuple[str, str]:
        m = _REF_RE.fullmatch(ref) if isinstance(ref, str) else None
        if not m:
            raise StorageError(f"Invalid storage reference: {ref!r}")
        return m.group(1), m.group(2)

    # --- adapter contract ---------------------------------------------------

    def put(self, data: bytes) -> str:
        if len(data) > self._caps.max_object_bytes:
            raise ObjectTooLargeError(
                f"Object of {len(data)} bytes exceeds cap of {self._caps.max_object_bytes}"
            )
        filename = f"shard-{uuid.uuid4().hex}.bin"
        resp = self._request(
            "POST",
            f"{API_BASE}/channels/{self.channel_id}/messages",
            data={"payload_json": '{"attachments":[{"id":0,"filename":"%s"}],"flags":4096}' % filename},
            files={"files[0]": (filename, data, "application/octet-stream")},
        )
        if resp.status_code not in (200, 201):
            raise StorageError(f"Discord upload failed with {resp.status_code}")
        msg = resp.json()
        atts = msg.get("attachments") or []
        if len(atts) != 1 or atts[0].get("size") != len(data):
            raise TransientStorageError("Discord did not confirm the attachment")
        return f"{self.channel_id}:{msg['id']}"

    def _message(self, ref: str) -> dict:
        channel, message = self._ref_parts(ref)
        resp = self._request("GET", f"{API_BASE}/channels/{channel}/messages/{message}")
        if resp.status_code == 404:
            raise ObjectNotFoundError(ref)
        if resp.status_code != 200:
            raise StorageError(f"Discord returned {resp.status_code} for message lookup")
        return resp.json()

    def get(self, ref: str) -> bytes:
        atts = self._message(ref).get("attachments") or []
        if not atts:
            raise ObjectNotFoundError(ref)
        # The CDN URL is signed and short-lived; fetched fresh, sent without auth.
        try:
            resp = self._cdn.get(atts[0]["url"])
        except httpx.TransportError as exc:
            raise TransientStorageError(f"Download failed: {type(exc).__name__}") from exc
        if resp.status_code == 404:
            raise ObjectNotFoundError(ref)
        if resp.status_code != 200:
            raise TransientStorageError(f"Discord CDN returned {resp.status_code}")
        return resp.content

    def delete(self, ref: str) -> None:
        channel, message = self._ref_parts(ref)
        resp = self._request("DELETE", f"{API_BASE}/channels/{channel}/messages/{message}")
        if resp.status_code not in (200, 204, 404):
            raise StorageError(f"Discord delete failed with {resp.status_code}")

    def list_refs(self) -> Iterator[str]:
        """Messages in the storage channel that this bot posted as chunks."""
        me = self._request("GET", f"{API_BASE}/users/@me").json()["id"]
        before = None
        while True:
            params = {"limit": 100, **({"before": before} if before else {})}
            resp = self._request("GET", f"{API_BASE}/channels/{self.channel_id}/messages", params=params)
            if resp.status_code != 200:
                raise StorageError(f"Discord returned {resp.status_code} listing messages")
            page = resp.json()
            for msg in page:
                atts = msg.get("attachments") or []
                if (
                    msg.get("author", {}).get("id") == me
                    and len(atts) == 1
                    and FILENAME_RE.fullmatch(atts[0].get("filename", ""))
                ):
                    yield f"{self.channel_id}:{msg['id']}"
            if len(page) < 100:
                return
            before = page[-1]["id"]

    def health_check(self) -> bool:
        try:
            return self._request("GET", f"{API_BASE}/channels/{self.channel_id}").status_code == 200
        except StorageError:
            return False

    def close(self) -> None:
        self._client.close()
        self._cdn.close()


def _retry_after(resp: httpx.Response) -> float:
    try:
        value = float(resp.json().get("retry_after", 0))
    except Exception:
        value = float(resp.headers.get("Retry-After", "1") or 1)
    return min(max(value, 0.05), 60.0)


# --- setup helpers (used by the app's Settings screen) ------------------------

VIEW_CHANNEL = 1 << 10
# what the bot itself is allowed in its private channels:
# View Channel, Send Messages, Attach Files, Read Message History
CHANNEL_BOT_ALLOW = (1 << 10) | (1 << 11) | (1 << 15) | (1 << 16)
# View Channel, Send Messages, Attach Files, Read Message History, Manage Channels,
# Manage Webhooks (one webhook per share link)
BOT_PERMISSIONS = (1 << 10) | (1 << 11) | (1 << 15) | (1 << 16) | (1 << 4) | (1 << 29)
ADMINISTRATOR = 1 << 3
PERMISSION_NAMES = {
    1 << 10: "View Channels",
    1 << 11: "Send Messages",
    1 << 15: "Attach Files",
    1 << 16: "Read Message History",
    1 << 4: "Manage Channels",
    1 << 29: "Manage Webhooks",
}
STORAGE_CHANNEL_NAME = "shard-storage"
INDEX_CHANNEL_NAME = "shard-index"
CHANNEL_TOPICS = {
    STORAGE_CHANNEL_NAME: "SharD file storage. Messages here are encrypted file pieces; deleting them breaks files.",
    INDEX_CHANNEL_NAME: "SharD file list backup (encrypted). Needed to restore your files on another PC.",
}


class DiscordSetup:
    """Checks a bot token, lists the bot's servers and prepares the storage
    channel. The token is only ever sent to discord.com."""

    def __init__(self, bot_token: str, client: httpx.Client | None = None) -> None:
        self._client = client or httpx.Client(timeout=30)
        self._client.headers.update({"Authorization": f"Bot {bot_token}", "User-Agent": USER_AGENT})

    def _get(self, path: str) -> httpx.Response:
        try:
            resp = self._client.get(f"{API_BASE}{path}")
        except httpx.TransportError as exc:
            raise TransientStorageError("Could not reach Discord") from exc
        if resp.status_code == 401:
            raise DiscordAuthError("Discord did not accept this bot token")
        return resp

    def describe(self) -> dict:
        app = self._get("/oauth2/applications/@me")
        if app.status_code != 200:
            raise StorageError(f"Discord returned {app.status_code} for the application")
        app_id = app.json()["id"]
        guilds = self._get("/users/@me/guilds")
        return {
            "bot_name": app.json().get("name", "bot"),
            "application_id": app_id,
            "invite_url": (
                "https://discord.com/oauth2/authorize"
                f"?client_id={app_id}&scope=bot&permissions={BOT_PERMISSIONS}"
            ),
            "servers": [{"id": g["id"], "name": g["name"]} for g in guilds.json()]
            if guilds.status_code == 200
            else [],
        }

    def invite_url(self, guild_id: str | None = None) -> str:
        app = self._get("/oauth2/applications/@me")
        if app.status_code != 200:
            raise StorageError(f"Discord returned {app.status_code} for the application")
        url = ("https://discord.com/oauth2/authorize"
               f"?client_id={app.json()['id']}&scope=bot&permissions={BOT_PERMISSIONS}")
        return url + (f"&guild_id={guild_id}" if guild_id and _SNOWFLAKE_RE.fullmatch(str(guild_id)) else "")

    def permission_check(self, guild_id: str) -> dict:
        """Does the bot have every server-wide permission this SharD needs?
        If not (an older invite, or someone changed its role), it has to be
        re-added with the current invite link. Reads only the bot's own member
        entry and the server's roles."""
        if not _SNOWFLAKE_RE.fullmatch(str(guild_id)):
            raise ValueError("Invalid server id")
        me = self._get("/users/@me")
        if me.status_code != 200:
            raise StorageError(f"Discord returned {me.status_code} for the bot user")
        member = self._get(f"/guilds/{guild_id}/members/{me.json()['id']}")
        if member.status_code in (403, 404):
            return {"ok": False, "in_server": False, "missing": [], "invite_url": self.invite_url(guild_id)}
        roles = self._get(f"/guilds/{guild_id}/roles")
        if member.status_code != 200 or roles.status_code != 200:
            raise StorageError("Discord didn't say what the bot is allowed to do")
        mine = set(member.json().get("roles") or []) | {str(guild_id)}  # @everyone's id is the server's
        perms = 0
        for role in roles.json():
            if str(role.get("id")) in mine:
                perms |= int(role.get("permissions") or 0)
        if perms & ADMINISTRATOR:
            perms = BOT_PERMISSIONS
        missing = [name for bit, name in PERMISSION_NAMES.items() if BOT_PERMISSIONS & bit and not perms & bit]
        return {"ok": not missing, "in_server": True, "missing": missing,
                "invite_url": self.invite_url(guild_id) if missing else None}

    def ensure_storage_channel(self, guild_id: str, name: str = STORAGE_CHANNEL_NAME) -> dict:
        """Find or create a SharD text channel (#shard-storage by default).

        A new channel is private: ``@everyone`` (whose role id is the server
        id) can't see it, and only this bot is allowed in. Creating it that way
        needs Manage Channels only. An existing channel is left as it is (fixing
        its permissions would need Manage Roles, which SharD doesn't ask for);
        ``private`` in the result says whether it is hidden from ``@everyone``.
        """
        if not _SNOWFLAKE_RE.fullmatch(str(guild_id)):
            raise ValueError("Invalid server id")
        resp = self._get(f"/guilds/{guild_id}/channels")
        if resp.status_code in (403, 404):
            raise DiscordAuthError("The bot is not in that server, or cannot see its channels")
        for ch in resp.json():
            if ch.get("type") == 0 and ch.get("name") == name:
                return {"id": ch["id"], "name": ch["name"], "created": False,
                        "private": hidden_from_everyone(ch, guild_id)}
        return self.create_private_channel(guild_id, name, CHANNEL_TOPICS.get(name, "SharD"))

    def create_private_channel(self, guild_id: str, name: str, topic: str) -> dict:
        """A new text channel only this bot can see (needs Manage Channels)."""
        if not _SNOWFLAKE_RE.fullmatch(str(guild_id)):
            raise ValueError("Invalid server id")
        me = self._get("/users/@me")
        if me.status_code != 200:
            raise StorageError(f"Discord returned {me.status_code} for the bot user")
        overwrites = [
            {"id": str(guild_id), "type": 0, "allow": "0", "deny": str(VIEW_CHANNEL)},
            {"id": me.json()["id"], "type": 1, "allow": str(CHANNEL_BOT_ALLOW), "deny": "0"},
        ]
        try:
            made = self._client.post(
                f"{API_BASE}/guilds/{guild_id}/channels",
                json={"name": name, "type": 0, "topic": topic, "permission_overwrites": overwrites},
            )
        except httpx.TransportError as exc:
            raise TransientStorageError("Could not reach Discord") from exc
        if made.status_code == 403:
            raise DiscordAuthError(
                f"The bot needs the Manage Channels permission to create #{name}. "
                "Re-invite it with the link SharD shows, or create the channel yourself."
            )
        if made.status_code not in (200, 201):
            raise StorageError(f"Discord returned {made.status_code} creating the channel")
        ch = made.json()
        return {"id": ch["id"], "name": ch["name"], "created": True,
                "private": hidden_from_everyone(ch, guild_id)}


def hidden_from_everyone(channel: dict, guild_id: str) -> bool:
    """True if the channel denies View Channel to @everyone (role id = server id)."""
    for ow in channel.get("permission_overwrites") or []:
        if str(ow.get("id")) == str(guild_id) and int(ow.get("type", 0)) == 0:
            try:
                return bool(int(ow.get("deny") or 0) & VIEW_CHANNEL)
            except (TypeError, ValueError):
                return False
    return False
