"""Discord pieces of share links: a private channel and a webhook per link.

Owner side (``LinkHost``, the owner's own bot): create a private channel that
only the bot can see, create a webhook in it, and delete the channel to
revoke. Needs Manage Channels and Manage Webhooks.

Both sides (``WebhookClient``, no bot token at all): post a piece through the
webhook, read a webhook message back (which gives a fresh signed attachment
URL), and delete the webhook. Uses only official endpoints:
``POST /webhooks/{id}/{token}?wait=true``,
``GET /webhooks/{id}/{token}/messages/{message_id}`` and
``DELETE /webhooks/{id}/{token}``.

The webhook token is in the share link. Whoever holds the link can therefore
also post into, edit or delete messages of that one webhook in that one
private channel. Nothing else in the owner's server is reachable with it.
"""

from __future__ import annotations

import json
import re
import time
import uuid

import httpx

from app.storage.base import ObjectNotFoundError, StorageError, TransientStorageError
from app.storage.discord import (
    API_BASE,
    USER_AGENT,
    DiscordAuthError,
    DiscordSetup,
    _retry_after,
)

MAX_429_WAITS = 6
WEBHOOK_NAME = "SharD link"
LINK_CHANNEL_PREFIX = "shard-link-"
LINK_CHANNEL_TOPIC = "SharD share link (encrypted). Deleting this channel revokes the link."
_ID_RE = re.compile(r"^\d{1,20}$")
_TOKEN_RE = re.compile(r"^[A-Za-z0-9_.\-]{20,120}$")


class LinkGoneError(StorageError):
    """The link was revoked (webhook or message deleted) or never existed."""


def _send(client: httpx.Client, method: str, url: str, **kw) -> httpx.Response:
    for _ in range(MAX_429_WAITS + 1):
        try:
            resp = client.request(method, url, **kw)
        except httpx.TransportError as exc:
            raise TransientStorageError(f"Discord request failed: {type(exc).__name__}") from exc
        if resp.status_code == 429:
            time.sleep(_retry_after(resp))
            continue
        if resp.status_code >= 500:
            raise TransientStorageError(f"Discord returned {resp.status_code}")
        if resp.headers.get("X-RateLimit-Remaining") == "0":
            time.sleep(min(float(resp.headers.get("X-RateLimit-Reset-After", "0") or 0), 60))
        return resp
    raise TransientStorageError("Discord kept rate limiting the request")


class WebhookClient:
    """Talks to one webhook with its token. Never sends a bot token."""

    def __init__(self, webhook_id: str, token: str, client: httpx.Client | None = None,
                 cdn_client: httpx.Client | None = None) -> None:
        if not _ID_RE.fullmatch(str(webhook_id)) or not _TOKEN_RE.fullmatch(token or ""):
            raise ValueError("Not a valid share link")
        self.webhook_id = str(webhook_id)
        self._token = token
        self._client = client or httpx.Client(timeout=60)
        self._client.headers.update({"User-Agent": USER_AGENT})
        self._client.headers.pop("Authorization", None)
        self._cdn = cdn_client or httpx.Client(timeout=120, headers={"User-Agent": USER_AGENT})

    def __repr__(self) -> str:  # never show the token
        return f"WebhookClient(webhook_id={self.webhook_id!r})"

    @property
    def _base(self) -> str:
        return f"{API_BASE}/webhooks/{self.webhook_id}/{self._token}"

    def post(self, data: bytes) -> str:
        """Post one attachment; returns the message id."""
        filename = f"shard-{uuid.uuid4().hex}.bin"
        resp = _send(
            self._client, "POST", f"{self._base}?wait=true",
            data={"payload_json": json.dumps({"attachments": [{"id": 0, "filename": filename}]})},
            files={"files[0]": (filename, data, "application/octet-stream")},
        )
        if resp.status_code in (401, 403, 404):
            raise LinkGoneError("The share link's webhook is gone")
        if resp.status_code not in (200, 201):
            raise StorageError(f"Discord upload failed with {resp.status_code}")
        msg = resp.json()
        atts = msg.get("attachments") or []
        if len(atts) != 1 or atts[0].get("size") != len(data):
            raise TransientStorageError("Discord did not confirm the attachment")
        return str(msg["id"])

    def get(self, message_id: str) -> bytes:
        if not _ID_RE.fullmatch(str(message_id)):
            raise StorageError("Invalid piece reference in share link")
        resp = _send(self._client, "GET", f"{self._base}/messages/{message_id}")
        if resp.status_code in (401, 403, 404):
            raise LinkGoneError("This link was revoked or has expired")
        if resp.status_code != 200:
            raise StorageError(f"Discord returned {resp.status_code} for the share link")
        atts = resp.json().get("attachments") or []
        if not atts:
            raise ObjectNotFoundError(message_id)
        try:
            cdn = self._cdn.get(atts[0]["url"])
        except httpx.TransportError as exc:
            raise TransientStorageError(f"Download failed: {type(exc).__name__}") from exc
        if cdn.status_code == 404:
            raise ObjectNotFoundError(message_id)
        if cdn.status_code != 200:
            raise TransientStorageError(f"Discord CDN returned {cdn.status_code}")
        return cdn.content

    # --- text notes (direct-transfer signaling, see app/peer/signaling.py) ------

    def post_text(self, content: str) -> str:
        resp = _send(self._client, "POST", f"{self._base}?wait=true", json={"content": content})
        if resp.status_code in (401, 403, 404):
            raise LinkGoneError("The share link's webhook is gone")
        if resp.status_code not in (200, 201):
            raise StorageError(f"Discord returned {resp.status_code} posting a note")
        return str(resp.json()["id"])

    def read_text(self, message_id: str) -> str | None:
        if not _ID_RE.fullmatch(str(message_id)):
            raise StorageError("Invalid message id")
        resp = _send(self._client, "GET", f"{self._base}/messages/{message_id}")
        if resp.status_code in (401, 403, 404):
            return None
        if resp.status_code != 200:
            raise StorageError(f"Discord returned {resp.status_code} reading a note")
        return str(resp.json().get("content") or "")

    def edit_text(self, message_id: str, content: str) -> None:
        if not _ID_RE.fullmatch(str(message_id)):
            raise StorageError("Invalid message id")
        resp = _send(self._client, "PATCH", f"{self._base}/messages/{message_id}", json={"content": content})
        if resp.status_code not in (200, 404):
            raise StorageError(f"Discord returned {resp.status_code} answering a note")

    def delete_message(self, message_id: str) -> None:
        if not _ID_RE.fullmatch(str(message_id)):
            return
        resp = _send(self._client, "DELETE", f"{self._base}/messages/{message_id}")
        if resp.status_code not in (200, 204, 401, 403, 404):
            raise StorageError(f"Discord returned {resp.status_code} deleting a note")

    def delete_webhook(self) -> None:
        """Kills the link. 404 means it is already gone, which is fine."""
        resp = _send(self._client, "DELETE", self._base)
        if resp.status_code not in (200, 204, 401, 404):
            raise StorageError(f"Discord returned {resp.status_code} deleting the link")

    def close(self) -> None:
        self._client.close()
        self._cdn.close()


class LinkHost(DiscordSetup):
    """The owner's bot: private channel + webhook per link, delete to revoke."""

    def create_link_channel(self, guild_id: str) -> str:
        name = LINK_CHANNEL_PREFIX + uuid.uuid4().hex[:8]
        return self.create_private_channel(guild_id, name, LINK_CHANNEL_TOPIC)["id"]

    def create_webhook(self, channel_id: str) -> tuple[str, str]:
        try:
            resp = self._client.post(f"{API_BASE}/channels/{channel_id}/webhooks", json={"name": WEBHOOK_NAME})
        except httpx.TransportError as exc:
            raise TransientStorageError("Could not reach Discord") from exc
        if resp.status_code == 403:
            raise DiscordAuthError(
                "Your SharD bot needs the Manage Webhooks permission to make share links. "
                "On the Storage screen, open the bot invite link again and authorize it for "
                "your server (nothing is lost)."
            )
        if resp.status_code not in (200, 201):
            raise StorageError(f"Discord returned {resp.status_code} creating the link")
        hook = resp.json()
        return str(hook["id"]), str(hook["token"])

    def delete_channel(self, channel_id: str) -> None:
        try:
            resp = self._client.delete(f"{API_BASE}/channels/{channel_id}")
        except httpx.TransportError as exc:
            raise TransientStorageError("Could not reach Discord") from exc
        if resp.status_code not in (200, 204, 404):
            raise StorageError(f"Discord returned {resp.status_code} deleting the link channel")
