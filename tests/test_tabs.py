"""Nexus pages open in browsers become list lines."""
import json
import os

import lz4.block

from nd import config, tabs


def mozlz4(obj) -> bytes:
    raw = json.dumps(obj).encode()
    return b"mozLz40\0" + lz4.block.compress(raw)   # compress() prepends the size


def test_firefox_session_reads_the_page_each_tab_shows(tmp_path, monkeypatch):
    prof = tmp_path / "Mozilla" / "Firefox" / "Profiles" / "abc.default-release" / "sessionstore-backups"
    prof.mkdir(parents=True)
    (prof / "recovery.jsonlz4").write_bytes(mozlz4({"windows": [{"tabs": [
        {"index": 2, "entries": [{"url": "https://www.nexusmods.com/skyrimspecialedition/mods/1", "title": "old"},
                                 {"url": "https://www.nexusmods.com/skyrimspecialedition/mods/156420",
                                  "title": "QH Verdant Phoenix Cloth UBE Conversion at Skyrim Special Edition Nexus - Mods and Community"}]},
        {"index": 1, "entries": [{"url": "https://example.com", "title": "x"}]}]}]}))
    files = tabs.firefox_session_files(tmp_path)
    assert len(files) == 1
    pairs = tabs.firefox_tabs(files[0])
    assert pairs[0][0].endswith("/mods/156420")
    rows = tabs.collect(pairs)
    assert rows == [{"mod_id": 156420, "file_id": None, "name": "QH Verdant Phoenix Cloth UBE Conversion",
                     "url": "https://www.nexusmods.com/skyrimspecialedition/mods/156420"}]


def test_chromium_session_links_keep_file_ids_and_skip_other_games(tmp_path):
    blob = (b"\x00\x10junk https://www.nexusmods.com/skyrimspecialedition/mods/100646?tab=files&file_id=425889\x00"
            b"https://www.nexusmods.com/skyrim/mods/5\x00https://www.nexusmods.com/skyrimspecialedition/mods/100646\x00")
    s = tmp_path / "Microsoft" / "Edge" / "User Data" / "Default" / "Sessions"
    s.mkdir(parents=True)
    (s / "Session_1").write_bytes(blob)
    files = tabs.chromium_session_files(tmp_path)
    rows = tabs.collect(tabs.chromium_urls(files[0]))
    assert [(r["mod_id"], r["file_id"]) for r in rows] == [(100646, 425889), (100646, None)]
    assert rows[0]["url"].endswith("/mods/100646?tab=files&file_id=425889")


def test_names_are_filled_from_nexus(monkeypatch):
    monkeypatch.setattr(tabs.nexus_api, "graphql", lambda q, v: {"legacyMods": {"nodes": [{"modId": "7", "name": "Seven"}]}})
    rows = tabs.fill_names([{"mod_id": 7, "file_id": None, "url": "u", "name": ""},
                            {"mod_id": 8, "file_id": None, "url": "u", "name": "Kept"}])
    assert [r["name"] for r in rows] == ["Seven", "Kept"]


def test_a_closed_firefox_session_is_read_from_sessionstore(tmp_path):
    prof = tmp_path / "Mozilla" / "Firefox" / "Profiles" / "x.default"
    prof.mkdir(parents=True)
    (prof / "sessionstore.jsonlz4").write_bytes(mozlz4({"windows": [{"tabs": [{"index": 1, "entries": [
        {"url": "https://www.nexusmods.com/skyrimspecialedition/mods/42", "title": "T"}]}]}]}))
    assert [r["mod_id"] for r in tabs.collect(tabs.firefox_tabs(tabs.firefox_session_files(tmp_path)[0]))] == [42]
