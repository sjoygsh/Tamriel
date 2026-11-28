"""Tests for the Nexus API cache + file-selection logic.

Network is never touched: `_request` is monkeypatched where needed.
"""
import time

from nd import nexus_api


def test_select_best_file_prefers_main():
    files = [
        {"file_id": 1, "category_name": "OPTIONAL"},
        {"file_id": 2, "category_name": "MAIN"},
        {"file_id": 3, "category_name": "UPDATE"},
    ]
    best = nexus_api.select_best_file(files)
    assert best["file_id"] == 2


def test_select_best_file_skips_old_archived():
    files = [
        {"file_id": 9, "category_name": "OLD_VERSION"},
        {"file_id": 8, "category_name": "ARCHIVED"},
        {"file_id": 7, "category_name": "OPTIONAL"},
    ]
    best = nexus_api.select_best_file(files)
    assert best["file_id"] == 7


def test_select_best_file_empty():
    assert nexus_api.select_best_file([]) is None


def test_select_best_file_newest_main_wins():
    files = [
        {"file_id": 100, "category_name": "MAIN"},
        {"file_id": 200, "category_name": "MAIN"},
    ]
    # Within MAIN, higher file_id (newer) should sort first.
    assert nexus_api.select_best_file(files)["file_id"] == 200


def test_cache_roundtrip(isolated_data):
    nexus_api.cache_put(555, {"name": "Cached Mod", "mod_downloads": 42})
    got = nexus_api.cache_get(555)
    assert got["name"] == "Cached Mod"


def test_cache_expiry(isolated_data, monkeypatch):
    nexus_api.cache_put(777, {"name": "Old"})
    # Force the row's age beyond TTL by pretending lots of time passed.
    real = time.time()
    monkeypatch.setattr(time, "time", lambda: real + nexus_api._TTL_SECONDS + 10)
    assert nexus_api.cache_get(777) is None


def test_get_mod_meta_uses_cache_before_network(isolated_data, monkeypatch):
    nexus_api.cache_put(321, {"name": "FromCache"})

    def _boom(*a, **k):
        raise AssertionError("network should not be hit on cache hit")

    monkeypatch.setattr(nexus_api, "_request", _boom)
    assert nexus_api.get_mod_meta(321)["name"] == "FromCache"


def test_request_returns_none_without_key(isolated_data, monkeypatch):
    monkeypatch.setattr(nexus_api.config, "api_key", lambda: "")
    assert nexus_api._request("games/x/mods/1.json") is None


def _http_error(code):
    import urllib.error
    return urllib.error.HTTPError("https://api.nexusmods.com", code, "x", {}, None)


def test_request_waits_and_retries_when_rate_limited(isolated_data, monkeypatch):
    calls, sleeps = [], []

    class Ok:
        status = 200
        def __enter__(self): return self
        def __exit__(self, *a): return False
        def read(self): return b'{"name": "SkyUI"}'

    def fake_urlopen(req, timeout=0):
        calls.append(req)
        if len(calls) == 1:
            raise _http_error(429)
        return Ok()

    nexus_api.config.settings["rate_limit_wait"] = 7.0
    monkeypatch.setattr(nexus_api.urllib.request, "urlopen", fake_urlopen)
    monkeypatch.setattr(nexus_api.time, "sleep", sleeps.append)
    assert nexus_api._request("games/x/mods/1.json") == {"name": "SkyUI"}
    assert len(calls) == 2 and sleeps == [7.0]


def test_request_does_not_retry_missing_or_forbidden(isolated_data, monkeypatch):
    for code in (401, 403, 404):
        calls = []

        def fake_urlopen(req, timeout=0):
            calls.append(req)
            raise _http_error(code)

        monkeypatch.setattr(nexus_api.urllib.request, "urlopen", fake_urlopen)
        monkeypatch.setattr(nexus_api.time, "sleep", lambda s: None)
        assert nexus_api._request("games/x/mods/1.json") is None
        assert len(calls) == 1


def test_removed_files_are_never_selected():
    """Nexus reports a removed file with no category at all."""
    files = [{"file_id": 9, "category_name": None}, {"file_id": 3, "category_name": "OPTIONAL"}]
    assert nexus_api.select_best_file(files)["file_id"] == 3
    assert nexus_api.select_best_file(files[:1]) is None


def test_files_carry_the_chain_of_versions_they_belong_to(monkeypatch):
    monkeypatch.setattr(nexus_api, "_request", lambda endpoint: {
        "files": [{"file_id": 1, "name": "Parallax meshes"}, {"file_id": 2, "name": "Parallax meshes"},
                  {"file_id": 3, "name": "parallax stuff"}, {"file_id": 7, "name": "Main"}],
        "file_updates": [{"old_file_id": 1, "new_file_id": 2}, {"old_file_id": 2, "new_file_id": 3}]})
    assert [f["chain"] for f in nexus_api.get_mod_files(5)] == [3, 3, 3, 7]
