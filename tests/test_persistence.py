"""Tests for state/cache/decisions persistence + inspection helpers."""
from nd import persistence


def test_state_roundtrip(isolated_data):
    s = {"completed": ["1", "2"], "failed": [], "skipped": []}
    persistence.save_state(s)
    assert persistence.load_state() == s


def test_state_default_when_missing(isolated_data):
    assert persistence.load_state() == {"completed": [], "failed": [], "skipped": []}


def test_name_cache_roundtrip(isolated_data):
    persistence.save_name_cache({"foo": 123})
    assert persistence.load_name_cache()["foo"] == 123


def test_decisions_remember(isolated_data):
    persistence.remember_decision("Immersive Citizens", 8261)
    d = persistence.load_decisions()
    assert d["immersive citizens"] == 8261  # normalized key


def test_existing_mods_reads_dirs(isolated_data):
    (isolated_data["mods"] / "SomeMod").mkdir()
    (isolated_data["mods"] / "AnotherMod").mkdir()
    mods = persistence.existing_mods()
    assert "somemod" in mods and "anothermod" in mods


def test_existing_downloads_ignores_meta(isolated_data):
    (isolated_data["downloads"] / "Mod-123-1-0.zip").write_text("x")
    (isolated_data["downloads"] / "Mod-123-1-0.zip.meta").write_text("x")
    dls = persistence.existing_downloads()
    assert "Mod-123-1-0.zip" in dls
    assert "Mod-123-1-0.zip.meta" not in dls


def test_already_downloaded_matches_id(isolated_data):
    (isolated_data["downloads"] / "SkyUI-12604-5-2-SE.7z").write_text("x")
    assert persistence.already_downloaded(12604)
    assert not persistence.already_downloaded(99999)


def test_is_duplicate_exact():
    assert persistence.is_duplicate("SkyUI", {"skyui"})


def test_is_duplicate_edition_suffix():
    # "SkyUI - SSE" should match an installed "skyui".
    assert persistence.is_duplicate("SkyUI - SSE", {"skyui"})


def test_is_duplicate_no_match():
    assert not persistence.is_duplicate("Totally New Mod", {"skyui", "ussep"})


def test_training_log_roundtrip(isolated_data):
    persistence.log_training_example("Immersive Citizens", 8261, [111, 8261, 222],
                                     author="Arthmoor", kind="confirmed")
    log = persistence.load_training_log()
    assert len(log) == 1
    assert log[0]["chosen_mod_id"] == 8261
    assert log[0]["candidates"] == [111, 8261, 222]
    assert log[0]["kind"] == "confirmed"
    assert "ts" in log[0]


def test_training_log_appends(isolated_data):
    persistence.log_training_example("A", 1, [1, 2], kind="confirmed")
    persistence.log_training_example("B", 3, [3, 4], kind="auto")
    assert len(persistence.load_training_log()) == 2


def test_training_log_skips_empty(isolated_data):
    persistence.log_training_example("A", 0, [1, 2])          # no chosen id
    persistence.log_training_example("B", 5, [])              # no candidates
    assert persistence.load_training_log() == []


def test_load_training_log_missing(isolated_data):
    assert persistence.load_training_log() == []


def test_partial_and_empty_downloads_are_not_completed(isolated_data):
    downloads = isolated_data["downloads"]
    for name in ("SkyUI-12604-1.7z.unfinished", "SkyUI-12604-1.zip.part",
                 "SkyUI-12604-1.log", "SkyUI-12604-1.zip.meta"):
        (downloads / name).write_text("partial")
    (downloads / "SkyUI-12604-1.zip").touch()
    assert persistence.existing_downloads() == set()
    assert persistence.already_downloaded(12604) is None


def test_installed_ids_use_mo2_metadata_for_renamed_folders(isolated_data):
    renamed = isolated_data['mods'] / 'Custom Folder Name'
    renamed.mkdir()
    (renamed / 'meta.ini').write_text('[General]\nmodid=12604\n')
    invalid = isolated_data['mods'] / 'Local Mod'
    invalid.mkdir()
    (invalid / 'meta.ini').write_text('[General]\nmodid=not a number\n')
    assert persistence.installed_mod_ids() == {12604}


def test_corrupt_json_files_fall_back_to_defaults(isolated_data):
    from nd import config
    config.STATE_FILE.write_text('{"completed": ["1"', "utf-8")
    config.NAME_CACHE.write_text("", "utf-8")
    config.DECISIONS.write_text("[1, 2]", "utf-8")
    assert persistence.load_state() == {"completed": [], "failed": [], "skipped": []}
    assert persistence.load_name_cache() == {}
    assert persistence.load_decisions() == {}


def test_current_nexus_filenames_are_recognised(isolated_data):
    """Nexus now uploads "Name 18967 1.9.5 2026-09-21T02-41Z hash.zip"."""
    downloads = isolated_data["downloads"]
    new_style = "Better Jumping NG 18967 1.9.5 2026-09-21T02-41Z oPpNfUSBd.zip"
    (downloads / new_style).write_text("x")
    assert persistence.already_downloaded(18967) == new_style
    assert persistence.already_downloaded(1896) is None
    assert persistence.split_archive_name(new_style) == ("Better Jumping NG", 18967)
    assert persistence.split_archive_name("SkyUI_5_2_SE-12604-5-2SE.7z") == ("SkyUI_5_2_SE", 12604)
    assert persistence.split_archive_name("Synthesis.zip") == ("Synthesis", 0)


def test_mo2_metadata_outranks_filename_guess(isolated_data):
    downloads = isolated_data["downloads"]
    # "-5-" in the version would otherwise claim this archive for mod 5.
    (downloads / "Some Mod-173-0-5-1655813855.7z").write_text("x")
    (downloads / "Some Mod-173-0-5-1655813855.7z.meta").write_text("[General]\nmodID=173\nfileID=9\n")
    (downloads / "renamed by user.zip").write_text("x")
    (downloads / "renamed by user.zip.meta").write_text("[General]\nmodID=266\n")
    assert persistence.already_downloaded(5) is None
    assert persistence.already_downloaded(173) == "Some Mod-173-0-5-1655813855.7z"
    assert persistence.already_downloaded(266) == "renamed by user.zip"
