"""Download success requires an archive rather than a protocol handoff."""
import asyncio
from unittest.mock import AsyncMock, MagicMock

from nd import downloader


def test_download_requires_completed_archive(isolated_data, monkeypatch):
    page = AsyncMock()
    page.context.new_cdp_session.return_value.on = MagicMock()
    page.get_by_role = MagicMock(return_value=AsyncMock())
    page.get_by_role.return_value.count.return_value = 0
    page.content.return_value = "Slow download"
    monkeypatch.setattr(downloader, "click_slow_download", AsyncMock(return_value=True))
    monkeypatch.setattr(downloader.asyncio, "sleep", AsyncMock())
    monkeypatch.setattr(downloader, "wait_for_nxm", lambda *a, **kw: True)
    monkeypatch.setattr(downloader, "wait_for_file", lambda *a, **kw: None)
    assert asyncio.run(downloader.download_file(page, 12604, 1, "SkyUI")) is False


def test_completed_archive_writes_metadata(isolated_data, monkeypatch):
    page = AsyncMock()
    page.context.new_cdp_session.return_value.on = MagicMock()
    page.get_by_role = MagicMock(return_value=AsyncMock())
    page.get_by_role.return_value.count.return_value = 0
    page.content.return_value = "Slow download"
    archive = isolated_data["downloads"] / "SkyUI-12604-1.zip"
    monkeypatch.setattr(downloader, "click_slow_download", AsyncMock(return_value=True))
    monkeypatch.setattr(downloader.asyncio, "sleep", AsyncMock())

    def finish(*args, **kwargs):
        archive.write_bytes(b"archive")
        return archive.name

    monkeypatch.setattr(downloader, "wait_for_file", finish)
    assert asyncio.run(downloader.download_file(page, 12604, 1, "SkyUI")) is True
    assert "fileID=1" in archive.with_suffix(".zip.meta").read_text()


def test_nxm_handoff_only_accepts_requested_game_mod_and_file():
    from nd.downloader import _matching_nxm
    assert _matching_nxm('nxm://skyrimspecialedition/mods/12604/files/1?key=secret&expires=123', 12604, 1)
    for uri in ('https://skyrimspecialedition/mods/12604/files/1',
                'nxm://othergame/mods/12604/files/1',
                'nxm://skyrimspecialedition/mods/12604/files/2',
                'nxm://skyrimspecialedition/mods/12604/files/10',
                'nxm://evil@skyrimspecialedition/mods/12604/files/1'):
        assert not _matching_nxm(uri, 12604, 1)


def test_nxm_bridge_dispatches_only_once_and_detaches(monkeypatch):
    session = MagicMock()
    session.send = AsyncMock()
    session.detach = AsyncMock()
    page = MagicMock()
    page.context.new_cdp_session = AsyncMock(return_value=session)
    dispatch = MagicMock()
    monkeypatch.setattr(downloader.os, 'startfile', dispatch, raising=False)
    monkeypatch.setattr(downloader.asyncio, 'sleep', AsyncMock())
    async def run():
        async with downloader._nxm_handoff(page, 12604, 1):
            callback = session.on.call_args.args[1]
            callback({'url':'nxm://othergame/mods/12604/files/1'})
            assert not dispatch.called
            callback({'url':'nxm://skyrimspecialedition/mods/12604/files/1?key=private'})
            callback({'url':'nxm://skyrimspecialedition/mods/12604/files/1?key=private'})
    asyncio.run(run())
    assert dispatch.call_count == 1
    session.detach.assert_awaited_once()


def test_cancelled_archive_wait_returns_without_polling(monkeypatch):
    monkeypatch.setattr(downloader.time, 'sleep', lambda seconds: (_ for _ in ()).throw(AssertionError('must not sleep')))
    assert downloader.wait_for_file(12604, set(), timeout=1800, stop=lambda: True) is None


def test_wait_for_file_sees_current_nexus_filename(isolated_data, monkeypatch):
    monkeypatch.setattr(downloader.time, "sleep", lambda s: None)
    name = "Better Jumping NG 18967 1.9.5 2026-09-21T02-41Z oPpNfUSBd.zip"
    (isolated_data["downloads"] / name).write_text("archive")
    assert downloader.wait_for_file(18967, set(), timeout=5) == name
    assert downloader.wait_for_file(18967, {name}, timeout=0) is None


def test_stalled_download_fails_fast_but_a_growing_one_is_waited_for(isolated_data, monkeypatch):
    downloads = isolated_data["downloads"]
    clock = [0.0]
    monkeypatch.setattr(downloader.time, "monotonic", lambda: clock[0])
    partial = downloads / "Big-123-1.7z.unfinished"
    partial.write_bytes(b"")

    def tick(seconds):                       # one "second" passes; the file grows until t=50
        clock[0] += 1
        if clock[0] < 50:
            partial.write_bytes(b"x" * int(clock[0]))
        elif clock[0] == 50:
            partial.rename(downloads / "Big-123-1.7z")
    monkeypatch.setattr(downloader.time, "sleep", tick)
    assert downloader.wait_for_file(123, set(), timeout=5) == "Big-123-1.7z"

    clock[0] = 0.0
    (downloads / "Stuck-456-1.7z.unfinished").write_bytes(b"")
    monkeypatch.setattr(downloader.time, "sleep", lambda seconds: clock.__setitem__(0, clock[0] + 1))
    assert downloader.wait_for_file(456, set(), timeout=5) is None
    assert clock[0] < 10


def test_running_downloads_are_waited_for_and_leftovers_ignored(isolated_data, monkeypatch):
    downloads = isolated_data["downloads"]
    clock = [0.0]
    monkeypatch.setattr(downloader.time, "monotonic", lambda: clock[0])
    running = downloads / "Other-1-1.7z.unfinished"
    running.write_bytes(b"")
    (downloads / "Leftover-2-1.7z.unfinished").write_bytes(b"")
    old = downloads / "Abandoned-3-1.7z.unfinished"        # untouched for an hour: not waited for at all
    old.write_bytes(b"")
    import os, time
    os.utime(old, (time.time() - 3600,) * 2)
    assert "Abandoned-3-1.7z.unfinished" not in downloader._partials(fresh=60)
    said = []

    def tick(seconds):
        clock[0] += seconds
        if clock[0] < 100:
            running.write_bytes(b"x" * int(clock[0]))
        elif running.exists():
            running.rename(downloads / "Other-1-1.7z")
    monkeypatch.setattr(downloader.time, "sleep", tick)
    downloader.wait_until_idle(log=lambda message, tag: said.append(message))
    assert not running.exists() and len(said) == 1       # waited for the running one
    assert clock[0] < 100 + 30                           # then gave the leftover 20 quiet seconds


def test_nxm_is_not_forwarded_when_edge_already_started_the_handler(isolated_data, monkeypatch):
    """A second request for the same file makes MO2 raise a dialog per download."""
    session = MagicMock()
    session.send = AsyncMock()
    session.detach = AsyncMock()
    page = MagicMock()
    page.context.new_cdp_session = AsyncMock(return_value=session)
    dispatch = MagicMock()
    monkeypatch.setattr(downloader.os, 'startfile', dispatch, raising=False)
    log = isolated_data["data"] / "nxm.log"
    log.write_text('"nxmhandler.exe" "nxm://skyrimspecialedition/mods/12604/files/1?key=old"\n')   # an earlier download

    async def edge_opens_it(seconds):
        with log.open("a") as f:
            f.write('"nxmhandler.exe" "nxm://skyrimspecialedition/mods/12604/files/1?key=private"\n')
    monkeypatch.setattr(downloader.asyncio, 'sleep', edge_opens_it)

    async def run():
        async with downloader._nxm_handoff(page, 12604, 1):
            session.on.call_args.args[1]({'url': 'nxm://skyrimspecialedition/mods/12604/files/1?key=private'})
    asyncio.run(run())
    assert not dispatch.called


def test_a_slow_download_click_that_does_nothing_is_retried_once_the_link_never_comes(isolated_data, monkeypatch):
    """A click before the page's script is ready leaves the button and no link."""
    page = AsyncMock()
    handlers = {}
    session = page.context.new_cdp_session.return_value
    session.on = MagicMock(side_effect=lambda name, fn: handlers.setdefault(name, fn))
    page.get_by_role = MagicMock(return_value=AsyncMock())
    page.get_by_role.return_value.count.return_value = 0
    clicks = []

    async def click(pg):
        clicks.append(1)
        if len(clicks) == 2:                     # the second click works
            handlers["Page.frameRequestedNavigation"](
                {"url": "nxm://skyrimspecialedition/mods/12604/files/1?key=k&expires=1"})
        return True
    opened = []
    monkeypatch.setattr(downloader.os, "startfile", opened.append, raising=False)
    monkeypatch.setattr(downloader, "click_slow_download", click)
    monkeypatch.setattr(downloader.asyncio, "sleep", AsyncMock())
    monkeypatch.setattr(downloader, "wait_for_file", lambda *a, **kw: None)
    logs = []
    asyncio.run(downloader.download_file(page, 12604, 1, "SkyUI", log=lambda m, t="info": logs.append(m)))
    assert len(clicks) == 2                       # retried once, then stopped: the link came
    assert len(opened) == 1 and opened[0].startswith("nxm://")
    assert any("clicking again" in m for m in logs)
