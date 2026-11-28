"""BodySlide batch builds: preset groups, bracketed set names, missing outputs."""
import pytest

from nd import bodyslide, config, installer, skyrim

OSP = """<?xml version="1.0" encoding="UTF-8"?>
<SliderSetInfo version="1">
    <SliderSet name="[Ashtoreth] Barbarian Armor">
        <DataFolder>[Ashtoreth] Barbarian Armor</DataFolder>
        <SourceFile>[Ashtoreth] Barbarian Armor.nif</SourceFile>
        <OutputPath>meshes\\[Ashtoreth] Barbarian Armor</OutputPath>
        <OutputFile GenWeights="true">[Ashtoreth] Barbarian Armor</OutputFile>
    </SliderSet>
    <SliderSet name="Fleet Knight Boots">
        <OutputPath>meshes\\fleet</OutputPath>
        <OutputFile GenWeights="true">boots</OutputFile>
    </SliderSet>
</SliderSetInfo>
"""
PRESET = """<?xml version="1.0" encoding="UTF-8"?>
<SliderPresets>
    <Preset name="Demonic Body" set="x">
        <Group name="3BA"/>
        <SetSlider name="Breasts" size="big" value="40"/>
    </Preset>
</SliderPresets>
"""


@pytest.fixture
def inst(isolated_data, monkeypatch, tmp_path):
    root = tmp_path / "inst"
    prof = root / "profiles" / "P"
    prof.mkdir(parents=True)
    mods = root / "mods"
    bs = mods / "BodySlide and Outfit Studio" / "CalienteTools" / "BodySlide"
    (bs / "SliderSets").mkdir(parents=True)
    (bs / "BodySlide x64.exe").write_text("")
    arm = mods / "Ashtoreth" / "CalienteTools" / "BodySlide"
    (arm / "SliderSets").mkdir(parents=True)
    (arm / "SliderSets" / "[Ashtoreth] Barbarian Armor.osp").write_text(OSP)
    (arm / "SliderGroups").mkdir()
    (arm / "SliderGroups" / "g.xml").write_text(
        '<SliderGroups><Group name="Ash"><Member name="[Ashtoreth] Barbarian Armor"/></Group></SliderGroups>')
    pre = mods / "Demonic" / "CalienteTools" / "BodySlide" / "SliderPresets"
    pre.mkdir(parents=True)
    (pre / "Demonic Body.xml").write_text(PRESET)
    (prof / "modlist.txt").write_bytes(b"# MO2\r\n+Ashtoreth\r\n+Demonic\r\n+BodySlide and Outfit Studio\r\n")
    (root / "ModOrganizer.ini").write_bytes(
        b"[General]\r\nx=1\r\n\r\n[customExecutables]\r\nsize=1\r\n1\\binary=C:/LOOT.exe\r\n1\\title=LOOT\r\n\r\n[Settings]\r\ny=2\r\n")
    monkeypatch.setitem(config.settings, "modlist_path", str(prof / "modlist.txt"))
    monkeypatch.setitem(config.settings, "mods_dir", str(mods))
    monkeypatch.setattr(installer, "_mo2_running", lambda: False)
    return {"root": root, "mods": mods, "prof": prof, "preset": pre / "Demonic Body.xml"}


def test_discovers_sets_groups_presets_and_exe(inst):
    sets = bodyslide.slider_sets()
    assert sets["[Ashtoreth] Barbarian Armor"]["output"].endswith("[Ashtoreth] Barbarian Armor")
    assert bodyslide.groups()["Ash"] == ["[Ashtoreth] Barbarian Armor"]
    assert list(bodyslide.presets()) == ["Demonic Body"]
    assert bodyslide.exe().name == "BodySlide x64.exe"


def test_prepare_renames_bracketed_sets_and_adds_group_to_preset(inst):
    plan = bodyslide.prepare(["[Ashtoreth] Barbarian Armor", "Fleet Knight Boots"], "Demonic Body")
    assert plan["members"] == ["NADL Ashtoreth Barbarian Armor", "Fleet Knight Boots"]
    helper = inst["mods"] / bodyslide.HELPER_MOD / "CalienteTools" / "BodySlide"
    copy = (helper / "SliderSets" / "NADL Ashtoreth Barbarian Armor.osp").read_text()
    assert '<SliderSet name="NADL Ashtoreth Barbarian Armor">' in copy
    assert "<DataFolder>[Ashtoreth] Barbarian Armor</DataFolder>" in copy     # same shape data
    group = (helper / "SliderGroups" / "Nexus Auto-dl.xml").read_text()
    assert 'name="NADL Ashtoreth Barbarian Armor"' in group and bodyslide.BUILD_GROUP in group
    preset = inst["preset"].read_text()
    assert f'<Group name="{bodyslide.BUILD_GROUP}"/>' in preset and '<Group name="3BA"/>' in preset
    assert (inst["preset"].parent / "Demonic Body.xml.nexus-auto-dl.bak").exists()
    bodyslide.prepare(["Fleet Knight Boots"], "Demonic Body")
    assert inst["preset"].read_text().count(bodyslide.BUILD_GROUP) == 1
    assert f"+{bodyslide.HELPER_MOD}" in (inst["prof"] / "modlist.txt").read_text()


def test_prepare_rejects_unknown_sets_and_presets(inst):
    with pytest.raises(ValueError):
        bodyslide.prepare(["Nope"], "Demonic Body")
    with pytest.raises(ValueError):
        bodyslide.prepare(["Fleet Knight Boots"], "Nope")


def test_register_tool_appends_and_renumbers(inst):
    bat = config.DATA_DIR / "b.bat"
    bodyslide.register_tool(bat)
    exes = skyrim.mo2_executables()
    assert [e["title"] for e in exes] == ["LOOT", bodyslide.TOOL_TITLE]
    ini = (inst["root"] / "ModOrganizer.ini").read_bytes()
    assert b"size=2" in ini and b"\r\n\r\n[Settings]" in ini and b"\n" not in ini.replace(b"\r\n", b"")
    bodyslide.register_tool(bat)                               # identical: untouched
    assert (inst["root"] / "ModOrganizer.ini").read_bytes() == ini


def test_register_tool_needs_mo2_closed_only_to_change(inst, monkeypatch):
    bat = config.DATA_DIR / "b.bat"
    bodyslide.register_tool(bat)
    monkeypatch.setattr(installer, "_mo2_running", lambda: True)
    bodyslide.register_tool(bat)                               # same entry: fine
    with pytest.raises(ValueError):
        bodyslide.register_tool(config.DATA_DIR / "other.bat")


def test_build_reruns_sets_that_produced_no_mesh(inst):
    runs = []
    out = inst["mods"] / "BodySlide Output"

    def fake_run(title):
        runs.append(title)
        (out / "meshes" / "fleet").mkdir(parents=True, exist_ok=True)
        (out / "meshes" / "fleet" / "boots_1.nif").write_text("m")
        if len(runs) == 2:      # the bracketed set only builds on the second pass
            d = out / "meshes" / "[Ashtoreth] Barbarian Armor"
            d.mkdir(parents=True, exist_ok=True)
            (d / "[Ashtoreth] Barbarian Armor_1.nif").write_text("m")
        (config.DATA_DIR / "bodyslide-build.done").write_text("done")
        return True
    res = bodyslide.build(["[Ashtoreth] Barbarian Armor", "Fleet Knight Boots"], "Demonic Body",
                          _run=fake_run, _sleep=lambda s: None)
    assert runs == [bodyslide.TOOL_TITLE] * 2
    assert sorted(res["built"]) == ["Fleet Knight Boots", "[Ashtoreth] Barbarian Armor"]
    assert res["missing"] == []
    bat = (config.DATA_DIR / "bodyslide-build.bat").read_text()
    assert f'--groupbuild "{bodyslide.BUILD_GROUP}"' in bat and '--preset "Demonic Body"' in bat


def test_sets_writing_the_same_mesh_keep_the_higher_mod(inst):
    """Otherwise BodySlide stops at a "Choose output set" dialog."""
    hi = inst["mods"] / "Override" / "CalienteTools" / "BodySlide" / "SliderSets"
    hi.mkdir(parents=True)
    (hi / "o.osp").write_text(OSP.replace("Fleet Knight Boots", "Fleet Knight Boots (better)"))
    (inst["prof"] / "modlist.txt").write_bytes(b"# MO2\r\n+Override\r\n+Ashtoreth\r\n+Demonic\r\n+BodySlide and Outfit Studio\r\n")
    plan = bodyslide.prepare(["Fleet Knight Boots", "Fleet Knight Boots (better)"], "Demonic Body")
    assert plan["members"] == ["Fleet Knight Boots (better)"] and plan["dropped"] == ["Fleet Knight Boots"]


def test_tool_arguments_are_escaped_for_mo2s_qsettings_ini(inst):
    """Single backslashes reached cmd.exe as "C:sersName..." and MO2 refused to run it."""
    bat = inst["root"] / "User Name" / "bodyslide-build.bat"
    bodyslide.register_tool(bat)
    raw = (inst["root"] / "ModOrganizer.ini").read_text()
    line = next(l for l in raw.splitlines() if l.startswith("2\\arguments="))
    assert line == "2\\arguments=" + skyrim.qs_escape(f'/c "{bat}"')
    exe = [e for e in skyrim.mo2_executables() if e["title"] == bodyslide.TOOL_TITLE][0]
    assert exe["arguments"] == f'/c "{bat}"'
