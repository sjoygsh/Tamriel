"""Resolving list lines that no mod title matches word for word.

A small fake Nexus stands in for search and metadata. Its search has the real
one's defining property: a title is a hit only if it contains every word.
"""
import asyncio
import re
import time

import pytest

from nd import config, downloader, nexus_api, parser, persistence, search, tiebreaker
from nd.api import Api

_TITLES = {
    65720:  "Particle Patch",
    95203:  "Particle Patch for ENB (PTBR)",
    66495:  "Particle Patch for ENB - Simplified Chinese",
    108407: "Dagger Display Patch For Particle Patch For ENB",
    76417:  "Dark Elf Lantern ENB Light - Particle Patch for ENB - Patch",
    36198:  "Less Distracting Blowing Snow Effects for ENB Particle Patch",
    32117:  "Assorted mesh fixes",
    62900:  "Cities of the North - Assorted Mesh Fixes Patch",
    117921: "Static Mesh Improvement Mod - SMIM - Complex Parallax Addon",
    659:    "Static Mesh Improvement Mod - SMIM",
    55543:  "Static Mesh Improvement Mod Improvement Mod",
    69150:  "A collection of mesh patches by Andrias Bartlett",
    45597:  "Mesh Patch for Various Mods",
    12604:  "SkyUI",
    95983:  "SkyUI - Spanish",
    85055:  "Little Things",
    67880:  "LITTLE THINGS by someone",
    45999:  "Diziet's Little Things",
    500:    "Sanguine - Enhanced Blood Retexture",
    501:    "Enhanced Blood Textures",
    502:    "SC - Cubemaps",
}
_TAGS = {95203: ["Translation", "Portuguese"], 66495: ["Translation"], 95983: ["Translation"]}
_POPULAR = {67880: 1_100_000, 659: 17_000_000, 55543: 2_600_000, 65720: 2_000_000, 32117: 900_000, 117921: 300_000, 12604: 9_000_000}


def _file(file_id, name, category, chain=None):
    return {"file_id": file_id, "name": name, "category_name": category,
            "file_name": f"{name}-{file_id}.7z", "chain": chain or file_id}


_FILES = {
    65720: [_file(1, "Particle Patch for ENB", "ARCHIVED"),            # discontinued: the mod's old name
            _file(2, "Particle Patch", "MAIN"),
            _file(3, "Glow Maps for ENB", "OPTIONAL")],
    32117: [_file(10, "Assorted Mesh Fixes", "MAIN"),
            _file(11, "Assorted Mesh Fixes parallax meshes", "OLD_VERSION", chain=12),
            _file(12, "Assorted Mesh Fixes - parallax stuff (unsupported)", "OPTIONAL")],
    117921: [_file(20, "SMIM - Complex Parallax Addon FOMOD", "MAIN"),
             _file(21, "Patch - SMIM Improvement Mod", "OPTIONAL"),
             _file(22, "Patch - SMIM Quality Addon", "OPTIONAL")],
    # Group pages: many patches, each its own main file; older ones archived.
    69150: [_file(30, "Assorted mesh fixes - UMF - SMIM QA - SMIM IM", "ARCHIVED", chain=31),
            _file(31, "Assorted mesh fixes - UMFi - SMIM QA - SMIM IM", "MAIN"),
            _file(32, "Assorted mesh fixes - Major Cities Mesh Overhaul", "MAIN"),
            _file(33, "Unofficial Material Fix - SMIM - Quality Addon", "MAIN"),
            _file(34, "Assorted mesh fixes - Unofficial Material Fix - SMIM - Quality Addon (parallax)", "ARCHIVED"),
            _file(35, "Assorted mesh fixes - Unofficial Material Fix - SMIM - Quality Addon (parallax)", "ARCHIVED"),
            _file(36, "Windhelm Fake Windows Fix - Assorted mesh fixes", None)],        # removed
    500: [_file(50, "Sanguine - Enhanced Blood Retexture 2K", "MAIN"),
          _file(51, "Sanguine - Enhanced Blood Retexture 8K", "MAIN")],
    501: [_file(52, "_Enhanced Blood Textures (LITE VERSION)", "MAIN"),
          _file(53, "Enhanced Blood Textures", "MAIN")],
    502: [_file(54, "SC - Cubemaps - 512", "MAIN"), _file(55, "SC - Cubemaps - 1024", "MAIN")],
    45597: [_file(40, "SMIM - Assorted Mesh Fixes Patch", "ARCHIVED"),
            _file(41, "SMIM - Quality Addon - Unofficial Material Fix Patch", "ARCHIVED"),
            _file(42, "Mesh Patch For Various Mods", "MAIN")],
}


def _words(text):
    return set(re.sub(r"[^\w\s]", " ", text.lower()).split())


@pytest.fixture
def nexus(isolated_data, monkeypatch):
    searches = []

    async def find_mods(page, query, count=20):
        searches.append(query)
        return [{"mod_id": mid, "name": title, "tags": _TAGS.get(mid, [])}
                for mid, title in _TITLES.items() if _words(query) <= _words(title)]

    def meta(mod_id, force=False):
        downloads = _POPULAR.get(mod_id, 500)
        return {"mod_id": mod_id, "name": _TITLES[mod_id], "author": "someone", "summary": "",
                "mod_downloads": downloads, "mod_unique_downloads": downloads,
                "endorsement_count": downloads // 20, "status": "published",
                "updated_timestamp": int(time.time()) - 86400 * 30}

    monkeypatch.setattr(search, "find_mods", find_mods)
    monkeypatch.setattr(nexus_api, "get_mod_meta", meta)
    monkeypatch.setattr(nexus_api, "get_mod_files", lambda mod_id: _FILES.get(mod_id, []))
    monkeypatch.setattr(tiebreaker, "disambiguate", lambda name, scored: None)
    monkeypatch.setenv("ND_DISABLE_LTR", "1")
    monkeypatch.setitem(config.settings, "group_pages", "")
    return searches


def _resolve(text, api=None):
    api = api or Api()
    with_id, needs = parser.parse(text)
    resolved = asyncio.run(api._resolve_with_scoring(None, needs, with_id))
    return api, {e.name: (e.mod_id, e.file_id) for e in resolved}


def test_renamed_mod_is_found_by_dropping_trailing_words(nexus):
    """Only translations and patches still carry the old name in their title."""
    api, resolved = _resolve("Particle Patch for ENB")
    assert resolved == {"Particle Patch for ENB": (65720, None)}
    assert nexus == ["Particle Patch for ENB", "Particle Patch"]
    assert not api._review_queue


def test_line_naming_a_renamed_optional_file_downloads_that_file(nexus):
    api, resolved = _resolve("Assorted mesh fixes\nAssorted Mesh Fixes parallax meshes")
    assert resolved == {"Assorted mesh fixes": (32117, None),
                        "Assorted Mesh Fixes parallax meshes": (32117, 12)}
    assert persistence.load_name_cache()["assorted mesh fixes parallax meshes"] == {
        "mod_id": 32117, "file_id": 12,
        "file_name": "Assorted Mesh Fixes - parallax stuff (unsupported)"}


def test_file_is_found_under_another_mod_from_the_same_list(nexus):
    """The line shares no searchable title; its parent is two lines up."""
    api, resolved = _resolve("Static Mesh Improvement Mod Complex Parallax Addon\n"
                             "Patch SMIM Improvement Mod")
    assert resolved["Patch SMIM Improvement Mod"] == (117921, 21)
    # ... and a parent given by id serves just as well.
    api, resolved = _resolve("Parallax Addon | 117921\nPatch SMIM Improvement Mod")
    assert resolved["Patch SMIM Improvement Mod"] == (117921, 21)


def test_unexplained_extra_words_go_to_review_not_to_the_parent_mod(nexus):
    """Silently taking "Assorted mesh fixes" would hide that the patch was never found."""
    api, resolved = _resolve("Assorted mesh fixes UMF SMIM QA SMIM IM")
    assert resolved == {}
    item = api._review_queue["assorted mesh fixes umf smim qa smim im"]
    assert item["candidates"][0]["mod_id"] == 32117
    assert api.get_results()["failed"] == []


def test_another_mods_patch_does_not_outrank_a_mod_of_that_name(nexus):
    """The line is a mod's own name; "Patch - SMIM Improvement Mod" is not an answer."""
    api, picked = _resolve("Static Mesh Improvement Mod Complex Parallax Addon\nStatic Mesh Improvement Mod")
    assert picked["Static Mesh Improvement Mod"] == (659, None) and not api._review_queue


def test_nothing_related_is_reported_as_not_found(nexus):
    api, resolved = _resolve("Completely Unknown Thing Nobody Made")
    assert resolved == {} and not api._review_queue
    assert api.get_results()["failed"] == [
        {"name": "Completely Unknown Thing Nobody Made", "detail": "not found on Nexus", "stage": "search"}]


def _candidate_ids(line):
    entry = parser.parse(line)[1][0]
    scored, _, _ = asyncio.run(Api()._candidates(None, entry, 5, 0.85, 1.3))
    return {s.mod_id for s in scored}


def test_translations_are_hidden_unless_the_line_is_marked(nexus):
    assert _candidate_ids("SkyUI") == {12604}
    assert _candidate_ids("SkyUI T") == {12604, 95983}
    # Naming the language is asking for it.
    assert _candidate_ids("SkyUI Spanish") == {95983}


def test_marked_and_unmarked_lines_are_remembered_separately(nexus):
    api = Api()
    api._review_queue["skyui"] = {"query": "SkyUI", "key": "skyui [t]", "translations": True,
                                  "author": None, "section": "UI", "candidates": [{"mod_id": 95983}]}
    api.confirm_pick("SkyUI", 95983)
    assert persistence.load_name_cache() == {"skyui [t]": 95983}
    assert _resolve("SkyUI")[1] == {"SkyUI": (12604, None)}
    assert _resolve("SkyUI T")[1] == {"SkyUI": (95983, None)}


def test_confirming_a_file_pins_and_enqueues_that_file(nexus):
    api = Api()
    api._worker_active = True
    api._review_queue["some patch"] = {
        "query": "Some Patch", "key": "some patch", "author": None, "section": "Fixes",
        "candidates": [{"mod_id": 117921, "file_id": 22, "name": "Patch - SMIM Quality Addon"}]}
    api.confirm_pick("Some Patch", 117921, 22)
    entry = api._pop_confirmed()
    assert (entry.mod_id, entry.file_id, entry.file_name) == (117921, 22, "Patch - SMIM Quality Addon")
    assert persistence.load_training_log() == []
    # A later run takes the pinned file without searching again.
    nexus.clear()
    _, resolved = _resolve("Some Patch")
    assert resolved == {"Some Patch": (117921, 22)} and nexus == []


def _entry(mod_id, name, file_id=None, file_name=""):
    return parser.ParsedEntry(mod_id, name, "Unsorted_separator", None, False, file_id, file_name)


def test_extra_file_is_not_skipped_because_its_mod_is_present(nexus, isolated_data):
    downloads, mods = isolated_data["downloads"], isolated_data["mods"]
    (downloads / "Assorted Mesh Fixes-10.7z").write_text("x")
    (downloads / "Assorted Mesh Fixes-10.7z.meta").write_text(
        "[General]\nmodID=32117\nfileID=10\nfileCategory=1\n")
    (mods / "Assorted mesh fixes").mkdir()
    (mods / "Assorted mesh fixes" / "meta.ini").write_text(
        "[General]\nmodid=32117\n\n[installedFiles]\n1\\modid=32117\nsize=1\n1\\fileid=10\n")
    api = Api()
    installed = (persistence.existing_mods(), persistence.installed_mod_ids(),
                 persistence.installed_file_ids())
    main, extra = _entry(32117, "Assorted mesh fixes"), _entry(32117, "AMF parallax", 12, "parallax stuff")

    assert api._skip_reason(main, installed, True) == "installed"
    assert api._skip_reason(main, None, True) == "downloaded"
    assert api._skip_reason(main, None, False) == ""
    assert api._skip_reason(extra, installed, True) == ""

    # Once the extra file itself is downloaded (known here only by Nexus's
    # archive name), then installed, it is skipped too.
    (downloads / _FILES[32117][2]["file_name"]).write_text("x")
    assert api._skip_reason(extra, installed, True) == "downloaded"
    (mods / "Assorted mesh fixes" / "meta.ini").write_text(
        "[General]\nmodid=32117\n\n[installedFiles]\n1\\modid=32117\nsize=1\n1\\fileid=12\n")
    installed = (persistence.existing_mods(), persistence.installed_mod_ids(),
                 persistence.installed_file_ids())
    assert api._skip_reason(extra, installed, True) == "installed"


def test_downloaded_patch_does_not_pass_for_the_mod_itself(isolated_data):
    downloads = isolated_data["downloads"]
    (downloads / "Patch - SMIM Improvement Mod-117921-1-0-1714241420.7z").write_text("x")
    (downloads / "Patch - SMIM Improvement Mod-117921-1-0-1714241420.7z.meta").write_text(
        "[General]\nmodID=117921\nfileID=21\nfileCategory=3\n")
    assert persistence.already_downloaded(117921) is None
    assert persistence.already_downloaded(117921, 21)
    assert persistence.already_downloaded(117921, 22) is None
    # Nor does an archived patch fetched from a group page.
    (downloads / "SMIM - Assorted Mesh Fixes Patch-45597-1-01-1613099926.7z").write_text("x")
    (downloads / "SMIM - Assorted Mesh Fixes Patch-45597-1-01-1613099926.7z.meta").write_text(
        "[General]\nmodID=45597\nfileID=40\nfileCategory=7\n")
    assert persistence.already_downloaded(45597) is None
    assert persistence.already_downloaded(45597, 40)


# ----- group pages ---------------------------------------------------------
@pytest.fixture
def groups(nexus, monkeypatch):
    monkeypatch.setitem(config.settings, "group_pages",
                        "69150, https://www.nexusmods.com/skyrimspecialedition/mods/45597?tab=files")
    return nexus


def test_group_pages_are_read_from_ids_and_urls(groups):
    assert config.group_pages() == [69150, 45597]


def test_patch_is_found_as_a_main_file_of_a_group_page(groups):
    """No search returns the page; the line is one of its many main files,
    under the name an earlier version of that file had."""
    api, resolved = _resolve("Assorted mesh fixes\nAssorted mesh fixes UMF SMIM QA SMIM IM")
    assert resolved["Assorted mesh fixes UMF SMIM QA SMIM IM"] == (69150, 31)
    assert not api._review_queue


def test_archived_file_is_offered_in_review_never_taken(groups):
    line = "Assorted mesh fixes Unofficial Material Fix SMIM Quality Addon (parallax)"
    api, resolved = _resolve(line)
    assert resolved == {}
    top = api._review_queue[line.lower()]["candidates"][0]
    # The newest upload of that name, flagged; the removed file is never offered.
    assert (top["mod_id"], top["file_id"], top["archived"], top["category"]) == (69150, 35, True, "archived")
    assert 36 not in {c.get("file_id") for c in api._review_queue[line.lower()]["candidates"]}


def test_archived_patch_comes_with_its_pages_one_current_download(groups):
    api, _ = _resolve("SMIM Assorted Mesh Fixes Patch")
    candidates = api._review_queue["smim assorted mesh fixes patch"]["candidates"]
    assert (candidates[0]["file_id"], candidates[0]["archived"]) == (40, True)
    assert any(c["mod_id"] == 45597 and c.get("current") and not c.get("file_id") for c in candidates)


def test_confirmed_archived_file_is_downloaded(groups, monkeypatch):
    sent = []

    async def download_file(page, mod_id, file_id, name, **kwargs):
        sent.append((mod_id, file_id))
        return True

    monkeypatch.setattr(downloader, "download_file", download_file)
    api = Api()
    assert asyncio.run(api._download_one(None, _entry(45597, "patch", 40, "x"), {})) is True
    # A removed file cannot be had at all.
    assert asyncio.run(api._download_one(None, _entry(69150, "gone", 36, "x"), {})) is False
    assert sent == [(45597, 40)]
    # A file MO2 already holds unfinished is not asked for again.
    (config.downloads_dir() / "SMIM - Quality Addon - Unofficial Material Fix Patch-41.7z.unfinished").write_bytes(b"")
    assert asyncio.run(api._download_one(None, _entry(45597, "stuck", 41, "x"), {})) is False
    assert sent == [(45597, 40)] and "unfinished" in api.get_results()["failed"][-1]["detail"]


def test_none_of_these_looks_wider_once_then_fails(groups):
    """The second look takes looser matches and leaves out what was already shown."""
    line = "Major Cities Overhaul for Assorted fixes"
    api = Api()
    api._review_queue[line.lower()] = {"query": line, "key": line.lower(), "author": None, "section": "Fixes",
                                       "attempt": 1, "candidates": [{"mod_id": 32117}]}
    assert api.reject_review(line) == "review"
    item = api._review_queue[line.lower()]
    assert item["attempt"] == 2 and item["candidates"][0]["file_id"] == 32
    assert api.get_results()["failed"] == []
    assert api.reject_review(line) == "failed"
    assert not api._review_queue
    assert api.get_results()["failed"] == [{"name": line, "detail": "no candidate was right", "stage": "match"}]

    # With nothing new to show, the first rejection already fails it.
    api._review_queue["zzz"] = {"query": "zzz", "section": "Fixes", "candidates": []}
    assert api.reject_review("zzz") == "failed"


def test_skipping_in_review_is_counted_as_skipped(nexus):
    api = Api()
    api._review_queue["some mod"] = {"query": "Some Mod", "candidates": []}
    api.skip_review("Some Mod")
    assert api.get_results()["skipped"] == [{"name": "Some Mod", "detail": "skipped in Review"}]


def test_near_tie_goes_to_the_mod_the_line_names_outright(nexus):
    # "... - SMIM" is the title's own acronym; the runner-up merely contains the name.
    _, picked = _resolve("Static Mesh Improvement Mod")
    assert picked == {"Static Mesh Improvement Mod": (659, None)}


def test_same_name_goes_to_the_vastly_more_used_mod(nexus):
    _, picked = _resolve("LITTLE THINGS")
    assert picked == {"LITTLE THINGS": (67880, None)}


def test_one_of_several_main_files_is_chosen_by_the_lines_words_or_the_mods_name(nexus):
    api = Api()
    assert api._main_file(_entry(500, "Sanguine Enhanced Blood Retexture 2K")).file_id == 50
    assert api._main_file(_entry(501, "Enhanced Blood Textures")).file_id == 53
    assert api._main_file(_entry(12604, "SkyUI")).file_id is None        # one main file: nothing to choose
    assert not api._review_queue


def test_several_main_files_with_nothing_to_tell_them_apart_go_to_review(nexus):
    api = Api()
    assert api._main_file(_entry(502, "SC Cubemaps")) is None
    assert [c["file_id"] for c in api._review_queue["sc cubemaps"]["candidates"]] == [54, 55]
    assert api._main_file(_entry(502, "SC Cubemaps"), ask=False).file_id is None
