//! MO2 profile maintenance for big lists.
//!
//! Everything here reads or edits the MO2 instance the configured profile belongs
//! to. Edits keep a backup and refuse to run while MO2 is open, because MO2
//! rewrites its profile files on exit and would undo them.

use crate::config::Config;
use crate::installer::{self, read_lines, write_lines};
use crate::{bsa, re, skyrim, util, Res};
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

const BASE_MASTERS: [&str; 5] = ["skyrim.esm", "update.esm", "dawnguard.esm", "hearthfires.esm", "dragonborn.esm"];

fn refuse_if_mo2_running(cfg: &Config) -> Res<()> {
    if cfg.mo2_running()? { Err("Close MO2 first: it rewrites the profile when it exits".into()) } else { Ok(()) }
}

// ----- masters --------------------------------------------------------------------------
/// Plugins the game loads without plugins.txt: base masters and Skyrim.ccc.
fn implicit_plugins(cfg: &Config) -> HashSet<String> {
    let ccc = skyrim::game_dir(cfg).and_then(|d| util::read_text(&d.join("Skyrim.ccc")).ok()).unwrap_or_default();
    BASE_MASTERS.iter().map(|m| m.to_string()).chain(util::filled_lines(&ccc).iter().map(|l| l.to_lowercase())).collect()
}

/// Active plugins in load order (loadorder.txt order, plugins.txt activity).
pub fn active_plugins(cfg: &Config) -> Vec<String> {
    let Ok((plugins, _)) = read_lines(&cfg.profile().join("plugins.txt")) else { return vec![] };
    let active: HashSet<String> = plugins.iter().filter_map(|l| l.strip_prefix('*')).map(|n| n.to_lowercase()).collect();
    let order = read_lines(&cfg.profile().join("loadorder.txt")).map(|r| r.0).unwrap_or(plugins);
    order.iter().filter(|l| !l.starts_with('#')).map(|l| l.trim_start_matches('*').to_string())
        .filter(|name| active.contains(&name.to_lowercase())).collect()
}

/// [{plugin, master, problem}] for active plugins.
pub fn check_masters(cfg: &Config) -> Vec<Value> {
    let (files, implicit, order) = (installer::plugin_files(cfg), implicit_plugins(cfg), active_plugins(cfg));
    let position: HashMap<String, usize> = order.iter().enumerate().map(|(i, n)| (n.to_lowercase(), i)).collect();
    let mut problems = Vec::new();
    for (i, name) in order.iter().enumerate() {
        let mut report = |master: &str, problem: &str| {
            problems.push(json!({"plugin": name, "master": master, "problem": problem}));
        };
        let Some(path) = files.get(&name.to_lowercase()) else {
            report(name, "file not found");
            continue;
        };
        for master in installer::plugin_masters(path) {
            let key = master.to_lowercase();
            match position.get(&key) {
                _ if implicit.contains(&key) => {}
                None => report(&master, if files.contains_key(&key) { "not active" } else { "missing" }),
                Some(at) if *at > i => report(&master, "loads after"),
                Some(_) => {}
            }
        }
    }
    problems
}

/// Nexus search words for a master file name: "[QH]JYQW_Heels.esm" -> "JYQW Heels".
pub fn master_search_terms(master: &str) -> String {
    let stem = re!(r"(?i)\.(esm|esp|esl)$").replace(master, "");
    let stem = re!(r"\[[^\]]*\]|\([^)]*\)").replace_all(&stem, " ");
    let stem = re!(r"([a-z])([A-Z])").replace_all(&stem, "$1 $2");
    re!(r"[_\-.\s]+").replace_all(&stem, " ").trim().to_string()
}

/// Move `plugins` (in the given order) to just before `anchor` in plugins.txt and
/// loadorder.txt, e.g. ahead of generated patches that must stay last. Plugins
/// missing from a file are added. Returns the files changed.
pub fn place_before(cfg: &Config, plugins: &[String], anchor: &str) -> Res<Vec<String>> {
    refuse_if_mo2_running(cfg)?;
    let key = |l: &str| l.trim_start_matches('*').to_lowercase();
    let mut changed = Vec::new();
    for (filename, mark) in [("plugins.txt", "*"), ("loadorder.txt", "")] {
        let path = cfg.profile().join(filename);
        if !path.is_file() {
            continue;
        }
        let (lines, original) = read_lines(&path)?;
        // An existing line keeps its own activity mark; a new one is active.
        let block: Vec<String> = plugins.iter().map(|p| {
            lines.iter().find(|l| key(l) == p.to_lowercase()).cloned().unwrap_or_else(|| format!("{mark}{p}"))
        }).collect();
        let mut kept: Vec<String> = lines.into_iter().filter(|l| !plugins.iter().any(|p| p.to_lowercase() == key(l))).collect();
        let at = kept.iter().position(|l| key(l) == anchor.to_lowercase()).unwrap_or(kept.len());
        kept.splice(at..at, block);
        if write_lines(&path, &original, &kept)? {
            changed.push(filename.to_string());
        }
    }
    Ok(changed)
}

// ----- backups and cleanup -----------------------------------------------------------------
/// Copy modlist, plugins and loadorder to `<file>.pre-<tag>` beside them.
pub fn backup_profile(cfg: &Config, tag: &str) -> Res<Vec<String>> {
    let tag = re!(r"[^\w.-]+").replace_all(tag, "-");
    let tag = Some(tag.trim_matches('-')).filter(|t| !t.is_empty()).unwrap_or("backup");
    let mut made = Vec::new();
    for name in ["modlist.txt", "plugins.txt", "loadorder.txt"] {
        let source = cfg.profile().join(name);
        if source.is_file() {
            let copy = format!("{name}.pre-{tag}");
            fs::copy(&source, cfg.profile().join(&copy)).map_err(util::err)?;
            made.push(copy);
        }
    }
    Ok(made)
}

/// Delete downloaded archives the Install tab reports as installed, and their
/// .meta. Anything not installed (tools, held or manual archives) stays.
pub fn clean_downloads(cfg: &Config, dry_run: bool) -> Res<Value> {
    let (mut removed, mut freed) = (Vec::new(), 0);
    for row in installer::preview(cfg) {
        let name = row["archive"].as_str().unwrap_or("");
        let path = cfg.downloads_dir().join(name);
        let Ok(info) = fs::metadata(&path) else { continue };
        if !row["status"].as_str().unwrap_or("").starts_with("installed") {
            continue;
        }
        if !dry_run {
            fs::remove_file(&path).map_err(util::err)?;
            let _ = fs::remove_file(util::with_suffix(&path, ".meta"));
        }
        removed.push(name.to_string());
        freed += info.len();
    }
    Ok(json!({"archives": removed, "bytes": freed, "dry_run": dry_run}))
}

/// Mod folders (lowercased names) that an MO2 executable runs from.
pub fn executable_folders(cfg: &Config) -> HashSet<String> {
    let tidy = |p: &str| p.replace('/', "\\").to_lowercase();
    let mods = format!("{}\\", tidy(&cfg.text("mods_dir")).trim_end_matches('\\'));
    skyrim::mo2_executables(cfg).iter().flat_map(|e| [tidy(&e.binary), tidy(&e.working_dir)])
        .filter_map(|p| p.strip_prefix(&mods).map(|rest| rest.split('\\').next().unwrap_or("").to_string())).collect()
}

fn size(path: &Path) -> u64 {
    util::walk(path).iter().filter_map(|p| fs::metadata(p).ok()).map(|m| m.len()).sum()
}

/// Disabled mods as [{name, bytes, kept: why it must stay, or ""}].
pub fn prunable_mods(cfg: &Config) -> Res<Vec<Value>> {
    let tools = executable_folders(cfg);
    let mut rows = Vec::new();
    for line in read_lines(&cfg.modlist())?.0 {
        let Some(name) = line.strip_prefix('-').filter(|n| !n.ends_with("_separator")) else { continue };
        let folder = cfg.mods_dir().join(name);
        if !folder.is_dir() {
            continue;
        }
        let kept = if tools.contains(&name.to_lowercase()) {
            "an MO2 tool runs from it" // deleting VRAMr's and Nemesis's folder broke both
        } else if re!(r"(?i)dyndolod|xlodgen|texgen|lodgen").is_match(name) {
            "LOD generation resource" // switched on only for a LOD-generation run
        } else {
            ""
        };
        rows.push(json!({"name": name, "bytes": size(&folder), "kept": kept}));
    }
    // Staging leftovers of older versions of this app.
    for folder in util::dir(&cfg.mods_dir()) {
        let name = util::file_name(&folder);
        if name.starts_with(".nexus-auto-dl-") && folder.is_dir() {
            rows.push(json!({"name": name, "bytes": size(&folder), "kept": ""}));
        }
    }
    Ok(rows)
}

/// Delete the named disabled mods (never kept ones) and drop their lines.
pub fn prune(cfg: &Config, names: &[String]) -> Res<Value> {
    refuse_if_mo2_running(cfg)?;
    let rows = prunable_mods(cfg)?;
    let (gone, refused): (Vec<&String>, Vec<&String>) =
        names.iter().partition(|n| rows.iter().any(|r| r["name"] == n.as_str() && r["kept"] == ""));
    let (mut lines, original) = read_lines(&cfg.modlist())?;
    for name in &gone {
        fs::remove_dir_all(cfg.mods_dir().join(name)).map_err(util::err)?;
    }
    lines.retain(|l| !l.strip_prefix('-').is_some_and(|n| gone.iter().any(|g| *g == n)));
    write_lines(&cfg.modlist(), &original, &lines)?;
    Ok(json!({"deleted": gone, "refused": refused}))
}

// ----- scripts in archives replaced by loose copies --------------------------------------------
/// BSAs of a mod that the game loads: named after one of its active plugins.
fn loaded_archives(folder: &Path, active: &[String]) -> Vec<PathBuf> {
    let stems: Vec<String> = active.iter().map(|p| util::stem(p).to_lowercase()).collect();
    let mut out: Vec<PathBuf> = util::dir(folder).into_iter().filter(|p| util::ext(p) == ".bsa").filter(|p| {
        let name = util::stem(p).to_lowercase();
        stems.iter().any(|s| name.strip_prefix(s.as_str()).is_some_and(|rest| rest.is_empty() || rest.starts_with(" - ")))
    }).collect();
    out.sort();
    out
}

fn is_script(path: &str) -> bool {
    path.to_lowercase().starts_with("scripts\\")
}

/// Mods whose archived scripts are replaced by loose copies from mods *below* them
/// in MO2: the order says the archive should win, but loose files always do.
pub fn script_shadowing(cfg: &Config) -> Vec<Value> {
    let mods = skyrim::enabled_mods(cfg);
    let active = active_plugins(cfg);
    // The loose copy the game gets is the highest-priority one.
    let mut loose: HashMap<String, usize> = HashMap::new();
    for (rank, folder) in mods.iter().enumerate() {
        for script in util::dir(&folder.join("scripts")).iter().filter(|p| util::ext(p) == ".pex") {
            loose.entry(util::file_name(script).to_lowercase()).or_insert(rank);
        }
    }
    let mut report = Vec::new();
    for (rank, folder) in mods.iter().enumerate() {
        for archive in loaded_archives(folder, &active) {
            let (mut hit, mut by) = (BTreeSet::new(), BTreeSet::new());
            for path in bsa::list_files(&archive).unwrap_or_default().iter().filter(|p| is_script(p)) {
                let name = path.rsplit('\\').next().unwrap_or("");
                if let Some(from) = loose.get(&name.to_lowercase()).filter(|from| **from > rank) {
                    hit.insert(name.to_string());
                    by.insert(util::file_name(&mods[*from]));
                }
            }
            if !hit.is_empty() {
                report.push(json!({"mod": util::file_name(folder), "archive": util::file_name(&archive),
                                   "scripts": hit, "by": by}));
            }
        }
    }
    report
}

/// Copy every script of the mod's loaded archives into a new mod placed directly
/// above it, so MO2's order decides again.
pub fn unshadow(cfg: &Config, name: &str) -> Res<Value> {
    refuse_if_mo2_running(cfg)?;
    let archives = loaded_archives(&cfg.mods_dir().join(name), &active_plugins(cfg));
    if archives.is_empty() {
        return Err(format!("{name} has no archive the game loads"));
    }
    let new = format!("{name} - Loose Scripts");
    let target = cfg.mods_dir().join(&new);
    fs::create_dir_all(&target).map_err(util::err)?;
    let mut count = 0;
    for archive in archives {
        count += bsa::extract(&archive, &is_script, &target)?.len();
    }
    fs::write(target.join("meta.ini"), format!(
        "[General]\r\nmodid=0\r\nversion=1.0\r\ncomments=Nexus Auto-dl: scripts of {name}'s archive, loose so mod \
         order decides\r\n")).map_err(util::err)?;
    let (mut lines, original) = read_lines(&cfg.modlist())?;
    let is = |l: &String, name: &str| l.strip_prefix(['+', '-']) == Some(name);
    lines.retain(|l| !is(l, &new));
    let at = lines.iter().position(|l| is(l, name)).unwrap_or(0);
    lines.insert(at, format!("+{new}"));
    write_lines(&cfg.modlist(), &original, &lines)?;
    Ok(json!({"mod": new, "scripts": count}))
}
