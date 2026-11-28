"""Do the SKSE plugins in the load order support this game version?

AddItemMenu's last DLL (2019) was built for Skyrim SE 1.5.97. On 1.6.1170
SKSE never loaded it, so the menu's script waited forever for search results
and the game froze. SKSE plugins say what they support:

- New-style plugins (CommonLibSSE, AE era) export a ``SKSEPlugin_Version``
  data block: either "version independent" flags (Address Library /
  signature scanning) or a list of exact game runtimes.
- Old-style plugins export only ``SKSEPlugin_Query``. SKSE for 1.6.629+ does
  not load those at all.

This module reads the PE export table of each winning ``SKSE/Plugins/*.dll``
— no Windows API needed, so it is testable anywhere.
"""
from __future__ import annotations

import os
import re
import struct
import subprocess
from pathlib import Path
from typing import Optional

from . import installer, skyrim

ADDRESS_LIBRARY = 1 << 0          # kVersionIndependent_AddressLibraryPostAE
SIGNATURES = 1 << 1               # kVersionIndependent_Signatures
AE_FIRST = (1, 6, 629, 0)         # first runtime that refuses old-style plugins


def encode(version: tuple) -> int:
    major, minor, build, sub = (list(version) + [0, 0, 0, 0])[:4]
    return (major << 24) | (minor << 16) | ((build & 0xFFF) << 4) | (sub & 0xF)


def decode(value: int) -> str:
    return f"{value >> 24 & 0xFF}.{value >> 16 & 0xFF}.{value >> 4 & 0xFFF}.{value & 0xF}"


def parse_version(text: str) -> tuple:
    parts = [int(p) for p in re.findall(r"\d+", text or "")][:4]
    return tuple(parts + [0] * (4 - len(parts)))


def _exports(data: bytes) -> tuple[dict, callable]:
    """{export name: RVA} and an RVA -> file offset mapper, for a PE32+ file."""
    if data[:2] != b"MZ":
        raise ValueError("not a PE file")
    pe = struct.unpack_from("<I", data, 0x3C)[0]
    if data[pe:pe + 4] != b"PE\0\0":
        raise ValueError("not a PE file")
    nsec, = struct.unpack_from("<H", data, pe + 6)
    opt_size, = struct.unpack_from("<H", data, pe + 20)
    opt = pe + 24
    magic, = struct.unpack_from("<H", data, opt)
    dirs = opt + (112 if magic == 0x20B else 96)
    exp_rva, exp_size = struct.unpack_from("<II", data, dirs)
    sections = []
    for i in range(nsec):
        off = opt + opt_size + i * 40
        vsize, vaddr, rsize, raddr = struct.unpack_from("<IIII", data, off + 8)
        sections.append((vaddr, max(vsize, rsize), raddr))

    def to_off(rva: int) -> int:
        for vaddr, size, raddr in sections:
            if vaddr <= rva < vaddr + size:
                return rva - vaddr + raddr
        raise ValueError("RVA outside sections")
    if not exp_rva:
        return {}, to_off
    e = to_off(exp_rva)
    n_funcs, n_names, funcs, names, ords = struct.unpack_from("<IIIII", data, e + 20)
    out = {}
    for i in range(n_names):
        name_rva, = struct.unpack_from("<I", data, to_off(names) + 4 * i)
        o = to_off(name_rva)
        name = data[o:data.index(b"\0", o)].decode("ascii", "replace")
        ordinal, = struct.unpack_from("<H", data, to_off(ords) + 2 * i)
        out[name], = struct.unpack_from("<I", data, to_off(funcs) + 4 * ordinal)
    return out, to_off


def plugin_info(path: Path) -> Optional[dict]:
    """What an SKSE plugin DLL declares; None for DLLs that are not SKSE plugins."""
    try:
        data = path.read_bytes()
        exports, to_off = _exports(data)
    except (OSError, ValueError, struct.error):
        return None
    if "SKSEPlugin_Version" in exports:
        o = to_off(exports["SKSEPlugin_Version"])
        name = data[o + 8:o + 264].split(b"\0")[0].decode("utf-8", "replace")
        ind_ex, ind = struct.unpack_from("<II", data, o + 772)
        versions = [v for v in struct.unpack_from("<16I", data, o + 780) if v]
        return {"style": "new", "name": name, "independent": bool(ind & (ADDRESS_LIBRARY | SIGNATURES)),
                "versions": [decode(v) for v in versions], "_raw": versions}
    if "SKSEPlugin_Query" in exports or "SKSEPlugin_Load" in exports:
        return {"style": "old", "name": path.stem, "independent": False, "versions": [], "_raw": []}
    return None


def verdict(info: dict, game: tuple) -> str:
    """"" when the plugin can load on this game, else the reason it cannot."""
    if info["style"] == "old":
        if game >= AE_FIRST:
            return "built for Skyrim SE 1.5.x (old SKSE plugin format); SKSE on this game does not load it"
        return ""
    if info["independent"] or encode(game) in info["_raw"]:
        return ""
    return "built for game " + ", ".join(info["versions"] or ["an unknown version"])


def winning_plugins() -> dict:
    """{dll name: path} for SKSE/Plugins/*.dll, the copy MO2 would serve."""
    found: dict = {}
    data = installer._game_data()
    folders = ([data] if data else []) + list(reversed(skyrim._enabled_mods()))
    for folder in folders:
        plug = folder / "SKSE" / "Plugins"
        try:
            for dll in plug.glob("*.dll"):
                found[dll.name.casefold()] = dll
        except OSError:
            continue
    return found


def game_version(_raw: Optional[str] = None) -> str:
    """File version of the SkyrimSE.exe MO2 runs, e.g. "1.6.1170.0"."""
    gd = skyrim.game_dir()
    if _raw is not None:
        return _raw.strip()
    if not gd or os.name != "nt":
        return ""
    try:
        return subprocess.run(
            ["powershell", "-NoProfile", "-Command", f"(Get-Item '{gd / 'SkyrimSE.exe'}').VersionInfo.FileVersion"],
            capture_output=True, text=True, timeout=30, creationflags=installer._NO_WINDOW).stdout.strip()
    except Exception:
        return ""


def check(game_version: str) -> list:
    """[{dll, mod, name, problem}] for plugins that will not load on this game."""
    game = parse_version(game_version)
    mods = str(installer.config.mods_dir()).casefold()
    problems = []
    for dll in winning_plugins().values():
        info = plugin_info(dll)
        if not info:
            continue
        reason = verdict(info, game)
        if reason:
            where = str(dll)
            mod = Path(where[len(mods):].lstrip("\\/")).parts[0] if where.casefold().startswith(mods) else "game Data"
            problems.append({"dll": dll.name, "mod": mod, "name": info["name"], "problem": reason})
    return sorted(problems, key=lambda p: p["mod"].casefold())
