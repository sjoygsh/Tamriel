"""Nexus REST API client + SQLite metadata cache.

We hit the public API for mod metadata (titles, downloads, endorsements,
last-updated, author, etc.) and cache the result for 24 h so re-runs are
instant. The actual download flow stays browser-based (free-account-friendly).
"""
import json
import sqlite3
import threading
import time
import urllib.error
import urllib.request
from contextlib import contextmanager
from typing import Optional

from . import config


_lock = threading.Lock()
_TTL_SECONDS = 24 * 3600


# ---------------------------------------------------------------------------
# SQLite cache
# ---------------------------------------------------------------------------
@contextmanager
def _db():
    with _lock:
        con = sqlite3.connect(config.META_CACHE)
        try:
            con.execute("""
                CREATE TABLE IF NOT EXISTS mod_meta (
                    mod_id INTEGER PRIMARY KEY,
                    fetched_at INTEGER NOT NULL,
                    payload TEXT NOT NULL
                )
            """)
            yield con
            con.commit()
        finally:
            con.close()

def cache_get(mod_id: int):
    with _db() as con:
        row = con.execute(
            "SELECT fetched_at, payload FROM mod_meta WHERE mod_id=?", (mod_id,)
        ).fetchone()
    if not row:
        return None
    fetched_at, payload = row
    if time.time() - fetched_at > _TTL_SECONDS:
        return None
    return json.loads(payload)

def cache_put(mod_id: int, payload: dict):
    with _db() as con:
        con.execute(
            "INSERT OR REPLACE INTO mod_meta (mod_id, fetched_at, payload) VALUES (?, ?, ?)",
            (mod_id, int(time.time()), json.dumps(payload)),
        )


# ---------------------------------------------------------------------------
# HTTP layer
# ---------------------------------------------------------------------------
def _request(endpoint: str, retries: int = 2) -> Optional[dict]:
    key = config.api_key()
    if not key:
        return None
    url = f"https://api.nexusmods.com/v1/{endpoint}"
    req = urllib.request.Request(
        url,
        headers={"apikey": key, "User-Agent": "Tamriel/2.0 (open source)"}
    )
    for attempt in range(retries + 1):
        try:
            with urllib.request.urlopen(req, timeout=15) as r:
                if r.status == 200:
                    return json.loads(r.read().decode())
                return None
        except urllib.error.HTTPError as e:
            # urlopen raises for every non-2xx status. Only rate limiting and
            # server errors are worth retrying; 401/403/404 never recover.
            if e.code == 429 and attempt < retries:
                time.sleep(config.settings["rate_limit_wait"])
                continue
            if e.code >= 500 and attempt < retries:
                time.sleep(2 ** attempt)
                continue
            return None
        except Exception:
            if attempt < retries:
                time.sleep(2 ** attempt)
                continue
            return None
    return None


# ---------------------------------------------------------------------------
# Public surface
# ---------------------------------------------------------------------------
def get_mod_meta(mod_id: int, force: bool = False) -> Optional[dict]:
    """Returns: {name, summary, version, author, category_id, picture_url,
                 endorsement_count, mod_downloads, mod_unique_downloads,
                 updated_timestamp, created_timestamp, status, ...}
    """
    if not force:
        cached = cache_get(mod_id)
        if cached is not None:
            return cached
    data = _request(f"games/{config.game_domain()}/mods/{mod_id}.json")
    if data:
        cache_put(mod_id, data)
    return data

def get_mod_files(mod_id: int) -> list:
    """Every file the mod ever had. Each carries `chain`: an id shared by all
    versions of one file, so a renamed file can be found by its old names."""
    data = _request(f"games/{config.game_domain()}/mods/{mod_id}/files.json")
    files = data.get("files", []) if data else []
    newer = {}
    for update in (data or {}).get("file_updates") or []:
        newer[update.get("old_file_id")] = update.get("new_file_id")
    for f in files:
        root, seen = f.get("file_id"), set()
        while root in newer and root not in seen:
            seen.add(root)
            root = newer[root]
        f["chain"] = root
    return files

# Files a user can still be meant to download; old versions, archived files and
# removed ones (category None) are not.
LIVE_CATEGORIES = ("MAIN", "UPDATE", "OPTIONAL", "MISCELLANEOUS")
# Withdrawn from the page's main listing but still downloadable when asked for.
RETIRED_CATEGORIES = ("ARCHIVED", "OLD_VERSION")


def live_files(files: list) -> list:
    return [f for f in files if f.get("category_name") in LIVE_CATEGORIES]


def select_best_file(files: list) -> Optional[dict]:
    active = live_files(files)
    active.sort(key=lambda f: (LIVE_CATEGORIES.index(f["category_name"]),
                               -f.get("file_id", 0)))
    return active[0] if active else None

def categories() -> dict:
    """Return {category_id: name} for the configured game."""
    data = _request(f"games/{config.game_domain()}.json")
    if not data:
        return {}
    return {c["category_id"]: c["name"] for c in data.get("categories", [])}


# ---------------------------------------------------------------------------
# GraphQL (v2): public data that needs no browser — search and requirements
# ---------------------------------------------------------------------------
_GRAPHQL = "https://api.nexusmods.com/v2/graphql"


def graphql(query: str, variables: Optional[dict] = None, timeout: int = 20) -> Optional[dict]:
    """POST a query to the Nexus v2 GraphQL API; returns ``data`` or None."""
    headers = {"Content-Type": "application/json", "User-Agent": "Tamriel/2.0 (open source)"}
    key = config.api_key()
    if key:
        headers["apikey"] = key
    body = json.dumps({"query": query, "variables": variables or {}}).encode()
    for attempt in range(3):
        try:
            req = urllib.request.Request(_GRAPHQL, data=body, headers=headers, method="POST")
            with urllib.request.urlopen(req, timeout=timeout) as r:
                payload = json.loads(r.read().decode())
            return payload.get("data")
        except urllib.error.HTTPError as e:
            if e.code in (429, 502, 503) and attempt < 2:
                time.sleep(2 ** attempt)
                continue
            return None
        except Exception:
            if attempt < 2:
                time.sleep(2 ** attempt)
                continue
            return None
    return None


_SEARCH_Q = """query($game: String!, $name: String!, $count: Int!) {
  mods(filter: {gameDomainName: {value: $game}, name: {value: $name, op: WILDCARD}},
       sort: {endorsements: {direction: DESC}}, count: $count) {
    nodes { modId name summary endorsements downloads updatedAt }
  }
}"""


def search_mods(terms: str, count: int = 8) -> list:
    """Mods whose title contains every word of ``terms``, most endorsed first."""
    data = graphql(_SEARCH_Q, {"game": config.game_domain(), "name": terms.strip(), "count": int(count)})
    try:
        return list(data["mods"]["nodes"])
    except (TypeError, KeyError):
        return []


_REQ_Q = """query($ids: [CompositeIdInput!]!) {
  legacyMods(ids: $ids, count: 50) { nodes { modId name
    modRequirements {
      nexusRequirements { nodes { modId modName notes externalRequirement url } }
      dlcRequirements { gameExpansion { name } notes }
    } } }
}"""


def requirements(mod_ids: list) -> dict:
    """{mod_id: [{mod_id, name, notes, external, url}]} — what each mod's page
    lists under Requirements. ``external`` marks off-site downloads, which this
    app cannot fetch (LoversLab, Patreon, an author's own site)."""
    ids = [{"gameId": int(config.settings.get("nexus_game_id", 1704)), "modId": int(m)} for m in mod_ids]
    out: dict = {}
    for i in range(0, len(ids), 50):
        data = graphql(_REQ_Q, {"ids": ids[i:i + 50]})
        try:
            nodes = data["legacyMods"]["nodes"]
        except (TypeError, KeyError):
            continue
        for node in nodes:
            reqs = []
            mr = node.get("modRequirements") or {}
            for r in ((mr.get("nexusRequirements") or {}).get("nodes") or []):
                reqs.append({"mod_id": int(r.get("modId") or 0), "name": r.get("modName") or "",
                             "notes": r.get("notes") or "",
                             "external": bool(r.get("externalRequirement")) or not int(r.get("modId") or 0),
                             "url": r.get("url") or ""})
            for d in (mr.get("dlcRequirements") or []):
                reqs.append({"mod_id": 0, "name": ((d.get("gameExpansion") or {}).get("name") or "DLC"),
                             "notes": d.get("notes") or "", "external": True, "url": "", "dlc": True})
            out[int(node["modId"])] = reqs
    return out
