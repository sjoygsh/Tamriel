//! Nexus mod pages open in the user's browsers, as list lines.
//!
//! Firefox keeps its session as LZ4-packed JSON; Edge and Chrome keep binary
//! command logs in which mod links are found by pattern, so a tab's earlier
//! pages can show up as well.

use crate::config::Config;
use crate::{nexus_api, re, util, Res};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

fn link_pattern(cfg: &Config) -> regex::Regex {
    regex::Regex::new(&format!(r#"https?://(?:www\.)?nexusmods\.com/{}/mods/(\d+)[^\s"'<>\x00-\x1f]*"#,
                               regex::escape(&cfg.game_domain()))).unwrap()
}

pub fn read_mozlz4(bytes: &[u8]) -> Res<Value> {
    let packed = bytes.strip_prefix(b"mozLz40\0").ok_or("not a mozLz4 file")?;
    // The size comes from the file: refuse a damaged one before reserving it.
    let size = packed.get(..4).map(|b| u32::from_le_bytes(b.try_into().unwrap())).unwrap_or(u32::MAX);
    if size > 1 << 30 {
        return Err("damaged session file".into());
    }
    let text = lz4_flex::block::decompress_size_prepended(packed).map_err(|e| e.to_string())?;
    serde_json::from_slice(&text).map_err(|e| e.to_string())
}

/// Per profile, the newer of the live session (while Firefox runs) and the saved
/// one (once it closed); newest profile first.
pub fn firefox_session_files(appdata: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = util::dir(&appdata.join("Mozilla/Firefox/Profiles")).iter().filter_map(|profile| {
        [profile.join("sessionstore-backups/recovery.jsonlz4"), profile.join("sessionstore.jsonlz4")]
            .into_iter().filter(|f| f.is_file()).max_by(|a, b| util::mtime(a).total_cmp(&util::mtime(b)))
    }).collect();
    out.sort_by(|a, b| util::mtime(b).total_cmp(&util::mtime(a)));
    out
}

/// (browser, newest session file) of every Edge and Chrome profile.
pub fn chromium_session_files(local: &Path) -> Vec<(&'static str, PathBuf)> {
    [("Edge", "Microsoft/Edge/User Data"), ("Chrome", "Google/Chrome/User Data")].into_iter().flat_map(|(app, root)| {
        util::dir(&local.join(root)).into_iter().filter_map(move |profile| {
            util::dir(&profile.join("Sessions")).into_iter()
                .filter(|f| util::file_name(f).starts_with("Session_"))
                .max_by(|a, b| util::mtime(a).total_cmp(&util::mtime(b))).map(|f| (app, f))
        })
    }).collect()
}

/// (url, title) of the page each open tab shows.
pub fn firefox_tabs(session: &Value) -> Vec<(String, String)> {
    session["windows"].as_array().into_iter().flatten()
        .flat_map(|w| w["tabs"].as_array().into_iter().flatten())
        .filter_map(|tab| {
            let entries = tab["entries"].as_array().filter(|e| !e.is_empty())?;
            let at = tab["index"].as_u64().map(|i| i as usize).unwrap_or(entries.len()).clamp(1, entries.len());
            let text = |key: &str| entries[at - 1][key].as_str().unwrap_or("").to_string();
            Some((text("url"), text("title")))
        }).collect()
}

pub fn chromium_urls(cfg: &Config, bytes: &[u8]) -> Vec<(String, String)> {
    let text: String = bytes.iter().map(|b| *b as char).collect();
    link_pattern(cfg).find_iter(&text).map(|m| (m.as_str().to_string(), String::new())).collect()
}

/// De-duplicated {mod_id, file_id, url, name} rows; only the configured game's pages.
pub fn collect(cfg: &Config, pairs: &[(String, String)]) -> Vec<Value> {
    let pattern = link_pattern(cfg);
    let (mut seen, mut out) = (Vec::new(), Vec::new());
    for (url, title) in pairs {
        let Some(m) = pattern.captures(url).filter(|m| m.get(0).unwrap().start() == 0) else { continue };
        let Ok(mod_id) = m[1].parse::<i64>() else { continue };
        let file: Option<i64> = re!(r"[?&](?:file_id|show_file)=(\d+)").captures(url).and_then(|f| f[1].parse().ok());
        if seen.contains(&(mod_id, file)) {
            continue;
        }
        seen.push((mod_id, file));
        let mut clean = format!("https://www.nexusmods.com/{}/mods/{mod_id}", cfg.game_domain());
        if let Some(f) = file {
            clean += &format!("?tab=files&file_id={f}");
        }
        // "Mod Name at Skyrim Special Edition Nexus - Mods and Community"
        let name = re!(r"\s+at\s+Skyrim Special Edition Nexus").split(title).next().unwrap_or("").trim();
        out.push(json!({"mod_id": mod_id, "file_id": file, "url": clean, "name": name}));
    }
    out
}

/// Names for the rows whose browser recorded no title.
pub fn fill_names(rows: &mut [Value], lookup: &dyn Fn(&[i64]) -> Vec<Value>) {
    let missing: Vec<i64> = rows.iter().filter(|r| r["name"] == "").map(nexus_api::mod_id).collect();
    if missing.is_empty() {
        return;
    }
    let names: HashMap<i64, String> = lookup(&missing).iter()
        .map(|n| (nexus_api::int(&n["modId"]), nexus_api::name_of(n).to_string())).collect();
    for row in rows.iter_mut().filter(|r| r["name"] == "") {
        let id = nexus_api::mod_id(row);
        row["name"] = names.get(&id).cloned().unwrap_or_else(|| format!("Mod {id}")).into();
    }
}

/// {rows, lines: "Name | URL\n...", sources} from every browser found.
pub fn open_tabs(cfg: &Config) -> Value {
    let folder = |name: &str| std::env::var_os(name).map(PathBuf::from);
    let (mut pairs, mut sources) = (Vec::new(), Vec::new());
    for file in folder("APPDATA").iter().flat_map(|d| firefox_session_files(d)) {
        if let Some(session) = std::fs::read(file).ok().and_then(|b| read_mozlz4(&b).ok()) {
            let got = firefox_tabs(&session);
            sources.push(format!("Firefox ({} tabs)", got.len()));
            pairs.extend(got);
        }
    }
    for (app, file) in folder("LOCALAPPDATA").iter().flat_map(|d| chromium_session_files(d)) {
        if let Ok(bytes) = std::fs::read(file) {
            let got = chromium_urls(cfg, &bytes);
            sources.push(format!("{app} ({} Nexus links)", got.len()));
            pairs.extend(got);
        }
    }
    let mut rows = collect(cfg, &pairs);
    const NAMES: &str = "query($ids: [CompositeIdInput!]!) { legacyMods(ids: $ids, count: 50) { nodes { modId name } } }";
    fill_names(&mut rows, &|ids| nexus_api::legacy_mods(cfg, NAMES, ids));
    let lines: Vec<String> = rows.iter()
        .map(|r| format!("{} | {}", nexus_api::name_of(r), r["url"].as_str().unwrap_or(""))).collect();
    json!({"rows": rows, "lines": lines.join("\n"), "sources": sources})
}
