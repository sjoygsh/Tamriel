"""BodySlide batch builds that actually build.

Three things made BodySlide's command-line batch build silently produce
nothing during the modlist build ("All group build sets processed
successfully!" and no files):

1. ``--groupbuild`` only builds groups the chosen ``--preset`` lists in its
   ``<Group name=...>`` entries. The app adds its own build group to the preset
   (a backup of the preset is kept).
2. Slider sets whose names contain ``[`` or ``]`` ("[QH]JYQWCloth UBE",
   "[Ashtoreth] Barbarian Armor") never build: group members are matched as
   wildcard patterns. The app writes copies of those sets with bracket-free
   names into a helper mod; the copies point at the same shape data.
3. Sets building in parallel into a folder that does not exist yet can fail
   with "Unable to create destination directory" behind a dialog. The app
   checks every expected output file afterwards and builds the missing ones
   again.

BodySlide must run inside MO2's virtual file system to see every mod's sets,
so the build goes through an MO2 executable entry the app registers
(``cmd /c <build.bat>``) and ``moshortcut://``.
"""
from __future__ import annotations

import configparser
import re
import time
import xml.etree.ElementTree as ET
from pathlib import Path
from typing import Optional

from . import config, installer, skyrim

HELPER_MOD = "Nexus Auto-dl BodySlide Sets"
BUILD_GROUP = "Nexus Auto-dl Build"
TOOL_TITLE = "Nexus Auto-dl BodySlide"
SUB = Path("CalienteTools") / "BodySlide"


def _roots() -> list:
    """CalienteTools/BodySlide folders of enabled mods, lowest priority first."""
    roots = []
    data = installer._game_data()
    if data and (data / SUB).is_dir():
        roots.append(data / SUB)
    roots += [m / SUB for m in reversed(skyrim._enabled_mods()) if (m / SUB).is_dir()]
    return roots


def exe() -> Optional[Path]:
    for root in reversed(_roots()):
        for name in ("BodySlide x64.exe", "BodySlide.exe"):
            if (root / name).is_file():
                return root / name
    return None


def _xml(path: Path):
    try:
        return ET.parse(path).getroot()
    except (ET.ParseError, OSError):
        return None


def slider_sets() -> dict:
    """{set name: {"osp": path, "output": "meshes\\...\\File"}} (higher mods win)."""
    found = {}
    for rank, root in enumerate(_roots()):
        for osp in (root / "SliderSets").glob("*.osp"):
            doc = _xml(osp)
            if doc is None:
                continue
            for s in doc.iter("SliderSet"):
                name = s.get("name")
                out_path = (s.findtext("OutputPath") or "").strip()
                out_file = (s.findtext("OutputFile") or "").strip()
                if name:
                    found[name] = {"osp": osp, "rank": rank,
                                   "output": str(Path(out_path.replace("\\", "/")) / out_file)}
    return found


def groups() -> dict:
    """{group name: [member set names]} merged over every SliderGroups file."""
    out: dict = {}
    for root in _roots():
        for xml in (root / "SliderGroups").glob("*.xml"):
            doc = _xml(xml)
            if doc is None:
                continue
            for g in doc.iter("Group"):
                members = [m.get("name") for m in g.iter("Member") if m.get("name")]
                out.setdefault(g.get("name"), [])
                out[g.get("name")] += [m for m in members if m not in out[g.get("name")]]
    return out


def presets() -> dict:
    """{preset name: preset file}."""
    found = {}
    for root in _roots():
        for xml in (root / "SliderPresets").glob("*.xml"):
            doc = _xml(xml)
            if doc is None:
                continue
            for p in doc.iter("Preset"):
                if p.get("name"):
                    found[p.get("name")] = xml
    return found


def safe_name(name: str) -> str:
    return "NADL " + re.sub(r"[\[\]]", "", name).strip()


def prepare(set_names: list, preset: str) -> dict:
    """Write the helper mod (bracket-free set copies + one build group) and add
    the group to the preset. Returns {"members": [...], "expected": {member: output}}."""
    sets = slider_sets()
    unknown = [n for n in set_names if n not in sets]
    if unknown:
        raise ValueError("Unknown slider sets: " + ", ".join(unknown[:5]))
    preset_file = presets().get(preset)
    if not preset_file:
        raise ValueError(f"Preset {preset!r} not found")
    helper = config.mods_dir() / HELPER_MOD / SUB
    (helper / "SliderSets").mkdir(parents=True, exist_ok=True)
    (helper / "SliderGroups").mkdir(parents=True, exist_ok=True)
    # Two sets writing the same mesh make BodySlide stop at a "Choose output
    # set" dialog nobody answers. Keep the set of the highest-priority mod —
    # the one whose mesh MO2 would use anyway.
    by_output: dict = {}
    for name in set_names:
        key = sets[name]["output"].casefold()
        if key not in by_output or sets[name]["rank"] > sets[by_output[key]]["rank"]:
            by_output[key] = name
    dropped = [n for n in set_names if n not in by_output.values()]
    set_names = [n for n in set_names if n in by_output.values()]
    members, expected = [], {}
    copies: dict = {}
    for name in set_names:
        info = sets[name]
        member = name
        if re.search(r"[\[\]]", name):
            member = safe_name(name)
            text = copies.get(info["osp"]) or info["osp"].read_bytes().decode("utf-8-sig", errors="replace")
            text = text.replace(f'<SliderSet name="{name}"', f'<SliderSet name="{member}"')
            copies[info["osp"]] = text
        members.append(member)
        expected[member] = info["output"]
    for osp, text in copies.items():
        # Only the renamed sets are wanted from a copy; others keep their names
        # and are filtered out by the group anyway.
        target = helper / "SliderSets" / ("NADL " + re.sub(r"[\[\]]", "", osp.name))
        target.write_bytes(text.encode("utf-8"))
    group = ET.Element("SliderGroups")
    g = ET.SubElement(group, "Group", name=BUILD_GROUP)
    for m in members:
        ET.SubElement(g, "Member", name=m)
    ET.indent(group)
    (helper / "SliderGroups" / "Nexus Auto-dl.xml").write_bytes(
        b'<?xml version="1.0" encoding="UTF-8"?>\n' + ET.tostring(group, encoding="utf-8"))
    meta = config.mods_dir() / HELPER_MOD / "meta.ini"
    if not meta.exists():
        meta.write_text("[General]\nmodid=0\nversion=1.0\ncomments=Nexus Auto-dl: BodySlide build group\n", "utf-8")
    _add_group_to_preset(preset_file, preset)
    _enable_helper_mod()
    return {"members": members, "expected": expected, "dropped": dropped}


def _add_group_to_preset(path: Path, preset: str):
    raw = path.read_bytes()
    text = raw.decode("utf-8-sig", errors="replace")
    if f'<Group name="{BUILD_GROUP}"' in text:
        return
    backup = path.with_name(path.name + ".nexus-auto-dl.bak")
    if not backup.exists():
        backup.write_bytes(raw)
    pat = re.compile(r'(<Preset name="' + re.escape(preset) + r'"[^>]*>\r?\n)')
    eol = "\r\n" if "\r\n" in text else "\n"
    updated, n = pat.subn(lambda m: m.group(1) + f'        <Group name="{BUILD_GROUP}"/>{eol}', text, count=1)
    if not n:
        raise ValueError(f"Could not add the build group to preset {preset!r}")
    path.write_bytes(updated.encode("utf-8"))


def _enable_helper_mod():
    path = Path(config.settings.get("modlist_path", ""))
    lines = path.read_text("utf-8-sig").splitlines()
    if f"+{HELPER_MOD}" in lines:
        return
    lines = [l for l in lines if l != f"-{HELPER_MOD}"]
    at = next((i for i, l in enumerate(lines) if not l.startswith("#")), len(lines))
    lines.insert(at, f"+{HELPER_MOD}")
    path.write_bytes(("\r\n".join(lines) + "\r\n").encode("utf-8"))


def output_mod() -> Path:
    return config.mods_dir() / (config.settings.get("bodyslide_output") or "BodySlide Output")


def write_batch(preset: str, marker: Path) -> Path:
    """build.bat: BodySlide batch build of the app's group, then a done marker."""
    bs = exe()
    if not bs:
        raise ValueError("BodySlide is not installed in this MO2 profile")
    out = output_mod()
    out.mkdir(parents=True, exist_ok=True)
    bat = config.DATA_DIR / "bodyslide-build.bat"
    bat.write_bytes((
        "@echo off\r\n"
        f'start "" /wait "{bs}" --groupbuild "{BUILD_GROUP}" --targetdir "{out}" --preset "{preset}" --trimorphs\r\n'
        f'echo done > "{marker}"\r\n').encode("utf-8"))
    return bat


def register_tool(bat: Path):
    """Add (or update) the MO2 executable that runs build.bat. Changing it
    needs MO2 closed (MO2 rewrites its ini on exit); an identical entry is left."""
    ini_path = skyrim.instance_dir() / "ModOrganizer.ini"
    raw = ini_path.read_bytes()
    text = raw.decode("utf-8-sig")
    newline = "\r\n" if b"\r\n" in raw else "\n"
    lines = text.splitlines()
    try:
        start = lines.index("[customExecutables]")
    except ValueError:
        lines += ["", "[customExecutables]", "size=0"]
        start = len(lines) - 2
    end = next((i for i in range(start + 1, len(lines)) if lines[i].startswith("[")), len(lines))
    block = lines[start + 1:end]
    entries: dict = {}
    for l in block:
        m = re.match(r"^(\d+)\\(\w+)=(.*)$", l)
        if m:
            entries.setdefault(int(m.group(1)), {})[m.group(2)] = m.group(3)
    mine = next((k for k, v in entries.items() if v.get("title") == TOOL_TITLE), None)
    if mine is None:
        mine = max(entries, default=0) + 1
    # MO2's ini is Qt QSettings: backslashes and quotes must be escaped, or
    # "C:\\Users\\Name\\..." reaches cmd.exe as "C:sersName..." and MO2 refuses it.
    wanted = {"arguments": skyrim.qs_escape(f'/c "{bat}"'), "binary": "C:/Windows/System32/cmd.exe", "hide": "false",
                     "ownicon": "false", "steamAppID": "", "title": TOOL_TITLE, "toolbar": "false",
                     "workingDirectory": str(bat.parent).replace("\\", "/")}
    if entries.get(mine) == wanted:
        return
    if installer._mo2_running():
        raise ValueError("Close MO2 first: the BodySlide build is added to its executables")
    entries[mine] = wanted
    new = [f"size={len(entries)}"]
    for i, k in enumerate(sorted(entries), 1):
        for field, value in entries[k].items():
            new.append(f"{i}\\{field}={value}")
    if block and not block[-1].strip():
        new.append("")                       # keep the blank line before the next section
    lines[start + 1:end] = new
    ini_path.with_name("ModOrganizer.ini.nexus-auto-dl.bak").write_bytes(raw)
    ini_path.write_bytes((newline.join(lines) + newline).encode("utf-8"))


def missing_outputs(expected: dict, since: float) -> list:
    """Members whose built mesh is absent or older than ``since``."""
    out = output_mod()
    missing = []
    for member, rel in expected.items():
        files = [out / (rel + suffix) for suffix in ("_1.nif", ".nif")]
        if not any(f.is_file() and f.stat().st_mtime >= since - 2 for f in files):
            missing.append(member)
    return missing


def build(set_names: list, preset: str, timeout: float = 3600, log=None, _run=None, _sleep=time.sleep) -> dict:
    """Build the sets with the preset through MO2, re-running missing ones once."""
    say = log or (lambda m, t="info": None)
    run = _run or skyrim.run_mo2_tool
    names = list(dict.fromkeys(set_names))
    result = {"built": [], "missing": [], "same_output": []}
    for attempt in (1, 2):
        plan = prepare(names, preset)
        if attempt == 1:
            result["same_output"] = plan["dropped"]
            names = [n for n in names if n not in plan["dropped"]]
        marker = config.DATA_DIR / "bodyslide-build.done"
        marker.unlink(missing_ok=True)
        register_tool(write_batch(preset, marker))
        started = time.time()
        say(f"BodySlide: building {len(names)} set(s) with {preset} (pass {attempt})…", "info")
        if not run(TOOL_TITLE):
            raise ValueError("MO2 could not start the BodySlide build")
        while not marker.exists() and time.time() - started < timeout:
            _sleep(2)
        missing = missing_outputs(plan["expected"], started)
        back = {safe_name(n) if re.search(r"[\[\]]", n) else n: n for n in names}
        result["built"] += [back[m] for m in plan["members"] if m not in missing]
        if not missing:
            return result
        names = [back[m] for m in missing]
        say(f"BodySlide: {len(names)} set(s) produced no mesh; building them again.", "warn")
    result["missing"] = names
    return result
