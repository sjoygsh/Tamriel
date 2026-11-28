"""Why does it stutter, why did it crash? Two checks for a big load order.

Performance: the modlist build's sudden, steep frame drops came from an 8 GB
card asked to hold far more texture data than fits (about 176 GB of loose
textures); the game swaps textures through RAM as they come into view. The fix
is VRAMr (downscales a copy of every texture), run once as the very last step
when the list is final, because any later change means running it again.

Crash logs: Crash Logger SSE / Trainwreck write ``crash-*.log`` files. The
useful parts are the exception, the DLLs in the probable call stack and the
plugins named in the relevant objects; each is mapped to the mod providing it.
"""
from __future__ import annotations

import json
import os
import re
import subprocess
from pathlib import Path
from typing import Optional

from . import config, installer, skyrim

_SYSTEM_DLLS = {"skyrimse.exe", "kernelbase.dll", "ntdll.dll", "kernel32.dll", "ucrtbase.dll",
                "vcruntime140.dll", "msvcp140.dll", "d3d11.dll", "dxgi.dll", "user32.dll", "skse64_1_6_1170.dll"}


# Performance ------------------------------------------------------------------
def vram_gb(_raw: Optional[str] = None) -> float:
    """Dedicated video memory of the biggest GPU. Win32_VideoController caps
    AdapterRAM at 4 GB, so read the driver's 64-bit value from the registry."""
    raw = _raw
    if raw is None and os.name == "nt":
        cmd = ("Get-ItemProperty 'HKLM:\\SYSTEM\\ControlSet001\\Control\\Class\\{4d36e968-e325-11ce-bfc1-08002be10318}\\0*' "
               "-EA 0 | % { $_.'HardwareInformation.qwMemorySize' } | ConvertTo-Json -Compress")
        try:
            raw = subprocess.run(["powershell", "-NoProfile", "-Command", cmd], capture_output=True, text=True,
                                 timeout=30, creationflags=installer._NO_WINDOW).stdout
        except Exception:
            raw = ""
    try:
        values = json.loads(raw) if raw and raw.strip() else []
    except ValueError:
        return 0.0
    values = values if isinstance(values, list) else [values]
    return round(max((int(v) for v in values if v), default=0) / 2 ** 30, 1)


def texture_gb() -> dict:
    """Loose textures and texture archives of the enabled mods, in GB."""
    loose = archives = 0
    for mod in skyrim._enabled_mods():
        for path, _dirs, files in os.walk(mod / "textures"):
            for f in files:
                try:
                    loose += os.path.getsize(os.path.join(path, f))
                except OSError:
                    pass
        try:
            for bsa in mod.glob("*.bsa"):
                if "texture" in bsa.name.casefold():
                    archives += bsa.stat().st_size
        except OSError:
            pass
    return {"loose": round(loose / 2 ** 30, 1), "archives": round(archives / 2 ** 30, 1)}


def vramr_installed() -> bool:
    return any("vramr" in e["title"].casefold() or "vramr" in e["binary"].casefold()
               for e in skyrim.mo2_executables())


def performance(_vram: Optional[float] = None, _tex: Optional[dict] = None) -> dict:
    vram = vram_gb() if _vram is None else _vram
    tex = texture_gb() if _tex is None else _tex
    total = tex["loose"] + tex["archives"]
    advice = []
    if vram and total > vram * 8:
        advice.append(f"About {total:.0f} GB of textures for a {vram:g} GB card: expect sudden frame drops as "
                      "textures stream in. Run VRAMr (Optimum preset) as the LAST step once your mod list is final — "
                      "every later texture change means running it again.")
    if vram and vram <= 8 and total > 60:
        advice.append("On 8 GB or less, prefer 2K texture options when a mod offers sizes.")
    return {"vram_gb": vram, "textures": tex, "vramr": vramr_installed(), "advice": advice}


# Crash logs ---------------------------------------------------------------------
def crash_logs(docs: Optional[Path] = None) -> list:
    """Newest first: crash logs in My Games and MO2's overwrite."""
    home = Path(os.environ.get("USERPROFILE", Path.home()))
    dirs = [(docs or home / "Documents") / "My Games" / "Skyrim Special Edition" / "SKSE"]
    dirs.append(config.mods_dir().parent / "overwrite" / "SKSE")
    found = []
    for d in dirs:
        try:
            found += [p for p in d.glob("*.log") if re.match(r"(crash|trainwreck)", p.name, re.I)]
        except OSError:
            continue
    return sorted(found, key=lambda p: p.stat().st_mtime, reverse=True)


def _owner(path_name: str, files: dict) -> str:
    p = files.get(path_name.casefold())
    if not p:
        return ""
    mods = str(config.mods_dir()).casefold()
    s = str(p)
    return Path(s[len(mods):].lstrip("\\/")).parts[0] if s.casefold().startswith(mods) else "game"


def read_crash(path: Path) -> dict:
    text = path.read_text("utf-8", errors="replace")
    exc = re.search(r"Unhandled (?:exception|native exception)[^\n]*", text, re.I)
    stack_part = re.split(r"PROBABLE CALL STACK:|\[Callstack\]|CALL STACK:", text, maxsplit=1, flags=re.I)
    stack_text = re.split(r"\n\s*\n|REGISTERS:|STACK:", stack_part[1], maxsplit=1)[0] if len(stack_part) > 1 else ""
    dlls = []
    for m in re.finditer(r"(?<![\w.])([\w\-.]+\.dll)\+", stack_text, re.I):
        name = m.group(1).strip()
        if name.casefold() not in _SYSTEM_DLLS and name not in dlls:
            dlls.append(name)
    plugins = []
    for m in re.finditer(r"(?:File|Modified by)[:\s]+[\"`']?([^\"`'\n,)]+?\.(?:esp|esm|esl))", text, re.I):
        name = m.group(1).strip()
        if name not in plugins:
            plugins.append(name)
    from . import skse
    dll_files = skse.winning_plugins()
    plugin_files = installer._plugin_files()
    return {
        "file": path.name,
        "exception": exc.group(0).strip() if exc else "",
        "dlls": [{"name": d, "mod": _owner(d, dll_files)} for d in dlls[:10]],
        "plugins": [{"name": p, "mod": _owner(p, plugin_files)} for p in plugins[:15]],
    }
