"""Tests for the Edge auto-launch helper. No real browser is started."""
from pathlib import Path

from nd import edge


class _FakeProc:
    """Stand-in for subprocess.Popen; poll() returns None while 'running'."""
    def __init__(self, exited=False):
        self._exited = exited

    def poll(self):
        return 0 if self._exited else None


def test_is_debug_port_open_false_for_closed_port():
    # 49555 is almost certainly not a live CDP endpoint.
    assert edge.is_debug_port_open(49555, timeout=0.5) is False


def test_ensure_edge_returns_true_when_port_already_open(monkeypatch):
    monkeypatch.setattr(edge, "is_debug_port_open", lambda *a, **k: True)

    def _should_not_launch(*a, **k):
        raise AssertionError("must not launch when port already open")

    monkeypatch.setattr(edge, "launch_edge", _should_not_launch)
    assert edge.ensure_edge(9222) is True


def test_ensure_edge_fails_when_no_exe(monkeypatch):
    monkeypatch.setattr(edge, "is_debug_port_open", lambda *a, **k: False)
    monkeypatch.setattr(edge, "find_edge_exe", lambda override=None: None)
    msgs = []
    ok = edge.ensure_edge(9222, log=lambda m, t: msgs.append((m, t)))
    assert ok is False
    assert any(t == "fail" for _, t in msgs)


def test_ensure_edge_launches_then_succeeds(monkeypatch):
    # First probe says closed, then "launch", then port comes up.
    states = iter([False, False, True])

    def _probe(*a, **k):
        try:
            return next(states)
        except StopIteration:
            return True

    monkeypatch.setattr(edge, "is_debug_port_open", _probe)
    monkeypatch.setattr(edge, "find_edge_exe", lambda override=None: __file__)  # any path
    monkeypatch.setattr(edge, "launch_edge", lambda *a, **k: _FakeProc())
    monkeypatch.setattr(edge.time, "sleep", lambda s: None)
    assert edge.ensure_edge(9222, wait_timeout=5) is True


def test_ensure_edge_launch_but_port_never_opens(monkeypatch):
    monkeypatch.setattr(edge, "is_debug_port_open", lambda *a, **k: False)
    monkeypatch.setattr(edge, "find_edge_exe", lambda override=None: __file__)
    monkeypatch.setattr(edge, "launch_edge", lambda *a, **k: _FakeProc())
    monkeypatch.setattr(edge.time, "sleep", lambda s: None)
    msgs = []
    ok = edge.ensure_edge(9222, wait_timeout=1, log=lambda m, t: msgs.append((m, t)))
    assert ok is False
    # Should warn about Edge already running.
    assert any("already running" in m.lower() for m, _ in msgs)


def test_ensure_edge_fast_fails_when_process_exits(monkeypatch):
    # Process exits immediately (the forward-to-running-Edge signature) and the
    # port never opens -> ensure_edge should give up well before wait_timeout.
    monkeypatch.setattr(edge, "is_debug_port_open", lambda *a, **k: False)
    monkeypatch.setattr(edge, "find_edge_exe", lambda override=None: __file__)
    monkeypatch.setattr(edge, "launch_edge", lambda *a, **k: _FakeProc(exited=True))
    elapsed = {"t": 0.0}
    monkeypatch.setattr(edge.time, "sleep", lambda s: elapsed.__setitem__("t", elapsed["t"] + s))
    # A long wall clock so we know early-exit (not timeout) ends the loop.
    monkeypatch.setattr(edge.time, "time", lambda: elapsed["t"])
    assert edge.ensure_edge(9222, wait_timeout=300) is False
    assert elapsed["t"] < 30  # bailed early via poll(), didn't wait 300s


def test_default_debug_profile_is_dedicated(isolated_data, monkeypatch):
    from nd import config
    monkeypatch.setenv('LOCALAPPDATA', str(isolated_data['data'] / 'user-local'))
    config.settings['edge_debug_profile'] = ''
    assert edge.default_user_data_dir() == Path(config.DATA_DIR) / 'edge-debug-profile'
    assert 'Microsoft/Edge/User Data' not in str(edge.default_user_data_dir()).replace('\\', '/')
