"""How two PCs find each other: sealed notes left in Discord.

There is no SharD server. The PC that wants pieces posts an *offer* (its
addresses and a fresh connection id, sealed with the peer key, see
``crypto.seal_signal``) and the PC that has the file edits that same message
to add its *answer*. Then both start sending UDP packets to each other's
addresses at the same time (hole punching), and the offer is deleted.

- Between your own PCs the notes go in ``#shard-peers``, a private channel in
  your own server that only your own bot can see. Every one of your PCs uses
  the same bot, so each can edit the others' notes.
- For a share link the person who opened it has no bot, only the link's
  webhook, which can post, read and edit its own messages in that link's
  private channel. The sharer's bot sees the note there and answers by
  editing it through the same webhook.

Only official endpoints are used (bot ``Authorization: Bot`` or a webhook
token), never a user account. Message contents are ciphertext; Discord can
see that two PCs talked, not where they are or what moved.
"""

from __future__ import annotations

import re
import time

import httpx

from app.storage.base import StorageError, TransientStorageError
from app.storage.discord import API_BASE, DiscordAuthError, DiscordSetup
from app.storage.discord_links import LinkGoneError, WebhookClient, _send

PEER_CHANNEL_NAME = "shard-peers"
PEER_CHANNEL_TOPIC = "SharD direct transfers between your PCs (sealed notes, deleted after use)."
OFFER_PREFIX = "shardp1:"
ANSWER_MARK = "\nshardp1a:"
DISCORD_EPOCH_MS = 1_420_070_400_000
_ID_RE = re.compile(r"^\d{1,20}$")
MAX_CONTENT = 2000  # Discord's message length limit


def snowflake_at(ts: float) -> int:
    """The smallest message id Discord could have given at time ``ts``."""
    return max(0, int(ts * 1000) - DISCORD_EPOCH_MS) << 22


def offer_content(sealed_offer: str) -> str:
    return OFFER_PREFIX + sealed_offer


def answered_content(content: str, sealed_answer: str) -> str:
    out = content.split(ANSWER_MARK, 1)[0] + ANSWER_MARK + sealed_answer
    if len(out) > MAX_CONTENT:
        raise ValueError("signal too long")
    return out


def split_content(content: str | None) -> tuple[str, str | None] | None:
    """``(sealed offer, sealed answer or None)`` from a note, None if it isn't one."""
    if not content or not content.startswith(OFFER_PREFIX):
        return None
    body = content[len(OFFER_PREFIX):]
    offer, _, answer = body.partition(ANSWER_MARK)
    return offer, (answer or None)


def _ok(resp: httpx.Response, what: str) -> httpx.Response:
    if resp.status_code in (401, 403):
        raise DiscordAuthError(f"Discord refused {what} ({resp.status_code})")
    if resp.status_code >= 400 and resp.status_code != 404:
        raise StorageError(f"Discord returned {resp.status_code} for {what}")
    return resp


class BotSignals(DiscordSetup):
    """The user's own bot: find or create #shard-peers, post, read, edit and
    delete notes, and list what is new in a channel."""

    def __init__(self, bot_token: str, guild_id: str, client: httpx.Client | None = None) -> None:
        if not _ID_RE.fullmatch(str(guild_id or "")):
            raise ValueError("Invalid server id")
        super().__init__(bot_token, client)
        self.guild_id = str(guild_id)
        self._peer_channel: str | None = None

    def channels(self) -> list[dict]:
        resp = _ok(_send(self._client, "GET", f"{API_BASE}/guilds/{self.guild_id}/channels"), "the channel list")
        if resp.status_code != 200:
            raise StorageError("The bot can't see your server's channels")
        return [c for c in resp.json() if isinstance(c, dict)]

    def peer_channel(self, create: bool = False, channels: list[dict] | None = None) -> str | None:
        if self._peer_channel:
            return self._peer_channel
        for ch in channels if channels is not None else self.channels():
            if ch.get("type") == 0 and ch.get("name") == PEER_CHANNEL_NAME:
                self._peer_channel = str(ch["id"])
                return self._peer_channel
        if not create:
            return None
        self._peer_channel = str(self.create_private_channel(self.guild_id, PEER_CHANNEL_NAME, PEER_CHANNEL_TOPIC)["id"])
        return self._peer_channel

    def post(self, channel_id: str, content: str) -> str:
        resp = _ok(_send(self._client, "POST", f"{API_BASE}/channels/{channel_id}/messages",
                         json={"content": content, "flags": 4096}), "posting a note")
        if resp.status_code == 404:
            self._peer_channel = None  # deleted in Discord: found or made again next time
        if resp.status_code not in (200, 201):
            raise StorageError(f"Discord returned {resp.status_code} posting a note")
        return str(resp.json()["id"])

    def read(self, channel_id: str, message_id: str) -> str | None:
        resp = _ok(_send(self._client, "GET", f"{API_BASE}/channels/{channel_id}/messages/{message_id}"),
                   "reading a note")
        return None if resp.status_code == 404 else str(resp.json().get("content") or "")

    def edit(self, channel_id: str, message_id: str, content: str) -> None:
        _ok(_send(self._client, "PATCH", f"{API_BASE}/channels/{channel_id}/messages/{message_id}",
                  json={"content": content}), "answering a note")

    def delete(self, channel_id: str, message_id: str) -> None:
        _ok(_send(self._client, "DELETE", f"{API_BASE}/channels/{channel_id}/messages/{message_id}"),
            "deleting a note")

    def messages_after(self, channel_id: str, after: int | None, limit: int = 50) -> list[dict]:
        """Messages after ``after`` (oldest first); with None, the newest ``limit``."""
        params = {"limit": str(limit)}
        if after is not None:
            params["after"] = str(after)
        resp = _ok(_send(self._client, "GET", f"{API_BASE}/channels/{channel_id}/messages",
                         params=params), "reading notes")
        if resp.status_code != 200:
            return []
        return sorted((m for m in resp.json() if isinstance(m, dict)), key=lambda m: int(m["id"]))

    def close(self) -> None:
        self._client.close()


class OwnRendezvous:
    """Client side between your own PCs: notes in #shard-peers via your bot."""

    def __init__(self, bot: BotSignals) -> None:
        self.bot = bot
        self.channel = bot.peer_channel(create=True)

    def post(self, content: str) -> str:
        return self.bot.post(self.channel, content)

    def read(self, message_id: str) -> str | None:
        return self.bot.read(self.channel, message_id)

    def remove(self, message_id: str) -> None:
        self.bot.delete(self.channel, message_id)


class HookRendezvous:
    """Client side of a share link: notes through the link's webhook."""

    def __init__(self, hook: WebhookClient) -> None:
        self.hook = hook

    def post(self, content: str) -> str:
        return self.hook.post_text(content)

    def read(self, message_id: str) -> str | None:
        return self.hook.read_text(message_id)

    def remove(self, message_id: str) -> None:
        self.hook.delete_message(message_id)


def wait_for_answer(rv, message_id: str, timeout: float, every: float = 1.5,
                    stop=None) -> str | None:
    """Poll the note until it carries an answer (sealed), or give up."""
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        if stop is not None and stop():
            return None
        try:
            parts = split_content(rv.read(message_id))
        except (TransientStorageError, LinkGoneError):
            parts = None
        if parts and parts[1]:
            return parts[1]
        time.sleep(every)
    return None
