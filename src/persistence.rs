//! State, caches and decisions on disk, and what MO2 already holds.

use crate::config::Config;
use crate::ini::Ini;
use crate::parser::{Entry, UNSORTED};
use crate::{re, util};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

type Dict = Map<String, Value>;

/// A truncated or hand-edited file reads as empty instead of failing.
pub fn read_dict(path: &Path) -> Option<Dict> {
    match serde_json::from_slice(&std::fs::read(path).ok()?) {
        Ok(Value::Object(map)) => Some(map),
        _ => None,
    }
}

pub fn write_dict(path: &Path, data: &Dict) {
    let _ = util::write_atomic(path, &serde_json::to_vec_pretty(data).unwrap_or_default());
}

pub fn load_state(cfg: &Config) -> Dict {
    read_dict(&cfg.state_file()).unwrap_or_else(|| {
        let Value::Object(m) = json!({"completed": [], "failed": [], "skipped": []}) else { unreachable!() };
        m
    })
}

pub fn load_name_cache(cfg: &Config) -> Dict { read_dict(&cfg.name_cache()).unwrap_or_default() }
pub fn save_name_cache(cfg: &Config, cache: &Dict) { write_dict(&cfg.name_cache(), cache) }
pub fn load_decisions(cfg: &Config) -> Dict { read_dict(&cfg.decisions()).unwrap_or_default() }

pub fn remember_decision(cfg: &Config, name: &str, pick: Value) {
    let mut all = load_decisions(cfg);
    all.insert(name.to_lowercase().trim().to_string(), pick);
    write_dict(&cfg.decisions(), &all);
}

// ----- where a list line belongs in MO2 --------------------------------------
/// {"mod:file": {section, after, order, line, file_name}}
pub fn load_placements(cfg: &Config) -> Dict { read_dict(&cfg.placements()).unwrap_or_default() }

/// Record, per resolved list line, the section its header named and its place
/// in the list, so the installer can put the mod where the list did. A line for
/// a mod's main file is keyed with file id 0.
pub fn remember_placements(cfg: &Config, entries: &[Entry]) {
    let mut placed = load_placements(cfg);
    let mut sections: Vec<String> = Vec::new();
    let mut written: HashSet<String> = HashSet::new();
    let mut sorted: Vec<&Entry> = entries.iter().collect();
    sorted.sort_by_key(|e| e.order);
    for entry in sorted {
        let section = if entry.section == UNSORTED { "" } else { &entry.section };
        if !section.is_empty() && !sections.iter().any(|s| s == section) {
            sections.push(section.to_string());
        }
        let at = sections.iter().position(|s| s == section).unwrap_or(0);
        let before = if at > 0 { sections[at - 1].clone() } else { String::new() };
        let Some(mod_id) = entry.mod_id.filter(|id| *id != 0) else { continue };
        // A line resolves to one thing: forget what it resolved to before.
        // (Lines that differ only by a trailing "by Author ..." share a name and
        // each name their own file, so keep what this call just wrote.)
        placed.retain(|k, v| v["line"] != entry.name.as_str() || written.contains(k));
        let key = format!("{mod_id}:{}", entry.file_id.unwrap_or(0));
        written.insert(key.clone());
        let file_name = if entry.file_id.is_some() { entry.file_name.as_str() } else { "" };
        placed.insert(key, json!({"section": section, "after": before, "order": entry.order,
                                  "line": entry.name, "file_name": file_name}));
    }
    write_dict(&cfg.placements(), &placed);
}

/// The placement of a downloaded archive; Null when the list never named it.
pub fn placement(cfg: &Config, mod_id: i64, file_id: i64, category: i64) -> Value {
    let placed = load_placements(cfg);
    let exact = placed.get(&format!("{mod_id}:{file_id}")).cloned();
    if exact.is_some() || EXTRA_CATEGORIES.contains(&category) {
        return exact.unwrap_or(Value::Null);
    }
    placed.get(&format!("{mod_id}:0")).cloned().unwrap_or(Value::Null)
}

// ----- ranking flywheel --------------------------------------------------------
/// Append one ranking group: the slate shown for `query` and the right answer.
/// `kind` is "confirmed" (a person chose), "gemini" or "auto". Best effort.
pub fn log_training_example(cfg: &Config, query: &str, chosen: i64, candidates: &[i64], author: Option<&str>, kind: &str) {
    let slate: Vec<i64> = candidates.iter().copied().filter(|c| *c != 0).collect();
    if slate.is_empty() || chosen == 0 {
        return;
    }
    let row = json!({"query": query, "chosen_mod_id": chosen, "candidates": slate, "author": author,
                     "kind": kind, "ts": util::unix_time() as i64});
    append_line(&cfg.training_log(), &row.to_string());
}

pub fn append_line(path: &Path, line: &str) {
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = f.write_all(format!("{line}\n").as_bytes());
    }
}

pub fn load_training_log(cfg: &Config) -> Vec<Value> {
    let text = util::read_text(&cfg.training_log()).unwrap_or_default();
    text.lines().filter_map(|l| serde_json::from_str(l.trim()).ok()).collect()
}

// ----- what MO2 holds ------------------------------------------------------------
/// A mod's meta.ini. MO2 may be rewriting it this instant (it refreshes every
/// mod after a tool closes): a locked file is retried, not taken to mean "this
/// mod is not installed".
fn mod_meta(folder: &Path) -> Ini {
    for attempt in 0..4 {
        match Ini::read(&folder.join("meta.ini")) {
            Ok(ini) => return ini,
            Err(_) if attempt < 3 => std::thread::sleep(std::time::Duration::from_millis(500)),
            Err(_) => {}
        }
    }
    Ini::default()
}

fn mod_folders(cfg: &Config) -> Vec<PathBuf> {
    util::dir(&cfg.mods_dir()).into_iter().filter(|p| p.is_dir()).collect()
}

/// What is installed: folder names (lowercased), mod ids and (mod, file) ids.
/// MO2's metadata identifies mods even when their folders were renamed.
#[derive(Default, Clone, Debug)]
pub struct Installed {
    pub folders: HashSet<String>,
    pub mods: HashSet<i64>,
    pub files: HashSet<(i64, i64)>,
}

pub fn installed(cfg: &Config) -> Installed {
    let mut out = Installed::default();
    for folder in mod_folders(cfg) {
        out.folders.insert(util::file_name(&folder).to_lowercase());
        let meta = mod_meta(&folder);
        let id = meta.int("General", "modid");
        if id > 0 {
            out.mods.insert(id);
        }
        for (key, value) in meta.section("installedFiles") {
            let Some(index) = key.strip_suffix("\\fileid") else { continue };
            if let Ok(file) = value.parse() {
                out.files.insert((meta.int("installedFiles", &format!("{index}\\modid")), file));
            }
        }
    }
    out
}

/// Lowercased archive names MO2 recorded as the source of an installed mod.
pub fn installed_archive_names(cfg: &Config) -> HashSet<String> {
    mod_folders(cfg).iter().filter_map(|folder| {
        let source = mod_meta(folder).get("General", "installationFile")?.replace('\\', "/").to_lowercase();
        source.rsplit('/').next().filter(|s| !s.is_empty()).map(String::from)
    }).collect()
}

pub const ARCHIVE_EXTS: [&str; 3] = [".zip", ".7z", ".rar"];

/// Finished archives in MO2's downloads folder, sorted by name.
pub fn existing_downloads(cfg: &Config) -> Vec<String> {
    let mut out: Vec<String> = util::dir(&cfg.downloads_dir()).into_iter()
        .filter(|p| ARCHIVE_EXTS.contains(&util::ext(p).as_str())
                && std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.len() > 0))
        .map(|p| util::file_name(&p)).collect();
    out.sort_by_key(|n| n.to_lowercase());
    out
}

/// MO2's fileCategory for extras of a mod: optional, miscellaneous, archived.
const EXTRA_CATEGORIES: [i64; 3] = [3, 5, 7];

/// (title, mod id) guessed from a Nexus archive name; 0 when it has no id.
/// "Name-12604-5-2-1615000000.7z" is the classic form,
/// "Name 12604 5.2 2026-09-21T02-41Z AbCdEf.zip" the current one.
pub fn split_archive_name(name: &str) -> (String, i64) {
    match re!(r"-(\d+)-|\s(\d+)\s\S+\s\d{4}-\d{2}-\d{2}T").captures(name) {
        Some(m) => {
            let id = m.get(1).or(m.get(2)).and_then(|g| g.as_str().parse().ok()).unwrap_or(0);
            (name[..m.get(0).unwrap().start()].to_string(), id)
        }
        None => (util::stem(name), 0),
    }
}

type Ids = (i64, i64, i64);

/// (modID, fileID, fileCategory) from MO2's sidecar; zeros where unknown.
fn sidecar(archive: &Path) -> Ids {
    static CACHE: Mutex<Option<HashMap<PathBuf, (std::time::SystemTime, Ids)>>> = Mutex::new(None);
    let meta = util::with_suffix(archive, ".meta");
    let Ok(stamp) = std::fs::metadata(&meta).and_then(|m| m.modified()) else { return (0, 0, 0) };
    if let Some((seen, ids)) = CACHE.lock().unwrap().get_or_insert_with(HashMap::new).get(&meta) {
        if *seen == stamp {
            return *ids;
        }
    }
    let ini = Ini::read(&meta).unwrap_or_default();
    let id = |key| ini.int("General", key).max(0);
    let ids = (id("modID"), id("fileID"), id("fileCategory"));
    CACHE.lock().unwrap().get_or_insert_with(HashMap::new).insert(meta, (stamp, ids));
    ids
}

/// MO2's sidecar is authoritative; the file name is the fallback.
pub fn archive_is_mod(cfg: &Config, name: &str, mod_id: i64) -> bool {
    let known = sidecar(&cfg.downloads_dir().join(name)).0;
    if known > 0 {
        return known == mod_id;
    }
    regex::Regex::new(&format!(r"-{mod_id}-|\s{mod_id}\s")).unwrap().is_match(name)
}

/// The archive already in Downloads for this mod.
///
/// Without `file_id` this asks for the mod itself: an archive MO2 recorded as an
/// optional, miscellaneous or archived file does not count, or a downloaded
/// patch would hide that the main file is missing. With `file_id` it asks for
/// that exact file, by MO2's record or, failing that, Nexus's own `file_name`.
pub fn already_downloaded(cfg: &Config, mod_id: i64, file_id: Option<i64>, file_name: &str) -> Option<String> {
    existing_downloads(cfg).into_iter().find(|f| {
        let named = file_id.is_some() && !file_name.is_empty() && f.to_lowercase() == file_name.to_lowercase();
        if !named && !archive_is_mod(cfg, f, mod_id) {
            return false;
        }
        let (_, known_file, category) = sidecar(&cfg.downloads_dir().join(f));
        match file_id {
            None => !EXTRA_CATEGORIES.contains(&category),
            Some(id) => named || known_file == id,
        }
    })
}

/// Is a mod of this name among the installed folders, edition suffixes aside?
pub fn is_duplicate(name: &str, existing: &HashSet<String>) -> bool {
    let strip = |s: &str| re!(r"(?i)\s*[-]\s*(sse|se|ae|ng|patch|fix|addon|update|reinstall.*)?$")
        .replace_all(s, "").trim().to_string();
    let name = name.to_lowercase();
    let stripped = strip(&name);
    existing.contains(&name) || (!stripped.is_empty() && existing.iter().any(|e| strip(e) == stripped))
}
