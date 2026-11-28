"""MO2 profile maintenance learned while building a 1,600-mod list.

Every function here reads or edits the MO2 instance the configured profile
belongs to (``modlist_path``). Edits keep a ``.nexus-auto-dl-<ns>.bak`` copy
(``installer._replace``) and refuse to run while MO2 is open, because MO2
rewrites its profile files on exit and would undo them.

- ``check_masters``: active plugins whose masters are missing or load later.
  Creation Club plugins listed in ``Skyrim.ccc`` and the base game masters load
  implicitly and are not reported (they were false positives by hand).
- ``master_search_terms``: words to search Nexus with for a missing master
  ("heels sound.esm" came from a mod the outfit's page never listed).
- ``place_before``: put plugins just before an anchor plugin, e.g. ahead of the
  generated patches that must stay last.
- ``backup_profile`` / ``clean_downloads`` / ``prunable_mods`` / ``prune``.
  Pruning never touches a folder an MO2 executable runs from (deleting the
  folder VRAMr and Nemesis lived in broke those tools), nor the LOD-generation
  resources that are kept disabled until DynDOLOD/xLODGen run.
"""
from __future__ import annotations

import configparser
import re
import shutil
import time
from pathlib import Path

from . import config, installer

BASE_MASTERS = ("skyrim.esm", "update.esm", "dawnguard.esm", "hearthfires.esm", "dragonborn.esm")
# Kept even when disabled: switched on only for a LOD-generation run.
LOD_RESOURCES = re.compile(r"dyndolod|xlodgen|texgen|lodgen", re.I)
PROFILE_FILES = ("modlist.txt", "plugins.txt", "loadorder.txt")


def _profile() -> Path:
    return Path(config.settings.get("modlist_path", "")).parent


def _instance() -> Path:
    return _profile().parents[1]


def _lines(path: Path) -> tuple[list, bytes]:
    original = path.read_bytes()
    return [l.strip() for l in original.decode("utf-8-sig").splitlines() if l.strip()], original


def _write(path: Path, original: bytes, lines: list) -> bool:
    """Write without a BOM, keeping the file's own line endings."""
    newline = "\r\n" if b"\r\n" in original else "\n"
    updated = (newline.join(lines) + newline).encode("utf-8")
    if updated == original:
        return False
    installer._replace(path, original, updated)
    return True


def _refuse_if_mo2_running():
    if installer._mo2_running():
        raise ValueError("Close MO2 first: it rewrites the profile when it exits")


# Masters --------------------------------------------------------------------
def implicit_plugins() -> set:
    """Plugins the game loads without plugins.txt: base masters + Skyrim.ccc."""
    names = set(BASE_MASTERS)
    data = installer._game_data()
    if data:
        try:
            ccc = (data.parent / "Skyrim.ccc").read_text("utf-8", errors="replace")
            names |= {l.strip().casefold() for l in ccc.splitlines() if l.strip()}
        except OSError:
            pass
    return names


def active_plugins() -> list:
    """Active plugins in load order (loadorder.txt order, plugins.txt activity)."""
    prof = _profile()
    try:
        active = {l[1:].casefold() for l in _lines(prof / "plugins.txt")[0] if l.startswith("*")}
    except OSError:
        return []
    try:
        order = [l for l in _lines(prof / "loadorder.txt")[0] if not l.startswith("#")]
    except OSError:
        order = [l.lstrip("*") for l in _lines(prof / "plugins.txt")[0] if not l.startswith("#")]
    return [name for name in order if name.casefold() in active]


def check_masters() -> list:
    """[{plugin, master, problem: "missing" | "loads after"}] for active plugins."""
    files = installer._plugin_files()
    implicit = implicit_plugins()
    order = active_plugins()
    position = {name.casefold(): i for i, name in enumerate(order)}
    problems = []
    for i, name in enumerate(order):
        path = files.get(name.casefold())
        if not path:
            problems.append({"plugin": name, "master": name, "problem": "file not found"})
            continue
        for master in installer.plugin_masters(path):
            key = master.casefold()
            if key in implicit:
                continue
            if key not in position:
                problems.append({"plugin": name, "master": master,
                                 "problem": "missing" if key not in files else "not active"})
            elif position[key] > i:
                problems.append({"plugin": name, "master": master, "problem": "loads after"})
    return problems


def master_search_terms(master: str) -> str:
    """Nexus search words for a master file name: "[QH]JYQW_Heels.esm" -> "JYQW Heels"."""
    stem = re.sub(r"\.(esm|esp|esl)$", "", master, flags=re.I)
    stem = re.sub(r"\[[^\]]*\]|\([^)]*\)", " ", stem)
    stem = re.sub(r"(?<=[a-z])(?=[A-Z])", " ", stem)
    return re.sub(r"[_\-.\s]+", " ", stem).strip()


def place_before(plugins: list, anchor: str) -> list:
    """Move ``plugins`` (in the given order) to just before ``anchor`` in
    plugins.txt and loadorder.txt; plugins missing from a file are added
    (active in plugins.txt). Returns the files changed."""
    _refuse_if_mo2_running()
    changed = []
    for filename, mark in (("plugins.txt", "*"), ("loadorder.txt", "")):
        path = _profile() / filename
        if not path.is_file():
            continue
        lines, original = _lines(path)
        wanted = {p.casefold() for p in plugins}
        kept = [l for l in lines if l.lstrip("*").casefold() not in wanted]
        old = {l.lstrip("*").casefold(): l for l in lines}
        at = next((i for i, l in enumerate(kept) if l.lstrip("*").casefold() == anchor.casefold()), len(kept))
        # An existing line keeps its own activity mark; a new one is active.
        block = [old.get(p.casefold(), mark + p) for p in plugins]
        if _write(path, original, kept[:at] + block + kept[at:]):
            changed.append(filename)
    return changed


# Backups and cleanup ---------------------------------------------------------
def backup_profile(tag: str) -> list:
    """Copy modlist/plugins/loadorder to ``<file>.pre-<tag>`` beside them."""
    tag = re.sub(r"[^\w.-]+", "-", tag).strip("-") or "backup"
    made = []
    for name in PROFILE_FILES:
        src = _profile() / name
        if src.is_file():
            dst = src.with_name(f"{name}.pre-{tag}")
            shutil.copy2(src, dst)
            made.append(dst.name)
    return made


def clean_downloads(dry_run: bool = False) -> dict:
    """Delete downloaded archives that are installed (and their .meta).

    Only archives the Install tab reports as installed are touched; anything
    not installed (tools, held or manual archives) stays.
    """
    removed, freed = [], 0
    for row in installer.preview():
        if not str(row.get("status", "")).startswith("installed"):
            continue
        path = config.downloads_dir() / row["archive"]
        try:
            size = path.stat().st_size
        except OSError:
            continue
        if not dry_run:
            path.unlink()
            Path(str(path) + ".meta").unlink(missing_ok=True)
        removed.append(row["archive"])
        freed += size
    return {"archives": removed, "bytes": freed, "dry_run": dry_run}


def executable_folders() -> set:
    """Mod folders (casefolded names) that an MO2 executable runs from."""
    ini = configparser.ConfigParser(interpolation=None, strict=False)
    try:
        ini.read(_instance() / "ModOrganizer.ini", encoding="utf-8-sig")
        section = ini["customExecutables"]
    except (OSError, KeyError, configparser.Error):
        return set()
    mods = str(config.mods_dir()).replace("/", "\\").casefold().rstrip("\\") + "\\"
    used = set()
    for key, value in section.items():
        if not key.endswith(("binary", "workingdirectory")):
            continue
        from .skyrim import qs_unescape
        path = qs_unescape(value).replace("/", "\\").casefold()
        if path.startswith(mods):
            used.add(path[len(mods):].split("\\", 1)[0])
    return used


def _size(path: Path) -> int:
    return sum(p.stat().st_size for p in path.rglob("*") if p.is_file())


def prunable_mods() -> list:
    """Disabled mods that are safe to delete: [{name, bytes, kept: reason|""}]."""
    lines, _ = _lines(_profile() / "modlist.txt")
    tools = executable_folders()
    rows = []
    for line in lines:
        if not line.startswith("-") or line.endswith("_separator"):
            continue
        name = line[1:]
        folder = config.mods_dir() / name
        if not folder.is_dir():
            continue
        reason = ("an MO2 tool runs from it" if name.casefold() in tools else
                  "LOD generation resource" if LOD_RESOURCES.search(name) else "")
        rows.append({"name": name, "bytes": _size(folder), "kept": reason})
    # Staging leftovers of older versions of this app.
    for folder in config.mods_dir().glob(".nexus-auto-dl-*"):
        if folder.is_dir():
            rows.append({"name": folder.name, "bytes": _size(folder), "kept": ""})
    return rows


def prune(names: list) -> dict:
    """Delete the named disabled mods (never kept ones) and drop their lines."""
    _refuse_if_mo2_running()
    allowed = {r["name"] for r in prunable_mods() if not r["kept"]}
    gone = [n for n in names if n in allowed]
    path = _profile() / "modlist.txt"
    lines, original = _lines(path)
    for name in gone:
        shutil.rmtree(config.mods_dir() / name)
    _write(path, original, [l for l in lines if not (l.startswith("-") and l[1:] in gone)])
    return {"deleted": gone, "refused": [n for n in names if n not in allowed]}


# Scripts in archives replaced by loose copies --------------------------------
def _loaded_archives(mod: Path, active: set) -> list:
    """BSAs of a mod that the game loads: named after one of its active plugins."""
    stems = {Path(p).stem.casefold() for p in active}
    out = []
    try:
        for bsa_file in mod.glob("*.bsa"):
            stem = bsa_file.stem.casefold()
            if stem in stems or any(stem.startswith(s + " - ") for s in stems):
                out.append(bsa_file)
    except OSError:
        pass
    return out


def script_shadowing() -> list:
    """Mods whose archived scripts are replaced by loose copies from mods
    *below* them in MO2 — the order says the archive should win, but loose
    files always do. [{mod, archive, scripts, by}]"""
    from . import bsa, skyrim
    mods = skyrim._enabled_mods()                       # highest priority first
    active = set(active_plugins())
    loose: dict = {}
    for rank, mod in enumerate(mods):
        scripts = mod / "scripts"
        try:
            for entry in scripts.iterdir():
                if entry.suffix.casefold() == ".pex":
                    loose.setdefault(entry.name.casefold(), []).append(rank)
        except OSError:
            continue
    report = []
    for rank, mod in enumerate(mods):
        for archive in _loaded_archives(mod, active):
            try:
                names = [n for n in bsa.list_files(archive) if n.casefold().startswith("scripts\\")]
            except (OSError, ValueError):
                continue
            hit, by = [], set()
            for name in names:
                ranks = loose.get(name.split("\\")[-1].casefold(), [])
                # The loose copy the game gets is the highest-priority one; it
                # only betrays the order when it comes from below this mod.
                if ranks and min(ranks) > rank:
                    hit.append(name.split("\\")[-1])
                    by.add(mods[min(ranks)].name)
            if hit:
                report.append({"mod": mod.name, "archive": archive.name, "scripts": sorted(hit),
                               "by": sorted(by)})
    return report


def unshadow(mod_name: str) -> dict:
    """Copy every script of the mod's loaded archives into a new mod placed
    directly above it, so MO2's order decides again (the Sacrosanct fix)."""
    from . import bsa
    _refuse_if_mo2_running()
    mod = config.mods_dir() / mod_name
    archives = _loaded_archives(mod, set(active_plugins()))
    if not archives:
        raise ValueError(f"{mod_name} has no archive the game loads")
    new_name = f"{mod_name} - Loose Scripts"
    target = config.mods_dir() / new_name
    target.mkdir(exist_ok=True)
    done = []
    for archive in archives:
        done += bsa.extract(archive, lambda rel: rel.casefold().startswith("scripts\\"), target)
    (target / "meta.ini").write_text(
        f"[General]\nmodid=0\nversion=1.0\ncomments=Nexus Auto-dl: scripts of {mod_name}'s archive, loose so mod order decides\n",
        "utf-8")
    path = _profile() / "modlist.txt"
    lines, original = _lines(path)
    lines = [l for l in lines if l[1:] != new_name]
    at = next((i for i, l in enumerate(lines) if l[1:] == mod_name), 0)
    lines.insert(at, f"+{new_name}")                   # modlist.txt runs high -> low
    _write(path, original, lines)
    return {"mod": new_name, "scripts": len(done)}
