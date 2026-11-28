"""Skyrim game tools: display mode, ENB / ReShade switches, MO2 tool launching.

What the modlist build needed by hand, made repeatable:

- Display presets. MO2 profiles with local settings keep their own
  ``skyrimprefs.ini``; SSE Display Tweaks overrides the window mode and
  resolution from its ``_Custom`` ini. Both must agree: fullscreen borderless
  at the screen's resolution, or a 1280x720 window for Lossless Scaling.
- ENB and ReShade switches. Root Builder copies a mod's ``root`` files into the
  game folder, and those copies stay after the mod is disabled, so a switch
  renames the DLL in the mod's ``root`` and its copy in the game folder.
- Launching through MO2: ``ModOrganizer.exe "moshortcut://:<title>"`` runs one
  of the instance's executables inside MO2's virtual file system.

Every ini edit keeps the original as ``<file>.nexus-auto-dl-<ns>.bak``.
"""
from __future__ import annotations

import configparser
import os
import re
import subprocess
import time
from pathlib import Path
from typing import Optional

from . import config, installer

# Graphics injectors, by the DLL that loads them.
INJECTORS = {
    "ENB": ("d3d11.dll", "d3dcompiler_46e.dll"),
    "ReShade": ("dxgi.dll",),
}
OFF = ".off"


# Instance paths ---------------------------------------------------------------
def profile_dir() -> Path:
    return Path(config.settings.get("modlist_path", "")).parent


def instance_dir() -> Path:
    return profile_dir().parents[1]


def game_dir() -> Optional[Path]:
    data = installer._game_data()
    return data.parent if data else None


def _profile_local_settings() -> bool:
    ini = configparser.ConfigParser(interpolation=None, strict=False)
    try:
        ini.read(profile_dir() / "settings.ini", encoding="utf-8-sig")
        return ini.getboolean("General", "LocalSettings", fallback=False)
    except (configparser.Error, OSError):
        return False


def prefs_ini() -> Path:
    """skyrimprefs.ini the game will read: the profile's when it keeps local settings."""
    if _profile_local_settings():
        return profile_dir() / "skyrimprefs.ini"
    home = Path(os.environ.get("USERPROFILE", Path.home()))
    return home / "Documents" / "My Games" / "Skyrim Special Edition" / "SkyrimPrefs.ini"


def _enabled_mods() -> list:
    """Enabled mod folders, highest priority first."""
    try:
        lines = Path(config.settings.get("modlist_path", "")).read_text("utf-8-sig").splitlines()
    except OSError:
        return []
    return [config.mods_dir() / l[1:].strip() for l in lines
            if l.startswith("+") and not l.strip().endswith("_separator")]


def winning_file(relative: str) -> Optional[Path]:
    """The copy of a Data-relative file that wins in MO2 (highest enabled mod)."""
    rel = Path(relative)
    for mod in _enabled_mods():
        if (mod / rel).is_file():
            return mod / rel
    data = installer._game_data()
    return data / rel if data and (data / rel).is_file() else None


# Ini editing -------------------------------------------------------------------
def ini_get(path: Path, section: str, key: str) -> Optional[str]:
    try:
        text = path.read_text("utf-8-sig", errors="replace")
    except OSError:
        return None
    current = None
    for line in text.splitlines():
        s = line.strip()
        m = re.match(r"^\[(.+)\]$", s)
        if m:
            current = m.group(1).strip().casefold()
            continue
        if current == section.casefold() and "=" in s and not s.startswith((";", "#")):
            k, v = s.split("=", 1)
            if k.strip().casefold() == key.casefold():
                return v.strip()
    return None


def ini_set(path: Path, updates: dict) -> bool:
    """Set ``{section: {key: value}}`` keeping comments, order, spacing style,
    line endings and BOM; missing sections/keys are appended. Backs up first."""
    original = path.read_bytes() if path.exists() else b""
    bom = original.startswith(b"\xef\xbb\xbf")
    text = original.decode("utf-8-sig", errors="replace")
    newline = "\r\n" if "\r\n" in text or not text else "\n"
    lines = text.splitlines()
    pending = {s.casefold(): (s, {k.casefold(): (k, str(v)) for k, v in kv.items()}) for s, kv in updates.items()}
    out, current = [], None

    def flush(sec):
        if sec and sec in pending and pending[sec][1]:
            name, keys = pending[sec]
            while out and not out[-1].strip():
                out.pop()
            for k, v in keys.values():
                out.append(f"{k}={v}")
            keys.clear()
            out.append("")

    for line in lines:
        s = line.strip()
        m = re.match(r"^\[(.+)\]$", s)
        if m:
            flush(current)
            current = m.group(1).strip().casefold()
            out.append(line)
            continue
        if current in pending and "=" in s and not s.startswith((";", "#")):
            k, v = line.split("=", 1)
            hit = pending[current][1].pop(k.strip().casefold(), None)
            if hit:
                spaced = k.endswith(" ")
                out.append(f"{k}{'= ' if spaced else '='}{hit[1]}")
                continue
        out.append(line)
    flush(current)
    for sec, (name, keys) in pending.items():
        if keys:
            if out and out[-1].strip():
                out.append("")
            out.append(f"[{name}]")
            out += [f"{k}={v}" for k, v in keys.values()]
    updated = (newline.join(out).rstrip() + newline).encode("utf-8")
    if bom:
        updated = b"\xef\xbb\xbf" + updated
    if updated == original:
        return False
    if path.exists():
        path.with_name(f"{path.name}.nexus-auto-dl-{time.time_ns()}.bak").write_bytes(original)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(updated)
    return True


# Display -----------------------------------------------------------------------
DISPLAY_TWEAKS = "SKSE/Plugins/SSEDisplayTweaks_Custom.ini"
DISPLAY_TWEAKS_BASE = "SKSE/Plugins/SSEDisplayTweaks.ini"


def display_tweaks_ini() -> Optional[Path]:
    """The Display Tweaks ini whose [Render] settings win (the _Custom one if any)."""
    return winning_file(DISPLAY_TWEAKS) or winning_file(DISPLAY_TWEAKS_BASE)


def display_status() -> dict:
    prefs = prefs_ini()
    dt = display_tweaks_ini()
    w, h = ini_get(prefs, "Display", "iSize W"), ini_get(prefs, "Display", "iSize H")
    return {
        "prefs": str(prefs), "display_tweaks": str(dt) if dt else "",
        "width": int(w) if w and w.isdigit() else None,
        "height": int(h) if h and h.isdigit() else None,
        "fullscreen": ini_get(prefs, "Display", "bFull Screen") == "1",
        "borderless": ini_get(prefs, "Display", "bBorderless") == "1",
        "dt_resolution": ini_get(dt, "Render", "Resolution") if dt else None,
        "dt_fullscreen": ini_get(dt, "Render", "Fullscreen") if dt else None,
        "dt_borderless": ini_get(dt, "Render", "Borderless") if dt else None,
    }


def set_display(mode: str, width: int, height: int) -> dict:
    """mode: "fullscreen" (exclusive), "borderless" (fullscreen window) or
    "windowed" (e.g. 1280x720 for Lossless Scaling)."""
    if mode not in ("fullscreen", "borderless", "windowed"):
        raise ValueError("mode must be fullscreen, borderless or windowed")
    width, height = int(width), int(height)
    if not (640 <= width <= 7680 and 360 <= height <= 4320):
        raise ValueError("resolution out of range")
    full = mode == "fullscreen"
    borderless = mode == "borderless"
    changed = []
    if ini_set(prefs_ini(), {"Display": {"iSize W": width, "iSize H": height,
                                         "bFull Screen": int(full), "bBorderless": int(borderless)}}):
        changed.append(str(prefs_ini()))
    dt = display_tweaks_ini()
    if dt:
        if dt.name.casefold() == "ssedisplaytweaks.ini":
            # Never edit the mod's shipped ini: put the override beside it.
            dt = dt.with_name("SSEDisplayTweaks_Custom.ini")
        if ini_set(dt, {"Render": {"Resolution": f"{width}x{height}", "Fullscreen": str(full).lower(),
                                   "Borderless": str(borderless).lower(), "BorderlessUpscale": "false"}}):
            changed.append(str(dt))
    return {"changed": changed, **display_status()}


# ENB / ReShade -------------------------------------------------------------------
def _injector_files(name: str) -> list:
    """Every copy of the injector's DLLs: in enabled mods' root folders and the game folder."""
    found = []
    dirs = [m / "root" for m in _enabled_mods()]
    gd = game_dir()
    if gd:
        dirs.append(gd)
    for d in dirs:
        for dll in INJECTORS[name]:
            for candidate in (d / dll, d / (dll + OFF)):
                if candidate.is_file():
                    found.append(candidate)
    return found


def injector_status() -> dict:
    """{name: "on" | "off" | "absent"} for ENB and ReShade."""
    out = {}
    for name in INJECTORS:
        files = _injector_files(name)
        if not files:
            out[name] = "absent"
        else:
            out[name] = "off" if all(f.name.endswith(OFF) for f in files) else "on"
    return out


def set_injector(name: str, on: bool) -> list:
    """Switch ENB or ReShade on/off by renaming its DLLs (mod root + game copy)."""
    if name not in INJECTORS:
        raise ValueError(f"unknown injector {name}")
    if _game_running():
        raise ValueError("Close Skyrim first")
    renamed = []
    for f in _injector_files(name):
        if on and f.name.endswith(OFF):
            target = f.with_name(f.name[:-len(OFF)])
        elif not on and not f.name.endswith(OFF):
            target = f.with_name(f.name + OFF)
        else:
            continue
        if target.exists():
            target.unlink()          # a stale copy of the other state
        f.rename(target)
        renamed.append(str(target))
    return renamed


# MO2 executables --------------------------------------------------------------------
def qs_escape(value: str) -> str:
    """A string as MO2's ini (Qt QSettings) stores it: backslash and quote escaped."""
    return value.replace("\\", "\\\\").replace('"', '\\"')


def qs_unescape(value: str) -> str:
    out, i = [], 0
    value = value.strip()
    if len(value) >= 2 and value[0] == value[-1] == '"':
        value = value[1:-1]
    while i < len(value):
        if value[i] == "\\" and i + 1 < len(value):
            out.append(value[i + 1])
            i += 2
            continue
        out.append(value[i])
        i += 1
    return "".join(out)


def mo2_executables() -> list:
    """[{title, binary, arguments}] from ModOrganizer.ini, in MO2's order."""
    ini = configparser.ConfigParser(interpolation=None, strict=False)
    try:
        ini.read(instance_dir() / "ModOrganizer.ini", encoding="utf-8-sig")
        sec = ini["customExecutables"]
    except (OSError, KeyError, configparser.Error):
        return []
    rows: dict = {}
    for key, value in sec.items():
        m = re.match(r"^(\d+)\\(\w+)$", key)
        if m:
            rows.setdefault(int(m.group(1)), {})[m.group(2).casefold()] = qs_unescape(value)
    return [{"title": r.get("title", ""), "binary": r.get("binary", ""), "arguments": r.get("arguments", "")}
            for _, r in sorted(rows.items()) if r.get("title")]


def _game_running() -> bool:
    if os.name != "nt":
        return False
    try:
        out = subprocess.run(["tasklist", "/fi", "ImageName eq SkyrimSE.exe", "/fo", "csv", "/nh"],
                             capture_output=True, text=True, timeout=10, creationflags=installer._NO_WINDOW).stdout
        return "SkyrimSE.exe" in out
    except Exception:
        return False


def run_mo2_tool(title: str) -> bool:
    """Start one of MO2's executables through MO2 (virtual file system included).

    Starts MO2 if needed; MO2 then runs the tool. Returns False when the
    instance has no such executable.
    """
    if title not in {e["title"] for e in mo2_executables()}:
        return False
    exe = instance_dir() / "ModOrganizer.exe"
    profile = profile_dir().name
    args = [str(exe), "-p", profile, f"moshortcut://:{title}"]
    if _is_windows() and _start_outside_job(args, instance_dir()):
        return True
    subprocess.Popen(args, cwd=str(instance_dir()),
                     creationflags=getattr(subprocess, "DETACHED_PROCESS", 0) | installer._NO_WINDOW)
    return True


def _is_windows() -> bool:
    return os.name == "nt"


def _start_outside_job(args: list, cwd: Path) -> bool:
    """Start a process through WMI (Win32_Process.Create).

    An MO2 started as a child of a scheduled task (the app's desktop shortcut
    runs through one) inherits the task's job object, and then every tool it
    launches fails with "Error 5 ERROR_ACCESS_DENIED" on cmd.exe/LOOT.exe.
    A WMI-created process belongs to no job.
    """
    cmdline = subprocess.list2cmdline(args).replace("'", "''")
    ps = ("$r = Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments "
          f"@{{CommandLine='{cmdline}'; CurrentDirectory='{str(cwd).replace(chr(39), chr(39) * 2)}'}}; "
          "$r.ReturnValue")
    try:
        out = subprocess.run(["powershell", "-NoProfile", "-Command", ps], capture_output=True, text=True,
                             timeout=60, creationflags=installer._NO_WINDOW).stdout.strip()
        return out.endswith("0") and out.split()[-1] == "0"
    except Exception:
        return False


def launch_game(title: Optional[str] = None) -> str:
    """Run the game through MO2: the SKSE executable when there is one."""
    titles = [e["title"] for e in mo2_executables()]
    pick = title or next((t for t in titles if t.casefold() in ("skse", "skse64")), None) \
        or next((t for t in titles if "skse" in t.casefold()), None) \
        or next((t for t in titles if t.casefold() == "skyrim special edition"), None)
    if not pick or not run_mo2_tool(pick):
        raise ValueError("No SKSE or Skyrim executable is set up in MO2")
    return pick
