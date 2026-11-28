"""Preview and install archives into MO2 without overwriting mods.

Simple archives and FOMOD installers (answered by `fomod.plan`) are handled;
scripted FOMODs, root-game installers and ambiguous layouts require MO2's
native UI. Extraction happens in a private staging directory; profile changes
are backed up. A mod goes under the separator its list header named.
"""
from __future__ import annotations

import configparser
import json
import os
import re
import shutil
import stat
import subprocess
import tempfile
import time
import zipfile
from pathlib import Path, PureWindowsPath

from . import config, fomod, persistence

_DATA_DIRS = {"meshes", "textures", "scripts", "interface", "sound", "music",
              "seq", "strings", "video", "shaders", "skse", "grass", "lodsettings",
              "calientetools", "netscriptframework", "nemesis_engine", "tools",
              "dyndolod", "source", "mcm", "lightplacer", "pbrnifpatcher", "pbrtexturesets",
              "particlelights", "platform", "facegen", "dialogueviews", "edit scripts"}
_DATA_EXTS = {".esp", ".esm", ".esl", ".bsa", ".bs2", ".ini"}
_README_EXTS = {".txt", ".md", ".pdf", ".html"}
# Loose files at an archive's root that are not game data but do not make the
# layout ambiguous either (screenshots, an author's info .json, shortcuts).
_HARMLESS_ROOT_EXTS = _README_EXTS | {".json", ".jpg", ".jpeg", ".png", ".gif", ".webp", ".url"}
_DOC_DIRS = {"fomod", "docs", "documentation", "readme"}
_DOC_EXTS = _README_EXTS | {".jpg", ".jpeg", ".png", ".gif", ".xml"}
# Child processes of a windowed app get a console window each unless told not
# to; scanning Downloads would flash one per archive.
_NO_WINDOW = 0x08000000 if os.name == "nt" else 0
_PLUGIN_EXTS = (".esm", ".esl", ".esp")
# Status of an archive whose FOMOD questions this app answers itself.
_FOMOD = "ready: FOMOD, options chosen automatically"
_RESERVED = {"CON", "PRN", "AUX", "NUL", *(f"COM{i}" for i in range(1, 10)),
             *(f"LPT{i}" for i in range(1, 10))}


def _safe_parts(name: str) -> tuple[str, ...]:
    path = PureWindowsPath(name)
    if path.is_absolute() or path.drive or path.root:
        raise ValueError("Archive contains an absolute path")
    parts = tuple(name.replace("\\", "/").rstrip("/").split("/"))
    if not parts or any(p in {"", ".", ".."} or re.search(r'[<>:"|?*\x00-\x1f]', p)
                        or p.endswith((".", " ")) or p.split('.')[0].upper() in _RESERVED
                        for p in parts):
        raise ValueError("Archive contains an unsafe Windows path")
    return parts


def _sevenzip() -> str:
    override = config.settings.get("sevenzip_path")
    if override:
        return str(override)
    for folder in (os.environ.get("ProgramFiles", r"C:\Program Files"),
                   os.environ.get("ProgramFiles(x86)", r"C:\Program Files (x86)")):
        candidate = Path(folder) / "7-Zip" / "7z.exe"
        if candidate.is_file():
            return str(candidate)
    tool = shutil.which("7z") or shutil.which("7zz")
    if not tool:
        raise ValueError("Install 7-Zip or set its executable path in Settings")
    return tool


def _members(archive: Path) -> list[tuple[str, ...]]:
    if archive.suffix.lower() == ".zip":
        with zipfile.ZipFile(archive) as z:
            result = []
            seen = set()
            total = 0
            for member in z.infolist():
                parts = _safe_parts(member.filename)
                mode = member.external_attr >> 16
                if stat.S_ISLNK(mode):
                    raise ValueError("Archive contains a symbolic link")
                key = "/".join(parts).casefold()
                if key in seen:
                    raise ValueError("Archive contains duplicate Windows paths")
                seen.add(key)
                if not member.is_dir():
                    total += member.file_size
                    result.append(parts)
            if total > 50 * 1024**3:
                raise ValueError("Archive expands beyond the 50 GB installation limit")
            return result
    # -sccUTF-8 keeps non-ASCII member names decodable on any console code page.
    proc = subprocess.run([_sevenzip(), "l", "-slt", "-ba", "-sccUTF-8", str(archive)],
                          capture_output=True, text=True, encoding="utf-8", errors="replace",
                          timeout=60, creationflags=_NO_WINDOW)
    if proc.returncode:
        raise ValueError("7-Zip could not inspect this archive")
    result, seen, total = [], set(), 0
    for block in re.split(r"\r?\n\r?\n", proc.stdout):
        fields = dict(line.split(" = ", 1) for line in block.splitlines() if " = " in line)
        if "Path" not in fields:
            continue
        parts = _safe_parts(fields["Path"])
        if fields.get("Symbolic Link") or fields.get("Hard Link") or 'l' in fields.get("Attributes", "").split()[:1]:
            raise ValueError("Archive contains a link")
        key = "/".join(parts).casefold()
        if key in seen:
            raise ValueError("Archive contains duplicate Windows paths")
        seen.add(key)
        if fields.get("Folder") != "+" and not fields.get("Attributes", "").startswith("D"):
            total += int(fields.get("Size", 0))
            result.append(parts)
    if total > 50 * 1024**3:
        raise ValueError("Archive expands beyond the 50 GB installation limit")
    return result


def _layout(members: list[tuple[str, ...]]) -> tuple[str, tuple[str, ...]]:
    if not members:
        return "manual: empty archive", ()
    if any("fomod" in [v.casefold() for v in p[:-1]] and Path(p[-1]).suffix.lower() in {".cs", ".dll", ".exe"} for p in members):
        return "manual: scripted FOMOD requires MO2", ()
    config_xml = min((p for p in members if [v.casefold() for v in p[-2:]] == ["fomod", "moduleconfig.xml"]),
                     key=len, default=None)
    if config_xml:
        return _FOMOD, config_xml[:-2]
    prefix = ()
    current = members
    # Unwrap packaging directories and Data, but preserve genuine Data subdirs.
    # Loose screenshots/readmes beside the one wrapper folder do not stop it.
    while True:
        nested = [p for p in current if len(p) > 1]
        loose = [p for p in current if len(p) == 1]
        if (not nested or len({p[0].casefold() for p in nested}) != 1
                or any(Path(p[0]).suffix.lower() not in _HARMLESS_ROOT_EXTS for p in loose)):
            break
        first = nested[0][0]
        if first.casefold() in _DATA_DIRS:
            break
        prefix += (first,)
        current = [p[1:] for p in nested]
    data = [p for p in current if len(p) > 1 and p[0].casefold() == "data"]
    outside = [p for p in current if p not in data]
    if data and all((len(p) == 1 and Path(p[0]).suffix.lower() in _README_EXTS)
                    or (p[0].casefold() in _DOC_DIRS and Path(p[-1]).suffix.lower() in _DOC_EXTS)
                    for p in outside):
        prefix += (data[0][0],)
        current = [p[1:] for p in data]
    recognized = False
    for p in current:
        if len(p) > 1 and p[0].casefold() in _DATA_DIRS:
            recognized = True
        elif len(p) == 1 and Path(p[0]).suffix.lower() in _DATA_EXTS:
            recognized = True
        elif len(p) == 1 and Path(p[0]).suffix.lower() in _HARMLESS_ROOT_EXTS:
            continue
        elif p[0].casefold() in _DOC_DIRS and Path(p[-1]).suffix.lower() in _DOC_EXTS:
            continue
        else:
            return "manual: root-game files or ambiguous archive layout", prefix
    return ("ready" if recognized else "manual: no recognized game data"), prefix


_layouts: dict = {}                      # (path, size, mtime_ns) -> _layout() result


def _archive_layout(archive: Path) -> tuple[str, tuple[str, ...]]:
    """_layout of an archive, remembered until the file changes: listing a few
    hundred archives through 7-Zip on every visit to the Install tab is slow."""
    info = archive.stat()
    key = (str(archive), info.st_size, info.st_mtime_ns)
    if key not in _layouts:
        _layouts[key] = _layout(_members(archive))
    return _layouts[key]


def _metadata(archive: Path) -> dict:
    meta = configparser.ConfigParser(interpolation=None, strict=False)
    try:
        meta.read(str(archive) + ".meta", encoding="utf-8-sig")
        g = meta["General"]
        mid = g.getint("modID", fallback=0)
        fid = g.getint("fileID", fallback=0)
        name = g.get("modName", "").strip()
        version = g.get("version", "")
        category = g.getint("fileCategory", fallback=0)
    except (configparser.Error, ValueError, KeyError):
        mid = fid = category = 0
        name = version = ""
    title, guessed = persistence.split_archive_name(archive.name)
    placed = persistence.placement(mid or guessed, fid, category)
    return {"mod_id": mid or guessed, "file_id": fid,
            # A list line that named one file of a mod installs under that file's name.
            "name": placed.get("file_name") or name or title, "version": version,
            "section": placed.get("section", ""), "after": placed.get("after", ""),
            "order": placed.get("order")}


def _mod_folder(name: str) -> str:
    name = re.sub(r'[<>:"/\\|?*\x00-\x1f]', "_", name).strip().rstrip(". ")
    if not name or name.split('.')[0].upper() in _RESERVED:
        raise ValueError("Mod has an invalid folder name")
    return name[:180].rstrip(". ")


def inspect_archive(filename: str, installed_archives: set | None = None) -> dict:
    # The bridge accepts a basename only, never an arbitrary extraction source.
    if Path(filename).name != filename or len(_safe_parts(filename)) != 1:
        raise ValueError("Choose an archive from the Downloads folder")
    archive = config.downloads_dir() / filename
    if archive.is_symlink() or not archive.is_file() or archive.suffix.lower() not in {".zip", ".7z", ".rar"}:
        raise ValueError("Archive is missing or unsupported")
    metadata = _metadata(archive)
    status, prefix = _archive_layout(archive)
    name = _mod_folder(metadata["name"])
    mods = config.mods_dir()
    if mods.exists() and any(p.name.casefold() == name.casefold() for p in mods.iterdir()):
        status = "installed: destination already exists"
    # MO2 mod folders are often renamed, so also trust its record of the source.
    if installed_archives is None:
        installed_archives = persistence.installed_archive_names()
    if filename.casefold() in installed_archives:
        status = "installed: this archive is already installed in MO2"
    return {"archive": filename, **metadata, "folder": name, "status": status, "prefix": list(prefix)}


def fomod_choices() -> dict:
    try:
        return json.loads(config.FOMOD_CHOICES.read_text("utf-8"))
    except (OSError, ValueError):
        return {}


def set_fomod_choice(filename: str, prefer: str):
    """Remember FOMOD options for one archive (empty text forgets them)."""
    choices = fomod_choices()
    if prefer.strip():
        choices[filename] = prefer.strip()
    else:
        choices.pop(filename, None)
    config.FOMOD_CHOICES.write_text(json.dumps(choices, indent=2), "utf-8")


def _archive_prefer(filename: str, prefer="") -> str:
    """The archive's own saved options first, then what the call asked for."""
    return ", ".join(p for p in (fomod_choices().get(filename, ""), str(prefer or "")) if p.strip())


def preview() -> list[dict]:
    result = []
    installed = persistence.installed_archive_names()
    choices = fomod_choices()
    for name in sorted(persistence.existing_downloads(), key=str.casefold):
        try:
            row = inspect_archive(name, installed)
        except Exception as exc:
            row = {"archive": name, "name": name, "status": f"error: {exc}"}
        row["choice"] = choices.get(name, "")
        result.append(row)
    return result


def _replace(path: Path, original: bytes, updated: bytes):
    """Swap a profile file for `updated`, keeping a backup of what was there."""
    path.with_name(f"{path.name}.nexus-auto-dl-{time.time_ns()}.bak").write_bytes(original)
    temp = None
    try:
        with tempfile.NamedTemporaryFile(dir=path.parent, prefix=".nexus-auto-dl-", delete=False) as f:
            temp = Path(f.name)
            f.write(updated)
        if path.read_bytes() != original:
            raise ValueError("MO2 profile changed during installation; retry with MO2 closed")
        os.replace(temp, path)
    finally:
        if temp and temp.exists():
            temp.unlink()


def _separator(lines: list, section: str):
    wanted = f"{section}_separator".casefold()
    return next((i for i, line in enumerate(lines) if line[1:].casefold() == wanted), None)


def _block_start(lines: list, index: int) -> int:
    """First line of the section whose separator is at `index`. modlist.txt runs
    from highest priority to lowest, so a section's mods sit above its separator."""
    while index > 0 and not lines[index - 1].endswith("_separator") and not lines[index - 1].startswith("#"):
        index -= 1
    return index


def _profile_update(folder: str, enabled: bool, section: str = "", after: str = ""):
    """Add the mod to the profile: last in its section (so a list installs in
    its own order), or on top when it has none. A section that does not exist
    yet is created right after the section of the list's previous header."""
    path = Path(config.settings.get("modlist_path", ""))
    if not path.is_file():
        raise ValueError("Set the MO2 profile modlist.txt path in Settings")
    original = path.read_bytes()
    text = original.decode("utf-8-sig")
    lines = [line.strip() for line in text.splitlines() if line.strip()]
    if any(line.lstrip("+-").casefold() == folder.casefold() for line in lines):
        return
    top = next((i for i, line in enumerate(lines) if not line.startswith("#")), len(lines))
    at = top
    if section:
        index = _separator(lines, section)
        if index is None:
            anchor = _separator(lines, after) if after else None
            index = top if anchor is None else _block_start(lines, anchor)
            lines.insert(index, f"-{section}_separator")
            separator = config.mods_dir() / f"{section}_separator"
            if not separator.exists():
                separator.mkdir(parents=True)
                (separator / "meta.ini").write_text("[General]\nmodid=0\n", "utf-8")
        at = _block_start(lines, index)
    lines.insert(at, ("+" if enabled else "-") + folder)
    newline = "\r\n" if b"\r\n" in original else "\n"
    _replace(path, original, (newline.join(lines) + newline).encode("utf-8"))


def _game_data():
    """The game's Data folder, from the MO2 instance the profile belongs to."""
    try:
        # <instance>/profiles/<profile>/modlist.txt -> <instance>/ModOrganizer.ini
        modlist = Path(config.settings.get("modlist_path", ""))
        ini = (modlist.parents[2] / "ModOrganizer.ini").read_text("utf-8-sig", errors="replace")
        game = re.search(r"^gamePath=(?:@ByteArray\((.*)\)|(.*))$", ini, re.M)
        return Path((game[1] or game[2]).replace("\\\\", "\\")) / "Data"
    except (OSError, IndexError, TypeError):
        return None


def plugin_masters(path: Path) -> list:
    """The plugins a plugin file names as its masters, from its TES4 header."""
    try:
        with open(path, "rb") as f:
            head = f.read(24)
            if head[:4] != b"TES4":
                return []
            data = f.read(int.from_bytes(head[4:8], "little"))
    except OSError:
        return []
    masters, at = [], 0
    while at + 6 <= len(data):
        kind, size = data[at:at + 4], int.from_bytes(data[at + 4:at + 6], "little")
        if kind == b"MAST":
            masters.append(data[at + 6:at + 6 + size].split(b"\0")[0].decode("cp1252", "replace"))
        at += 6 + size
    return masters


def _plugin_files() -> dict:
    """{plugin name, casefolded: path} over the game's Data and every listed mod."""
    found = {}
    folders = [_game_data()]
    try:
        text = Path(config.settings.get("modlist_path", "")).read_text("utf-8-sig")
    except OSError:
        text = ""
    # Lowest priority first, so a higher mod's copy of a plugin wins.
    folders += [config.mods_dir() / line.strip()[1:] for line in reversed(text.splitlines())
                if line.strip()[:1] in ("+", "-")]
    for folder in folders:
        try:
            for p in folder.iterdir():
                if p.suffix.lower() in _PLUGIN_EXTS:
                    found[p.name.casefold()] = p
        except (OSError, AttributeError):
            continue
    return found


def _masters_first(lines: list, files: dict) -> list:
    """Move every plugin that is listed before one of its masters to just
    after the last of them; the game needs masters loaded first."""
    lines = list(lines)
    needs = {}
    def masters(name):
        if name not in needs:
            needs[name] = [m.casefold() for m in plugin_masters(files[name])] if name in files else []
        return needs[name]
    for _ in range(len(lines) * 2):
        names = [line.lstrip("*").casefold() for line in lines]
        for i, name in enumerate(names):
            last = max((names.index(m) for m in masters(name) if m in names), default=-1)
            if last > i:
                lines.insert(last, lines.pop(i))
                break
        else:
            break
    return lines


def repair_plugin_order() -> list:
    """Apply `_masters_first` to the profile's plugin lists; returns the files changed."""
    profile = Path(config.settings.get("modlist_path", "")).parent
    files, changed = _plugin_files(), []
    for filename in ("plugins.txt", "loadorder.txt"):
        path = profile / filename
        if not path.is_file():
            continue
        original = path.read_bytes()
        lines = [line.strip() for line in original.decode("utf-8-sig").splitlines() if line.strip()]
        newline = "\r\n" if b"\r\n" in original else "\n"
        updated = (newline.join(_masters_first(lines, files)) + newline).encode("utf-8")
        if updated != original:
            _replace(path, original, updated)
            changed.append(filename)
    return changed


def _register_plugins(folder: str) -> list:
    """Activate the plugins of a newly enabled mod. Each goes after the last
    plugin of the mods it overrides, so load order follows mod order."""
    profile = Path(config.settings.get("modlist_path", "")).parent
    mods = config.mods_dir()
    new = sorted((p.name for p in (mods / folder).iterdir() if p.suffix.lower() in _PLUGIN_EXTS),
                 key=lambda n: (_PLUGIN_EXTS.index(Path(n).suffix.lower()), n.casefold()))
    if not new:
        return []
    listed = [line.strip()[1:] for line in (profile / "modlist.txt").read_text("utf-8-sig").splitlines()
              if line.strip()[:1] in ("+", "-") and not line.strip().endswith("_separator")]
    below = listed[next((i for i, name in enumerate(listed) if name.casefold() == folder.casefold()),
                        len(listed)) + 1:]
    files = _plugin_files()
    earlier = set()
    for name in below:
        try:
            earlier.update(p.name.casefold() for p in (mods / name).iterdir() if p.suffix.lower() in _PLUGIN_EXTS)
        except OSError:
            continue
    for filename, mark in (("plugins.txt", "*"), ("loadorder.txt", "")):
        path = profile / filename
        if not path.is_file():
            continue
        original = path.read_bytes()
        lines = [line.strip() for line in original.decode("utf-8-sig").splitlines() if line.strip()]
        names = [line.lstrip("*").casefold() for line in lines]
        for plugin in new:
            if plugin.casefold() in names:
                continue
            at = max((i + 1 for i, name in enumerate(names) if name in earlier), default=len(lines))
            if plugin.lower().endswith(".esm"):
                masters = max((i + 1 for i, name in enumerate(names) if name.endswith(".esm")),
                              default=sum(1 for line in lines if line.startswith("#")))
                at = min(at, masters)
            lines.insert(at, mark + plugin)
            names.insert(at, plugin.casefold())
        lines = _masters_first(lines, files)
        newline = "\r\n" if b"\r\n" in original else "\n"
        updated = (newline.join(lines) + newline).encode("utf-8")
        if updated != original:
            _replace(path, original, updated)
    return new


def _present(path: str) -> bool:
    """Is this Data-relative file provided by the game or an enabled mod?"""
    path = path.replace("\\", "/").strip("/")
    if not path:
        return False
    modlist = Path(config.settings.get("modlist_path", ""))
    try:
        enabled = [line.strip()[1:] for line in modlist.read_text("utf-8-sig").splitlines()
                   if line.strip().startswith("+")]
    except OSError:
        enabled = []
    if any((config.mods_dir() / name / path).exists() for name in enabled):
        return True
    data = _game_data()
    return bool(data) and (data / path).exists()


def _preferences(prefer="") -> str:
    return ", ".join(p for p in (str(prefer or ""), str(config.settings.get("fomod_prefer") or "")) if p.strip())


def _fomod_xml(archive: Path, prefix) -> bytes:
    """ModuleConfig.xml straight from the archive, without extracting the rest."""
    wanted = "/".join((*prefix, "fomod", "moduleconfig.xml")).casefold()
    if archive.suffix.lower() == ".zip":
        with zipfile.ZipFile(archive) as z:
            for member in z.infolist():
                if member.filename.replace("\\", "/").strip("/").casefold() == wanted:
                    return z.read(member)
        raise ValueError("The FOMOD installer file is missing")
    member = next(("/".join(p) for p in _members(archive) if "/".join(p).casefold() == wanted), None)
    if not member:
        raise ValueError("The FOMOD installer file is missing")
    proc = subprocess.run([_sevenzip(), "e", "-so", str(archive), member.replace("/", os.sep)],
                          capture_output=True, timeout=120, creationflags=_NO_WINDOW)
    if proc.returncode or not proc.stdout:
        raise ValueError("7-Zip could not read the FOMOD installer file")
    return proc.stdout


def fomod_plan(filename: str, prefer="") -> dict:
    """What installing this FOMOD archive would choose: {"name", "steps", "chosen"}."""
    item = inspect_archive(filename)
    archive = config.downloads_dir() / filename
    status, prefix = _archive_layout(archive)
    if status != _FOMOD:
        return {**item, "steps": [], "chosen": []}
    result = fomod.plan(_fomod_xml(archive, prefix), _present, _preferences(_archive_prefer(filename, prefer)))
    return {**item, "steps": result["steps"], "chosen": fomod.chosen(result)}


def _mo2_running() -> bool:
    if os.name != "nt":
        return False
    p = subprocess.run(["tasklist", "/FI", "IMAGENAME eq ModOrganizer.exe", "/FO", "CSV", "/NH"],
                       capture_output=True, text=True, timeout=10, creationflags=_NO_WINDOW)
    if p.returncode:
        raise ValueError("Could not check whether MO2 is running")
    return '"modorganizer.exe"' in p.stdout.lower()


def _mark_installed(archive: Path):
    """Tell MO2's Downloads tab the archive is installed."""
    meta = Path(str(archive) + ".meta")
    try:
        text = meta.read_text("utf-8-sig")
        if re.search(r"^installed=", text, re.M):
            text = re.sub(r"^installed=.*$", "installed=true", text, flags=re.M)
        else:
            text = text.rstrip("\n") + "\ninstalled=true\n"
        meta.write_text(text, "utf-8")
    except OSError:
        pass


def _staging_root() -> Path:
    return config.mods_dir().parent / ".nexus-auto-dl-staging"


def _is_game_data(path: Path) -> bool:
    if path.is_dir():
        return path.name.casefold() in _DATA_DIRS
    return path.suffix.lower() in _DATA_EXTS


def _unwrap_single_folder(source: Path) -> Path:
    """Descend through lone wrapper folders ("patch", "Mod Name 1.2") that hold
    the real game data, so it does not land one level too deep in the mod.

    Only a folder that is not game data itself, beside nothing but readmes, and
    that contains game data directly, is treated as a wrapper.
    """
    for _ in range(3):
        items = [p for p in source.iterdir() if p.name.casefold() != "meta.ini"]
        folders = [p for p in items if p.is_dir()]
        others = [p for p in items if p.is_file() and p.suffix.lower() not in _HARMLESS_ROOT_EXTS]
        if len(folders) != 1 or others or _is_game_data(folders[0]):
            return source
        inner = folders[0]
        if not any(_is_game_data(c) for c in inner.iterdir()):
            return source
        source = inner
    return source


def install(filename: str, enabled: bool = False, prefer="", remove: bool = False, root=None) -> dict:
    """Install one archive from Downloads. `prefer` steers FOMOD choices;
    `remove` deletes the archive once the mod is in place. `root` ("Folder/Sub")
    installs that folder of an archive whose layout was judged manual, once a
    person has looked at the contents and knows where the game data starts."""
    if _mo2_running():
        raise ValueError("Close MO2 before installing so its profile changes are preserved")
    item = inspect_archive(filename)
    if root is not None and item["status"].startswith("manual"):
        item = {**item, "status": "ready", "prefix": [p for p in str(root).replace("\\", "/").split("/") if p]}
    if not item["status"].startswith("ready"):
        return item
    profile = Path(config.settings.get("modlist_path", ""))
    if not profile.is_file():
        raise ValueError("Set the MO2 profile modlist.txt path in Settings")
    mods = config.mods_dir()
    mods.mkdir(parents=True, exist_ok=True)
    target = mods / item["folder"]
    archive = config.downloads_dir() / filename
    chosen = []
    # Not tempfile: on Windows its private (0o700) folder gives everything
    # extracted into it an owner-and-administrators-only ACL, which moving
    # keeps. Mods installed by an elevated run were then unreadable to MO2,
    # the game and this app running as the normal user.
    # Stage beside the mods folder, not in it: MO2 lists every folder in mods,
    # so a staging folder that could not be removed showed up as a mod.
    temp = _staging_root() / f"{time.time_ns()}"
    temp.mkdir(parents=True)
    try:
        stage = temp / "extract"
        stage.mkdir()
        if archive.suffix.lower() == ".zip":
            with zipfile.ZipFile(archive) as z:
                for member in z.infolist():
                    dest = stage.joinpath(*_safe_parts(member.filename))
                    if member.is_dir():
                        dest.mkdir(parents=True, exist_ok=True)
                    else:
                        dest.parent.mkdir(parents=True, exist_ok=True)
                        with z.open(member) as src, dest.open("wb") as out:
                            shutil.copyfileobj(src, out)
        else:
            p = subprocess.run([_sevenzip(), "x", str(archive), f"-o{stage}", "-y"],
                               capture_output=True, text=True, timeout=3600,
                               creationflags=_NO_WINDOW)
            if p.returncode:
                raise ValueError("7-Zip extraction failed; no mod was installed")
        if any(p.is_symlink() for p in stage.rglob("*")):
            raise ValueError("Extracted archive contains a link")
        source = stage.joinpath(*item["prefix"])
        if item["status"] == _FOMOD:
            xml = fomod._find(source, "fomod/ModuleConfig.xml")
            if xml is None:
                raise ValueError("The FOMOD installer file is missing")
            result = fomod.plan(xml.read_bytes(), _present, _preferences(_archive_prefer(filename, prefer)))
            chosen = fomod.chosen(result)
            source = temp / "chosen"
            fomod.lay_out(result, stage.joinpath(*item["prefix"]), source)
            if not any(p.is_file() for p in source.rglob("*")):
                raise ValueError("The FOMOD choices install no files; install this one in MO2")
        source = _unwrap_single_folder(source)
        meta = configparser.ConfigParser(interpolation=None)
        meta.optionxform = str
        meta["General"] = {"gameName": "SkyrimSE", "modid": str(item["mod_id"]),
                           "version": item["version"], "installationFile": filename,
                           "repository": "Nexus", "nexusFileStatus": "1"}
        if item["mod_id"] and item["file_id"]:
            # MO2's own record of which Nexus file a mod folder came from.
            meta["installedFiles"] = {"1\\modid": str(item["mod_id"]),
                                      "1\\fileid": str(item["file_id"]), "size": "1"}
        with (source / "meta.ini").open("w", encoding="utf-8") as f:
            meta.write(f, space_around_delimiters=False)
        # mkdir exclusively claims the destination; never replace existing mods.
        target.mkdir()
        try:
            for child in source.iterdir():
                shutil.move(str(child), str(target / child.name))
            _profile_update(item["folder"], bool(enabled), item.get("section", ""), item.get("after", ""))
        except Exception:
            shutil.rmtree(target)
            raise
    finally:
        shutil.rmtree(temp, ignore_errors=True)
    plugins = _register_plugins(item["folder"]) if enabled else []
    if remove:
        for path in (archive, Path(str(archive) + ".meta")):
            try:
                path.unlink()
            except OSError:
                pass
    else:
        _mark_installed(archive)
    return {**item, "status": "installed", "enabled": bool(enabled), "chosen": chosen,
            "plugins": plugins, "removed": bool(remove)}
