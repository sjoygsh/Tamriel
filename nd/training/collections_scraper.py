"""Scrape (name, mod_id, file_id) triples from Nexus Collections.

Collections are Nexus's first-party answer to Wabbajack: curated bundles of
mods grouped under a slug. The public API exposes both the index of
collections for a game and the per-revision manifest.

Endpoints used (all require a personal API key, just like the rest of
``nd.nexus_api``)::

    GET /v1/games/{domain}/collections.json
    GET /v1/games/{domain}/collections/{slug}/revisions/{n}.json

Usage::

    python -m nd.training.collections_scraper \
        --game-domain skyrimspecialedition \
        --out data/collections_pairs.jsonl

Outputs the same JSONL schema as ``wabbajack_scraper`` so the downstream
dataset builder can ingest either source.
"""
from __future__ import annotations

import argparse
import json
import sys
import time
from pathlib import Path
from typing import Iterable, Iterator

from .. import config, nexus_api


def _api_get(path: str) -> dict | list:
    # Reuse nexus_api's authenticated request layer so we benefit from
    # rate-limit handling and the configured API key. `_request` prepends
    # the `.../v1/` base, so the endpoint must NOT start with a slash.
    return nexus_api._request(path.lstrip("/"))  # type: ignore[attr-defined]


def list_collections(game_domain: str) -> list[dict]:
    """Return summary records for every public collection on a game."""
    data = _api_get(f"/games/{game_domain}/collections.json")
    if isinstance(data, dict):
        # Some shapes wrap the array in {"collections": [...]}.
        for key in ("collections", "data", "items"):
            if isinstance(data.get(key), list):
                return data[key]
        return []
    return data if isinstance(data, list) else []


def fetch_revision(game_domain: str, slug: str, revision: int) -> dict:
    return _api_get(f"/games/{game_domain}/collections/{slug}/revisions/{revision}.json")  # type: ignore[return-value]


def iter_revision_pairs(revision: dict, source_tag: str) -> Iterator[dict]:
    """Yield Nexus-archive triples from a revision payload."""
    mods = revision.get("modFiles") or revision.get("mod_files") or revision.get("files") or []
    for m in mods:
        # The schema has shifted across API versions; support the common keys.
        mod_id = m.get("modId") or m.get("mod_id") or (m.get("mod") or {}).get("modId")
        file_id = m.get("fileId") or m.get("file_id") or (m.get("file") or {}).get("fileId")
        name = (
            m.get("name")
            or (m.get("mod") or {}).get("name")
            or (m.get("file") or {}).get("name")
        )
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
    sleep_s: float = 0.5,
    limit: int | None = None,
) -> int:
    if not config.api_key():
        print("error: NEXUS_API_KEY not set (settings.json or env).", file=sys.stderr)
        return 0

    collections = list_collections(game_domain)
    if limit:
        collections = collections[:limit]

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
        for c in collections:
            slug = c.get("slug") or c.get("Slug") or c.get("name")
            latest = (
                c.get("currentRevision")
                or c.get("latestPublishedRevision")
                or c.get("revisions", [{}])[-1]
            )
            rev_num = None
            if isinstance(latest, dict):
                rev_num = latest.get("revisionNumber") or latest.get("revision")
            elif isinstance(latest, int):
                rev_num = latest
            if not (slug and rev_num):
                continue
            tag = f"collection:{slug}@{rev_num}"
            try:
                rev = fetch_revision(game_domain, slug, int(rev_num))
            except Exception as exc:
                print(f"  error fetching {tag}: {exc}", file=sys.stderr)
                continue
            count = 0
            for rec in iter_revision_pairs(rev, tag):
                key = (rec["source"], rec["mod_id"], rec["file_id"])
                if key in seen:
                    continue
                seen.add(key)
                out_fh.write(json.dumps(rec, ensure_ascii=False) + "\n")
                count += 1
            written += count
            print(f"  {tag}: +{count} pairs", file=sys.stderr)
            time.sleep(sleep_s)
    return written


def main(argv: Iterable[str] | None = None) -> int:
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--game-domain", default="skyrimspecialedition")
    p.add_argument("--out", type=Path, required=True)
    p.add_argument("--sleep", type=float, default=0.5)
    p.add_argument("--limit", type=int, default=None)
    args = p.parse_args(argv)
    n = scrape(
        game_domain=args.game_domain,
        out_path=args.out,
        sleep_s=args.sleep,
        limit=args.limit,
    )
    print(f"Wrote {n} new pairs to {args.out}")
    return 0


if __name__ == "__main__":  # pragma: no cover
    raise SystemExit(main())
