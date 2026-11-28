"""Read/write helpers for state, cache, decisions."""
import json
import configparser
import re
import time
from pathlib import Path

from . import config


def _read_json(path: Path, default):
    """A truncated or hand-edited file falls back to its default, not a crash."""
    try:
        data = json.loads(path.read_text("utf-8"))
    except (OSError, ValueError):
        return default
    return data if isinstance(data, type(default)) else default


# ----- run state -----------------------------------------------------------
def load_state():
    return _read_json(config.STATE_FILE, {"completed": [], "failed": [], "skipped": []})

def save_state(s):
    config.STATE_FILE.write_text(json.dumps(s, indent=2), "utf-8")


# ----- name → id cache (resolved names) -----------------------------------
def load_name_cache():
    return _read_json(config.NAME_CACHE, {})

def save_name_cache(c):
    config.NAME_CACHE.write_text(json.dumps(c, indent=2), "utf-8")


# ----- user disambiguation decisions --------------------------------------
def load_decisions():
    return _read_json(config.DECISIONS, {})          # {normalized_name: mod_id}

def save_decisions(d):
    config.DECISIONS.write_text(json.dumps(d, indent=2), "utf-8")

def remember_decision(name: str, mod_id: int):
    d = load_decisions()
    d[name.lower().strip()] = mod_id
    save_decisions(d)


# ----- where a list line belongs in MO2 -------------------------------------
def load_placements():
    return _read_json(config.PLACEMENTS, {})   # {"mod:file": {section, after, order, line, file_name}}

def remember_placements(entries: list):
    """Record, per resolved list line, the section its header named and its
    place in the list, so the installer can put the mod where the list did.
    A line for a mod's main file is keyed with file id 0."""
    placed = load_placements()
    sections, written = [], set()
    for entry in sorted(entries, key=lambda e: e.order):
        section = entry.separator.removesuffix("_separator")
        if section == "Unsorted":
            section = ""
        if section and section not in sections:
            sections.append(section)
        before = sections[sections.index(section) - 1] if section and sections.index(section) else ""
        if entry.mod_id:
            # A line resolves to one thing: forget what it resolved to before.
            # (Lines that differ only by a trailing "by Author ..." share a name
            # and each name its own file, so keep what this call just wrote.)
            for key in [k for k, v in placed.items() if v.get("line") == entry.name and k not in written]:
                del placed[key]
            written.add(f"{entry.mod_id}:{entry.file_id or 0}")
            placed[f"{entry.mod_id}:{entry.file_id or 0}"] = {
                "section": section, "after": before, "order": entry.order,
                "line": entry.name, "file_name": entry.file_name if entry.file_id else ""}
    config.PLACEMENTS.write_text(json.dumps(placed, indent=2), "utf-8")

def placement(mod_id: int, file_id: int, category: int = 0) -> dict:
    """The placement of a downloaded archive, {} when the list never named it."""
    placed = load_placements()
    exact = placed.get(f"{mod_id}:{file_id}")
    if exact or category in _EXTRA_CATEGORIES:
        return exact or {}
    return placed.get(f"{mod_id}:0") or {}


# ----- LTR training flywheel ----------------------------------------------
def log_training_example(query: str, chosen_mod_id: int, candidates: list,
                         author: str | None = None, kind: str = "confirmed"):
    """Append one ranking group to the training log.

    `candidates` is the full slate of mod IDs that was shown for `query`;
    `chosen_mod_id` is the correct one. `kind` is "confirmed" (human-verified,
    gold) or "auto" (high-confidence auto-pick, weaker label). Best-effort:
    never raises into the caller.
    """
    try:
        cand_ids = [int(c) for c in candidates if c]
        if not cand_ids or not chosen_mod_id:
            return
        rec = {
            "query": query,
            "chosen_mod_id": int(chosen_mod_id),
            "candidates": cand_ids,
            "author": author,
            "kind": kind,
            "ts": int(time.time()),
        }
        with open(config.TRAINING_LOG, "a", encoding="utf-8") as fh:
            fh.write(json.dumps(rec, ensure_ascii=False) + "\n")
    except Exception:
        pass


def load_training_log() -> list:
    if not config.TRAINING_LOG.exists():
        return []
    out = []
    for line in config.TRAINING_LOG.read_text("utf-8").splitlines():
        line = line.strip()
        if not line:
            continue
        try:
            out.append(json.loads(line))
        except Exception:
            continue
    return out


# ----- inspection helpers --------------------------------------------------
def _read_ini(metadata, path: Path):
    """Read an MO2 ini that MO2 may be rewriting this instant (it refreshes
    every mod after a tool closes): a locked file is retried, not taken to
    mean "this mod is not installed"."""
    for attempt in range(4):
        try:
            with open(path, encoding="utf-8-sig") as f:
                metadata.read_file(f)
            return
        except (FileNotFoundError, NotADirectoryError):
            return
        except OSError:
            if attempt == 3:
                raise
            time.sleep(0.5)


def existing_mods():
    if not config.mods_dir().exists():
        return set()
    return {d.name.lower() for d in config.mods_dir().iterdir() if d.is_dir()}


def installed_mod_ids():
    """MO2 metadata identifies installed mods even when folders were renamed."""
    if not config.mods_dir().exists():
        return set()
    found = set()
    for folder in config.mods_dir().iterdir():
        if not folder.is_dir():
            continue
        metadata = configparser.ConfigParser(interpolation=None, strict=False)
        try:
            _read_ini(metadata, folder / "meta.ini")
            mid = metadata.getint("General", "modid", fallback=0)
            if mid > 0:
                found.add(mid)
        except (configparser.Error, ValueError, OSError):
            continue
    return found

def installed_file_ids():
    """(mod_id, file_id) pairs MO2 recorded as installed, from each mod's [installedFiles]."""
    if not config.mods_dir().exists():
        return set()
    found = set()
    for folder in config.mods_dir().iterdir():
        metadata = configparser.ConfigParser(interpolation=None, strict=False)
        try:
            _read_ini(metadata, folder / "meta.ini")
            files = dict(metadata["installedFiles"]) if metadata.has_section("installedFiles") else {}
        except (configparser.Error, ValueError, OSError):
            continue
        for key, value in files.items():
            index, _, field = key.rpartition("\\")
            if field == "fileid":
                try:
                    found.add((int(files.get(index + "\\modid", 0)), int(value)))
                except ValueError:
                    continue
    return found


def installed_archive_names():
    """Casefolded archive basenames MO2 recorded as the source of an installed mod."""
    if not config.mods_dir().exists():
        return set()
    found = set()
    for folder in config.mods_dir().iterdir():
        metadata = configparser.ConfigParser(interpolation=None, strict=False)
        try:
            _read_ini(metadata, folder / "meta.ini")
            source = metadata.get("General", "installationFile", fallback="")
        except (configparser.Error, ValueError, OSError):
            continue
        if source:
            found.add(source.replace("\\", "/").rsplit("/", 1)[-1].casefold())
    return found


def existing_downloads():
    if not config.downloads_dir().exists():
        return set()
    return {f.name for f in config.downloads_dir().iterdir()
            if f.is_file() and f.suffix.lower() in {".zip", ".7z", ".rar"}
            and f.stat().st_size > 0}

# Nexus archive names: "Name-12604-5-2-1615000000.7z" (classic) and
# "Name 12604 5.2 2026-09-21T02-41Z AbCdEf.zip" (current uploads).
_ARCHIVE_ID_RE = re.compile(r"-(\d+)-|\s(\d+)\s\S+\s\d{4}-\d{2}-\d{2}T")
_meta_cache: dict = {}                   # .meta path -> (mtime_ns, (modID, fileID, fileCategory))
# MO2's fileCategory for files that are extras of a mod rather than the mod itself.
_EXTRA_CATEGORIES = {3, 5, 7}            # optional, miscellaneous, archived


def split_archive_name(filename: str):
    """(title, mod_id) guessed from a Nexus archive filename; mod_id 0 if absent."""
    match = _ARCHIVE_ID_RE.search(filename)
    if not match:
        return Path(filename).stem, 0
    return filename[:match.start()], int(match[1] or match[2])


def _meta(archive: Path) -> tuple:
    """(modID, fileID, fileCategory) from MO2's sidecar; zeros where unknown."""
    meta = Path(str(archive) + ".meta")
    try:
        stamp = meta.stat().st_mtime_ns
    except OSError:
        return 0, 0, 0
    cached = _meta_cache.get(meta)
    if cached and cached[0] == stamp:
        return cached[1]
    parsed = configparser.ConfigParser(interpolation=None, strict=False)
    try:
        parsed.read(meta, encoding="utf-8-sig")
    except (configparser.Error, OSError):
        pass
    ids = []
    for key in ("modID", "fileID", "fileCategory"):
        try:
            ids.append(max(parsed.getint("General", key, fallback=0), 0))
        except (configparser.Error, ValueError):
            ids.append(0)
    _meta_cache[meta] = (stamp, tuple(ids))
    return tuple(ids)


def _meta_mod_id(archive: Path) -> int:
    return _meta(archive)[0]


def archive_is_mod(filename: str, mod_id: int) -> bool:
    """MO2's sidecar is authoritative; the filename is the fallback."""
    known = _meta_mod_id(config.downloads_dir() / filename)
    if known > 0:
        return known == int(mod_id)
    return bool(re.search(rf"-{int(mod_id)}-|\s{int(mod_id)}\s", filename))


def already_downloaded(mod_id: int, file_id: int | None = None, file_name: str = ""):
    """The archive already in Downloads for this mod, or None.

    Without `file_id` this asks for the mod itself: an archive MO2 recorded as
    an optional, miscellaneous or archived file does not count, or a downloaded patch
    would hide that the main file is missing. With `file_id` it asks for that
    exact file, by MO2's record or, failing that, Nexus's own `file_name`.
    """
    for f in existing_downloads():
        named = bool(file_id and file_name) and f.casefold() == file_name.casefold()
        if not named and not archive_is_mod(f, mod_id):
            continue
        _, known_file, category = _meta(config.downloads_dir() / f)
        if not file_id:
            if category not in _EXTRA_CATEGORIES:
                return f
        elif named or known_file == int(file_id):
            return f
    return None

def is_duplicate(name: str, existing: set):
    n = name.lower()
    if n in existing:
        return True
    stripped = re.sub(r'\s*[-]\s*(sse|se|ae|ng|patch|fix|addon|update|reinstall.*)?$', '', n, flags=re.I).strip()
    for e in existing:
        es = re.sub(r'\s*[-]\s*(sse|se|ae|ng|patch|fix|addon|update|reinstall.*)?$', '', e, flags=re.I).strip()
        if stripped == es and stripped:
            return True
    return False
