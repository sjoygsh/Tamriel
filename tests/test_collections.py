"""Collection links expand to their exact files."""
from nd import config, nexus_collections, parser

REV = {"revisionNumber": 3, "collection": {"name": "The Great Cities"}, "modFiles": [
    {"optional": False, "fileId": 232153, "file": {"name": "Karthwasten Patch", "modId": 37471, "mod": {"name": "Great Town of Karthwasten"}}},
    {"optional": True, "fileId": 9, "file": {"name": "Extra", "modId": 5, "mod": {"name": "Optional | Thing"}}},
]}


def test_parse_link_forms():
    assert nexus_collections.parse_link("https://www.nexusmods.com/games/skyrimspecialedition/collections/rqhcxy") == ("skyrimspecialedition", "rqhcxy", None)
    assert nexus_collections.parse_link("nexusmods.com/skyrimspecialedition/collections/ABC123/revisions/7")[2] == 7
    assert nexus_collections.parse_link("https://www.nexusmods.com/skyrimspecialedition/mods/12604") is None


def test_expand_pins_each_file_under_the_collection_header(monkeypatch):
    monkeypatch.setitem(config.settings, "game_domain", "skyrimspecialedition")
    text = "SkyUI | 12604\nhttps://www.nexusmods.com/games/skyrimspecialedition/collections/rqhcxy\nLast line"
    out, notes = nexus_collections.expand_text(text, _fetch=lambda d, s, r: REV)
    lines = out.splitlines()
    assert lines == ["SkyUI | 12604", "# --- The Great Cities ---",
                     "Great Town of Karthwasten | https://www.nexusmods.com/skyrimspecialedition/mods/37471?tab=files&file_id=232153",
                     "Last line"]
    assert notes == [("info", "Collection The Great Cities (revision 3): 1 files, 1 optional left out")]
    with_id, _ = parser.parse(out)
    pinned = [e for e in with_id if e.mod_id == 37471][0]
    assert pinned.file_id == 232153 and pinned.separator.startswith("The Great Cities")
    full, _ = nexus_collections.expand_text(text, optional=True, _fetch=lambda d, s, r: REV)
    assert "Optional / Thing | https://www.nexusmods.com/skyrimspecialedition/mods/5?tab=files&file_id=9" in full


def test_other_games_and_missing_collections_are_left_alone(monkeypatch):
    monkeypatch.setitem(config.settings, "game_domain", "skyrimspecialedition")

    def missing(d, s, r):
        raise ValueError("Collection zz was not found (or is hidden)")
    out, notes = nexus_collections.expand_text("nexusmods.com/games/fallout4/collections/aa\nnexusmods.com/games/skyrimspecialedition/collections/zz", _fetch=missing)
    assert out.splitlines()[0].endswith("fallout4/collections/aa")
    assert [n[0] for n in notes] == ["warn", "fail"]
