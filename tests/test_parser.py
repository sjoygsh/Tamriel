"""Tests for the freeform mod-list parser."""
from nd import parser


def test_section_header_sets_separator():
    with_id, needs = parser.parse("# --- Visuals ---\nSome Mod Name")
    assert needs[0].separator == "Visuals_separator"


def test_url_extracts_mod_id():
    with_id, needs = parser.parse("https://www.nexusmods.com/skyrimspecialedition/mods/12345")
    assert with_id and with_id[0].mod_id == 12345
    assert not needs


def test_name_pipe_id():
    with_id, needs = parser.parse("Skyland AIO | 34698")
    assert with_id[0].mod_id == 34698
    assert with_id[0].name == "Skyland AIO"


def test_id_pipe_name():
    with_id, needs = parser.parse("34698 | Skyland AIO")
    assert with_id[0].mod_id == 34698
    assert with_id[0].name == "Skyland AIO"


def test_bare_id():
    with_id, needs = parser.parse("266")
    assert with_id[0].mod_id == 266
    assert with_id[0].name == "Mod_266"


def test_bare_name_needs_search():
    with_id, needs = parser.parse("Immersive Citizens")
    assert not with_id
    assert needs[0].mod_id is None
    assert needs[0].name == "Immersive Citizens"


def test_author_hint_split():
    with_id, needs = parser.parse("Skyland by SkyrimGuy")
    assert needs[0].name == "Skyland"
    assert needs[0].author == "SkyrimGuy"


def test_author_hint_with_id():
    with_id, needs = parser.parse("Skyland by SkyrimGuy | 34698")
    assert with_id[0].mod_id == 34698
    assert with_id[0].name == "Skyland"
    assert with_id[0].author == "SkyrimGuy"


def test_comment_lines_skipped():
    with_id, needs = parser.parse("# just a comment\n\n   \nReal Mod")
    assert len(needs) == 1
    assert needs[0].name == "Real Mod"


def test_low_mod_id_parses_as_id():
    # USSEP is mod 266 — a 3-digit ID must be recognised, not name-searched.
    with_id, needs = parser.parse("266")
    assert with_id and with_id[0].mod_id == 266
    assert not needs


def test_two_digit_id():
    with_id, needs = parser.parse("99")
    assert with_id and with_id[0].mod_id == 99


def test_single_digit_stays_a_name():
    # A lone digit is too ambiguous (numbered-list artifact) -> treated as name.
    with_id, needs = parser.parse("9")
    assert not with_id
    assert needs[0].name == "9"


def test_blank_input():
    with_id, needs = parser.parse("")
    assert with_id == [] and needs == []


def test_typographic_punctuation_is_made_plain():
    """Nexus search finds nothing for a curly apostrophe."""
    _, needs = parser.parse("Dlizzio’s Mesh Fixes\nSpiders – Transparency Fix")
    assert [e.name for e in needs] == ["Dlizzio's Mesh Fixes", "Spiders - Transparency Fix"]


def test_translation_marker_is_stripped_and_remembered():
    with_id, needs = parser.parse("SkyUI T\nSkyUI [T]\nSkyUI\nSkyUI | 12604 T\nModel T Ford")
    assert [(e.name, e.translations) for e in needs] == [
        ("SkyUI", True), ("SkyUI", True), ("SkyUI", False), ("Model T Ford", False)]
    assert [(e.mod_id, e.name, e.translations) for e in with_id] == [(12604, "SkyUI", True)]


def test_link_file_id_pins_the_file():
    with_id, _ = parser.parse("Name | https://www.nexusmods.com/skyrimspecialedition/mods/115649?tab=files&file_id=519514")
    assert (with_id[0].mod_id, with_id[0].file_id, with_id[0].name) == (115649, 519514, "Name")
    with_id, _ = parser.parse("https://www.nexusmods.com/skyrimspecialedition/mods/37854?tab=files&show_file=148389")
    assert (with_id[0].mod_id, with_id[0].file_id) == (37854, 148389)


def test_name_id_file_triple():
    with_id, _ = parser.parse("Some Mod | 46531 | 192116")
    assert (with_id[0].mod_id, with_id[0].file_id) == (46531, 192116)


def test_legendary_edition_link_is_searched_by_name():
    with_id, needs = parser.parse("Moss Rocks | https://www.nexusmods.com/skyrim/mods/103546?tab=files")
    assert not with_id and needs[0].name == "Moss Rocks"
