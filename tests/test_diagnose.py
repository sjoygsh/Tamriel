"""Performance advice and crash-log reading."""
import json

from nd import config, diagnose, installer, skse, skyrim

CRASH = """Skyrim SSE v1.6.1170
CrashLoggerSSE v1-15-0

Unhandled exception "EXCEPTION_ACCESS_VIOLATION" at 0x7FF6A1B2C3D4 SkyrimSE.exe+0123456

PROBABLE CALL STACK:
\t[ 0] 0x7FF6A1B2C3D4       SkyrimSE.exe+0123456
\t[ 1] 0x7FFB11112222 AddItemMenuSE.dll+0012345
\t[ 2] 0x7FFB33334444      po3_Tweaks.dll+0001111
\t[ 3] 0x7FFB55556666         KERNELBASE.dll+0002222

REGISTERS:
\tRAX 0x0 (size_t) [0]

POSSIBLE RELEVANT OBJECTS:
\t[RCX] TESNPC(FullName: `Sigrid`, File: `Skyrim.esm`, Modified by: `Claude NPC Fixes.esp`)
\t File: "Bea_follower.esp"
"""


def test_vram_reads_the_64bit_driver_value():
    assert diagnose.vram_gb(json.dumps([8589934592, None])) == 8.0
    assert diagnose.vram_gb("") == 0.0


def test_performance_advice_for_an_8gb_card(monkeypatch):
    monkeypatch.setattr(diagnose, "vramr_installed", lambda: True)
    res = diagnose.performance(_vram=8.0, _tex={"loose": 176.0, "archives": 20.0})
    assert res["vramr"] and len(res["advice"]) == 2 and "LAST step" in res["advice"][0]
    calm = diagnose.performance(_vram=24.0, _tex={"loose": 30.0, "archives": 5.0})
    assert calm["advice"] == []


def test_crash_log_names_the_mods_involved(tmp_path, monkeypatch):
    log = tmp_path / "Documents" / "My Games" / "Skyrim Special Edition" / "SKSE"
    log.mkdir(parents=True)
    (log / "crash-2026-11-27.log").write_text(CRASH)
    mods = tmp_path / "mods"
    monkeypatch.setitem(config.settings, "mods_dir", str(mods))
    monkeypatch.setattr(skse, "winning_plugins", lambda: {"additemmenuse.dll": mods / "AddItemMenu" / "SKSE" / "Plugins" / "AddItemMenuSE.dll"})
    monkeypatch.setattr(installer, "_plugin_files", lambda: {"bea_follower.esp": mods / "Bea" / "Bea_follower.esp"})
    files = diagnose.crash_logs(tmp_path / "Documents")
    assert [f.name for f in files] == ["crash-2026-11-27.log"]
    r = diagnose.read_crash(files[0])
    assert r["exception"].startswith('Unhandled exception "EXCEPTION_ACCESS_VIOLATION"')
    assert r["dlls"] == [{"name": "AddItemMenuSE.dll", "mod": "AddItemMenu"}, {"name": "po3_Tweaks.dll", "mod": ""}]
    names = [p["name"] for p in r["plugins"]]
    assert "Bea_follower.esp" in names and "Skyrim.esm" in names
    assert {"name": "Bea_follower.esp", "mod": "Bea"} in r["plugins"]
