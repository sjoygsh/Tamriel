"""Browser-driven download flow: file page → Vortex button → Slow download → NXM URI."""
import asyncio
import os
import re
import time
from contextlib import asynccontextmanager
from pathlib import Path
from typing import Optional
from urllib.parse import urlsplit

from . import config
from . import persistence


# ---------------------------------------------------------------------------
# NXM log monitoring (nxmhandler writes here when MO2 receives the URI)
# ---------------------------------------------------------------------------
def wait_for_nxm(mod_id: int, file_id: int, timeout: int = 30) -> bool:
    log = config.nxm_log()
    pat = re.compile(rf'nxm://skyrimspecialedition/mods/{mod_id}/files/{file_id}')
    deadline = time.time() + timeout
    while time.time() < deadline:
        time.sleep(1)
        try:
            if pat.search(log.read_text("utf-8", errors="ignore")):
                return True
        except Exception:
            pass
    return bool(persistence.already_downloaded(mod_id))


def _partials(fresh: float = 0) -> dict:
    """{name: size} of the downloads MO2 has not finished; with `fresh`, only
    those written to in the last `fresh` seconds."""
    found = {}
    try:
        for f in config.downloads_dir().iterdir():
            if f.name.endswith(".unfinished"):
                info = f.stat()
                if not fresh or time.time() - info.st_mtime < fresh:
                    found[f.name] = info.st_size
    except OSError:
        pass
    return found


def wait_until_idle(stop=None, log=None, quiet: int = 20) -> None:
    """Let downloads that are already running finish first. A free account is
    served one file at a time: a second one sits at zero bytes and never
    starts. Partial files that are not growing are leftovers and are ignored."""
    sizes, still, told = _partials(fresh=60), time.monotonic(), False
    while sizes and not (stop and stop()):
        time.sleep(2)
        now = _partials(fresh=60)
        if now != sizes:
            sizes, still = now, time.monotonic()
            if log and not told:
                log("Waiting for a download already running in MO2 to finish first.", "info")
                told = True
        elif time.monotonic() - still > quiet:
            return


def wait_for_file(mod_id: int, initial_files: set, timeout: int = 300, stop=None, partial: set = ()):
    """The new archive for this mod, or None once nothing has moved for
    `timeout` seconds: no archive, and no partial file that is new since
    `partial` and still growing. A large file may take as long as it needs."""
    progress, seen = time.monotonic(), None
    while time.monotonic() - progress <= timeout:
        if stop and stop():
            return None
        time.sleep(1)
        for f in persistence.existing_downloads():
            if f not in initial_files and persistence.archive_is_mod(f, mod_id):
                return f
        sizes = {name: size for name, size in _partials().items() if name not in partial}
        if sizes != seen:
            seen, progress = sizes, time.monotonic()
    return None


def write_meta(archive_path: Path, mod_id: int, file_id: int, mod_name: str):
    meta = Path(str(archive_path) + ".meta")
    if meta.exists():
        return
    meta.write_text(
        f"[General]\ngameName=SkyrimSE\nmodID={mod_id}\nfileID={file_id}\n"
        f"repository=Nexus\ninstalled=false\nuninstalled=false\nmodName={mod_name}\n",
        "utf-8",
    )


# ---------------------------------------------------------------------------
# Page interactions
# ---------------------------------------------------------------------------
_MM_BUTTON_SELECTORS = [
    'button:text-is("Vortex")',
    'a.btn:has-text("Vortex")',
    'a:has-text("Mod Manager Download")',
    'button:has-text("Mod Manager")',
]

_SLOW_SELECTORS = [
    'a#slowDownloadButton',
    'a:has-text("Slow download")',
    'button:has-text("Slow download")',
    'a:has-text("Download (free)")',
    'button:has-text("Download (free)")',
]


async def _try_click(page, selector: str, timeout: int = 2000) -> bool:
    try:
        loc = page.locator(selector).first
        await loc.wait_for(state="visible", timeout=timeout)
        await loc.scroll_into_view_if_needed()
        await loc.click()
        return True
    except Exception:
        return False


_OVERLAY_BUTTONS = ("Deny", "Reject all")


async def dismiss_overlays(page) -> None:
    """Answer the notification and cookie-consent dialogs a fresh browser
    profile shows (the built-in browser's starts fresh); "Reject all" leaves the
    sign-in alone. Left open, the consent dialog covers the download button."""
    for name in _OVERLAY_BUTTONS:
        try:
            btn = page.get_by_role("button", name=name, exact=True)
            if await btn.count():
                await btn.first.click(timeout=2000)
        except Exception:
            pass


async def click_slow_download(page) -> bool:
    for sel in _SLOW_SELECTORS:
        if await _try_click(page, sel):
            return True
    return False


def _matching_nxm(uri: str, mod_id: int, file_id: int) -> bool:
    try:
        parsed = urlsplit(uri)
        return (parsed.scheme == "nxm" and parsed.netloc == config.game_domain()
                and parsed.path == f"/mods/{int(mod_id)}/files/{int(file_id)}")
    except (TypeError, ValueError):
        return False


def _handler_log_size() -> int:
    try:
        return config.nxm_log().stat().st_size
    except OSError:
        return 0


def _handler_called(mod_id: int, file_id: int, since: int) -> bool:
    """Has the registered NXM handler logged this file past byte `since`?"""
    try:
        with open(config.nxm_log(), "rb") as f:
            f.seek(since)
            return f"/mods/{int(mod_id)}/files/{int(file_id)}?".encode() in f.read()
    except OSError:
        return False


@asynccontextmanager
async def _nxm_handoff(page, mod_id: int, file_id: int, log=None, seen: Optional[dict] = None):
    """Make sure the browser-generated NXM URI reaches Windows, once.

    The browser still performs the normal free download and countdown. Once
    the user has told Edge to always open such links it starts the handler
    itself; until then it shows a prompt nobody is there to answer. So CDP
    observes the navigation, and the URI is forwarded only if the handler has
    not been started within a few seconds (a second request makes MO2 raise an
    "Already Queued" dialog per download). Signed URI credentials are never
    logged or persisted by this app.
    """
    session = None
    forwarding = None
    seen = seen if seen is not None else {}
    since = _handler_log_size()
    partial = set(_partials())

    async def forward(uri: str):
        for _ in range(15):
            await asyncio.sleep(0.2)
            if _handler_called(mod_id, file_id, since) or set(_partials()) - partial:
                return                   # Edge opened the handler itself
        try:
            os.startfile(uri)
            if log:
                log("Sent download to the registered NXM handler.", "info")
        except OSError as exc:
            if log:
                log(f"Windows could not open the NXM handler (error {getattr(exc, 'winerror', None)}). Allow the browser's Open prompt to continue.", "warn")

    def navigation(event):
        nonlocal forwarding
        uri = event.get("url", "")
        if forwarding is None and _matching_nxm(uri, mod_id, file_id):
            seen["nxm"] = True
            forwarding = asyncio.ensure_future(forward(uri))
    try:
        if hasattr(os, "startfile"):
            try:
                session = await page.context.new_cdp_session(page)
                await session.send("Page.enable")
                session.on("Page.frameRequestedNavigation", navigation)
                seen["watching"] = True
            except Exception:
                session = None
                if log:
                    log("Allow the browser's Open prompt to send the download to MO2.", "warn")
        yield
    finally:
        if forwarding:
            await forwarding
        if session:
            try:
                await session.detach()
            except Exception:
                pass


async def download_file(page, mod_id: int, file_id: int, mod_name: str, stop=None, log=None) -> bool:
    seen: dict = {}
    async with _nxm_handoff(page, mod_id, file_id, log, seen):
        return await _download_file(page, mod_id, file_id, mod_name, stop, log, seen)


async def _confirm_started(page, seen: dict, log=None, wait: int = 15, retries: int = 2) -> None:
    """Click Slow download again if its link never came.

    A click that lands before the page's script is ready does nothing: the
    button stays, no countdown, no nxm link, and the run used to wait out the
    whole download timeout (seen 2026-11-28 in the built-in window). Only
    re-click while no link has come, so MO2 never gets a second request.
    """
    if not seen.get("watching"):
        return                                   # no CDP: nothing to observe
    for _ in range(retries):
        for _ in range(wait):
            await asyncio.sleep(1)
            if seen.get("nxm"):
                return
        if log:
            log("The Slow download click did not start the download; clicking again.", "info")
        await dismiss_overlays(page)
        await click_slow_download(page)


async def _download_file(page, mod_id: int, file_id: int, mod_name: str, stop=None, log=None,
                         seen: Optional[dict] = None) -> bool:
    domain = config.game_domain()
    url = f"https://www.nexusmods.com/{domain}/mods/{mod_id}?tab=files&file_id={file_id}&nmm=1"
    await asyncio.to_thread(wait_until_idle, stop, log)
    initial = persistence.existing_downloads()
    partial = set(_partials())

    try:
        await page.goto(url, wait_until="domcontentloaded", timeout=45000)
    except Exception:
        pass
    await dismiss_overlays(page)
    try:
        await page.wait_for_selector(
            ', '.join(_SLOW_SELECTORS + _MM_BUTTON_SELECTORS),
            state="visible", timeout=20000,
        )
    except Exception:
        pass
    await asyncio.sleep(2)
    await dismiss_overlays(page)            # the consent dialog can arrive late

    # React may split visible labels across HTML nodes. Locate controls by
    # rendered text rather than searching raw page HTML for a contiguous label.
    slow_clicked = await click_slow_download(page)
    if not slow_clicked:
        clicked_mm = False
        for sel in [f'[data-id="{file_id}"] a.btn'] + _MM_BUTTON_SELECTORS:
            if await _try_click(page, sel):
                clicked_mm = True
                break
        if not clicked_mm:
            return False
        try:
            await page.wait_for_selector(', '.join(_SLOW_SELECTORS), state="visible", timeout=20000)
        except Exception:
            return False
        if not await click_slow_download(page):
            return False
    await _confirm_started(page, seen or {}, log)

    # An NXM handoff only means MO2 received a request. Success requires a
    # completed archive, including when the handler does not write an NXM log.
    if log:
        log("Waiting for MO2 to finish the archive; sign into Nexus in MO2 if it asks.", "info")
    dl = await asyncio.to_thread(wait_for_file, mod_id, initial,
        timeout=int(config.settings.get("download_timeout", 300)), stop=stop, partial=partial)
    if dl:
        write_meta(config.downloads_dir() / dl, mod_id, file_id, mod_name)
        return True
    return False
