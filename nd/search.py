"""
Browser-side mod search — resolves a free-text mod name to candidate mod IDs.

Primary method: call Nexus's own search API (api.nexusmods.com/v2/graphql) from
INSIDE the page via fetch(). This reuses Edge's working network + session, and
the request Origin is nexusmods.com — exactly how the live site's own search
box calls it — so Cloudflare and CORS both allow it. It returns ranked JSON
results, far more robust than driving the "/" keyboard overlay (which depends
on focus and a brittle DOM).

Fallback: the legacy "/" search overlay, scraping floating result anchors,
used only if the API call yields nothing.
"""
import asyncio
import re
from typing import List, Optional

from . import config


# Runs in the page: fetch Nexus's search API. Returns the parsed JSON (with a
# `results` array) or an {error} object. Cross-subdomain fetch works because
# the live Nexus search box hits this same endpoint from www.nexusmods.com.
_GRAPHQL_QUERY = """
query TamrielSearch($query: String!, $game: String!, $count: Int!) {
  mods(filter: {nameStemmed: [{value: $query, op: MATCHES}],
                gameDomainName: [{value: $game, op: EQUALS}]},
       sort: [{relevance: {direction: DESC}}], count: $count) {
    nodes { modId name tags { name } }
  }
}
"""
_SEARCH_JS = """
async ({q, game, count, query}) => {
    try {
        const res = await fetch('https://api.nexusmods.com/v2/graphql', {
            method: 'POST', headers: {'Content-Type': 'application/json'},
            credentials: 'omit', signal: AbortSignal.timeout(15000),
            body: JSON.stringify({query, variables: {query: q, game, count}})
        });
        if (!res.ok) return {error: res.status};
        return await res.json();
    } catch (e) { return {error: String(e)}; }
}
"""

# Fallback overlay scraper: finds /mods/<id> anchors inside a floating
# (fixed/absolute) ancestor — i.e. the search dropdown — and returns the first
# N ids in order.
_OVERLAY_EXTRACT_JS = """
(maxN) => {
    const isFloating = (el) => {
        while (el && el !== document.body) {
            const s = getComputedStyle(el);
            if (s.position === 'fixed' || s.position === 'absolute') return true;
            el = el.parentElement;
        }
        return false;
    };
    const seen = new Set();
    const out  = [];
    for (const a of document.querySelectorAll('a[href*="/mods/"]')) {
        if (!isFloating(a)) continue;
        const m = a.href.match(/\\/mods\\/(\\d+)/);
        if (!m) continue;
        const id = parseInt(m[1]);
        if (id <= 0 || seen.has(id)) continue;
        seen.add(id);
        out.push(id);
        if (out.length >= maxN) break;
    }
    return out;
};
"""

# Login-state probe. The first line matches the current React header (profile
# menu button); the rest are the legacy markers kept for older page variants.
_LOGIN_JS = """
() => {
  // true / false once the header shows either; null while it is rendering.
  // Only what is on screen counts: the header keeps a hidden "Sign out"
  // item even for a visitor who is logged out.
  const shown = el => !!el && el.getClientRects().length > 0
      && getComputedStyle(el).visibility !== 'hidden';
  const els = Array.from(document.querySelectorAll('a,button'));
  if (els.some(el => /^log ?in$/i.test(el.textContent.trim()) && shown(el))) return false;
  // Signed-in markers of the wide header (profile menu) and the narrow one a
  // small window gets (notifications button, forum messages link).
  if (shown(document.querySelector('[aria-label="Open profile menu"]'))
      || shown(document.querySelector('.user-avatar'))
      || shown(document.querySelector('[data-username]'))
      || [...document.querySelectorAll('a[href*="forums.nexusmods.com/messenger"]')].some(shown)
      || els.some(el => el.tagName === 'BUTTON' && /notifications/i.test(el.textContent) && shown(el))
      || els.some(el => /^(sign out|log out)$/i.test(el.textContent.trim()) && shown(el))) return true;
  return null;
}
"""


async def ensure_on_nexus(page) -> bool:
    """Navigate the page to Nexus if it isn't already there.

    Returns True on success, False if navigation failed (caller should log it
    rather than silently proceed to a guaranteed-empty search).
    """
    try:
        if "nexusmods.com" not in (page.url or ""):
            await page.goto(
                f"https://www.nexusmods.com/{config.game_domain()}",
                wait_until="domcontentloaded",
                timeout=20000,
            )
            await asyncio.sleep(1)
        return True
    except Exception:
        return False


async def is_logged_in(page, settle: float = 6.0) -> bool:
    """True once the page's header shows the profile menu; False on a visible
    "Log in", or when neither shows within ``settle`` seconds.

    Only the page counts. Nexus gives logged-out visitors a
    ``nexusmods_session`` cookie too, so trusting it let runs "connect" and
    then land on the login page (Firefox, and the in-app browser).
    """
    waited = 0.0
    while True:
        try:
            shown = await page.evaluate(_LOGIN_JS)
        except Exception:
            shown = None
        if shown is not None:
            return bool(shown)
        if waited >= settle:
            return False
        await asyncio.sleep(0.5)
        waited += 0.5


def _ids_from_results(results, top_n: int) -> List[int]:
    ids: List[int] = []
    for r in results or []:
        mid = r.get("modId") or r.get("mod_id") or r.get("id")
        if not mid:
            continue
        try:
            mid = int(mid)
        except (TypeError, ValueError):
            continue
        if mid > 0 and mid not in ids:
            ids.append(mid)
        if len(ids) >= top_n:
            break
    return ids


async def search_mods(page, query: str, count: int = 20) -> Optional[List[dict]]:
    """Search results as [{mod_id, name, tags}], best first.

    None means the API call itself failed; an empty list is a real "no mod
    title contains all of these words" (Nexus requires every word to match).
    """
    try:
        data = await page.evaluate(_SEARCH_JS, {"q": query[:160], "game": config.game_domain(),
            "count": max(1, min(int(count), 20)), "query": _GRAPHQL_QUERY})
        if not isinstance(data, dict) or data.get("error"):
            return None
        if data.get("errors"):
            return None
        nodes = ((data.get("data") or {}).get("mods") or {}).get("nodes")
        results = nodes if nodes is not None else data.get("results")
        if results is None:
            return None
        by_id = {}
        for r in results:
            ids = _ids_from_results([r], 1)
            if ids and ids[0] not in by_id:
                by_id[ids[0]] = {"mod_id": ids[0], "name": str(r.get("name") or ""),
                                 "tags": [str(t.get("name") or "") for t in r.get("tags") or []
                                          if isinstance(t, dict)]}
        return list(by_id.values())
    except Exception:
        return None


async def _search_api(page, query: str, top_n: int) -> List[int]:
    return [m["mod_id"] for m in (await search_mods(page, query, top_n) or [])[:top_n]]


async def find_mods(page, query: str, count: int = 20) -> List[dict]:
    """search_mods, falling back to the search overlay only when the API is down."""
    mods = await search_mods(page, query, count)
    if mods is not None:
        return mods
    return [{"mod_id": mid, "name": "", "tags": []}
            for mid in await _search_overlay(page, query, min(count, 5))]


# ---------------------------------------------------------------------------
# Query relaxation
# ---------------------------------------------------------------------------
_TRAILING_FILLER = {"a", "an", "and", "by", "for", "in", "of", "on", "the", "to", "with", "-", "&"}


def relaxed_queries(query: str, limit: int = 6) -> List[str]:
    """Shorter forms of `query`, dropping trailing words one at a time.

    Nexus search needs every word in the title, so a renamed mod ("Particle
    Patch for ENB" is now "Particle Patch") or a line naming one of a mod's
    files only matches once the extra words are gone. Never shorter than two
    words: one word matches half the site.
    """
    words = query.split()
    out: List[str] = []
    while len(words) > 2 and len(out) < limit:
        words = words[:-1]
        while len(words) > 2 and words[-1].lower() in _TRAILING_FILLER:
            words = words[:-1]
        if words[-1].lower() in _TRAILING_FILLER:
            break
        out.append(" ".join(words))
    return out


# ---------------------------------------------------------------------------
# Translations
# ---------------------------------------------------------------------------
_LANG = (r"german|deutsch|french|fran[cç]ais|spanish|espa[nñ]ol|castellano|italian|italiano|"
         r"polish|polski|russian|portuguese|portugu[eê]s|chinese|japanese|korean|turkish|"
         r"t[uü]rk[cç]e|czech|hungarian|ukrainian|pt-?br|chs|cht")
_TRANSLATION_WORD = (r"translat\w*|traduc\w+|tradu[cç][aã]o|traduzione|[uü]e?bersetzung|"
                     r"t[lł]umaczenie|spolszczenie|перевод\w*|русификатор|русск\w+|"
                     r"汉化|漢化|翻译|翻譯|中文|日本語|한국어|한글")
# A language name only counts where translations put it — after a dash or
# bracket, after "in", or closing the title — so "Chinese Stealth Armor" and
# "Weapon Polish Kit" stay ordinary mods.
_TRANSLATION_RE = re.compile(
    rf"(?:{_TRANSLATION_WORD})"
    rf"|(?:[-(\[]\s*|\bin\s+)(?:simplified\s+|traditional\s+)?(?:{_LANG})\b"
    rf"|\b(?:{_LANG})\W*$", re.I)
_LANGUAGE_CODE_RE = re.compile(r"[-(\[]\s*(?:PL|DE|FR|ES|IT|RU|JP|KR|TR|CZ|UA|CN|ZH|BR)\s*[)\]]?\s*$")


def _names_translation(text: str) -> bool:
    return bool(_TRANSLATION_RE.search(text) or _LANGUAGE_CODE_RE.search(text))


def is_translation(name: str, tags=(), query: str = "") -> bool:
    """True for a translation of some other mod, unless `query` asked for one by name."""
    if query and _names_translation(query):
        return False
    return any(str(t).lower() == "translation" for t in tags) or _names_translation(name)


async def _search_overlay(page, query: str, top_n: int) -> List[int]:
    try:
        await page.get_by_role("button", name="Show search", exact=True).click(timeout=3000)
        box = page.get_by_role("searchbox").first
        if not await box.count():
            box = page.locator('input[placeholder*="Search" i]').first
        await box.fill(query[:160], timeout=3000)
        await asyncio.sleep(1.6)
        ids = await page.evaluate(_OVERLAY_EXTRACT_JS, top_n)
        await page.keyboard.press("Escape")
        await asyncio.sleep(0.15)
        return ids or []
    except Exception:
        try:
            await page.keyboard.press("Escape")
        except Exception:
            pass
        return []


async def search_candidates(page, query: str, top_n: int = 5) -> List[int]:
    """Resolve a name to up to top_n candidate mod IDs.

    Tries the in-page Nexus search API first, then falls back to the keyboard
    search overlay if that returns nothing.
    """
    ids = await _search_api(page, query, top_n)
    if ids:
        return ids
    return await _search_overlay(page, query, top_n)
