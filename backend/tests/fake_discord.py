"""In-memory stand-in for the parts of the Discord API SharD uses.

Plugged into httpx via MockTransport, so tests never touch the network or
need a real token.
"""

from __future__ import annotations

import itertools
import json
import re

import httpx

TOKEN = "FAKE.bot.token-for-tests-only-0000000000"
APP_ID = "1111"
BOT_ID = "1111"
GUILD_ID = "2222"


class FakeDiscord:
    def __init__(self) -> None:
        self.ids = itertools.count(10_000)
        self.channels: dict[str, list[dict]] = {}
        self.guild_channels: list[dict] = []
        self.blobs: dict[str, bytes] = {}
        self.calls: list[str] = []
        self.fail_next: list[int] = []  # status codes to return for the next API calls
        self.can_manage_channels = True
        self.cdn_seen_auth: list[str | None] = []
        self.webhooks: dict[str, dict] = {}  # id -> {"token", "channel"}
        self.webhook_seen_auth: list[str | None] = []
        self.can_manage_webhooks = True
        self.bot_in_guild = True
        self.bot_role_permissions = (1 << 10) | (1 << 11) | (1 << 15) | (1 << 16) | (1 << 4) | (1 << 29)

    def add_channel(self, name: str = "general", overwrites: list | None = None) -> str:
        cid = str(next(self.ids))
        self.channels[cid] = []
        self.guild_channels.append(
            {"id": cid, "name": name, "type": 0, "permission_overwrites": overwrites or []}
        )
        return cid

    # --- transports -----------------------------------------------------------

    def api(self) -> httpx.Client:
        return httpx.Client(transport=httpx.MockTransport(self._api))

    def cdn(self) -> httpx.Client:
        return httpx.Client(transport=httpx.MockTransport(self._cdn))

    def _cdn(self, req: httpx.Request) -> httpx.Response:
        self.cdn_seen_auth.append(req.headers.get("authorization"))
        key = req.url.path
        if key not in self.blobs:
            return httpx.Response(404)
        return httpx.Response(200, content=self.blobs[key])

    def _api(self, req: httpx.Request) -> httpx.Response:
        path = req.url.path.removeprefix("/api/v10")
        self.calls.append(f"{req.method} {path}")
        if path.startswith("/webhooks/"):
            return self._webhook(req, path)
        if req.headers.get("authorization") != f"Bot {TOKEN}":
            return httpx.Response(401, json={"message": "401: Unauthorized"})
        if self.fail_next:
            code = self.fail_next.pop(0)
            body = {"retry_after": 0.01} if code == 429 else {}
            return httpx.Response(code, json=body)

        if path == "/oauth2/applications/@me":
            return httpx.Response(200, json={"id": APP_ID, "name": "SharD Test Bot"})
        if path == "/users/@me":
            return httpx.Response(200, json={"id": BOT_ID})
        if path == "/users/@me/guilds":
            return httpx.Response(200, json=[{"id": GUILD_ID, "name": "SharD"}])

        if m := re.fullmatch(r"/guilds/(\d+)/members/(\d+)", path):
            if m.group(1) != GUILD_ID or m.group(2) != BOT_ID or not self.bot_in_guild:
                return httpx.Response(404, json={"message": "Unknown Member"})
            return httpx.Response(200, json={"user": {"id": BOT_ID}, "roles": ["3333"]})
        if m := re.fullmatch(r"/guilds/(\d+)/roles", path):
            return httpx.Response(200, json=[
                {"id": GUILD_ID, "name": "@everyone", "permissions": str(1 << 10)},
                {"id": "3333", "name": "SharD Bot", "permissions": str(self.bot_role_permissions)},
            ])
        if m := re.fullmatch(r"/guilds/(\d+)/channels", path):
            if m.group(1) != GUILD_ID:
                return httpx.Response(404)
            if req.method == "GET":
                for c in self.guild_channels:  # like Discord: the newest message's id
                    ids = [int(x["id"]) for x in self.channels.get(c["id"], [])]
                    c["last_message_id"] = str(max(ids)) if ids else None
                return httpx.Response(200, json=self.guild_channels)
            if not self.can_manage_channels:
                return httpx.Response(403)
            body = json.loads(req.content)
            cid = self.add_channel(body["name"], body.get("permission_overwrites"))
            return httpx.Response(201, json=self.guild_channels[-1])

        if m := re.fullmatch(r"/channels/(\d+)", path):
            cid = m.group(1)
            if req.method == "DELETE":
                if cid not in self.channels:
                    return httpx.Response(404)
                del self.channels[cid]
                self.guild_channels = [c for c in self.guild_channels if c["id"] != cid]
                self.webhooks = {k: v for k, v in self.webhooks.items() if v["channel"] != cid}
                return httpx.Response(200, json={"id": cid})
            return httpx.Response(200 if cid in self.channels else 404, json={})

        if m := re.fullmatch(r"/channels/(\d+)/webhooks", path):
            cid = m.group(1)
            if cid not in self.channels:
                return httpx.Response(404)
            if not self.can_manage_webhooks:
                return httpx.Response(403)
            wid = str(next(self.ids))
            token = f"tok-{wid}-" + "x" * 40
            self.webhooks[wid] = {"token": token, "channel": cid}
            return httpx.Response(200, json={"id": wid, "token": token, "channel_id": cid})

        if m := re.fullmatch(r"/channels/(\d+)/messages", path):
            cid = m.group(1)
            if cid not in self.channels:
                return httpx.Response(404)
            if req.method == "POST":
                return self._post_message(cid, req)
            msgs = sorted(self.channels[cid], key=lambda x: -int(x["id"]))
            before = req.url.params.get("before")
            after = req.url.params.get("after")
            limit = int(req.url.params.get("limit", 50))
            if before:
                msgs = [x for x in msgs if int(x["id"]) < int(before)]
            if after:  # like Discord: the messages right after it, newest first
                msgs = sorted([x for x in msgs if int(x["id"]) > int(after)], key=lambda x: int(x["id"]))[:limit]
                msgs.reverse()
            self.list_calls = getattr(self, "list_calls", 0) + 1
            return httpx.Response(200, json=msgs[:limit])

        if m := re.fullmatch(r"/channels/(\d+)/messages/(\d+)", path):
            cid, mid = m.groups()
            msgs = self.channels.get(cid, [])
            found = next((x for x in msgs if x["id"] == mid), None)
            if found is None:
                return httpx.Response(404)
            if req.method == "DELETE":
                msgs.remove(found)
                return httpx.Response(204)
            if req.method == "PATCH":
                if found["author"]["id"] != BOT_ID or found.get("webhook_id"):
                    return httpx.Response(403, json={"message": "Cannot edit a message authored by another user"})
                found["content"] = json.loads(req.content)["content"]
                return httpx.Response(200, json=found)
            # fresh signed URL each time, like the real API
            fresh = json.loads(json.dumps(found))
            for a in fresh["attachments"]:
                a["url"] += f"?ex={next(self.ids)}"
            return httpx.Response(200, json=fresh)

        return httpx.Response(404, json={"message": f"no fake route for {path}"})

    def _webhook(self, req: httpx.Request, path: str) -> httpx.Response:
        self.webhook_seen_auth.append(req.headers.get("authorization"))
        m = re.fullmatch(r"/webhooks/(\d+)/([^/]+)(?:/messages/(\d+))?", path)
        hook = self.webhooks.get(m.group(1)) if m else None
        if hook is None or hook["token"] != m.group(2):
            return httpx.Response(404, json={"message": "Unknown Webhook"})
        wid, mid = m.group(1), m.group(3)
        if self.fail_next:
            code = self.fail_next.pop(0)
            return httpx.Response(code, json={"retry_after": 0.01} if code == 429 else {})
        if mid is None and req.method == "POST":
            resp = self._post_message(hook["channel"], req, webhook_id=wid)
            return resp
        if mid is None and req.method == "DELETE":
            del self.webhooks[wid]
            return httpx.Response(204)
        if mid is not None:
            msg = next((x for x in self.channels.get(hook["channel"], [])
                        if x["id"] == mid and x.get("webhook_id") == wid), None)
            if msg is None:
                return httpx.Response(404, json={"message": "Unknown Message"})
            if req.method == "PATCH":
                msg["content"] = json.loads(req.content)["content"]
                return httpx.Response(200, json=msg)
            if req.method == "DELETE":
                self.channels[hook["channel"]].remove(msg)
                return httpx.Response(204)
            fresh = json.loads(json.dumps(msg))
            for a in fresh["attachments"]:
                a["url"] += f"?ex={next(self.ids)}"
            return httpx.Response(200, json=fresh)
        return httpx.Response(405)

    def _post_message(self, cid: str, req: httpx.Request, webhook_id: str | None = None) -> httpx.Response:
        ctype = req.headers["content-type"]
        if ctype.startswith("application/json"):  # a text message (direct-transfer notes)
            body = json.loads(req.content)
            if len(body.get("content", "")) > 2000:
                return httpx.Response(400, json={"message": "content too long"})
            mid = str(next(self.ids))
            msg = {"id": mid, "channel_id": cid, "author": {"id": webhook_id or BOT_ID},
                   **({"webhook_id": webhook_id} if webhook_id else {}),
                   "content": body["content"], "attachments": []}
            self.channels[cid].append(msg)
            return httpx.Response(200, json=msg)
        boundary = re.search(r"boundary=(.+)", ctype).group(1).encode()
        filename, data, payload = None, None, None
        for part in req.content.split(b"--" + boundary):
            if b"\r\n\r\n" not in part:
                continue
            head, body = part.split(b"\r\n\r\n", 1)
            body = body.removesuffix(b"\r\n")
            if b'name="payload_json"' in head:
                payload = json.loads(body)
            elif b'name="files[0]"' in head:
                filename = re.search(rb'filename="([^"]+)"', head).group(1).decode()
                data = body
        assert payload and payload["attachments"][0]["filename"] == filename
        if webhook_id is not None:
            assert req.url.params.get("wait") == "true"
        mid = str(next(self.ids))
        key = f"/attachments/{cid}/{mid}/{filename}"
        self.blobs[key] = data
        msg = {
            "id": mid,
            "channel_id": cid,
            "author": {"id": webhook_id or BOT_ID},
            **({"webhook_id": webhook_id} if webhook_id else {}),
            "attachments": [
                {"id": mid, "filename": filename, "size": len(data),
                 "url": f"https://cdn.discordapp.com{key}"}
            ],
        }
        self.channels[cid].append(msg)
        return httpx.Response(200, json=msg)
