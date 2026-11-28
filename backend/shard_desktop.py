"""SharD for Windows: local backend plus an app window.

Starts the FastAPI app on a random 127.0.0.1 port with a fresh access token,
then opens it in a native window (Edge WebView2 via pywebview). Closing the
window hides it to the tray (desktop_tray.py): the server, transfers and
folder sync keep running until Quit SharD in the tray menu. Data lives in %LOCALAPPDATA%\\SharD, outside OneDrive.

First launch shows "Sign in with Discord" (official OAuth2, see
app/core/discord_oauth.py). Discord sends the browser back to
http://127.0.0.1:<SHARD_PORT>/auth/callback, so the server listens on a fixed
port (default 53134) that matches the redirect registered on the Discord
application.

Run from source:  python shard_desktop.py
Browser mode:     python shard_desktop.py --browser
Server only:      python shard_desktop.py --headless   (prints the URL)
Tray only:        SharD.exe --tray   (start hidden; what "Start with Windows" runs)
"""

from __future__ import annotations

import os
import secrets
import socket
import sys
import threading
import time
import urllib.request
from pathlib import Path

APP_NAME = "SharD"


def resource_dir() -> Path:
    if getattr(sys, "frozen", False):
        return Path(sys._MEIPASS)  # type: ignore[attr-defined]
    return Path(__file__).resolve().parent


def frontend_dir() -> Path:
    bundled = resource_dir() / "frontend_dist"
    if bundled.is_dir():
        return bundled
    return Path(__file__).resolve().parents[1] / "frontend" / "dist"


def data_dir() -> Path:
    base = os.environ.get("SHARD_DATA_DIR") or os.path.join(
        os.environ.get("LOCALAPPDATA", str(Path.home())), APP_NAME
    )
    return Path(base)


DEFAULT_PORT = 53134
# A Discord application ID can be built in for a shared release; empty means
# each install enters its own (the same application as its storage bot).
BUILT_IN_CLIENT_ID = ""


def app_port() -> int:
    return int(os.environ.get("SHARD_PORT") or DEFAULT_PORT)


def port_free(port: int) -> bool:
    with socket.socket() as s:
        try:
            s.bind(("127.0.0.1", port))
        except OSError:
            return False
    return True


def free_port() -> int:
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def build_library(user_root: Path):
    """Open one signed-in user's library under ``user_root``."""
    from app.core.config import Settings
    from app.core.user_config import UserConfig
    from app.services.engine import FileEngine
    from app.services.library import Library
    from app.services.thumbnails import ThumbnailCache

    settings = UserConfig.load(user_root / "config.json").settings_for(Settings.from_env(), user_root)
    engine = FileEngine.from_settings(settings)
    library = Library(engine, ThumbnailCache(user_root / "thumbnails"))
    if settings.discord_bot_token and settings.discord_index_channel_id:
        from app.api.settings import make_catalog
        from app.storage.discord import DiscordStorageAdapter

        library.backup = make_catalog(
            library,
            DiscordStorageAdapter(settings.discord_bot_token, settings.discord_index_channel_id),
        )
    print(f"Opened library {user_root.name}: cleanup {library.startup_cleanup()}", flush=True)
    from app import __version__

    library.note_version(__version__)
    library.key_change.resume_if_needed()  # finish a key change a crash or exit interrupted
    library.transfers.start()  # continue uploads/downloads left unfinished last time
    library.sharing.start_sweeper()  # share links are revoked after 30 days
    library.sync.start()  # catch up on synced folders, then rescan every minute
    if library.backup is not None:  # retry any file-list backups that failed last time
        threading.Thread(target=library.backup.sync, daemon=True).start()
    return library


def build_state(port: int, problem: str = ""):
    from app.core.app_state import AppState
    from app.core.discord_oauth import DiscordOAuth

    redirect = f"http://127.0.0.1:{port}/auth/callback"
    state = AppState(data_dir(), None, build_library, redirect_uri=redirect, oauth_problem=problem)
    client_id = os.environ.get("DISCORD_CLIENT_ID", "").strip() or state.saved_client_id() or BUILT_IN_CLIENT_ID
    if client_id:
        try:
            state.oauth = DiscordOAuth(client_id, redirect)
        except ValueError:
            pass  # bad saved id: the sign-in screen asks again
    state.resume()
    return state


# Kept outside DesktopApi on purpose: pywebview walks every attribute of the
# js_api object to build its JS bridge, and walking the library object graph
# hogs the interpreter and stalls the local server.
_desktop: dict = {}


class DesktopApi:
    """Methods the page can call through window.pywebview.api. Methods only."""

    def save_file(self, file_id: str) -> dict:
        import webview

        library, window = _desktop["state"].library, _desktop["window"]
        if library is None:
            return {"ok": False, "error": "Sign in first"}
        info = library.get(file_id)
        dialog = getattr(getattr(webview, "FileDialog", None), "SAVE", None) or webview.SAVE_DIALOG
        chosen = window.create_file_dialog(dialog, save_filename=info.name)
        if not chosen:
            return {"ok": False, "cancelled": True}
        dest = Path(chosen if isinstance(chosen, str) else chosen[0])
        try:  # a durable download job: progress, cancel and resume in Transfers
            job = library.transfers.download(file_id, dest)
        except Exception as exc:  # report to the UI instead of crashing the bridge
            return {"ok": False, "error": str(exc)}
        return {"ok": True, "path": str(dest), "job": job}

    def save_zip(self, file_ids: list, folder_ids: list, name: str) -> dict:
        """Save several files and/or folders as one .zip (a durable job)."""
        import webview

        from app.services.library import clean_filename

        library, window = _desktop["state"].library, _desktop["window"]
        if library is None:
            return {"ok": False, "error": "Sign in first"}
        try:
            items = library.zip_items([str(f) for f in file_ids], [str(f) for f in folder_ids])
        except Exception as exc:
            return {"ok": False, "error": str(exc)}
        if not items:
            return {"ok": False, "error": "There is nothing to download in that selection"}
        filename = clean_filename(str(name or "SharD"))
        if not filename.lower().endswith(".zip"):
            filename += ".zip"
        dialog = getattr(getattr(webview, "FileDialog", None), "SAVE", None) or webview.SAVE_DIALOG
        chosen = window.create_file_dialog(dialog, save_filename=filename)
        if not chosen:
            return {"ok": False, "cancelled": True}
        dest = Path(chosen if isinstance(chosen, str) else chosen[0])
        try:
            job = library.transfers.zip(items, dest, dest.name)
        except Exception as exc:
            return {"ok": False, "error": str(exc)}
        return {"ok": True, "path": str(dest), "job": job}

    def pick_folder(self) -> str | None:
        """Native folder picker (for Folder sync)."""
        import webview

        dialog = getattr(getattr(webview, "FileDialog", None), "FOLDER", None) or webview.FOLDER_DIALOG
        chosen = _desktop["window"].create_file_dialog(dialog)
        if not chosen:
            return None
        return str(chosen if isinstance(chosen, str) else chosen[0])

    def open_in_app(self, file_id: str) -> dict:
        """Formats the viewer can't play: rebuild a verified copy in the
        "open" folder of SharD's data folder (deleted after a day) and hand it
        to the PC's default app for that type. Videos, music and pictures only."""
        library = _desktop["state"].library
        if library is None:
            return {"ok": False, "error": "Sign in first"}
        try:
            path = library.copy_for_player(str(file_id), data_dir() / "open")
            os.startfile(str(path))  # type: ignore[attr-defined]  # Windows only
        except Exception as exc:
            return {"ok": False, "error": str(exc)}
        return {"ok": True, "path": str(path)}

    def get_autostart(self) -> bool | None:
        """Is "Start with Windows" on? None when running from source."""
        from desktop_tray import get_autostart

        return get_autostart()

    def set_autostart(self, on: bool) -> bool | None:
        from desktop_tray import set_autostart

        return set_autostart(bool(on))

    def open_discord_link(self, url: str) -> bool:
        """Open a discord.com link (bot invite, developer portal) or SharD's
        GitHub releases page in the browser."""
        import webbrowser
        from urllib.parse import urlparse

        from app.services.updates import REPO

        u = urlparse(url)
        github = u.hostname == "github.com" and u.path.startswith(f"/{REPO}/")
        if u.scheme != "https" or not (u.hostname in ("discord.com", "www.discord.com") or github):
            return False
        webbrowser.open(url)
        return True


def attach_log_file() -> None:
    """A windowed .exe has no console (stdout/stderr are None), which breaks
    uvicorn's logging. Send output to %LOCALAPPDATA%\\SharD\\logs\\shard.log."""
    if sys.stdout is not None and sys.stderr is not None:
        return
    log_dir = data_dir() / "logs"
    log_dir.mkdir(parents=True, exist_ok=True)
    log = open(log_dir / "shard.log", "a", encoding="utf-8", buffering=1)
    sys.stdout = sys.stdout or log
    sys.stderr = sys.stderr or log


def main() -> None:
    attach_log_file()
    windowed = "--browser" not in sys.argv and "--headless" not in sys.argv
    if windowed:
        from desktop_tray import show_running_copy

        if show_running_copy():  # already running (maybe in the tray): show that window instead
            print(f"{APP_NAME} is already running; showed its window", flush=True)
            return
        from desktop_tray import autostart_first_run

        autostart_first_run(data_dir())  # Start with Windows is on unless turned off
    from app.services.updates import remove_old_exe

    remove_old_exe()  # left behind by the last update
    import uvicorn

    from app.main import create_app

    max_upload = int(os.environ.get("MAX_UPLOAD_BYTES", 5 * 1024**3))
    token = secrets.token_urlsafe(32)
    port, problem = app_port(), ""
    if not port_free(port):
        problem = (f"Port {port} is in use (is SharD already open?). Close the other copy and "
                   "restart SharD to sign in.")
        port = free_port()
    state = build_state(port if not problem else app_port(), problem)
    app = create_app(None, token, max_upload, frontend_dir(), state=state)

    config = uvicorn.Config(app, host="127.0.0.1", port=port, log_level="warning", access_log=False)
    server = uvicorn.Server(config)
    thread = threading.Thread(target=server.run, daemon=True)
    thread.start()

    base = f"http://127.0.0.1:{port}"
    for _ in range(100):
        try:
            req = urllib.request.Request(f"{base}/api/health", headers={"X-SharD-Token": token})
            urllib.request.urlopen(req, timeout=1).close()
            break
        except OSError:
            time.sleep(0.05)
    url = f"{base}/?t={token}"
    print(f"{APP_NAME} running at {base} (data: {data_dir()}, signed in: {state.user is not None})", flush=True)

    if not windowed:
        if "--headless" in sys.argv:
            print(f"Open: {url}", flush=True)
        else:
            import webbrowser

            webbrowser.open(url)
        try:
            thread.join()
        except KeyboardInterrupt:
            pass
    else:
        import webview

        from desktop_tray import Tray, listen_for_show

        _desktop["state"] = state
        window = _desktop["window"] = webview.create_window(
            APP_NAME, url, js_api=DesktopApi(), width=1200, height=800, min_size=(720, 480),
            background_color="#0D0D12", hidden="--tray" in sys.argv,
        )
        quitting = threading.Event()

        def show() -> None:
            window.show()
            window.restore()

        def quit_app() -> None:
            quitting.set()
            tray.stop()
            window.destroy()

        def current_sync():
            library = state.library
            return library.sync if library is not None else None

        tray = Tray(on_open=show, on_quit=quit_app, sync=current_sync)
        in_tray = tray.start()

        def on_closing():
            if quitting.is_set() or not in_tray:
                return True
            # hide from another thread: this runs on the UI thread mid-close
            threading.Thread(target=lambda: (window.hide(), tray.hidden_to_tray()), daemon=True).start()
            return False  # keep running in the tray

        window.events.closing += on_closing
        listen_for_show(show)
        # non-private so the theme preference persists between launches
        webview.start(private_mode=False, storage_path=str(data_dir() / "webview"))
        tray.stop()
        if state.library is not None:
            state.library.sync.stop()

    server.should_exit = True
    thread.join(timeout=5)


if __name__ == "__main__":
    main()
