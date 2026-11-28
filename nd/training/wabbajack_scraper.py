"""Scrape (name, mod_id, file_id) triples from public Wabbajack modlists.

A `.wabbajack` file is a ZIP archive. The root contains a `modlist` JSON
document whose `Archives` array lists every download. Nexus-sourced archives
have a `State` block with `$type` ending in ``NexusDownloader``,
``GameName``, ``ModID``, ``FileID``, and ``Name``.

Usage (dev only)::

    python -m nd.training.wabbajack_scraper \
        --gallery-url https://build.wabbajack.org/lists \
        --game-domain skyrimspecialedition \
        --out data/wabbajack_pairs.jsonl

Each output line is a JSON object::

    {"name": "...", "mod_id": 1234, "file_id": 5678,
     "source": "wabbajack:<list-machine-url>"}

The scraper is polite: a small delay between modlist downloads and an
on-disk cache so re-runs do not re-download the same `.wabbajack`.
"""
from __future__ import annotations

import argparse
import io
import json
import sys
import time
import zipfile
from pathlib import Path
from typing import Iterable, Iterator

try:
    import requests
except ImportError:  # pragma: no cover - requests is in the [ml] extra
    requests = None  # type: ignore


# Wabbajack publishes its curated gallery as a single JSON file in the
# wabbajack-tools/mod-lists GitHub repo. (The old build.wabbajack.org/lists
# endpoint is dead — returns 404.) The URL is a parameter so it can be
# overridden if it moves again.
DEFAULT_GALLERY_URL = (
    "https://raw.githubusercontent.com/wabbajack-tools/mod-lists/master/modlists.json"
)


def _http() -> "requests.Session":
    if requests is None:
        raise RuntimeError(
            "wabbajack_scraper requires `requests`. Install with `pip install requests`"
            " or `pip install .[ml]`."
        )
    s = requests.Session()
    s.headers.update({"User-Agent": "NexusAutoDL-Trainer/0.2 (+github)"})
    return s


def fetch_gallery(url: str = DEFAULT_GALLERY_URL) -> list[dict]:
    """Return the raw list-of-modlists from the Wabbajack gallery index."""
    sess = _http()
    r = sess.get(url, timeout=30)
    r.raise_for_status()
    data = r.json()
    if isinstance(data, dict) and "Lists" in data:
        data = data["Lists"]
    if not isinstance(data, list):
        raise ValueError(f"Unexpected gallery payload at {url}: {type(data).__name__}")
    return data


def filter_gallery(gallery: list[dict], game_domain: str) -> list[dict]:
    """Keep only entries that target the requested game.

    Wabbajack uses `Game` (e.g. ``SkyrimSpecialEdition``); Nexus uses
    `game_domain` (``skyrimspecialedition``). We compare loosely.
    """
    want = game_domain.lower().replace("-", "").replace("_", "")
    out = []
    for item in gallery:
        game = (item.get("Game") or item.get("game") or "").lower()
        if game.replace("-", "").replace("_", "") == want:
            out.append(item)
    return out


def _links(entry: dict) -> dict:
    return entry.get("links") or entry.get("Links") or {}


def _download_url(entry: dict) -> str | None:
    """Extract a direct .wabbajack download URL from a gallery entry.

    Current schema: ``links.download`` is a URL like
    ``https://authored-files.wabbajack.org/Foo.wabbajack_<guid>`` — note the
    GUID suffix, so we match ``.wabbajack`` as a substring, not via endswith.
    Collection-only lists have no download URL (use collections_scraper).
    """
    links = _links(entry)
    dl = links.get("download") or links.get("Download")
    if isinstance(dl, str) and ".wabbajack" in dl:
        return dl
    return None


def _entry_size_bytes(entry: dict) -> int:
    md = entry.get("download_metadata") or entry.get("downloadMetadata") or {}
    return int(md.get("Size") or md.get("size") or 0)


def _machine_tag(entry: dict, fallback: str) -> str:
    links = _links(entry)
    machine = links.get("machineURL") or links.get("MachineURL") or entry.get("title") or fallback
    return f"wabbajack:{machine}"


def download_modlist(url: str, cache_dir: Path) -> Path:
    cache_dir.mkdir(parents=True, exist_ok=True)
    # URLs contain spaces and a GUID suffix; sanitize for both the request
    # and the on-disk filename.
    safe_url = requests.utils.requote_uri(url)
    raw_name = url.rsplit("/", 1)[-1]
    name = "".join(c if c not in '<>:"/\\|?*' else "_" for c in raw_name)[:150]
    local = cache_dir / name
    if local.exists() and local.stat().st_size > 0:
        return local
    sess = _http()
    with sess.get(safe_url, stream=True, timeout=300) as r:
        r.raise_for_status()
        tmp = cache_dir / (name + ".part")
        with tmp.open("wb") as fh:
            for chunk in r.iter_content(chunk_size=1 << 20):
                if chunk:
                    fh.write(chunk)
        tmp.replace(local)
    return local


def extract_modlist_json(wabbajack_path: Path) -> dict:
    """Open a `.wabbajack` archive and return the parsed `modlist` JSON."""
    with zipfile.ZipFile(wabbajack_path) as zf:
        # The metadata file is conventionally named `modlist` (no extension)
        # at the archive root, but a few older lists used `modlist.json`.
        candidates = [n for n in zf.namelist() if n.lower() in {"modlist", "modlist.json"}]
        if not candidates:
            raise ValueError(f"No modlist in {wabbajack_path.name}")
        with zf.open(candidates[0]) as fh:
            return json.load(io.TextIOWrapper(fh, encoding="utf-8"))


def iter_nexus_pairs(modlist: dict, source_tag: str) -> Iterator[dict]:
    """Yield (name, mod_id, file_id, source) records for Nexus archives."""
    archives = modlist.get("Archives") or modlist.get("archives") or []
    for arc in archives:
        state = arc.get("State") or arc.get("state") or {}
        t = (state.get("$type") or state.get("type") or "")
        if "Nexus" not in t:
            continue
        mod_id = state.get("ModID") or state.get("modID") or state.get("mod_id")
        file_id = state.get("FileID") or state.get("fileID") or state.get("file_id")
        name = arc.get("Name") or arc.get("name") or state.get("Name")
        if not (mod_id and file_id and name):
            continue
        yield {
            "name": str(name),
            "mod_id": int(mod_id),
            "file_id": int(file_id),
            "source": source_tag,
        }


def scrape(
    *,
    game_domain: str,
    out_path: Path,
    gallery_url: str = DEFAULT_GALLERY_URL,
    cache_dir: Path | None = None,
    sleep_s: float = 1.0,
    limit: int | None = None,
    max_size_gb: float | None = None,
) -> int:
    """Scrape modlists for a single game and write pairs to JSONL.

    Returns the number of records written. Append-only: existing JSONL is
    extended with new records, and duplicate (mod_id, file_id) pairs from
    the same source are skipped. ``max_size_gb`` skips any modlist whose
    .wabbajack download exceeds that size (these can be multiple GB each).
    """
    cache_dir = cache_dir or out_path.parent / "_wabbajack_cache"
    gallery = filter_gallery(fetch_gallery(gallery_url), game_domain)
    # Smallest first, so a --limit grabs the cheapest data.
    gallery.sort(key=_entry_size_bytes)
    if limit:
        gallery = gallery[:limit]

    total_gb = sum(_entry_size_bytes(e) for e in gallery) / 1e9
    print(f"  {len(gallery)} modlist(s) selected, up to {total_gb:.1f} GB of downloads",
          file=sys.stderr)

    seen: set[tuple[str, int, int]] = set()
    if out_path.exists():
        for line in out_path.read_text(encoding="utf-8").splitlines():
            try:
                rec = json.loads(line)
                seen.add((rec["source"], rec["mod_id"], rec["file_id"]))
            except Exception:
                continue

    out_path.parent.mkdir(parents=True, exist_ok=True)
    written = 0
    with out_path.open("a", encoding="utf-8") as out_fh:
        for entry in gallery:
            title = entry.get("title") or entry.get("Title") or "?"
            url = _download_url(entry)
            if not url:
                print(f"  skip (collection/no download): {title}", file=sys.stderr)
                continue
            size_gb = _entry_size_bytes(entry) / 1e9
            if max_size_gb is not None and size_gb > max_size_gb:
                print(f"  skip ({size_gb:.1f} GB > {max_size_gb} GB cap): {title}", file=sys.stderr)
                continue
            tag = _machine_tag(entry, url)
            print(f"  downloading {title} ({size_gb:.1f} GB)…", file=sys.stderr)
            try:
                wj = download_modlist(url, cache_dir)
                modlist = extract_modlist_json(wj)
            except Exception as exc:
                print(f"  error on {title}: {exc}", file=sys.stderr)
                continue
            count = 0
            for rec in iter_nexus_pairs(modlist, tag):
                key = (rec["source"], rec["mod_id"], rec["file_id"])
                if key in seen:
                    continue
                seen.add(key)
                out_fh.write(json.dumps(rec, ensure_ascii=False) + "\n")
                count += 1
            written += count
            print(f"  {title}: +{count} pairs", file=sys.stderr)
            time.sleep(sleep_s)
    return written


def main(argv: Iterable[str] | None = None) -> int:
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--gallery-url", default=DEFAULT_GALLERY_URL)
    p.add_argument("--game-domain", default="skyrimspecialedition")
    p.add_argument("--out", type=Path, required=True)
    p.add_argument("--cache-dir", type=Path, default=None)
    p.add_argument("--sleep", type=float, default=1.0)
    p.add_argument("--limit", type=int, default=None,
                   help="Cap the number of modlists processed (smallest first)")
    p.add_argument("--max-size-gb", type=float, default=None,
                   help="Skip any modlist whose .wabbajack exceeds this size")
    args = p.parse_args(argv)
    n = scrape(
        game_domain=args.game_domain,
        out_path=args.out,
        gallery_url=args.gallery_url,
        cache_dir=args.cache_dir,
        sleep_s=args.sleep,
        limit=args.limit,
        max_size_gb=args.max_size_gb,
    )
    print(f"Wrote {n} new pairs to {args.out}")
    return 0


if __name__ == "__main__":  # pragma: no cover
    raise SystemExit(main())
