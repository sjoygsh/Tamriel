"""The "Copy report" text: scrubbing, format, and reading it back."""
import tomllib
from pathlib import Path

import nd
from nd import api as api_mod, config, report

ROOT = Path(__file__).resolve().parents[1]
INFO = {"version": "1.0.1", "windows": "Windows-11", "mo2": "2.5.2", "game": "1.6.1170.0", "browser": "builtin"}


def test_version_matches_pyproject():
    meta = tomllib.loads((ROOT / "pyproject.toml").read_text("utf-8"))
    assert meta["project"]["version"] == nd.__version__


def test_scrub_removes_user_folders_keys_links():
    text = (r"Moved C:\Users\JaneDoe\AppData\x.zip to D:\Games\MO2\mods\SkyUI; "
            "key abcDEF123ghiJKL456mnoPQR789stuVWX000yz11 sent nxm://skyrimspecialedition/mods/1/files/2?key=q "
            "mail jane@example.com")
    out = report.scrub(text, secrets=["abcDEF123ghiJKL456mnoPQR789stuVWX000yz11"],
                       places={r"D:\Games\MO2\mods": "<mods>", r"C:\Users\JaneDoe": "<home>"},
                       users=["JaneDoe"])
    assert "JaneDoe" not in out and "Games" not in out
    assert r"<home>\AppData" in out and r"<mods>\SkyUI" in out
    assert "<key>" in out and "nxm://<link>" in out and "<email>" in out


def test_scrub_matches_either_slash_and_case():
    out = report.scrub("d:/games/mo2/MODS/x", places={r"D:\Games\MO2\mods": "<mods>"})
    assert out == "<mods>/x"


def test_scrub_keeps_long_mod_file_names():
    name = "Unofficial_Skyrim_Special_Edition_Patch-266-4-3-2-1700000000.7z"
    assert report.scrub(name) == name


def test_scrub_user_name_in_other_paths():
    assert report.scrub(r"E:\JaneDoe\mods", users=["JaneDoe"]) == r"E:\<user>\mods"


def test_build_and_parse_round_trip(monkeypatch):
    monkeypatch.setitem(config.settings, "mods_dir", r"D:\Games\MO2\mods")
    results = {"done": [{"name": "SkyUI"}], "skipped": [],
               "failed": [{"name": "Foo Bar", "detail": "not found on Nexus", "stage": "search"},
                          {"name": "Baz", "detail": "the download did not complete", "stage": "download"}]}
    lines = [("info", r"Installing D:\Games\MO2\mods\Baz"), ("fail", "Failed: Baz")]
    text = report.build(results, lines, listed=3, info=INFO)
    assert "Games" not in text and r"<mods>\Baz" in text
    assert "results: 1 done, 2 failed, 0 skipped" in text
    fields = report.parse("### Tamriel report\n\n```text\n" + text + "\n```")
    assert fields["mo2"] == "2.5.2" and fields["browser"] == "builtin" and fields["list"] == "3 line(s)"
    assert fields["failures"] == [
        {"stage": "search", "name": "Foo Bar", "reason": "not found on Nexus"},
        {"stage": "download", "name": "Baz", "reason": "the download did not complete"}]


def test_api_keeps_history_and_stage(monkeypatch):
    monkeypatch.setattr(report, "setup", lambda: dict(INFO))
    a = api_mod.Api()
    a.log("Not found: Foo", "warn")
    a._record("failed", "Foo", "not found on Nexus", "search")
    r = a.copy_report()
    assert r["ok"]
    assert "- [search] Foo — not found on Nexus" in r["result"]
    assert "warn Not found: Foo" in r["result"]


def test_issue_stats_tally():
    import importlib.util
    spec = importlib.util.spec_from_file_location("issue_stats", ROOT / "scripts" / "issue_stats.py")
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    body = ("### Failed at\n\ndownload\n\n### Tamriel report\n\n```text\nTamriel report\nversion: 1.0.1\n"
            "mo2: 2.5.2\nbrowser: edge\n\nfailed:\n- [download] Baz — the download did not complete\n```")
    counts = mod.tally([{"body": body}, {"body": "### Failed at\n\nsearch (a mod was not found)\n"}])
    assert counts["stage"] == {"download": 1, "search": 1}
    assert counts["mod"]["Baz"] == 1 and counts["browser"]["edge"] == 1
