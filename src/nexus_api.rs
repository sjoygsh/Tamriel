//! Nexus API client. Mod metadata is cached for a day so re-runs are instant;
//! the downloads themselves stay in the browser.

use crate::config::Config;
use crate::{util, Res};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::Duration;

const TTL_SECONDS: f64 = 24.0 * 3600.0;
const AGENT_NAME: &str = "Tamriel/2.0 (open source)";
const GRAPHQL: &str = "https://api.nexusmods.com/v2/graphql";

// ----- fields of the API's records --------------------------------------------------
pub fn name_of(v: &Value) -> &str { v["name"].as_str().unwrap_or("") }
pub fn mod_id(v: &Value) -> i64 { v["mod_id"].as_i64().unwrap_or(0) }
pub fn file_id(v: &Value) -> i64 { v["file_id"].as_i64().unwrap_or(0) }
pub fn category(v: &Value) -> &str { v["category_name"].as_str().unwrap_or("") }
/// Numbers the GraphQL API sometimes sends as strings.
pub fn int(v: &Value) -> i64 {
    v.as_i64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok())).unwrap_or(0)
}

/// Files a user can still be meant to download, best first; old versions,
/// archived files and removed ones (no category) are not.
const LIVE: [&str; 4] = ["MAIN", "UPDATE", "OPTIONAL", "MISCELLANEOUS"];

pub fn is_live(f: &Value) -> bool { LIVE.contains(&category(f)) }
/// Withdrawn from the page's main listing but still downloadable when asked for.
pub fn is_retired(f: &Value) -> bool { matches!(category(f), "ARCHIVED" | "OLD_VERSION") }
pub fn live_files(files: &[Value]) -> Vec<&Value> { files.iter().filter(|f| is_live(f)).collect() }
pub fn main_files(files: &[Value]) -> Vec<&Value> { files.iter().filter(|f| category(f) == "MAIN").collect() }

/// The newest file of the best category.
pub fn select_best_file(files: &[Value]) -> Option<&Value> {
    live_files(files).into_iter().min_by_key(|f| (LIVE.iter().position(|c| *c == category(f)), -file_id(f)))
}

// ----- HTTP ---------------------------------------------------------------------------
/// One connection pool, using the operating system's own TLS.
pub fn http() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        let mut builder = ureq::AgentBuilder::new().user_agent(AGENT_NAME);
        if let Ok(tls) = native_tls::TlsConnector::new() {
            builder = builder.tls_connector(std::sync::Arc::new(tls));
        }
        builder.build()
    })
}

/// What a failed attempt means for the next one.
#[derive(Debug, PartialEq)]
pub enum Retry { No, Wait(f64) }

/// Only rate limiting, server errors and lost connections are worth another
/// try; 401, 403 and 404 never recover. `status` is None when nothing answered.
pub fn retry_after(status: Option<u16>, attempt: i32, rate_limit_wait: f64) -> Retry {
    match status {
        _ if attempt >= 2 => Retry::No,
        Some(429) => Retry::Wait(rate_limit_wait),
        Some(code) if code < 500 => Retry::No,
        _ => Retry::Wait(2f64.powi(attempt)),
    }
}

fn send(rate_limit_wait: f64, call: impl Fn() -> Result<ureq::Response, ureq::Error>) -> Option<Value> {
    for attempt in 0..3 {
        let status = match call() {
            Ok(response) if response.status() == 200 => match response.into_json() {
                Ok(value) => return Some(value),
                Err(_) => None,
            },
            Ok(_) => return None,
            Err(ureq::Error::Status(code, _)) => Some(code),
            Err(_) => None,
        };
        match retry_after(status, attempt, rate_limit_wait) {
            Retry::No => return None,
            Retry::Wait(seconds) => std::thread::sleep(Duration::from_secs_f64(seconds)),
        }
    }
    None
}

fn rest(cfg: &Config, endpoint: &str) -> Option<Value> {
    let key = cfg.api_key();
    if key.is_empty() {
        return None;
    }
    let url = format!("https://api.nexusmods.com/v1/{endpoint}");
    send(cfg.num("rate_limit_wait"), || http().get(&url).set("apikey", &key).timeout(Duration::from_secs(15)).call())
}

/// POST a query to the Nexus v2 GraphQL API; returns its `data`.
pub fn graphql(cfg: &Config, query: &str, variables: Value) -> Option<Value> {
    let key = cfg.api_key();
    let body = json!({"query": query, "variables": variables});
    let mut answer = send(1.0, || {
        let mut request = http().post(GRAPHQL).timeout(Duration::from_secs(20));
        if !key.is_empty() {
            request = request.set("apikey", &key);
        }
        request.send_json(&body)
    })?;
    Some(answer["data"].take()).filter(|d| !d.is_null())
}

// ----- metadata -------------------------------------------------------------------------
fn cache_path(cfg: &Config, mod_id: i64) -> std::path::PathBuf {
    cfg.meta_cache().join(format!("{}-{mod_id}.json", cfg.game_domain()))
}

pub fn cache_get(cfg: &Config, mod_id: i64, now: f64) -> Option<Value> {
    let mut row: Value = serde_json::from_slice(&std::fs::read(cache_path(cfg, mod_id)).ok()?).ok()?;
    (now - row["fetched_at"].as_f64()? <= TTL_SECONDS).then(|| row["payload"].take())
}

pub fn cache_put(cfg: &Config, mod_id: i64, payload: &Value, now: f64) {
    let _ = std::fs::create_dir_all(cfg.meta_cache());
    let row = json!({"fetched_at": now, "payload": payload});
    let _ = util::write_atomic(&cache_path(cfg, mod_id), row.to_string().as_bytes());
}

pub fn get_mod_meta(cfg: &Config, mod_id: i64) -> Option<Value> {
    if let Some(cached) = cache_get(cfg, mod_id, util::unix_time()) {
        return Some(cached);
    }
    let data = rest(cfg, &format!("games/{}/mods/{mod_id}.json", cfg.game_domain()))?;
    cache_put(cfg, mod_id, &data, util::unix_time());
    Some(data)
}

/// Every file the mod ever had, each with its `chain`.
pub fn get_mod_files(cfg: &Config, mod_id: i64) -> Vec<Value> {
    rest(cfg, &format!("games/{}/mods/{mod_id}/files.json", cfg.game_domain())).map(chain_files).unwrap_or_default()
}

/// Adds `chain`, an id shared by all versions of one file, so a renamed file can
/// be found by its old names.
pub fn chain_files(mut data: Value) -> Vec<Value> {
    let newer: HashMap<i64, i64> = data["file_updates"].as_array().into_iter().flatten()
        .map(|u| (int(&u["old_file_id"]), int(&u["new_file_id"]))).collect();
    let Value::Array(mut files) = data["files"].take() else { return Vec::new() };
    for f in &mut files {
        let mut root = file_id(f);
        for _ in 0..newer.len() {
            match newer.get(&root) { Some(next) => root = *next, None => break }
        }
        f["chain"] = root.into();
    }
    files
}

const SEARCH_Q: &str = "query($game: String!, $name: String!, $count: Int!) {
  mods(filter: {gameDomainName: {value: $game}, name: {value: $name, op: WILDCARD}},
       sort: {endorsements: {direction: DESC}}, count: $count) {
    nodes { modId name summary endorsements downloads updatedAt }
  }
}";

/// Mods whose title contains every word of `terms`, most endorsed first.
pub fn search_mods(cfg: &Config, terms: &str, count: i64) -> Vec<Value> {
    let vars = json!({"game": cfg.game_domain(), "name": terms.trim(), "count": count});
    graphql(cfg, SEARCH_Q, vars).and_then(|d| d["mods"]["nodes"].as_array().cloned()).unwrap_or_default()
}

/// `legacyMods` nodes for the given ids, fifty at a time.
pub fn legacy_mods(cfg: &Config, query: &str, ids: &[i64]) -> Vec<Value> {
    let game = cfg.num("nexus_game_id") as i64;
    ids.chunks(50).flat_map(|chunk| {
        let ids: Vec<Value> = chunk.iter().map(|id| json!({"gameId": game, "modId": id})).collect();
        graphql(cfg, query, json!({"ids": ids}))
            .and_then(|d| d["legacyMods"]["nodes"].as_array().cloned()).unwrap_or_default()
    }).collect()
}

/// Something a mod's page lists under Requirements.
#[derive(Clone, Debug, Default)]
pub struct Requirement {
    pub mod_id: i64,
    pub name: String,
    pub notes: String,
    /// An off-site download this app cannot fetch (LoversLab, Patreon, ...).
    pub external: bool,
    pub url: String,
    pub dlc: bool,
}

const REQUIREMENTS_Q: &str = "query($ids: [CompositeIdInput!]!) {
  legacyMods(ids: $ids, count: 50) { nodes { modId name
    modRequirements {
      nexusRequirements { nodes { modId modName notes externalRequirement url } }
      dlcRequirements { gameExpansion { name } notes }
    } } }
}";

pub fn requirements(cfg: &Config, ids: &[i64]) -> HashMap<i64, Vec<Requirement>> {
    let text = |v: &Value| v.as_str().unwrap_or("").to_string();
    legacy_mods(cfg, REQUIREMENTS_Q, ids).iter().map(|node| {
        let listed = &node["modRequirements"];
        let mut out: Vec<Requirement> = listed["nexusRequirements"]["nodes"].as_array().into_iter().flatten().map(|r| {
            let id = int(&r["modId"]);
            Requirement { mod_id: id, name: text(&r["modName"]), notes: text(&r["notes"]), url: text(&r["url"]),
                          external: r["externalRequirement"].as_bool().unwrap_or(false) || id == 0, dlc: false }
        }).collect();
        out.extend(listed["dlcRequirements"].as_array().into_iter().flatten().map(|d| Requirement {
            name: text(&d["gameExpansion"]["name"]), notes: text(&d["notes"]), external: true, dlc: true,
            ..Requirement::default()
        }));
        (int(&node["modId"]), out)
    }).collect()
}

/// What name resolution asks Nexus; tests answer from a small made-up site.
pub trait Catalog: Send + Sync {
    fn meta(&self, mod_id: i64) -> Option<Value>;
    fn files(&self, mod_id: i64) -> Vec<Value>;
    fn requirements(&self, ids: &[i64]) -> HashMap<i64, Vec<Requirement>>;
}

pub struct Nexus(pub std::sync::Arc<Config>);

impl Catalog for Nexus {
    fn meta(&self, mod_id: i64) -> Option<Value> { get_mod_meta(&self.0, mod_id) }
    fn files(&self, mod_id: i64) -> Vec<Value> { get_mod_files(&self.0, mod_id) }
    fn requirements(&self, ids: &[i64]) -> HashMap<i64, Vec<Requirement>> { requirements(&self.0, ids) }
}

/// Download a file to `target`, whole or not at all.
pub fn fetch_to(url: &str, target: &std::path::Path) -> Res<()> {
    let response = http().get(url).timeout(Duration::from_secs(600)).call().map_err(|e| e.to_string())?;
    let part = util::with_suffix(target, ".part");
    let done = std::fs::File::create(&part)
        .and_then(|mut out| std::io::copy(&mut response.into_reader(), &mut out))
        .and_then(|_| std::fs::rename(&part, target));
    if done.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    done.map_err(|e| e.to_string())
}
