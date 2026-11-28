"""Multi-browser support: Edge / Chrome over CDP, Firefox through Playwright.

No real browser is started.
"""
import asyncio
import json
from pathlib import Path
from unittest.mock import AsyncMock, MagicMock

import pytest

from nd import browser, config, downloader


class _Proc:
    def __init__(self, exited=False):
        self._exited = exited

    def poll(self):
        return 0 if self._exited else None


def test_kind_defaults_to_the_built_in_browser(monkeypatch):
    monkeypatch.setitem(config.settings, "browser", "")
    assert browser.kind() == "builtin"
    monkeypatch.setitem(config.settings, "browser", "Opera")
    assert browser.kind() == "builtin"
    monkeypatch.setitem(config.settings, "browser", "firefox")      # retired: Cloudflare refused it
    assert browser.kind() == "builtin"
    monkeypatch.setitem(config.settings, "browser", "Chrome")
    assert browser.kind() == "chrome"


def test_each_browser_has_its_own_profile(monkeypatch, tmp_path):
    for key in ("edge_debug_profile", "chrome_debug_profile"):
        monkeypatch.setitem(config.settings, key, "")
    monkeypatch.setattr(config, "DATA_DIR", tmp_path)
    dirs = {k: browser.profile_dir(k) for k in browser.KINDS}
    assert len(set(dirs.values())) == 3
    assert dirs["chrome"] == tmp_path / "chrome-debug-profile"
    assert dirs["builtin"] == tmp_path / "webview"


def test_find_chrome_in_program_files(monkeypatch, tmp_path):
    exe = tmp_path / "Google" / "Chrome" / "Application" / "chrome.exe"
    exe.parent.mkdir(parents=True)
    exe.write_text("")
    monkeypatch.setenv("PROGRAMFILES", str(tmp_path))
    monkeypatch.delenv("PROGRAMFILES(X86)", raising=False)
    monkeypatch.delenv("LOCALAPPDATA", raising=False)
    monkeypatch.setattr(browser.shutil, "which", lambda n: None)
    assert browser.find_exe("chrome") == exe
    assert browser.find_exe("edge") is None
    assert browser.find_exe("firefox") is None          # Firefox is Playwright's own


def test_override_path_wins(tmp_path):
    exe = tmp_path / "my-chrome.exe"
    exe.write_text("")
    assert browser.find_exe("chrome", str(exe)) == exe


def test_launch_passes_debug_port_and_dedicated_profile(monkeypatch, tmp_path):
    seen = {}
    monkeypatch.setattr(browser.subprocess, "Popen", lambda args, **kw: seen.setdefault("args", args))
    browser.launch("chrome", 9333, tmp_path / "prof", Path("chrome.exe"))
    assert "--remote-debugging-port=9333" in seen["args"]
    assert f"--user-data-dir={tmp_path / 'prof'}" in seen["args"]


def test_ensure_cdp_names_the_browser_it_could_not_find():
    msgs = []
    ok = browser.ensure_cdp("chrome", 9222, log=lambda m, t: msgs.append((m, t)),
                            _probe=lambda p: False, _find=lambda k, o: None)
    assert not ok and msgs == [("Google Chrome not found. Install it or set its path in Settings.", "fail")]


def test_ensure_cdp_launches_chrome_then_connects():
    states = iter([False, False, True])
    launched = []
    ok = browser.ensure_cdp("chrome", 9222, _probe=lambda p: next(states, True),
                            _find=lambda k, o: Path("chrome.exe"),
                            _launch=lambda k, *a: launched.append(k) or _Proc(),
                            _sleep=lambda s: None)
    assert ok and launched == ["chrome"]


def test_ensure_cdp_gives_up_when_launch_forwards_to_a_running_browser(monkeypatch):
    clock = iter([0, 0, 4, 4, 4, 4])
    monkeypatch.setattr(browser.time, "time", lambda: next(clock, 4))
    msgs = []
    ok = browser.ensure_cdp("edge", 9222, wait_timeout=300, log=lambda m, t: msgs.append(t),
                            _probe=lambda p: False, _find=lambda k, o: Path("msedge.exe"),
                            _launch=lambda *a: _Proc(exited=True), _sleep=lambda s: None)
    assert not ok and msgs[-1] == "warn"


def test_open_context_attaches_to_cdp_browsers_and_never_closes_them():
    ctx = object()
    remote = MagicMock(contexts=[ctx])
    p = MagicMock()
    p.chromium.connect_over_cdp = AsyncMock(return_value=remote)

    async def run():
        got, close = await browser.open_context(p, "chrome", 9444)
        await close()
        return got
    assert asyncio.run(run()) is ctx
    p.chromium.connect_over_cdp.assert_awaited_once_with("http://127.0.0.1:9444")
    remote.close.assert_not_called()


def test_settings_accept_only_known_browsers(isolated_data):
    config.save_settings({"browser": "chrome"})
    assert config.settings["browser"] == "chrome"
    with pytest.raises(ValueError):
        config.save_settings({"browser": "safari"})
    with pytest.raises(ValueError):
        config.save_settings({"browser": "firefox"})


def test_run_waits_for_the_nexus_login(monkeypatch):
    from nd import api as api_mod
    a = api_mod.Api()
    logs = []
    monkeypatch.setattr(a, "log", lambda m, t="info": logs.append(t))
    answers = iter([False, False, True])

    async def logged_in(page):
        return next(answers)
    monkeypatch.setattr(api_mod.search, "is_logged_in", logged_in)

    async def no_wait(s):
        return None
    monkeypatch.setattr(api_mod.asyncio, "sleep", no_wait)
    assert asyncio.run(a._wait_for_login(object(), "built-in Nexus")) is True
    assert logs == ["warn", "ok"]


def test_login_wait_ends_when_the_user_stops(monkeypatch):
    from nd import api as api_mod
    a = api_mod.Api()
    monkeypatch.setattr(a, "log", lambda m, t="info": None)

    async def never(page):
        return False
    monkeypatch.setattr(api_mod.search, "is_logged_in", never)

    async def stop_now(s):
        a._stop = True
    monkeypatch.setattr(api_mod.asyncio, "sleep", stop_now)
    assert asyncio.run(a._wait_for_login(object(), "built-in Nexus")) is False


def test_download_page_dialogs_are_dismissed():
    clicked = []

    class Btn:
        def __init__(self, name, n):
            self.name, self.n = name, n
            self.first = self

        async def count(self):
            return self.n

        async def click(self, timeout=None):
            clicked.append(self.name)

    page = MagicMock()
    page.get_by_role = lambda role, name, exact: Btn(name, 1 if name == "Reject all" else 0)
    asyncio.run(downloader.dismiss_overlays(page))
    assert clicked == ["Reject all"]


def test_packaged_app_keeps_the_data_folder_from_before_the_rename(monkeypatch, tmp_path):
    monkeypatch.setenv("LOCALAPPDATA", str(tmp_path))
    assert config._frozen_data() == tmp_path / "Tamriel"                 # fresh install
    (tmp_path / "Nexus Auto-dl").mkdir()
    assert config._frozen_data() == tmp_path / "Nexus Auto-dl"           # settings, key, browser profiles
    (tmp_path / "Tamriel").mkdir()
    assert config._frozen_data() == tmp_path / "Tamriel"


def test_app_starts_webview2_with_the_built_in_debug_port():
    assert browser.webview2_args(None, 9223) == "--disable-gpu --remote-debugging-port=9223"
    assert browser.webview2_args("--enable-gpu", 9300) == "--enable-gpu --remote-debugging-port=9300"
    assert browser.webview2_args("--remote-debugging-port=9555", 9223) == "--remote-debugging-port=9555"


def test_built_in_runs_drive_the_nexus_window_never_the_app_page(monkeypatch):
    from nd import api as api_mod
    a = api_mod.Api()
    ui = MagicMock(url="http://127.0.0.1:51234/index.html")
    nexus = MagicMock(url="https://www.nexusmods.com/games/skyrimspecialedition")
    ctx = MagicMock(pages=[ui])

    async def no_wait(s):
        ctx.pages = [ui, nexus]                 # the window finishes opening
    monkeypatch.setattr(api_mod.asyncio, "sleep", no_wait)
    assert asyncio.run(a._nexus_page(ctx)) is nexus
    ctx.pages = [ui]
    assert asyncio.run(a._nexus_page(ctx, wait=0)) is None


def test_the_nexus_window_opens_once_and_comes_back_after_closing(monkeypatch):
    from nd import api as api_mod
    a = api_mod.Api()
    made = []

    class Win:
        def __init__(self):
            self.events = MagicMock()
            self.shown = 0

        def restore(self):
            pass

        def show(self):
            self.shown += 1
    monkeypatch.setattr(api_mod.webview, "create_window", lambda *args, **kw: made.append(args) or Win())
    assert a.open_nexus_window() and a.open_nexus_window()
    assert len(made) == 1 and made[0][0] == browser.BUILTIN_TITLE and "nexusmods.com" in made[0][1]
    assert a._nexus_window.shown == 1
    a._nexus_window = None                      # the user closed it
    a.open_nexus_window()
    assert len(made) == 2


def test_built_in_browser_opens_nxm_links_without_a_prompt(tmp_path):
    prefs = tmp_path / "EBWebView" / "Default" / "Preferences"
    assert browser.allow_nxm_links(tmp_path)                        # fresh profile
    assert json.loads(prefs.read_text())["protocol_handler"]["allowed_origin_protocol_pairs"] == {
        "https://www.nexusmods.com": {"nxm": True}}
    prefs.write_text(json.dumps({"profile": {"name": "x"},
                                 "protocol_handler": {"allowed_origin_protocol_pairs": {"https://a.b": {"steam": True}}}}))
    assert browser.allow_nxm_links(tmp_path)
    data = json.loads(prefs.read_text())
    assert data["profile"] == {"name": "x"}                          # the rest is kept
    assert data["protocol_handler"]["allowed_origin_protocol_pairs"]["https://a.b"] == {"steam": True}
    assert not browser.allow_nxm_links(tmp_path)                    # already allowed: untouched
