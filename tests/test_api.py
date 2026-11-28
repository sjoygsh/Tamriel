"""Tests for the Api orchestrator's review-queue + confirmation plumbing.

These exercise pure bookkeeping (no browser, no window). Api()._js swallows
errors when self.window is None, so log/push calls are safe no-ops here.
"""
import asyncio
import inspect

from nd import persistence
from nd.api import Api


class _FakePage:
    def __init__(self, url):
        self.url = url


class _FakeCtx:
    def __init__(self, pages):
        self.pages = pages
        self.new_page_called = False

    async def new_page(self):
        self.new_page_called = True
        return _FakePage("about:blank")


def _seed_review(api, query, section="Visuals", author=None, mod_id=42):
    api._review_queue[query.lower().strip()] = {
        "query": query,
        "author": author,
        "section": section,
        "candidates": [{"mod_id": mod_id, "name": "Some Mod"}],
    }


def test_confirm_pick_pins_decision_and_cache(isolated_data):
    api = Api()
    _seed_review(api, "Immersive Citizens")
    api.confirm_pick("Immersive Citizens", 8261)

    assert "immersive citizens" not in api._review_queue
    assert persistence.load_decisions()["immersive citizens"] == 8261
    assert persistence.load_name_cache()["immersive citizens"] == 8261


def test_confirm_pick_logs_training_example(isolated_data):
    api = Api()
    # Seed a review with a multi-candidate slate.
    api._review_queue["skyland"] = {
        "query": "Skyland", "author": "SkyrimGuy", "section": "Textures",
        "candidates": [{"mod_id": 34698}, {"mod_id": 111}, {"mod_id": 222}],
    }
    api.confirm_pick("Skyland", 34698)
    log = persistence.load_training_log()
    assert len(log) == 1
    assert log[0]["chosen_mod_id"] == 34698
    assert set(log[0]["candidates"]) == {34698, 111, 222}
    assert log[0]["kind"] == "confirmed"


def test_confirm_pick_not_enqueued_when_worker_idle(isolated_data):
    api = Api()
    _seed_review(api, "Some Mod")
    api._worker_active = False
    api.confirm_pick("Some Mod", 100)
    assert api._pop_confirmed() is None


def test_confirm_pick_enqueues_when_worker_active(isolated_data):
    api = Api()
    _seed_review(api, "Skyland", section="Textures", author="SkyrimGuy", mod_id=34698)
    api._worker_active = True
    api.confirm_pick("Skyland", 34698)

    entry = api._pop_confirmed()
    assert entry is not None
    assert entry.mod_id == 34698
    assert entry.name == "Skyland"
    assert entry.separator == "Textures_separator"
    assert entry.author == "SkyrimGuy"
    # FIFO drained: nothing left.
    assert api._pop_confirmed() is None


def test_confirm_pick_handles_query_not_in_queue(isolated_data):
    # Confirming something not in the queue (e.g. double-click) shouldn't crash.
    api = Api()
    api._worker_active = True
    api.confirm_pick("Ghost Entry", 5)
    entry = api._pop_confirmed()
    assert entry.mod_id == 5
    assert entry.separator == "Unsorted_separator"


def test_skip_review_removes_from_queue(isolated_data):
    api = Api()
    _seed_review(api, "Maybe Mod")
    assert api.skip_review("Maybe Mod") is True
    assert "maybe mod" not in api._review_queue


def test_get_review_queue_snapshot(isolated_data):
    api = Api()
    _seed_review(api, "A")
    _seed_review(api, "B")
    q = api.get_review_queue()
    assert {item["query"] for item in q} == {"A", "B"}


def test_no_public_attr_triggers_pywebview_recursion(isolated_data):
    """Regression for the startup 'Not Responding' deadlock.

    pywebview's js_api binding (webview/util.get_functions) recurses into any
    PUBLIC, non-callable attribute that has __module__ — walking the pywebview
    Window and its WebView2/.NET COM internals on the GUI thread freezes the
    app. Api must therefore expose only methods; every data attribute (the
    window included) must be underscore-prefixed so pywebview skips it.
    """
    api = Api()

    class _FakeWindow:  # stands in for pywebview's Window (has __module__)
        pass

    api._window = _FakeWindow()  # the live state when webview.start() runs

    recursion_targets = []
    for name in dir(api):
        if name.startswith("_"):
            continue
        attr = getattr(api, name)
        if inspect.ismethod(attr) or inspect.isfunction(attr):
            continue
        if inspect.isclass(attr) or (
            isinstance(attr, object) and not callable(attr) and hasattr(attr, "__module__")
        ):
            recursion_targets.append(name)

    assert recursion_targets == [], (
        f"pywebview would recurse into {recursion_targets} and deadlock at startup"
    )


def test_pick_page_prefers_nexus(isolated_data):
    api = Api()
    ctx = _FakeCtx([_FakePage("edge://newtab"),
                    _FakePage("https://www.nexusmods.com/skyrimspecialedition")])
    pg = asyncio.run(api._pick_page(ctx))
    assert "nexusmods.com" in pg.url


def test_pick_page_falls_back_to_http(isolated_data):
    api = Api()
    ctx = _FakeCtx([_FakePage("edge://newtab"), _FakePage("https://example.com")])
    pg = asyncio.run(api._pick_page(ctx))
    assert pg.url == "https://example.com"


def test_pick_page_creates_when_empty(isolated_data):
    api = Api()
    ctx = _FakeCtx([])
    asyncio.run(api._pick_page(ctx))
    assert ctx.new_page_called


def test_save_settings_whitelist(isolated_data):
    api = Api()
    api.save_settings({"edge_debug_port": 9333, "nexus_api_key": "abc",
                       "not_a_real_key": "x", "gemini_api_key": "g"})
    from nd import config
    assert config.settings["edge_debug_port"] == 9333
    assert config.settings["nexus_api_key"] == "abc"
    assert config.settings["gemini_api_key"] == "g"
    assert "not_a_real_key" not in config.settings


def test_frontend_calls_survive_awkward_text(isolated_data):
    """Multi-line Windows errors and quotes must still form one JS statement."""
    api = Api()
    sent = []
    api._js = sent.append
    api.log("Fatal: it's\r\nbroken \\   </script>", "fail")
    api.set_now('He said "hi"', "50%")
    assert all("\n" not in code and "\r" not in code and " " not in code for code in sent)
    assert sent[0].startswith('window.frontend.log("Fatal: it\'s\\r\\nbroken \\\\ \\u2028 ')
    assert sent[0].endswith(', "fail")')
    assert sent[1] == 'window.frontend.setNow("He said \\"hi\\"", "50%")'
