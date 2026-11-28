"""MO2 installation is transactional and preserves native-only installers."""
import stat
import zipfile

import pytest

from nd import config, installer


@pytest.fixture
def setup(isolated_data, monkeypatch):
    # These tests write only into temporary profiles, independently of live MO2.
    monkeypatch.setattr(installer, '_mo2_running', lambda: False)
    profile = isolated_data['data'] / 'profile' / 'modlist.txt'
    profile.parent.mkdir()
    profile.write_bytes(b'# Existing profile\r\n+Existing Mod\r\n')
    config.settings['modlist_path'] = str(profile)
    return isolated_data, profile


def archive(setup, files, name='Test-123-1.zip'):
    data, _ = setup
    path = data['downloads'] / name
    with zipfile.ZipFile(path, 'w') as z:
        for name, content in files.items():
            z.writestr(name, content)
    path.with_suffix('.zip.meta').write_text('[General]\nmodID=123\nfileID=456\nmodName=Test Mod\nversion=1.0\n')
    return path


def test_install_unwraps_data_and_preserves_profile(setup):
    path = archive(setup, {'Wrapper/Data/Test.esp': b'plugin', 'Wrapper/Data/textures/x.dds': b'texture'})
    data, profile = setup
    original = profile.read_bytes()
    assert installer.inspect_archive(path.name)['status'] == 'ready'
    result = installer.install(path.name)
    assert result['status'] == 'installed'
    target = data['mods'] / 'Test Mod'
    assert (target / 'Test.esp').read_bytes() == b'plugin'
    assert (target / 'textures/x.dds').read_bytes() == b'texture'
    assert 'modid=123' in (target / 'meta.ini').read_text()
    assert '1\\fileid=456' in (target / 'meta.ini').read_text()
    assert profile.read_bytes() == b'# Existing profile\r\n-Test Mod\r\n+Existing Mod\r\n'
    assert 'installed=true' in path.with_suffix('.zip.meta').read_text()
    backups = list(profile.parent.glob('*.bak'))
    assert len(backups) == 1 and backups[0].read_bytes() == original
    assert installer.install(path.name)['status'].startswith('installed:')
    assert len(list(profile.parent.glob('*.bak'))) == 1


def test_enable_is_explicit(setup):
    path = archive(setup, {'Test.esp': b'plugin'})
    assert installer.install(path.name, enabled=True)['enabled'] is True
    assert setup[1].read_text().splitlines()[1] == '+Test Mod'


@pytest.mark.parametrize('files', [
    {'skse64_loader.exe': 'exe', 'Data/Test.esp': 'plugin'},
    {'00 Core/Test.esp': 'plugin', '01 Option/Test.esp': 'plugin'},
    {'readme.txt': 'docs only'},
])
def test_manual_archives_never_extract(setup, files):
    path = archive(setup, files)
    original = setup[1].read_bytes()
    assert installer.install(path.name)['status'].startswith('manual:')
    assert not list(setup[0]['mods'].iterdir())
    assert setup[1].read_bytes() == original


def test_reviewed_root_installs_a_manual_archive(setup):
    path = archive(setup, {'00 Core/Test.esp': 'plugin', '01 Option/Test.esp': 'other', 'readme.txt': 'x'})
    assert installer.install(path.name, root='00 Core')['status'] == 'installed'
    assert (setup[0]['mods'] / 'Test Mod' / 'Test.esp').read_bytes() == b'plugin'


@pytest.mark.parametrize('name', ['../escape.esp', '/absolute.esp', 'C:/escape.esp',
                                  'folder/../../escape.esp', 'folder/file:stream',
                                  'CON.esp', 'folder./file.esp', r'..\escape.esp'])
def test_rejects_unsafe_archive_paths(setup, name):
    path = archive(setup, {name: 'bad'})
    with pytest.raises(ValueError):
        installer.install(path.name)
    assert not list(setup[0]['mods'].iterdir())


def test_rejects_archive_symlink(setup):
    path = archive(setup, {'Test.esp': 'good'})
    with zipfile.ZipFile(path, 'a') as z:
        entry = zipfile.ZipInfo('link')
        entry.create_system = 3
        entry.external_attr = (stat.S_IFLNK | 0o777) << 16
        z.writestr(entry, '../outside')
    with pytest.raises(ValueError, match='link'):
        installer.install(path.name)


def test_existing_mod_is_not_overwritten_case_insensitive(setup):
    path = archive(setup, {'Test.esp': 'new'})
    target = setup[0]['mods'] / 'test mod'
    target.mkdir()
    (target / 'Test.esp').write_text('old')
    assert installer.install(path.name)['status'].startswith('installed:')
    assert (target / 'Test.esp').read_text() == 'old'


def test_profile_failure_rolls_back_new_mod(setup, monkeypatch):
    path = archive(setup, {'Test.esp': 'plugin'})
    original = setup[1].read_bytes()
    def fail(*args):
        raise OSError('disk full')
    monkeypatch.setattr(installer, '_profile_update', fail)
    with pytest.raises(OSError):
        installer.install(path.name)
    assert not list(setup[0]['mods'].iterdir())
    assert setup[1].read_bytes() == original


def test_install_refuses_open_mo2(setup, monkeypatch):
    path = archive(setup, {'Test.esp': 'plugin'})
    monkeypatch.setattr(installer, '_mo2_running', lambda: True)
    with pytest.raises(ValueError, match='Close MO2'):
        installer.install(path.name)
    assert not list(setup[0]['mods'].iterdir())


def test_fomod_screenshots_without_installer_are_simple(setup):
    path = archive(setup, {'fomod/screenshot.jpg': 'image', 'Test.esp': 'plugin'})
    assert installer.install(path.name)['status'] == 'installed'


def test_data_folder_with_outer_documentation(setup):
    path = archive(setup, {'Data/Test.esp': 'plugin', 'readme.txt': 'docs'})
    assert installer.install(path.name)['status'] == 'installed'
    assert (setup[0]['mods'] / 'Test Mod' / 'Test.esp').is_file()


def test_scripted_fomod_requires_native_mo2(setup):
    path = archive(setup, {'fomod/Script.cs': 'installer', 'Test.esp': 'plugin'})
    assert installer.install(path.name)['status'].startswith('manual:')


def test_sevenzip_listing_reads_utf8_names_and_rejects_links(isolated_data, monkeypatch):
    archive = isolated_data["downloads"] / "Mod-1-1.7z"
    archive.write_bytes(b"7z")
    listing = ("Path = Données/textures/épée.dds\nSize = 10\nAttributes = A\n\n"
               "Path = Données\nSize = 0\nAttributes = D\n")
    seen = {}

    def fake_run(cmd, **kwargs):
        seen.update(cmd=cmd, kwargs=kwargs)
        return type("P", (), {"returncode": 0, "stdout": seen.get("out", listing)})()

    monkeypatch.setattr(installer, "_sevenzip", lambda: "7z")
    monkeypatch.setattr(installer.subprocess, "run", fake_run)
    assert installer._members(archive) == [("Données", "textures", "épée.dds")]
    assert "-sccUTF-8" in seen["cmd"] and seen["kwargs"]["encoding"] == "utf-8"
    seen["out"] = "Path = a.esp\nSize = 1\nAttributes = A\nSymbolic Link = C:\\Windows\n"
    with pytest.raises(ValueError, match="link"):
        installer._members(archive)


def test_metadata_falls_back_to_current_nexus_filename(isolated_data):
    name = "Better Jumping NG 18967 1.9.5 2026-09-21T02-41Z oPpNfUSBd.zip"
    with zipfile.ZipFile(isolated_data["downloads"] / name, "w") as z:
        z.writestr("SKSE/Plugins/BetterJumping.dll", "x")
    item = installer.inspect_archive(name)
    assert (item["mod_id"], item["folder"], item["status"]) == (18967, "Better Jumping NG", "ready")


def test_archive_installed_under_renamed_folder_is_not_offered_again(isolated_data, monkeypatch):
    monkeypatch.setattr(installer, "_mo2_running", lambda: False)
    name = "SkyUI_5_2_SE-12604-5-2SE.zip"
    with zipfile.ZipFile(isolated_data["downloads"] / name, "w") as z:
        z.writestr("SkyUI_SE.esp", "x")
    assert installer.inspect_archive(name)["status"] == "ready"
    renamed = isolated_data["mods"] / "My UI"
    renamed.mkdir()
    (renamed / "meta.ini").write_text(f"[General]\nmodid=12604\ninstallationFile=D:/dl/{name.upper()}\n")
    assert installer.preview()[0]["status"].startswith("installed:")
    assert installer.install(name)["status"].startswith("installed:")
    assert sorted(p.name for p in isolated_data["mods"].iterdir()) == ["My UI"]


def test_archive_listing_opens_no_console_and_is_not_repeated(isolated_data, monkeypatch):
    """A windowed app flashed one console per archive, on every visit to the tab."""
    for name in ("One-1-1.7z", "Two-2-1.7z"):
        (isolated_data["downloads"] / name).write_bytes(b"7z")
    calls = []

    def fake_run(cmd, **kwargs):
        calls.append(kwargs)
        return type("P", (), {"returncode": 0, "stdout": "Path = a.esp\nSize = 1\nAttributes = A\n"})()

    monkeypatch.setattr(installer, "_sevenzip", lambda: "7z")
    monkeypatch.setattr(installer.subprocess, "run", fake_run)
    monkeypatch.setattr(installer, "_NO_WINDOW", 0x08000000)
    assert [row["status"] for row in installer.preview()] == ["ready", "ready"]
    assert [row["status"] for row in installer.preview()] == ["ready", "ready"]
    assert len(calls) == 2 and all(k["creationflags"] == 0x08000000 for k in calls)


FOMOD = """<?xml version="1.0" encoding="UTF-8"?>
<config><moduleName>Test</moduleName>
<requiredInstallFiles><folder source="Core" destination=""/></requiredInstallFiles>
<installSteps><installStep name="Options"><optionalFileGroups>
 <group name="Weather" type="SelectExactlyOne"><plugins>
  <plugin name="Vanilla"><files><file source="w/vanilla.esp" destination="Weather.esp"/></files>
   <typeDescriptor><type name="Recommended"/></typeDescriptor></plugin>
  <plugin name="NAT 3"><conditionFlags><flag name="nat">on</flag></conditionFlags>
   <files><file source="w/nat.esp" destination="Weather.esp"/></files>
   <typeDescriptor><type name="Optional"/></typeDescriptor></plugin>
 </plugins></group>
 <group name="Patches" type="SelectAny"><plugins>
  <plugin name="Existing Mod patch"><files><folder source="patch" destination="meshes"/></files>
   <typeDescriptor><dependencyType><defaultType name="Optional"/><patterns><pattern>
    <dependencies><fileDependency file="Existing.esp" state="Active"/></dependencies><type name="Recommended"/>
   </pattern></patterns></dependencyType></typeDescriptor></plugin>
  <plugin name="Absent Mod patch"><files><file source="absent.esp"/></files>
   <typeDescriptor><dependencyType><defaultType name="Optional"/><patterns><pattern>
    <dependencies><fileDependency file="Absent.esp" state="Active"/></dependencies><type name="Recommended"/>
   </pattern></patterns></dependencyType></typeDescriptor></plugin>
 </plugins></group>
</optionalFileGroups></installStep>
<installStep name="Hidden"><visible><flagDependency flag="nat" value="off"/></visible><optionalFileGroups>
 <group name="Never" type="SelectAll"><plugins><plugin name="Never"><files><file source="absent.esp"/></files>
  <typeDescriptor><type name="Optional"/></typeDescriptor></plugin></plugins></group>
</optionalFileGroups></installStep></installSteps>
<conditionalFileInstalls><patterns><pattern>
 <dependencies><flagDependency flag="nat" value="on"/></dependencies>
 <files><file source="w/nat.ini" destination="nat.ini"/></files></pattern></patterns></conditionalFileInstalls>
</config>"""
FOMOD_FILES = {'Wrap/fomod/ModuleConfig.xml': FOMOD, 'Wrap/Core/textures/a.dds': 'core',
               'Wrap/w/vanilla.esp': 'vanilla', 'Wrap/w/nat.esp': 'nat', 'Wrap/w/nat.ini': 'ini',
               'Wrap/patch/x.nif': 'patch', 'Wrap/absent.esp': 'absent'}


def test_fomod_takes_what_the_installer_recommends(setup):
    data, _ = setup
    (data['mods'] / 'Existing Mod').mkdir()
    (data['mods'] / 'Existing Mod' / 'Existing.esp').write_text('plugin')
    path = archive(setup, FOMOD_FILES)
    assert installer.inspect_archive(path.name)['status'].startswith('ready: FOMOD')
    assert installer.fomod_plan(path.name)['chosen'] == ['Weather: Vanilla', 'Patches: Existing Mod patch']
    result = installer.install(path.name)
    target = data['mods'] / 'Test Mod'
    assert result['status'] == 'installed' and result['chosen'] == ['Weather: Vanilla', 'Patches: Existing Mod patch']
    assert (target / 'Weather.esp').read_text() == 'vanilla'
    assert (target / 'textures/a.dds').is_file() and (target / 'meshes/x.nif').is_file()
    assert not (target / 'absent.esp').exists() and not (target / 'nat.ini').exists()
    assert not (target / 'fomod').exists()


def test_fomod_follows_preferred_terms(setup):
    path = archive(setup, FOMOD_FILES)
    config.settings['fomod_prefer'] = 'NAT 3'
    result = installer.install(path.name)
    target = setup[0]['mods'] / 'Test Mod'
    assert result['chosen'] == ['Weather: NAT 3']
    assert (target / 'Weather.esp').read_text() == 'nat' and (target / 'nat.ini').is_file()
    config.settings['fomod_prefer'] = ''


def test_unreadable_fomod_installs_nothing(setup):
    path = archive(setup, {'fomod/ModuleConfig.xml': 'choices', 'Test.esp': 'plugin'})
    with pytest.raises(ValueError):
        installer.install(path.name)
    assert not list(setup[0]['mods'].iterdir())


def placed(setup, **placement):
    from nd import persistence
    from nd.parser import ParsedEntry
    persistence.remember_placements([
        ParsedEntry(1, 'Earlier', 'Fixes_separator', None, order=0),
        ParsedEntry(123, 'Test line', f"{placement.get('section', 'Fixes')}_separator", None,
                    file_id=placement.get('file_id'), file_name=placement.get('file_name', ''), order=1)])
    setup[1].write_bytes(b'# Profile\r\n+Top\r\n-Outputs_separator\r\n+Fix B\r\n+Fix A\r\n-Fixes_separator\r\n+Base\r\n-Base_separator\r\n')


def test_mod_goes_last_in_the_section_its_header_named(setup):
    placed(setup)
    path = archive(setup, {'Test.esp': 'plugin'})
    installer.install(path.name, enabled=True)
    assert setup[1].read_text().splitlines() == ['# Profile', '+Top', '-Outputs_separator', '+Test Mod', '+Fix B',
                                                 '+Fix A', '-Fixes_separator', '+Base', '-Base_separator']


def test_missing_section_is_created_after_the_previous_header(setup):
    placed(setup, section='Landscape')
    path = archive(setup, {'Test.esp': 'plugin'})
    installer.install(path.name)
    assert setup[1].read_text().splitlines()[2:6] == ['-Outputs_separator', '-Test Mod', '-Landscape_separator', '+Fix B']
    assert (setup[0]['mods'] / 'Landscape_separator' / 'meta.ini').is_file()


def test_a_named_file_installs_under_its_own_name(setup):
    placed(setup, file_id=456, file_name='Patch for X')
    path = archive(setup, {'Test.esp': 'plugin'})
    assert installer.install(path.name)['folder'] == 'Patch for X'


def test_enabled_mod_has_its_plugins_activated_in_mod_order(setup):
    data, profile = setup
    placed(setup)
    for folder, plugin in (('Top', 'Top.esp'), ('Fix A', 'FixA.esp'), ('Base', 'Base.esm')):
        (data['mods'] / folder).mkdir()
        (data['mods'] / folder / plugin).write_text('plugin')
    (profile.parent / 'plugins.txt').write_text('# MO2\n*Base.esm\n*FixA.esp\n*Top.esp\n')
    (profile.parent / 'loadorder.txt').write_text('# MO2\nSkyrim.esm\nBase.esm\nFixA.esp\nTop.esp\n')
    path = archive(setup, {'Test.esp': 'plugin', 'Master.esm': 'plugin'})
    assert installer.install(path.name, enabled=True)['plugins'] == ['Master.esm', 'Test.esp']
    assert (profile.parent / 'plugins.txt').read_text().splitlines() == [
        '# MO2', '*Base.esm', '*Master.esm', '*FixA.esp', '*Test.esp', '*Top.esp']
    assert (profile.parent / 'loadorder.txt').read_text().splitlines() == [
        '# MO2', 'Skyrim.esm', 'Base.esm', 'Master.esm', 'FixA.esp', 'Test.esp', 'Top.esp']


def test_disabled_mod_leaves_plugins_alone_and_remove_deletes_the_archive(setup):
    path = archive(setup, {'Test.esp': 'plugin'})
    (setup[1].parent / 'plugins.txt').write_text('# MO2\n')
    assert installer.install(path.name, remove=True)['removed'] is True
    assert (setup[1].parent / 'plugins.txt').read_text() == '# MO2\n'
    assert not path.exists() and not path.with_suffix('.zip.meta').exists()


def test_fomod_exact_and_avoided_terms():
    from nd import fomod
    pick = lambda prefer: fomod.chosen(fomod.plan(FOMOD.encode(), lambda path: True, prefer))
    assert pick('') == ['Weather: Vanilla', 'Patches: Existing Mod patch', 'Patches: Absent Mod patch']
    assert pick('!Absent, =NAT 3') == ['Weather: NAT 3', 'Patches: Existing Mod patch']
    assert pick('=NAT') == pick('')                      # "=" needs the whole option name
    assert pick('!Vanilla')[0] == 'Weather: NAT 3'       # avoided, so the other one is taken


def plugin(*masters):
    body = b"".join(b"MAST" + (len(m) + 1).to_bytes(2, "little") + m.encode() + b"\0" for m in masters)
    return b"TES4" + len(body).to_bytes(4, "little") + bytes(16) + body


def test_plugins_are_listed_after_their_masters(setup):
    """A patch sorts before its own mod's main plugin by name, and may be installed before another master."""
    data, profile = setup
    (profile.parent / 'plugins.txt').write_text('# MO2\n')
    path = archive(setup, {'Main - Patch.esp': plugin('Main.esp', 'Later.esp'), 'Main.esp': plugin('Skyrim.esm')})
    installer.install(path.name, enabled=True)
    assert (profile.parent / 'plugins.txt').read_text().splitlines() == ['# MO2', '*Main.esp', '*Main - Patch.esp']
    assert installer.plugin_masters(data['mods'] / 'Test Mod' / 'Main - Patch.esp') == ['Main.esp', 'Later.esp']
    # The other master arrives with a later mod: the patch moves behind it.
    later = archive(setup, {'Later.esp': plugin()}, name='Later-124-1.zip')
    later.with_suffix('.zip.meta').write_text('[General]\nmodID=124\nfileID=1\nmodName=Later Mod\n')
    setup[1].write_text('# Profile\n+Test Mod\n')
    (profile.parent / 'plugins.txt').write_text('# MO2\n*Main.esp\n*Main - Patch.esp\n*Later.esp\n')
    assert installer.repair_plugin_order() == ['plugins.txt']
    installer.install(later.name, enabled=True)
    assert (profile.parent / 'plugins.txt').read_text().splitlines() == ['# MO2', '*Main.esp', '*Later.esp', '*Main - Patch.esp']


def test_lines_sharing_a_name_keep_their_own_placements(tmp_path, monkeypatch):
    """Six "X My Patches by Author <patch>" lines parse to one name; each file stays placed."""
    from nd import config, persistence
    from nd.parser import ParsedEntry
    monkeypatch.setattr(config, "PLACEMENTS", tmp_path / "placements.json")
    entries = [ParsedEntry(78809, "Shrines My Patches", "Architecture_separator", "Xtudo", file_id=f,
                           file_name=f"patch {f}", order=i) for i, f in enumerate((1, 2, 3))]
    persistence.remember_placements(entries)
    assert set(persistence.load_placements()) == {"78809:1", "78809:2", "78809:3"}


def test_fomod_file_with_empty_destination_keeps_its_name(setup):
    xml = """<?xml version="1.0"?><config><moduleName>Test</moduleName><requiredInstallFiles>
    <folder source="Data" destination=""/><file source="Read me.txt" destination=""/></requiredInstallFiles></config>"""
    path = archive(setup, {'fomod/ModuleConfig.xml': xml, 'Data/textures/t.dds': 'tex',
                           'Read me.txt': 'readme'})
    assert installer.install(path.name)['status'] == 'installed'
    target = setup[0]['mods'] / 'Test Mod'
    assert (target / 'textures/t.dds').is_file() and (target / 'Read me.txt').read_text() == 'readme'


def test_wrapper_folder_beside_a_screenshot_is_unwrapped(setup):
    """A UBE patch packed as patch/... with a preview image at the root."""
    path = archive(setup, {'patch/Fleet UBE patch.esp': b'plugin',
                           'patch/meshes/!UBE/a.nif': b'mesh',
                           'patch/CalienteTools/BodySlide/SliderSets/x.osp': b'osp',
                           'preview.png': b'img'})
    assert installer.inspect_archive(path.name)['status'] == 'ready'
    installer.install(path.name)
    target = setup[0]['mods'] / 'Test Mod'
    assert sorted(p.name for p in target.iterdir()) == ['CalienteTools', 'Fleet UBE patch.esp', 'meshes', 'meta.ini']


def test_author_info_json_at_root_does_not_make_an_archive_manual(setup):
    path = archive(setup, {'meshes/actors/x.nif': b'mesh', 'info.json': b'{}'})
    assert installer.inspect_archive(path.name)['status'] == 'ready'


def test_extracted_lone_wrapper_is_hoisted(setup, tmp_path):
    src = tmp_path / 'src'
    (src / 'Mod 1.2' / 'textures').mkdir(parents=True)
    (src / 'Mod 1.2' / 'Mod.esp').write_text('p')
    (src / 'readme.txt').write_text('r')
    assert installer._unwrap_single_folder(src) == src / 'Mod 1.2'
    keep = tmp_path / 'keep'
    (keep / 'meshes').mkdir(parents=True)
    assert installer._unwrap_single_folder(keep) == keep          # meshes is the data itself
    other = tmp_path / 'other'
    (other / 'Docs').mkdir(parents=True)
    (other / 'Docs' / 'manual.txt').write_text('d')
    assert installer._unwrap_single_folder(other) == other        # nothing to hoist


def test_staging_never_leaves_folders_in_mods(setup, monkeypatch):
    """A staging folder MO2 can see shows up as a mod named .nexus-auto-dl-..."""
    path = archive(setup, {'Test.esp': b'plugin'})
    real = installer.shutil.rmtree
    monkeypatch.setattr(installer.shutil, 'rmtree', lambda p, ignore_errors=False: None)
    installer.install(path.name)
    monkeypatch.setattr(installer.shutil, 'rmtree', real)
    mods = setup[0]['mods']
    assert [p.name for p in mods.iterdir()] == ['Test Mod']
    assert installer._staging_root().parent == mods.parent


def test_per_archive_fomod_choices_come_first_and_can_be_forgotten(isolated_data):
    installer.set_fomod_choice('Sadie-172213.7z', '=CBBE, =Lydia replacer')
    assert installer._archive_prefer('Sadie-172213.7z', 'NAT 3') == '=CBBE, =Lydia replacer, NAT 3'
    assert installer._archive_prefer('Other.7z', 'NAT 3') == 'NAT 3'
    installer.set_fomod_choice('Sadie-172213.7z', '')
    assert installer.fomod_choices() == {}


def test_install_all_follows_list_order_and_skips_held(isolated_data, monkeypatch):
    from nd import api as api_mod
    a = api_mod.Api()
    logs = []
    monkeypatch.setattr(a, 'log', lambda m, t='info': logs.append((t, m)))
    monkeypatch.setattr(installer, 'preview', lambda: [
        {'archive': 'B.7z', 'name': 'B', 'status': 'ready', 'order': 2},
        {'archive': 'A.7z', 'name': 'A', 'status': 'ready', 'order': 1},
        {'archive': 'H.7z', 'name': 'H', 'status': 'ready', 'order': 0},
        {'archive': 'M.7z', 'name': 'M', 'status': 'manual: root-game files', 'order': 3}])
    done = []
    monkeypatch.setattr(installer, 'install', lambda name, *a, **k: done.append(name) or {'status': 'installed', 'section': 'S'})
    assert a.install_all(True, '', False, ['H.7z'])['ok']
    a._bulk.join(5)
    assert done == ['A.7z', 'B.7z']
    assert logs[-1] == ('ok', 'Installed 2 of 2 ready archive(s).')
