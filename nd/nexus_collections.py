"""Nexus Collections as list lines.

A collection page cannot be downloaded like a mod, but the GraphQL API lists a
revision's exact files (``collectionRevision(slug, domainName).modFiles``).
Each becomes a ``Mod Name | <mod link with file_id>`` line, which pins that
exact file, under a section header named after the collection. Optional files
are left out unless asked for.

Accepted links: ``nexusmods.com/games/<game>/collections/<slug>`` and the older
``nexusmods.com/<game>/collections/<slug>``, optionally ``/revisions/<n>``.
"""
from __future__ import annotations

import re
from typing import Optional

from . import config, nexus_api

_LINK = re.compile(r"nexusmods\.com/(?:games/)?([\w-]+)/collections/([a-z0-9]+)(?:/revisions/(\d+))?", re.I)

_Q = """query($slug: String!, $domain: String!, $rev: Int) {
  collectionRevision(slug: $slug, domainName: $domain, revision: $rev, viewAdultContent: true) {
    revisionNumber collection { name }
    modFiles { optional fileId file { name modId mod { name } } }
  }
}"""


def parse_link(text: str) -> Optional[tuple]:
    m = _LINK.search(text or "")
    if not m:
        return None
    return m.group(1).lower(), m.group(2).lower(), int(m.group(3)) if m.group(3) else None


def fetch(domain: str, slug: str, revision: Optional[int] = None) -> dict:
    data = nexus_api.graphql(_Q, {"slug": slug, "domain": domain, "rev": revision})
    rev = (data or {}).get("collectionRevision")
    if not rev:
        raise ValueError(f"Collection {slug} was not found (or is hidden)")
    return rev


def lines_for(rev: dict, domain: str, optional: bool = False) -> list:
    name = (rev.get("collection") or {}).get("name") or "Collection"
    out = [f"# --- {name} ---"]
    for mf in rev.get("modFiles") or []:
        if mf.get("optional") and not optional:
            continue
        f = mf.get("file") or {}
        mod_id = f.get("modId")
        if not mod_id:
            continue
        mod_name = ((f.get("mod") or {}).get("name") or f.get("name") or f"Mod {mod_id}").replace("|", "/")
        out.append(f"{mod_name} | https://www.nexusmods.com/{domain}/mods/{mod_id}?tab=files&file_id={mf['fileId']}")
    return out


def expand_text(text: str, optional: bool = False, _fetch=None) -> tuple[str, list]:
    """Replace every collection link line in a list with the collection's files.
    Returns (new text, notes)."""
    get = _fetch or fetch
    out, notes = [], []
    for line in (text or "").splitlines():
        link = parse_link(line)
        if not link or "/mods/" in line:
            out.append(line)
            continue
        domain, slug, revision = link
        if domain != config.game_domain():
            out.append(line)
            notes.append(("warn", f"Collection {slug} is for {domain}, not {config.game_domain()}; left as is."))
            continue
        try:
            rev = get(domain, slug, revision)
        except ValueError as exc:
            out.append(line)
            notes.append(("fail", str(exc)))
            continue
        lines = lines_for(rev, domain, optional)
        out += lines
        skipped = sum(1 for m in rev.get("modFiles") or [] if m.get("optional")) if not optional else 0
        notes.append(("info", f"Collection {lines[0][6:-4]} (revision {rev.get('revisionNumber')}): "
                              f"{len(lines) - 1} files" + (f", {skipped} optional left out" if skipped else "")))
    return "\n".join(out), notes
