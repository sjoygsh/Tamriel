"""The "Copy report" text: one run's setup, failures and recent activity.

Built for pasting into a GitHub issue, so it is plain text with fixed field
names (scripts/issue_stats.py reads them back) and it is scrubbed: the
Windows user name, home folder, MO2 folders, API keys and nxm:// links are
replaced before anything leaves the app. Nothing is ever sent by Tamriel
itself; the user copies the text.
"""
import os
import platform
import re
import subprocess
from pathlib import Path
from typing import Iterable, Optional

from . import __version__, config

# Where a run can fail, in pipeline order. The issue form's "Failed at"
# dropdown and issue_stats.py use the same names.
STAGES = ("list", "search", "match", "requirements", "download", "install", "other")

_NXM = re.compile(r"nxm://\S+", re.I)
_EMAIL = re.compile(r"[\w.+-]+@[\w-]+\.[\w.-]+")
# API keys and session tokens: long base64 runs with a digit. Not "_" or "-",
# so long mod file names ("Unofficial_Skyrim_..._Patch-266-4-3-2") survive.
_TOKEN = re.compile(r"(?<![\w/])(?=[A-Za-z0-9+/=]*\d)[A-Za-z0-9+/=]{40,}")


def scrub(text: str, secrets: Iterable[str] = (), places: Optional[dict] = None,
          users: Iterable[str] = ()) -> str:
    """Remove what identifies the user or their accounts from `text`.

    `places` maps a folder to the placeholder that replaces it (longest
    first, case-insensitive, either slash). `users` are user names replaced
    wherever they appear as a path part.
    """
    for s in secrets:
        if s and len(s) >= 8:
            text = text.replace(s, "<key>")
    for folder, name in sorted((places or {}).items(), key=lambda kv: -len(kv[0])):
        if folder and len(folder) > 3:
            parts = re.split(r"[\\/]+", folder.rstrip("\\/"))
            pattern = r"[\\/]+".join(map(re.escape, parts))
            text = re.sub(pattern, lambda _m: name, text, flags=re.I)
    for u in users:
        if u and len(u) >= 2:
            text = re.sub(rf"(?<=[\\/]){re.escape(u)}(?=[\\/]|\b)", "<user>", text, flags=re.I)
    text = _NXM.sub("nxm://<link>", text)
    text = _EMAIL.sub("<email>", text)
    return _TOKEN.sub("<token>", text)


def _file_version(exe: Path) -> str:
    if os.name != "nt" or not exe.is_file():
        return ""
    try:
        from .installer import _NO_WINDOW
        return subprocess.run(
            ["powershell", "-NoProfile", "-Command", f"(Get-Item '{exe}').VersionInfo.FileVersion"],
            capture_output=True, text=True, timeout=20, creationflags=_NO_WINDOW).stdout.strip()
    except Exception:
        return ""


def setup() -> dict:
    """The user's setup, as far as Tamriel can tell; blank where unknown."""
    info = {"version": __version__, "windows": platform.platform(), "mo2": "", "game": "",
            "browser": config.settings.get("browser", "")}
    try:
        from . import skyrim
        info["mo2"] = _file_version(skyrim.instance_dir() / "ModOrganizer.exe")
        gd = skyrim.game_dir()
        info["game"] = _file_version(gd / "SkyrimSE.exe") if gd else ""
    except Exception:
        pass
    return info


def _scrubber():
    home = str(Path.home())
    places = {home: "<home>"}
    for key, name in (("mods_dir", "<mods>"), ("downloads_dir", "<downloads>")):
        if config.settings.get(key):
            places[config.settings[key]] = name
    if config.settings.get("modlist_path"):
        places[str(Path(config.settings["modlist_path"]).parent)] = "<profile>"
    users = {os.environ.get("USERNAME", ""), os.environ.get("USER", ""), Path(home).name}
    secrets = [config.api_key(), config.settings.get("gemini_api_key", "")]
    return lambda text: scrub(str(text), secrets, places, users)


def build(results: dict, log_lines: list, listed: int, info: Optional[dict] = None,
          tail: int = 60) -> str:
    """The report text. `results` is Api._results, `log_lines` (tag, message)."""
    clean = _scrubber()
    info = info if info is not None else setup()
    done, failed, skipped = (len(results.get(k, [])) for k in ("done", "failed", "skipped"))
    out = ["Tamriel report"]
    out += [f"{k}: {clean(info.get(k) or '?')}" for k in ("version", "windows", "mo2", "game", "browser")]
    out.append(f"list: {listed} line(s)")
    out.append(f"results: {done} done, {failed} failed, {skipped} skipped")
    out.append("")
    out.append("failed:")
    rows = results.get("failed", [])
    out += [f"- [{r.get('stage') or 'other'}] {clean(r['name'])} — {clean(r.get('detail', ''))}" for r in rows]
    if not rows:
        out.append("- none")
    errors = [m for tag, m in log_lines if tag == "fail"]
    if errors:
        out += ["", "errors:"] + [f"- {clean(m)}" for m in errors[-20:]]
    out += ["", f"recent activity (last {min(tail, len(log_lines))} lines):"]
    out += [f"{tag:4} {clean(m)}" for tag, m in log_lines[-tail:]]
    return "\n".join(out)


_LINE = re.compile(r"^- \[(?P<stage>[a-z]+)\] (?P<name>.*?) — (?P<reason>.*)$")


def parse(text: str) -> dict:
    """Read a report (or an issue body holding one) back into fields."""
    fields, failures, section = {}, [], None
    for raw in text.splitlines():
        line = raw.strip()
        if line in ("failed:", "errors:") or line.startswith("recent activity"):
            section = line.rstrip(":").split(" (")[0]
            continue
        if section == "failed":
            m = _LINE.match(line)
            if m:
                failures.append(m.groupdict())
            elif not line:
                section = None
            continue
        if section is None and ": " in line:
            key, value = line.split(": ", 1)
            if key in ("version", "windows", "mo2", "game", "browser", "list", "results"):
                fields.setdefault(key, value)
    fields["failures"] = failures
    return fields
