"""Who is signed in, and their library.

Each Discord user gets their own folder under ``<data>/users/<discord id>``
(files list, keys, thumbnails, bot settings), so two people sharing a PC don't
see each other's files. Signing out keeps the data; signing back in reopens it.
"""

from __future__ import annotations

import json
import os
import re
import shutil
import threading
from collections.abc import Callable
from pathlib import Path

from app.core.discord_oauth import DiscordOAuth, OAuthError, avatar_url

_ID_RE = re.compile(r"^\d{1,20}$")
LEGACY_ITEMS = ("manifests", "storage", "keys", "thumbnails", "config.json", "catalog_refs.json")


class NotSignedInError(Exception):
    pass


class AppState:
    def __init__(
        self,
        root: Path | str,
        oauth: DiscordOAuth | None,
        build_library: Callable[[Path], object],
        redirect_uri: str = "",
        make_oauth: Callable[[str, str], DiscordOAuth] = DiscordOAuth,
        oauth_problem: str = "",
    ) -> None:
        """``oauth`` is None until an application ID is known (built in, set by
        env, or entered on the sign-in screen). ``oauth_problem`` explains why
        sign-in can't work this launch (for example the callback port is busy)."""
        self.root = Path(root)
        self.users_root = self.root / "users"
        self.oauth = oauth
        self.redirect_uri = redirect_uri
        self._make_oauth = make_oauth
        self.oauth_problem = oauth_problem
        self._build = build_library
        self.library = None
        self.user: dict | None = None
        self._lock = threading.Lock()

    # --- paths ----------------------------------------------------------------

    def user_dir(self, user_id: str) -> Path:
        if not _ID_RE.fullmatch(user_id or ""):
            raise ValueError("invalid user id")
        return self.users_root / user_id

    @property
    def session_file(self) -> Path:
        return self.root / "session.json"

    @property
    def app_config_file(self) -> Path:
        return self.root / "app.json"

    def saved_client_id(self) -> str:
        try:
            return str(json.loads(self.app_config_file.read_text(encoding="utf-8")).get("discord_client_id", ""))
        except (FileNotFoundError, ValueError, AttributeError):
            return ""

    def set_client_id(self, client_id: str) -> None:
        """Use the user's own Discord application for sign-in (saved for next launch)."""
        oauth = self._make_oauth(client_id.strip(), self.redirect_uri)  # validates the id
        _write_json(self.app_config_file, {"discord_client_id": oauth.client_id})
        self.oauth = oauth

    def config_path(self) -> Path:
        if self.user is None:
            raise NotSignedInError()
        return self.user_dir(self.user["id"]) / "config.json"

    # --- sign-in lifecycle ----------------------------------------------------

    def resume(self) -> bool:
        """Reopen the last signed-in user's library at startup."""
        try:
            user_id = json.loads(self.session_file.read_text(encoding="utf-8"))["user_id"]
            profile = json.loads((self.user_dir(user_id) / "profile.json").read_text(encoding="utf-8"))
        except (FileNotFoundError, ValueError, KeyError):
            return False
        self._activate(profile)
        return True

    def complete_sign_in(self, code: str, state: str, iss: str | None = None) -> dict:
        if self.oauth is None:
            raise OAuthError("Sign-in is not set up yet.")
        profile = self.oauth.finish(code, state, iss)
        with self._lock:
            udir = self.user_dir(profile["id"])
            self._migrate_legacy(udir)
            udir.mkdir(parents=True, exist_ok=True)
            _write_json(udir / "profile.json", profile)
            # the app's own session: which profile to reopen. No Discord token.
            _write_json(self.session_file, {"user_id": profile["id"]})
            self._activate(profile)
            self._record("sign_in", f"Signed in with Discord as {profile.get('display_name') or profile.get('username') or 'you'}")
        return self.public_user()

    def _record(self, type_: str, text: str) -> None:
        record = getattr(self.library, "record", None)
        if callable(record):
            record(type_, text)

    def sign_out(self) -> None:
        with self._lock:
            self.session_file.unlink(missing_ok=True)
            self._record("sign_out", "Signed out")
            self._close_library()
            self.user = None
            self.library = None

    def _close_library(self) -> None:
        close = getattr(self.library, "close", None)
        if callable(close):  # pause transfers; they resume on next sign-in
            close()

    def _activate(self, profile: dict) -> None:
        self._close_library()
        self.library = self._build(self.user_dir(profile["id"]))
        self.user = profile

    def _migrate_legacy(self, udir: Path) -> None:
        """Files added before sign-in existed belong to the first user who signs in."""
        if self.users_root.exists() and any(self.users_root.iterdir()):
            return
        items = [self.root / n for n in LEGACY_ITEMS if (self.root / n).exists()]
        if not items:
            return
        udir.mkdir(parents=True, exist_ok=True)
        for item in items:
            shutil.move(str(item), str(udir / item.name))

    # --- views ------------------------------------------------------------------

    def public_user(self) -> dict | None:
        if self.user is None:
            return None
        return {**self.user, "avatar_url": avatar_url(self.user)}


class LibraryProxy:
    """Stands in for the signed-in user's Library so routes can be built once.
    Any use while signed out raises NotSignedInError (answered with 401)."""

    def __init__(self, state: AppState) -> None:
        object.__setattr__(self, "_state", state)

    def _target(self):
        lib = self._state.library
        if lib is None:
            raise NotSignedInError()
        return lib

    def __getattr__(self, name):
        return getattr(self._target(), name)

    def __setattr__(self, name, value):
        setattr(self._target(), name, value)


def _write_json(path: Path, data: dict) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_suffix(".tmp")
    tmp.write_text(json.dumps(data, indent=2), encoding="utf-8")
    os.replace(tmp, path)
