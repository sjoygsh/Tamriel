"""Requirements check before downloading.

Every mod's Nexus page lists what it needs. During the modlist build those
lists were read by hand, and the misses cost reinstalls: an outfit's UBE
conversion needs the original outfit, Alenta's preset names nine mods, a
plugin needed a master its page did not mention at all (that last case is the
Tools tab's masters check). This module turns the page lists into queue
entries: a Nexus requirement that is neither installed nor in the list is
downloaded just before the mod that needs it and installed in its section.

Optional requirements (the author's notes say "recommended", "optional", "if
you use …") are reported, not queued. Off-site requirements (LoversLab,
Patreon, an author's site) cannot be fetched here and are reported with their
link.
"""
from __future__ import annotations

import re
from dataclasses import replace

from .parser import ParsedEntry

_OPTIONAL = re.compile(
    r"\b(optional|recommend\w*|not required|not needed|only (?:if|for|needed)|if you (?:use|want|have)"
    r"|for (?:the )?\w+ (?:version|users)|combo|suggested|compatib\w*|alternative)\b", re.I)


def is_optional(notes: str) -> bool:
    return bool(_OPTIONAL.search(notes or ""))


def plan(entries: list, reqs: dict, installed_ids: set, mode: str = "add") -> tuple[list, list]:
    """Return ``(entries, notes)``.

    ``entries``: the list with required mods inserted before the first entry
    that needs them (same section, same list position), when ``mode`` is
    "add". ``notes``: ``(tag, message)`` lines for the log.
    """
    listed = {e.mod_id for e in entries if e.mod_id}
    added: dict[int, ParsedEntry] = {}
    notes: list = []
    reported: set = set()
    out: list = []
    for entry in entries:
        for req in reqs.get(entry.mod_id, []) if entry.mod_id else []:
            rid, name = req.get("mod_id") or 0, req.get("name") or "a requirement"
            if req.get("dlc"):
                continue
            key = (rid, name)
            if req.get("external") or not rid:
                if key not in reported:
                    reported.add(key)
                    where = f" ({req['url']})" if req.get("url") else ""
                    notes.append(("warn", f"{entry.name} needs {name}{where}, which is not on Nexus: get it by hand."))
                continue
            if rid in installed_ids or rid in listed or rid in added:
                continue
            if is_optional(req.get("notes", "")):
                if key not in reported:
                    reported.add(key)
                    notes.append(("info", f"Optional for {entry.name}: {name} (mod {rid}) — {req['notes'].strip()}"))
                continue
            if mode != "add":
                if key not in reported:
                    reported.add(key)
                    notes.append(("warn", f"{entry.name} requires {name} (mod {rid}), which is not installed or listed."))
                continue
            new = ParsedEntry(mod_id=rid, name=name, separator=entry.separator, author=None,
                              order=entry.order)
            added[rid] = new
            out.append(new)
            notes.append(("info", f"Added {name} (mod {rid}): required by {entry.name}."))
        out.append(entry)
    return out, notes


def with_requirements(entries: list, fetch, installed_ids: set, mode: str = "add") -> tuple[list, list]:
    """Fetch requirements (``fetch(mod_ids) -> {id: [...]}``) and plan, following
    requirements of requirements a few levels deep."""
    reqs: dict = {}
    current = entries
    notes: list = []
    for _ in range(3):
        missing = sorted({e.mod_id for e in current if e.mod_id} - set(reqs))
        if missing:
            reqs.update(fetch(missing) or {})
        updated, notes = plan(current, reqs, installed_ids, mode)
        if len(updated) == len(current):
            return updated, notes
        current = updated
    return current, notes


def mark_file(entry: ParsedEntry, file_id: int, file_name: str) -> ParsedEntry:
    return replace(entry, file_id=file_id, file_name=file_name)
