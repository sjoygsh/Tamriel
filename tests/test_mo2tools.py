"""MO2 profile maintenance (masters, placement, backups, cleanup, pruning)."""
import pytest

from nd import config, installer, mo2tools


def _plugin(path, masters=()):
    body = b"".join(b"MAST" + len(m.encode() + b"\0").to_bytes(2, "little") + m.encode() + b"\0"
                    + b"DATA\x08\x00" + b"\0" * 8 for m in masters)
    path.write_bytes(b"TES4" + len(body).to_bytes(4, "little") + b"\0" * 16 + body)


@pytest.fixture
def inst(isolated_data, monkeypatch, tmp_path):
    """An MO2 instance: <inst>/profiles/P/{modlist,plugins,loadorder}.txt,
    <inst>/ModOrganizer.ini, Stock Game/Data with the base masters."""
    root = tmp_path / "inst"
    prof = root / "profiles" / "P"
    prof.mkdir(parents=True)
    game = root / "Stock Game"
    (game / "Data").mkdir(parents=True)
    _plugin(game / "Data" / "Skyrim.esm")
    (game / "Skyrim.ccc").write_text("ccBGSSSE001-Fish.esm\r\n_ResourcePack.esl\r\n")
    mods = root / "mods"
    mods.mkdir()
    (root / "ModOrganizer.ini").write_text(
        "[General]\ngamePath=@ByteArray(" + str(game).replace("\\", "\\\\") + ")\n"
        "[customExecutables]\nsize=1\n1\\binary=" + str(mods / "Tool Mod" / "tool.exe").replace("\\", "/") +
        "\n1\\title=Tool\n")
    monkeypatch.setitem(config.settings, "modlist_path", str(prof / "modlist.txt"))
    monkeypatch.setitem(config.settings, "mods_dir", str(mods))
    monkeypatch.setattr(installer, "_mo2_running", lambda: False)
    return {"root": root, "prof": prof, "mods": mods, "data": isolated_data}


def _profile(inst, modlist, plugins):
    (inst["prof"] / "modlist.txt").write_text("\r\n".join(["# MO2"] + modlist) + "\r\n")
    (inst["prof"] / "plugins.txt").write_text("\r\n".join(["# x"] + plugins) + "\r\n")
    (inst["prof"] / "loadorder.txt").write_text("\r\n".join(p.lstrip("*") for p in plugins) + "\r\n")


def _mod(inst, name, files=()):
    d = inst["mods"] / name
    d.mkdir()
    for f, masters in files:
        _plugin(d / f, masters)
    return d


def test_masters_report_missing_late_and_ignore_implicit(inst):
    _mod(inst, "Outfit", [("Outfit.esp", ["Skyrim.esm", "heels sound.esm", "ccBGSSSE001-Fish.esm"])])
    _mod(inst, "Patch", [("Patch.esp", ["Skyrim.esm", "Late.esp"])])
    _mod(inst, "Late", [("Late.esp", ["Skyrim.esm"])])
    _profile(inst, ["+Late", "+Patch", "+Outfit"], ["*Outfit.esp", "*Patch.esp", "*Late.esp"])
    got = {(p["plugin"], p["master"], p["problem"]) for p in mo2tools.check_masters()}
    assert got == {("Outfit.esp", "heels sound.esm", "missing"),
                   ("Patch.esp", "Late.esp", "loads after")}


def test_master_present_but_disabled_is_not_active(inst):
    _mod(inst, "Heels", [("Heels Sound.esm", ["Skyrim.esm"])])
    _mod(inst, "Outfit", [("Outfit.esp", ["Heels Sound.esm"])])
    _profile(inst, ["+Outfit", "-Heels"], ["Heels Sound.esm", "*Outfit.esp"])
    assert mo2tools.check_masters() == [{"plugin": "Outfit.esp", "master": "Heels Sound.esm", "problem": "not active"}]


@pytest.mark.parametrize("name,terms", [
    ("heels sound.esm", "heels sound"),
    ("[QH]JYQW.esp", "JYQW"),
    ("RaceCompatibility.esm", "Race Compatibility"),
    ("Sacrosanct - Vampires of Skyrim.esp", "Sacrosanct Vampires of Skyrim"),
])
def test_master_search_terms(name, terms):
    assert mo2tools.master_search_terms(name) == terms


def test_place_before_moves_plugins_ahead_of_generated_patches_without_bom(inst):
    _profile(inst, [], ["*A.esp", "*Sacrosanct.esp", "*B.esp", "*Race Forward Patch.esp", "*Lists.esp"])
    mo2tools.place_before(["Sacrosanct.esp", "New.esp"], "Race Forward Patch.esp")
    plugins = (inst["prof"] / "plugins.txt").read_bytes()
    assert not plugins.startswith(b"\xef\xbb\xbf") and b"\r\n" in plugins
    assert plugins.decode().split() == ["#", "x", "*A.esp", "*B.esp", "*Sacrosanct.esp", "*New.esp",
                                        "*Race", "Forward", "Patch.esp", "*Lists.esp"]
    order = (inst["prof"] / "loadorder.txt").read_text().splitlines()
    assert order.index("New.esp") == order.index("Race Forward Patch.esp") - 1


def test_place_before_refuses_while_mo2_runs(inst, monkeypatch):
    _profile(inst, [], ["*A.esp"])
    monkeypatch.setattr(installer, "_mo2_running", lambda: True)
    with pytest.raises(ValueError):
        mo2tools.place_before(["A.esp"], "B.esp")


def test_backup_profile(inst):
    _profile(inst, ["+A"], ["*A.esp"])
    made = mo2tools.backup_profile("before firefox")
    assert sorted(made) == ["loadorder.txt.pre-before-firefox", "modlist.txt.pre-before-firefox",
                            "plugins.txt.pre-before-firefox"]


def test_clean_downloads_only_removes_installed_archives(inst, monkeypatch):
    dl = inst["data"]["downloads"]
    for n in ("Done-1-1.zip", "Held-2-1.zip"):
        (dl / n).write_bytes(b"x" * 10)
        (dl / (n + ".meta")).write_text("[General]\n")
    monkeypatch.setattr(installer, "preview", lambda: [
        {"archive": "Done-1-1.zip", "status": "installed: this archive is already installed in MO2"},
        {"archive": "Held-2-1.zip", "status": "ready"}])
    assert mo2tools.clean_downloads(dry_run=True)["archives"] == ["Done-1-1.zip"]
    assert (dl / "Done-1-1.zip").exists()
    res = mo2tools.clean_downloads()
    assert res["bytes"] == 10 and not (dl / "Done-1-1.zip").exists()
    assert not (dl / "Done-1-1.zip.meta").exists() and (dl / "Held-2-1.zip").exists()


def test_prune_keeps_tool_folders_and_lod_resources(inst):
    for name in ("Old Mod", "Tool Mod", "DynDOLOD Resources SE", "Enabled"):
        (_mod(inst, name) / "x.txt").write_text("data")
    (inst["mods"] / ".nexus-auto-dl-123").mkdir()
    _profile(inst, ["+Enabled", "-Old Mod", "-Tool Mod", "-DynDOLOD Resources SE", "-Sep_separator"], [])
    rows = {r["name"]: r["kept"] for r in mo2tools.prunable_mods()}
    assert rows == {"Old Mod": "", "Tool Mod": "an MO2 tool runs from it",
                    "DynDOLOD Resources SE": "LOD generation resource", ".nexus-auto-dl-123": ""}
    res = mo2tools.prune(["Old Mod", "Tool Mod", "Enabled"])
    assert res == {"deleted": ["Old Mod"], "refused": ["Tool Mod", "Enabled"]}
    assert not (inst["mods"] / "Old Mod").exists() and (inst["mods"] / "Tool Mod").exists()
    assert "-Old Mod" not in (inst["prof"] / "modlist.txt").read_text()
    assert "-Tool Mod" in (inst["prof"] / "modlist.txt").read_text()
