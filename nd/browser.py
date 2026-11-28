"""The browser the downloader drives: Tamriel's built-in one, Edge or Chrome.

Built-in (the default, like Wabbajack's): Tamriel's own window runs on
WebView2 — the Edge engine — started with a remote-debugging port
(``webview2_args``). A "Sign in to Nexus Mods" window opens inside the app;
the user signs in there once (the login lives in ``data/webview``) and
downloads run in that window over CDP. No external browser is needed.

Edge and Chrome speak the Chrome DevTools Protocol, so both are started with
``--remote-debugging-port`` on a dedicated profile and attached to over CDP
(see ``edge.py`` for why the profile must be dedicated: a browser already
running on a profile ignores the debug flag).

Firefox was tried and dropped (2026-11-28): Playwright can only drive its own
Firefox build, which Nexus's Cloudflare check refuses, so signing in failed.
Firefox still feeds "Add open Nexus tabs" (``tabs.py``).
"""
from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
import time
from pathlib import Path
from typing import Callable, Optional

from . import config

KINDS = ("builtin", "edge", "chrome")
CDP_KINDS = ("edge", "chrome")            # external browsers the app may launch
NAMES = {"builtin": "built-in Nexus", "edge": "Microsoft Edge", "chrome": "Google Chrome"}
BUILTIN_TITLE = "Sign in to Nexus Mods — Tamriel"

# Settings key holding an optional executable override, per browser.
_PATH_KEY = {"edge": "edge_path", "chrome": "chrome_path", "builtin": ""}
_PROFILE_KEY = {"edge": "edge_debug_profile", "chrome": "chrome_debug_profile", "builtin": ""}
_PROFILE_DIR = {"edge": "edge-debug-profile", "chrome": "chrome-debug-profile", "builtin": "webview"}


def kind() -> str:
    """The browser chosen in Settings (built-in when unset, unknown or the
    retired "firefox")."""
    value = str(config.settings.get("browser") or "builtin").strip().lower()
    return value if value in KINDS else "builtin"


def builtin_port() -> int:
    return int(config.settings.get("builtin_debug_port", 9223))


def port(k: Optional[str] = None) -> int:
    k = k or kind()
    return builtin_port() if k == "builtin" else int(config.settings.get("edge_debug_port", 9222))


def webview2_args(existing: Optional[str], debug_port: int) -> str:
    """WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS for the app: GPU off unless the
    user set their own flags (hard-won fix 2), plus the debug port the
    built-in browser is driven through."""
    args = (existing or "--disable-gpu").strip()
    if "--remote-debugging-port" not in args:
        args += f" --remote-debugging-port={int(debug_port)}"
    return args


def name(k: Optional[str] = None) -> str:
    return NAMES[k or kind()]


def profile_dir(k: Optional[str] = None) -> Path:
    k = k or kind()
    key = _PROFILE_KEY[k]
    return Path((config.settings.get(key) if key else None) or config.DATA_DIR / _PROFILE_DIR[k])


def _candidates(k: str) -> list[Path]:
    paths: list[Path] = []
    if k == "edge":
        rel, names = Path("Microsoft") / "Edge" / "Application" / "msedge.exe", ("msedge", "msedge.exe", "microsoft-edge")
    elif k == "chrome":
        rel, names = Path("Google") / "Chrome" / "Application" / "chrome.exe", ("chrome", "chrome.exe", "google-chrome")
    else:
        return paths
    for env in ("PROGRAMFILES", "PROGRAMFILES(X86)", "LOCALAPPDATA"):
        base = os.environ.get(env)
        if base:
            paths.append(Path(base) / rel)
    for n in names:
        found = shutil.which(n)
        if found:
            paths.append(Path(found))
    return paths


def find_exe(k: str, override: Optional[str] = None) -> Optional[Path]:
    """Executable of a CDP browser, or None if it cannot be found."""
    if override:
        p = Path(override)
        if p.exists():
            return p
    for p in _candidates(k):
        if p.exists():
            return p
    return None


def is_debug_port_open(port: int = 9222, timeout: float = 1.0) -> bool:
    """True if a CDP endpoint answers ``/json/version`` on the port."""
    import urllib.request
    try:
        with urllib.request.urlopen(f"http://127.0.0.1:{port}/json/version", timeout=timeout) as r:
            if r.status != 200:
                return False
            json.loads(r.read().decode())
            return True
    except Exception:
        return False


def launch(k: str, port: int = 9222, user_data_dir: Optional[Path] = None,
           exe: Optional[Path] = None) -> Optional[subprocess.Popen]:
    """Start Edge or Chrome with the debugging port. Returns the Popen, or None."""
    exe = exe or find_exe(k)
    if not exe:
        return None
    udd = user_data_dir or profile_dir(k)
    args = [str(exe), f"--remote-debugging-port={port}", "--no-first-run",
            "--no-default-browser-check"]
    if udd:
        args.append(f"--user-data-dir={udd}")
    kwargs: dict = {}
    if sys.platform == "win32":
        # Detach so closing the app doesn't close the browser; no console window.
        kwargs["creationflags"] = (getattr(subprocess, "DETACHED_PROCESS", 0)
                                   | getattr(subprocess, "CREATE_NEW_PROCESS_GROUP", 0))
    try:
        return subprocess.Popen(args, **kwargs)
    except Exception:
        return None


def ensure_cdp(k: str, port: int = 9222, *, user_data_dir: Optional[Path] = None,
               exe_override: Optional[str] = None, wait_timeout: float = 25.0,
               log: Optional[Callable[[str, str], None]] = None,
               _probe=None, _launch=None, _find=None, _sleep=time.sleep) -> bool:
    """Make sure a debuggable Edge/Chrome answers on ``port``, launching it if needed."""
    probe = _probe or is_debug_port_open
    start_browser = _launch or launch
    locate = _find or find_exe
    say = (lambda m, t="info": log(m, t)) if log else (lambda m, t="info": None)
    label = NAMES[k]
    if probe(port):
        return True
    exe = locate(k, exe_override)
    if not exe:
        say(f"{label} not found. Install it or set its path in Settings.", "fail")
        return False
    say(f"{label} not in debug mode — launching it…", "info")
    proc = start_browser(k, port, user_data_dir, exe)
    if proc is None:
        say(f"Could not start {label} automatically.", "fail")
        return False
    start = time.time()
    while time.time() < start + wait_timeout:
        if probe(port):
            say(f"{label} is up with remote debugging.", "ok")
            return True
        # A launch that exits at once forwarded to a browser already running on
        # this profile; the port will not open, so stop waiting.
        poll = getattr(proc, "poll", lambda: None)
        if poll() is not None and time.time() - start > 3:
            break
        _sleep(0.6)
    say(f"{label} launched but the debug port never opened. If it's pointed at "
        f"your everyday profile, close ALL {label} windows and try again — the "
        "browser ignores the debug flag when it is already running.", "warn")
    return False


async def open_context(p, k: str, debug_port: int, log=None):
    """Attach to the browser over CDP. Returns ``(context, closer)``; the closer
    is a no-op: the built-in window and attached browsers stay open for the user.
    """
    remote = await p.chromium.connect_over_cdp(f"http://127.0.0.1:{debug_port}")
    ctx = remote.contexts[0] if remote.contexts else await remote.new_context()

    async def keep_open():
        return None
    return ctx, keep_open


def allow_nxm_links(user_data: Path) -> bool:
    """Pre-answer the "This site is trying to open NXM Link Proxy" prompt.

    The built-in window asked it on its first download; unanswered, it
    blocked every later Slow download until Tamriel restarted (2026-11-28).
    The dedicated Edge profile carries the same answer once its user ticked
    "Always allow". Written into WebView2's Chromium ``Preferences`` before
    the browser starts. Returns True when the file was changed.
    """
    prefs = Path(user_data) / "EBWebView" / "Default" / "Preferences"
    data: dict = {}
    try:
        data = json.loads(prefs.read_text("utf-8"))
    except (OSError, ValueError):
        data = {}
    pairs = data.setdefault("protocol_handler", {}).setdefault("allowed_origin_protocol_pairs", {})
    if pairs.get("https://www.nexusmods.com", {}).get("nxm") is True:
        return False
    pairs.setdefault("https://www.nexusmods.com", {})["nxm"] = True
    prefs.parent.mkdir(parents=True, exist_ok=True)
    prefs.write_bytes(json.dumps(data).encode("utf-8"))
    return True


def is_nexus_page(url: str) -> bool:
    return "nexusmods.com" in (url or "")
