"""Nexus mod pages open in the user's browsers, as list lines.

"The mods are open in Firefox" was how most of the modlist build's additions
arrived; each time the session file had to be read by hand. This reads:

- Firefox: ``sessionstore-backups/recovery.jsonlz4`` of every profile
  (mozLz4: an 8-byte magic, a 4-byte size and one LZ4 block) — the open tabs
  and the page each one shows.
- Edge / Chrome: the newest ``Sessions/Session_*`` file of every profile.
  Those are binary command logs; Nexus mod links are found by pattern, so a
  tab's earlier pages can show up as well.

Only Skyrim SE mod pages of the configured game count. Each becomes
``Mod Name | URL`` (the URL keeps ``file_id`` when a file was open), with the
name looked up on Nexus when the browser did not record a title.
"""
from __future__ import annotations

import json
import os
import re
from pathlib import Path
from typing import Optional

from . import config, nexus_api


def _url_re():
    return re.compile(rf"https?://(?:www\.)?nexusmods\.com/{re.escape(config.game_domain())}/mods/(\d+)[^\s\"'<>\x00-\x1f]*")


def read_mozlz4(path: Path) -> dict:
    import lz4.block
    raw = path.read_bytes()
    if raw[:8] != b"mozLz40\0":
        raise ValueError("not a mozLz4 file")
    return json.loads(lz4.block.decompress(raw[8:]))


def firefox_session_files(appdata: Optional[Path] = None) -> list:
    """Per profile, the newest of the live session (recovery.jsonlz4, while
    Firefox runs) and the saved one (sessionstore.jsonlz4, once it closed)."""
    base = (appdata or Path(os.environ.get("APPDATA", ""))) / "Mozilla" / "Firefox" / "Profiles"
    out = []
    try:
        for prof in base.iterdir():
            found = [f for f in (prof / "sessionstore-backups" / "recovery.jsonlz4", prof / "sessionstore.jsonlz4")
                     if f.is_file()]
            if found:
                out.append(max(found, key=lambda f: f.stat().st_mtime))
    except OSError:
        return []
    return sorted(out, key=lambda f: f.stat().st_mtime, reverse=True)


def chromium_session_files(local: Optional[Path] = None) -> list:
    base = local or Path(os.environ.get("LOCALAPPDATA", ""))
    files = []
    for app in (("Microsoft", "Edge"), ("Google", "Chrome")):
        root = base.joinpath(*app, "User Data")
        try:
            for prof in root.iterdir():
                sessions = sorted(prof.glob("Sessions/Session_*"), key=lambda p: p.stat().st_mtime)
                if sessions:
                    files.append(sessions[-1])
        except OSError:
            continue
    return files


def firefox_tabs(path: Path) -> list:
    """[(url, title)] of the page each open tab shows."""
    out = []
    data = read_mozlz4(path)
    for window in data.get("windows", []):
        for tab in window.get("tabs", []):
            entries = tab.get("entries") or []
            if entries:
                e = entries[max(0, min(len(entries), tab.get("index", len(entries))) - 1)]
                out.append((e.get("url", ""), e.get("title", "")))
    return out


def chromium_urls(path: Path) -> list:
    return [(m.group(0), "") for m in _url_re().finditer(path.read_bytes().decode("latin-1"))]


def _title_name(title: str) -> str:
    # "Mod Name at Skyrim Special Edition Nexus - Mods and Community"
    return re.split(r"\s+at\s+Skyrim Special Edition Nexus", title or "")[0].strip()


def collect(pairs: list) -> list:
    """De-duplicated [{mod_id, file_id, url, name}] from (url, title) pairs."""
    pat = _url_re()
    seen, out = set(), []
    for url, title in pairs:
        m = pat.match(url or "")
        if not m:
            continue
        mod_id = int(m.group(1))
        f = re.search(r"[?&](?:file_id|show_file)=(\d+)", url)
        file_id = int(f.group(1)) if f else None
        key = (mod_id, file_id)
        if key in seen:
            continue
        seen.add(key)
        clean = f"https://www.nexusmods.com/{config.game_domain()}/mods/{mod_id}" + (
            f"?tab=files&file_id={file_id}" if file_id else "")
        out.append({"mod_id": mod_id, "file_id": file_id, "url": clean, "name": _title_name(title)})
    return out


_NAMES_Q = """query($ids: [CompositeIdInput!]!) { legacyMods(ids: $ids, count: 50) { nodes { modId name } } }"""


def fill_names(rows: list) -> list:
    missing = [r["mod_id"] for r in rows if not r["name"]]
    names = {}
    gid = int(config.settings.get("nexus_game_id", 1704))
    for i in range(0, len(missing), 50):
        data = nexus_api.graphql(_NAMES_Q, {"ids": [{"gameId": gid, "modId": m} for m in missing[i:i + 50]]})
        for node in ((data or {}).get("legacyMods") or {}).get("nodes") or []:
            names[int(node["modId"])] = node["name"]
    for r in rows:
        r["name"] = r["name"] or names.get(r["mod_id"], f"Mod {r['mod_id']}")
    return rows


def open_tabs(browsers=("firefox", "edge", "chrome")) -> dict:
    """{"rows": [...], "lines": "Name | URL\\n...", "sources": [...]} from open browser tabs."""
    pairs, sources = [], []
    if "firefox" in browsers:
        for f in firefox_session_files():
            try:
                got = firefox_tabs(f)
                pairs += got
                sources.append(f"Firefox ({len(got)} tabs)")
            except Exception:
                continue
    for f in chromium_session_files():
        app = "Edge" if "Edge" in str(f) else "Chrome"
        if app.lower() not in browsers:
            continue
        try:
            got = chromium_urls(f)
            pairs += got
            sources.append(f"{app} ({len(got)} Nexus links)")
        except OSError:
            continue
    rows = fill_names(collect(pairs))
    return {"rows": rows, "lines": "\n".join(f"{r['name']} | {r['url']}" for r in rows), "sources": sources}
