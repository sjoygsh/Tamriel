//! Resolves a mod name to candidate mods through the browser.
//!
//! Nexus's own search API is called from inside the page, which reuses the
//! browser's session and Origin exactly as the site's search box does. The "/"
//! search overlay is driven only when that call itself fails.

use crate::cdp::{by_css, exactly, query_text, Page};
use crate::config::Config;
use crate::nexus_api::int;
use crate::re;
use crate::util::Clock;
use serde_json::{json, Value};

const SEARCH_QUERY: &str = "
query TamrielSearch($query: String!, $game: String!, $count: Int!) {
  mods(filter: {nameStemmed: [{value: $query, op: MATCHES}],
                gameDomainName: [{value: $game, op: EQUALS}]},
       sort: [{relevance: {direction: DESC}}], count: $count) {
    nodes { modId name tags { name } }
  }
}";

const SEARCH_JS: &str = "async ({q, game, count, query}) => {
    try {
        const res = await fetch('https://api.nexusmods.com/v2/graphql', {
            method: 'POST', headers: {'Content-Type': 'application/json'},
            credentials: 'omit', signal: AbortSignal.timeout(15000),
            body: JSON.stringify({query, variables: {query: q, game, count}})
        });
        if (!res.ok) return {error: res.status};
        return await res.json();
    } catch (e) { return {error: String(e)}; }
}";

/// Mod links inside a floating ancestor, i.e. the search dropdown.
const OVERLAY_JS: &str = r#"(maxN) => {
    const isFloating = (el) => {
        while (el && el !== document.body) {
            const s = getComputedStyle(el);
            if (s.position === 'fixed' || s.position === 'absolute') return true;
            el = el.parentElement;
        }
        return false;
    };
    const out = [];
    for (const a of document.querySelectorAll('a[href*="/mods/"]')) {
        const m = isFloating(a) && a.href.match(/\/mods\/(\d+)/);
        const id = m ? parseInt(m[1]) : 0;
        if (id > 0 && !out.includes(id)) out.push(id);
        if (out.length >= maxN) break;
    }
    return out;
}"#;

const FOCUS_SEARCH_JS: &str = r#"() => {
    const shown = el => el.getClientRects().length > 0;
    const box = [...document.querySelectorAll('input[type="search"], [role="searchbox"], input[placeholder*="Search" i]')].find(shown);
    if (!box) return false;
    box.focus();
    if (box.select) box.select();
    return true;
}"#;

/// true / false once the header shows either; null while it is rendering. Only
/// what is on screen counts: the header keeps a hidden "Sign out" item even for
/// a visitor who is logged out.
const LOGIN_JS: &str = r#"() => {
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
}"#;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Hit {
    pub mod_id: i64,
    pub name: String,
    pub tags: Vec<String>,
}

/// Navigate to Nexus if the page is elsewhere; false when that failed.
pub fn ensure_on_nexus(cfg: &Config, page: &dyn Page, clock: &dyn Clock) -> bool {
    if page.url().contains("nexusmods.com") {
        return true;
    }
    let ok = page.goto(&format!("https://www.nexusmods.com/{}", cfg.game_domain()), 20.0).is_ok();
    if ok {
        clock.sleep(1.0);
    }
    ok
}

/// Signed in is what the page shows, never a cookie: Nexus gives logged-out
/// visitors a `nexusmods_session` cookie too. False when the header shows
/// neither state within six seconds.
pub fn is_logged_in(page: &dyn Page, clock: &dyn Clock) -> bool {
    for _ in 0..=12 {
        if let Ok(Value::Bool(shown)) = page.call(LOGIN_JS, Value::Null) {
            return shown;
        }
        clock.sleep(0.5);
    }
    false
}

/// Search results, best first. None means the call itself failed; an empty list
/// is a real "no title contains all of these words".
pub fn search_mods(cfg: &Config, page: &dyn Page, query: &str) -> Option<Vec<Hit>> {
    let data = page.call(SEARCH_JS, json!({"q": query_text(query), "game": cfg.game_domain(),
                                           "count": 20, "query": SEARCH_QUERY})).ok()?;
    if !data["error"].is_null() || !data["errors"].is_null() {
        return None;
    }
    let mut hits: Vec<Hit> = Vec::new();
    for node in data["data"]["mods"]["nodes"].as_array()? {
        let mod_id = int(&node["modId"]);
        if mod_id > 0 && !hits.iter().any(|h| h.mod_id == mod_id) {
            let tags = node["tags"].as_array().into_iter().flatten()
                .filter_map(|t| t["name"].as_str().map(String::from)).collect();
            hits.push(Hit { mod_id, name: node["name"].as_str().unwrap_or("").to_string(), tags });
        }
    }
    Some(hits)
}

/// `search_mods`, falling back to the search overlay only when the API is down.
pub fn find_mods(cfg: &Config, page: &dyn Page, clock: &dyn Clock, query: &str) -> Vec<Hit> {
    search_mods(cfg, page, query).unwrap_or_else(|| {
        search_overlay(page, clock, query).into_iter().map(|mod_id| Hit { mod_id, ..Hit::default() }).collect()
    })
}

fn search_overlay(page: &dyn Page, clock: &dyn Clock, query: &str) -> Vec<i64> {
    let mut ids = Vec::new();
    if page.click(exactly("button, [role=button]", "Show search"), 3.0) {
        clock.sleep(0.3);
        let focused = page.call(FOCUS_SEARCH_JS, Value::Null).is_ok_and(|v| v == true);
        if focused && page.type_text(&query_text(query)).is_ok() {
            clock.sleep(1.6);
            let found = page.call(OVERLAY_JS, json!(5)).unwrap_or(Value::Null);
            ids = found.as_array().into_iter().flatten().filter_map(Value::as_i64).collect();
        }
    }
    page.press_escape();
    clock.sleep(0.15);
    ids
}

/// Shorter forms of `query`, dropping trailing words one at a time.
///
/// Nexus search needs every word in the title, so a renamed mod ("Particle Patch
/// for ENB" is now "Particle Patch") or a line naming one of a mod's files only
/// matches once the extra words are gone. Never shorter than two words: one word
/// matches half the site.
pub fn relaxed_queries(query: &str) -> Vec<String> {
    const FILLER: [&str; 13] = ["a", "an", "and", "by", "for", "in", "of", "on", "the", "to", "with", "-", "&"];
    let filler = |w: &&str| FILLER.contains(&w.to_lowercase().as_str());
    let mut words: Vec<&str> = query.split_whitespace().collect();
    let mut out = Vec::new();
    while words.len() > 2 && out.len() < 6 {
        words.pop();
        while words.len() > 2 && words.last().is_some_and(filler) {
            words.pop();
        }
        if words.last().is_some_and(filler) {
            break;
        }
        out.push(words.join(" "));
    }
    out
}

fn names_translation(text: &str) -> bool {
    macro_rules! lang { () => { concat!(
        r"german|deutsch|french|fran[cç]ais|spanish|espa[nñ]ol|castellano|italian|italiano|",
        r"polish|polski|russian|portuguese|portugu[eê]s|chinese|japanese|korean|turkish|",
        r"t[uü]rk[cç]e|czech|hungarian|ukrainian|pt-?br|chs|cht") } }
    // A language name only counts where translations put it (after a dash or
    // bracket, after "in", or closing the title), so "Chinese Stealth Armor"
    // and "Weapon Polish Kit" stay ordinary mods.
    re!(concat!(r"(?i)(?:translat\w*|traduc\w+|tradu[cç][aã]o|traduzione|[uü]e?bersetzung|",
        r"t[lł]umaczenie|spolszczenie|перевод\w*|русификатор|русск\w+|汉化|漢化|翻译|翻譯|中文|日本語|한국어|한글)",
        r"|(?:[-(\[]\s*|\bin\s+)(?:simplified\s+|traditional\s+)?(?:", lang!(), r")\b",
        r"|\b(?:", lang!(), r")\W*$")).is_match(text)
        || re!(r"[-(\[]\s*(?:PL|DE|FR|ES|IT|RU|JP|KR|TR|CZ|UA|CN|ZH|BR)\s*[)\]]?\s*$").is_match(text)
}

/// A translation of some other mod, unless `query` asked for one by name.
pub fn is_translation(name: &str, tags: &[String], query: &str) -> bool {
    !names_translation(query) && (tags.iter().any(|t| t.to_lowercase() == "translation") || names_translation(name))
}

/// Is any search box control on screen? Used by the live smoke check.
pub fn has_search(page: &dyn Page) -> bool {
    page.visible(&[exactly("button, [role=button]", "Show search"), by_css("input[type=search]")])
}
