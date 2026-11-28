"""Locate and launch Microsoft Edge with the CDP remote-debugging port.

The downloader drives a *real* Edge session over the Chrome DevTools
Protocol (so the user's Nexus login and the OS-level nxm:// handler are
reused). That requires Edge to have been started with
``--remote-debugging-port``. Historically the user had to run
``launch_edge_debug.bat`` by hand; this module lets the app do it.

Key gotcha handled here: Edge will silently ignore the debugging flag if an
instance is *already running* against the same ``--user-data-dir``. We
detect "port never came up" and surface an actionable message instead of a
generic connection error.
"""
from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
import time
import urllib.request
from pathlib import Path
from typing import Callable, Optional

from . import config


def _candidate_exe_paths() -> list[Path]:
    paths: list[Path] = []
    # Standard install locations on Windows.
    for env in ("PROGRAMFILES(X86)", "PROGRAMFILES", "LOCALAPPDATA"):
        base = os.environ.get(env)
        if base:
            paths.append(Path(base) / "Microsoft" / "Edge" / "Application" / "msedge.exe")
    # PATH lookup as a fallback (covers `msedge` on PATH, or other OSes).
    for name in ("msedge", "msedge.exe", "microsoft-edge"):
        found = shutil.which(name)
        if found:
            paths.append(Path(found))
    return paths


def find_edge_exe(override: Optional[str] = None) -> Optional[Path]:
    """Return the Edge executable path, or None if it can't be found."""
    if override:
        p = Path(override)
        if p.exists():
            return p
    for p in _candidate_exe_paths():
        if p.exists():
            return p
    return None


def default_user_data_dir() -> Optional[Path]:
    # Debugging the everyday profile can collide with normal Edge sessions.
    return Path(config.settings.get("edge_debug_profile") or config.DATA_DIR / "edge-debug-profile")


def is_debug_port_open(port: int = 9222, timeout: float = 1.0) -> bool:
    """True if a CDP endpoint is answering on the port.

    We hit ``/json/version`` (the canonical readiness probe) rather than a
    bare socket connect, so an unrelated listener won't false-positive.
    """
    try:
        with urllib.request.urlopen(
            f"http://127.0.0.1:{port}/json/version", timeout=timeout
        ) as r:
            if r.status != 200:
                return False
            json.loads(r.read().decode())
            return True
    except Exception:
        return False


def launch_edge(
    port: int = 9222,
    user_data_dir: Optional[Path] = None,
    exe: Optional[Path] = None,
) -> Optional[subprocess.Popen]:
    """Spawn Edge with the debugging port. Returns the Popen, or None."""
    exe = exe or find_edge_exe()
    if not exe:
        return None
    udd = user_data_dir or default_user_data_dir()
    args = [str(exe), f"--remote-debugging-port={port}", "--no-first-run",
            "--no-default-browser-check"]
    if udd:
        args.append(f"--user-data-dir={udd}")
    kwargs: dict = {}
    if sys.platform == "win32":
        # Detach so closing the app doesn't kill the browser, and don't pop a
        # console window.
        kwargs["creationflags"] = (
            getattr(subprocess, "DETACHED_PROCESS", 0)
            | getattr(subprocess, "CREATE_NEW_PROCESS_GROUP", 0)
        )
    try:
        return subprocess.Popen(args, **kwargs)
    except Exception:
        return None


def ensure_edge(
    port: int = 9222,
    *,
    user_data_dir: Optional[Path] = None,
    exe_override: Optional[str] = None,
    wait_timeout: float = 25.0,
    log: Optional[Callable[[str, str], None]] = None,
) -> bool:
    """Make sure a debuggable Edge is reachable on ``port``.

    Returns True if the port is (or becomes) open. If Edge has to be
    launched and the port still doesn't open, returns False with a logged
    hint about the most common cause (Edge already running un-debugged).

    ``log`` is an optional ``(message, tag)`` callback so the UI can show
    progress; tags match the frontend's: info/ok/warn/fail.
    """
    def _say(msg: str, tag: str = "info"):
        if log:
            log(msg, tag)

    if is_debug_port_open(port):
        return True

    exe = find_edge_exe(exe_override)
    if not exe:
        _say("Microsoft Edge not found. Install Edge or set its path in Settings.", "fail")
        return False

    _say("Edge not in debug mode — launching it…", "info")
    proc = launch_edge(port, user_data_dir, exe)
    if proc is None:
        _say("Could not start Edge automatically. Run launch_edge_debug.bat.", "fail")
        return False

    start = time.time()
    deadline = start + wait_timeout
    while time.time() < deadline:
        if is_debug_port_open(port):
            _say("Edge is up with remote debugging.", "ok")
            return True
        # Fast-fail: if the launched process already exited and the port still
        # isn't up, it almost certainly forwarded to an Edge that was already
        # running on this profile. No point waiting the full timeout.
        poll = getattr(proc, "poll", lambda: None)
        if poll() is not None and time.time() - start > 3:
            break
        time.sleep(0.6)

    _say(
        "Edge launched but the debug port never opened. If it's pointed at "
        "your main Edge profile, close ALL Edge windows and try again — Edge "
        "ignores the debug flag when an instance is already running.",
        "warn",
    )
    return False
