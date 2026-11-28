"""Tests for the mod-search resolver (API-first, overlay fallback).

No real browser: page objects are faked with an async `evaluate`.
"""
import asyncio

from nd import search


def test_ids_from_results_dedup_and_cap():
    results = [{"mod_id": 1}, {"mod_id": 1}, {"id": 2}, {"mod_id": 3}, {"name": "no id"}]
    assert search._ids_from_results(results, 2) == [1, 2]
    assert search._ids_from_results(results, 10) == [1, 2, 3]
    assert search._ids_from_results([], 5) == []
    assert search._ids_from_results(None, 5) == []


class _EvalPage:
    """Fake Playwright page whose evaluate() returns a canned value."""
    def __init__(self, value):
        self._value = value

    async def evaluate(self, js, arg=None):
        return self._value


def test_search_api_parses_results():
    page = _EvalPage({"results": [{"mod_id": 12604, "name": "SkyUI"},
                                   {"mod_id": 5, "name": "x"}]})
    assert asyncio.run(search._search_api(page, "SkyUI", 5)) == [12604, 5]


def test_search_api_handles_error_payload():
    assert asyncio.run(search._search_api(_EvalPage({"error": 403}), "x", 5)) == []


def test_search_api_handles_garbage():
    assert asyncio.run(search._search_api(_EvalPage(None), "x", 5)) == []


def test_is_logged_in_true_false():
    assert asyncio.run(search.is_logged_in(_EvalPage(True))) is True
    assert asyncio.run(search.is_logged_in(_EvalPage(False))) is False


def test_search_candidates_prefers_api(monkeypatch):
    async def fake_api(page, q, n):
        return [1, 2]

    async def fake_overlay(page, q, n):
        raise AssertionError("overlay must not run when API returns results")

    monkeypatch.setattr(search, "_search_api", fake_api)
    monkeypatch.setattr(search, "_search_overlay", fake_overlay)
    assert asyncio.run(search.search_candidates(None, "q", 5)) == [1, 2]


def test_search_candidates_falls_back_to_overlay(monkeypatch):
    async def fake_api(page, q, n):
        return []

    async def fake_overlay(page, q, n):
        return [99]

    monkeypatch.setattr(search, "_search_api", fake_api)
    monkeypatch.setattr(search, "_search_overlay", fake_overlay)
    assert asyncio.run(search.search_candidates(None, "q", 5)) == [99]


def test_graphql_search_uses_game_filter_and_parses_mod_ids():
    class Page:
        async def evaluate(self, js, arg):
            assert arg['game'] == 'skyrimspecialedition'
            assert arg['count'] == 5
            assert arg['q'] == 'SkyUI'
            assert 'nameStemmed' in arg['query']
            assert 'search.nexusmods.com' not in js
            return {'data': {'mods': {'nodes': [{'modId': 12604}, {'modId': 5}]}}}
    assert asyncio.run(search._search_api(Page(), 'SkyUI', 5)) == [12604, 5]


def test_graphql_errors_are_not_candidates():
    assert asyncio.run(search._search_api(_EvalPage({'errors':[{'message':'rate limit'}]}), 'x', 5)) == []


def test_search_mods_keeps_names_and_tags_and_tells_failure_from_no_results():
    page = _EvalPage({"data": {"mods": {"nodes": [
        {"modId": 95203, "name": "Particle Patch for ENB (PTBR)", "tags": [{"name": "Translation"}]},
        {"modId": 65720, "name": "Particle Patch", "tags": None}]}}})
    assert asyncio.run(search.search_mods(page, "x")) == [
        {"mod_id": 95203, "name": "Particle Patch for ENB (PTBR)", "tags": ["Translation"]},
        {"mod_id": 65720, "name": "Particle Patch", "tags": []}]
    assert asyncio.run(search.search_mods(_EvalPage({"data": {"mods": {"nodes": []}}}), "x")) == []
    assert asyncio.run(search.search_mods(_EvalPage({"error": 503}), "x")) is None


def test_overlay_is_not_driven_for_a_genuine_empty_result(monkeypatch):
    """Relaxed queries come back empty all the time; each must not cost a UI search."""
    async def overlay(page, query, top_n):
        raise AssertionError("overlay used")
    monkeypatch.setattr(search, "_search_overlay", overlay)
    assert asyncio.run(search.find_mods(_EvalPage({"data": {"mods": {"nodes": []}}}), "x")) == []


def test_relaxed_queries_drop_trailing_words_but_keep_two():
    assert search.relaxed_queries("Particle Patch for ENB") == ["Particle Patch"]
    assert search.relaxed_queries("Assorted Mesh Fixes parallax meshes") == [
        "Assorted Mesh Fixes parallax", "Assorted Mesh Fixes", "Assorted Mesh"]
    assert search.relaxed_queries("SkyUI") == search.relaxed_queries("Legacy of the Dragonborn") == []


def test_translations_are_recognised_by_tag_or_title():
    for title in ("Particle Patch for ENB (PTBR)", "Particle Patch for ENB - Simplified Chinese",
                  "Archived - Particle Patch for ENB - Polish Translation", "SkyUI  CHS", "SkyUI - RU",
                  "Particle Patch for ENB in Spanish by xlwarrior v1.0.5",
                  "Wiseman303's Flora Fixes - Revamped Deutsch", "Particle Patch - Traduzione Italiana"):
        assert search.is_translation(title), title
    for title in ("Particle Patch", "Chinese Stealth Armor", "Weapon Polish Kit", "Russian Winter Overhaul",
                  "SkyUI - VR", "Dagger Display Patch For Particle Patch For ENB", "Fixed IT"):
        assert not search.is_translation(title), title
    assert search.is_translation("Some Mod", ["Lighting", "Translation"])
    assert not search.is_translation("SkyUI - Spanish", ["Translation"], query="SkyUI Spanish")


def test_signed_in_is_what_the_page_shows_never_the_cookie(monkeypatch):
    """Nexus hands logged-out visitors a nexusmods_session cookie as well."""
    import asyncio
    real_sleep = asyncio.sleep
    monkeypatch.setattr(search.asyncio, "sleep", lambda s: real_sleep(0))

    class Page:
        def __init__(self, answers):
            self.answers = list(answers)
            self.context = None              # cookies are never consulted
        async def evaluate(self, js):
            return self.answers.pop(0) if len(self.answers) > 1 else self.answers[0]

    assert asyncio.run(search.is_logged_in(Page([None, None, True]))) is True     # header rendered late
    assert asyncio.run(search.is_logged_in(Page([None, False]))) is False
    assert asyncio.run(search.is_logged_in(Page([None]))) is False                # never rendered
