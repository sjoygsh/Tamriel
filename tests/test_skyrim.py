"""Skyrim game tools: ini edits, display presets, ENB/ReShade switches, MO2 tools."""
import pytest

from nd import config, installer, skyrim


@pytest.fixture
def inst(isolated_data, monkeypatch, tmp_path):
    root = tmp_path / "inst"
    prof = root / "profiles" / "P"
    prof.mkdir(parents=True)
    game = root / "Stock Game"
    (game / "Data").mkdir(parents=True)
    mods = root / "mods"
    mods.mkdir()
    (prof / "settings.ini").write_text("[General]\nLocalSettings=true\n")
    (root / "ModOrganizer.ini").write_text(
        "[General]\ngamePath=@ByteArray(" + str(game).replace("\\", "\\\\") + ")\n\n"
        "[customExecutables]\nsize=2\n1\\binary=C:/x/skse64_loader.exe\n1\\title=SKSE\n"
        "2\\binary=C:/x/LOOT.exe\n2\\title=LOOT\n2\\arguments=--game=\"Skyrim Special Edition\"\n")
    monkeypatch.setitem(config.settings, "modlist_path", str(prof / "modlist.txt"))
    monkeypatch.setitem(config.settings, "mods_dir", str(mods))
    monkeypatch.setattr(skyrim, "_game_running", lambda: False)
    return {"root": root, "prof": prof, "mods": mods, "game": game}


def _modlist(inst, *lines):
    (inst["prof"] / "modlist.txt").write_text("\r\n".join(("# MO2",) + lines) + "\r\n")


def test_ini_set_keeps_style_comments_crlf_and_backs_up(tmp_path):
    f = tmp_path / "SSEDisplayTweaks_Custom.ini"
    f.write_bytes(b"; comment\r\n[Render]\r\nResolution = 1280x720\r\nVSync = false\r\n\r\n[Other]\r\nX=1\r\n")
    assert skyrim.ini_set(f, {"Render": {"Resolution": "1920x1080", "Borderless": "true"}, "New": {"A": 1}})
    text = f.read_bytes().decode()
    assert text == ("; comment\r\n[Render]\r\nResolution = 1920x1080\r\nVSync = false\r\nBorderless=true\r\n\r\n"
                    "[Other]\r\nX=1\r\n\r\n[New]\r\nA=1\r\n")
    assert len(list(tmp_path.glob("*.bak"))) == 1
    assert not skyrim.ini_set(f, {"Render": {"Resolution": "1920x1080"}})      # no change, no backup
    assert len(list(tmp_path.glob("*.bak"))) == 1
    assert skyrim.ini_get(f, "render", "resolution") == "1920x1080"


def test_ini_set_preserves_a_bom(tmp_path):
    f = tmp_path / "a.ini"
    f.write_bytes(b"\xef\xbb\xbf[Display]\nbFull Screen=0\n")
    skyrim.ini_set(f, {"Display": {"bFull Screen": 1}})
    assert f.read_bytes() == b"\xef\xbb\xbf[Display]\nbFull Screen=1\n"


def test_display_preset_writes_profile_prefs_and_the_custom_display_tweaks_ini(inst):
    dt = inst["mods"] / "DT Settings" / "SKSE" / "Plugins"
    dt.mkdir(parents=True)
    (dt / "SSEDisplayTweaks_Custom.ini").write_text("[Render]\nResolution=1280x720\nBorderless=false\n")
    (inst["prof"] / "skyrimprefs.ini").write_text("[Display]\niSize W=1280\niSize H=720\nbFull Screen=0\n")
    _modlist(inst, "+DT Settings")
    st = skyrim.set_display("borderless", 1920, 1080)
    assert (st["width"], st["height"], st["fullscreen"], st["borderless"]) == (1920, 1080, False, True)
    assert st["dt_resolution"] == "1920x1080" and st["dt_borderless"] == "true"
    lossless = skyrim.set_display("windowed", 1280, 720)
    assert (lossless["width"], lossless["borderless"], lossless["dt_fullscreen"]) == (1280, False, "false")


def test_display_preset_never_edits_the_mods_shipped_ini(inst):
    base = inst["mods"] / "SSE Display Tweaks" / "SKSE" / "Plugins"
    base.mkdir(parents=True)
    (base / "SSEDisplayTweaks.ini").write_text("[Render]\nResolution=1280x720\n")
    _modlist(inst, "+SSE Display Tweaks")
    skyrim.set_display("fullscreen", 2560, 1440)
    assert "1280x720" in (base / "SSEDisplayTweaks.ini").read_text()
    assert "2560x1440" in (base / "SSEDisplayTweaks_Custom.ini").read_text()


def test_display_rejects_bad_values(inst):
    with pytest.raises(ValueError):
        skyrim.set_display("tiny", 1920, 1080)
    with pytest.raises(ValueError):
        skyrim.set_display("windowed", 10, 10)


def test_enb_switch_renames_root_and_game_copies(inst):
    root = inst["mods"] / "ENB Binaries" / "root"
    root.mkdir(parents=True)
    for d in (root, inst["game"]):
        (d / "d3d11.dll").write_text("enb")
        (d / "d3dcompiler_46e.dll").write_text("c")
    rs = inst["mods"] / "ReShade" / "root"
    rs.mkdir(parents=True)
    (rs / "dxgi.dll").write_text("rs")
    _modlist(inst, "+ENB Binaries", "+ReShade")
    assert skyrim.injector_status() == {"ENB": "on", "ReShade": "on"}
    assert len(skyrim.set_injector("ENB", False)) == 4
    assert (inst["game"] / "d3d11.dll.off").exists() and not (inst["game"] / "d3d11.dll").exists()
    assert skyrim.injector_status() == {"ENB": "off", "ReShade": "on"}
    skyrim.set_injector("ENB", True)
    assert (root / "d3d11.dll").exists() and skyrim.injector_status()["ENB"] == "on"


def test_injector_switch_refuses_while_the_game_runs(inst, monkeypatch):
    monkeypatch.setattr(skyrim, "_game_running", lambda: True)
    with pytest.raises(ValueError):
        skyrim.set_injector("ENB", False)


def test_mo2_executables_and_game_launch(inst, monkeypatch):
    _modlist(inst)
    assert [e["title"] for e in skyrim.mo2_executables()] == ["SKSE", "LOOT"]
    calls = []
    monkeypatch.setattr(skyrim, "_start_outside_job", lambda args, cwd: calls.append(("wmi", args)) or True)
    monkeypatch.setattr(skyrim.subprocess, "Popen", lambda args, **kw: calls.append(("popen", args)))
    monkeypatch.setattr(skyrim, "_is_windows", lambda: True)
    assert skyrim.launch_game() == "SKSE"
    assert calls[-1][0] == "wmi" and calls[-1][1][1:] == ["-p", "P", "moshortcut://:SKSE"]
    monkeypatch.setattr(skyrim, "_start_outside_job", lambda args, cwd: False)      # WMI unavailable
    assert skyrim.run_mo2_tool("LOOT") and calls[-1] == ("popen", calls[-1][1]) and calls[-1][1][-1] == "moshortcut://:LOOT"
    assert skyrim.run_mo2_tool("Nope") is False
