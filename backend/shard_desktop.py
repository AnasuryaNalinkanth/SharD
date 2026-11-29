"""SharD for Windows: local backend plus an app window.

Starts the FastAPI app on a random 127.0.0.1 port with a fresh access token,
then opens it in a native window (Edge WebView2 via pywebview). The window
runs in its own small process (``--window``) that exists only while it is
open: closing it ends that process, so WebView2 and the .NET runtime give
all their memory back, while the tray (desktop_tray.py) keeps the server,
transfers and folder sync running until Quit SharD. With the window closed
SharD runs at low priority and, when idle, in Windows efficiency mode
(app/core/power.py). Data lives in %LOCALAPPDATA%\\SharD, outside OneDrive.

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

import json
import os
import secrets
import socket
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.parse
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
    library.peer.start()  # answer your other PCs (and share recipients) asking for pieces directly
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
# js_api object to build its JS bridge.
_desktop: dict = {}


def _server(method: str, path: str, body: dict | None = None) -> dict:
    """Call SharD's local server from the window process."""
    data = json.dumps(body).encode() if body is not None else None
    req = urllib.request.Request(f"{_desktop['base']}{path}", data=data, method=method, headers={
        "X-SharD-Token": _desktop["token"], "Content-Type": "application/json"})
    try:  # no timeout: opening a big file in its app first rebuilds a copy of it
        with urllib.request.urlopen(req) as r:
            return json.loads(r.read() or b"{}")
    except urllib.error.HTTPError as exc:
        try:
            detail = json.loads(exc.read()).get("detail")
        except Exception:
            detail = None
        return {"ok": False, "error": str(detail or f"SharD answered {exc.code}")}
    except OSError as exc:
        return {"ok": False, "error": f"SharD isn't answering ({exc})"}


def _save_dialog(filename: str) -> Path | None:
    import webview

    dialog = getattr(getattr(webview, "FileDialog", None), "SAVE", None) or webview.SAVE_DIALOG
    chosen = _desktop["window"].create_file_dialog(dialog, save_filename=filename)
    if not chosen:
        return None
    return Path(chosen if isinstance(chosen, str) else chosen[0])


class DesktopApi:
    """Methods the page can call through window.pywebview.api. Methods only.
    Runs in the window process: dialogs here, library work on the server."""

    def save_file(self, file_id: str) -> dict:
        info = _server("GET", f"/api/desktop/files/{urllib.parse.quote(str(file_id), safe='')}/name")
        if not info.get("ok"):
            return info
        dest = _save_dialog(info["name"])
        if dest is None:
            return {"ok": False, "cancelled": True}
        return _server("POST", "/api/desktop/download", {"file_id": str(file_id), "dest": str(dest)})

    def save_zip(self, file_ids: list, folder_ids: list, name: str) -> dict:
        """Save several files and/or folders as one .zip (a durable job)."""
        body = {"file_ids": [str(f) for f in file_ids], "folder_ids": [str(f) for f in folder_ids],
                "name": str(name or "SharD")}
        check = _server("POST", "/api/desktop/zip", body)
        if not check.get("ok"):
            return check
        dest = _save_dialog(check["filename"])
        if dest is None:
            return {"ok": False, "cancelled": True}
        return _server("POST", "/api/desktop/zip", {**body, "dest": str(dest)})

    def pick_folder(self) -> str | None:
        """Native folder picker (for Folder sync)."""
        import webview

        dialog = getattr(getattr(webview, "FileDialog", None), "FOLDER", None) or webview.FOLDER_DIALOG
        chosen = _desktop["window"].create_file_dialog(dialog)
        if not chosen:
            return None
        return str(chosen if isinstance(chosen, str) else chosen[0])

    def open_in_app(self, file_id: str) -> dict:
        """Formats the viewer can't play: the server rebuilds a verified copy
        and hands it to the PC's default app. Videos, music and pictures only."""
        return _server("POST", "/api/desktop/open", {"file_id": str(file_id)})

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


def run_window() -> None:
    """The ``--window`` process: one SharD window, gone once it is closed.
    Settings come on stdin, so the access token stays off the command line."""
    import webview

    from desktop_tray import watch_window_signals

    cfg = json.loads(sys.stdin.readline())
    _desktop["base"], _desktop["token"] = cfg["base"], cfg["token"]
    window = _desktop["window"] = webview.create_window(
        APP_NAME, f"{cfg['base']}/?t={cfg['token']}", js_api=DesktopApi(), width=1200, height=800,
        min_size=(720, 480), background_color="#11171B",
    )

    def front() -> None:
        window.show()
        window.restore()

    def gone() -> None:  # Quit SharD, or the main process ended (update, crash)
        threading.Timer(5, lambda: os._exit(0)).start()
        window.destroy()

    watch_window_signals(cfg["front_event"], cfg["close_event"], int(cfg["parent"]), front, gone)
    # non-private so the theme preference persists between launches
    webview.start(private_mode=False, storage_path=cfg["storage"])


class WindowHost:
    """Starts the window process on Open, brings it to the front when it is
    already open, and closes it on Quit. ``on_closed`` runs when the person
    closes the window."""

    def __init__(self, base: str, token: str, on_closed) -> None:
        from desktop_tray import WindowSignals

        self.base, self.token, self.on_closed = base, token, on_closed
        self.signals = WindowSignals()
        self._proc: subprocess.Popen | None = None
        self._lock = threading.Lock()
        self._closing = False

    @staticmethod
    def command() -> list[str]:
        if getattr(sys, "frozen", False):  # a onefile child reuses this run's unpacked files
            return [sys.executable, "--window"]
        return [sys.executable, str(Path(__file__).resolve()), "--window"]

    def open(self) -> None:
        from app.core import power

        with self._lock:
            if self._closing:
                return
            if self._proc is not None and self._proc.poll() is None:
                self.signals.front(self._proc.pid)
                return
            proc = self._proc = subprocess.Popen(self.command(), stdin=subprocess.PIPE, close_fds=True)
            cfg = {"base": self.base, "token": self.token, "parent": os.getpid(),
                   "storage": str(data_dir() / "webview"),
                   "front_event": self.signals.front_name, "close_event": self.signals.close_name}
            try:
                proc.stdin.write((json.dumps(cfg) + "\n").encode())
                proc.stdin.close()
            except OSError:
                pass
        power.set_background(False)
        threading.Thread(target=self._wait, args=(proc,), name="shard-window", daemon=True).start()

    def _wait(self, proc: subprocess.Popen) -> None:
        proc.wait()
        with self._lock:
            if self._proc is not proc or self._closing:
                return
            self._proc = None
        self.on_closed()

    def close(self, timeout: float = 5.0) -> None:
        with self._lock:
            self._closing = True
            proc = self._proc
        if proc is None or proc.poll() is not None:
            return
        self.signals.close()
        try:
            proc.wait(timeout)
        except subprocess.TimeoutExpired:
            proc.kill()


def attach_log_file(name: str = "shard.log") -> None:
    """A windowed .exe has no console (stdout/stderr are None), which breaks
    uvicorn's logging. Send output to %LOCALAPPDATA%\\SharD\\logs\\shard.log
    (window.log for the window process)."""
    if sys.stdout is not None and sys.stderr is not None:
        return
    log_dir = data_dir() / "logs"
    log_dir.mkdir(parents=True, exist_ok=True)
    log = open(log_dir / name, "a", encoding="utf-8", buffering=1)
    sys.stdout = sys.stdout or log
    sys.stderr = sys.stderr or log


def main() -> None:
    if "--window" in sys.argv:
        attach_log_file("window.log")
        run_window()
        return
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
    app = create_app(None, token, max_upload, frontend_dir(), state=state,
                     desktop_open_dir=data_dir() / "open" if windowed else None)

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
        from app.core import power
        from desktop_tray import Tray, listen_for_show

        power.enable()
        quitting = threading.Event()

        def closed() -> None:  # the person closed the window: keep running in the tray
            if not in_tray:
                quitting.set()
                return
            power.set_background(True)
            tray.hidden_to_tray()

        host = WindowHost(base, token, closed)

        def current_sync():
            library = state.library
            return library.sync if library is not None else None

        tray = Tray(on_open=host.open, on_quit=quitting.set, sync=current_sync)
        in_tray = tray.start()
        listen_for_show(host.open)
        if "--tray" in sys.argv and in_tray:
            power.set_background(True)  # started with Windows: no window until Open
        else:
            host.open()
        quitting.wait()
        host.close()
        tray.stop()
        if state.library is not None:
            state.library.sync.stop()

    server.should_exit = True
    thread.join(timeout=5)


if __name__ == "__main__":
    main()
