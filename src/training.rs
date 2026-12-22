//! Data for the ranking model (developer tooling, see `tamriel-cli --help`).
//!
//! The app logs every resolution with its candidates. `from_log` and `featurize`
//! turn that log, or names harvested from Wabbajack lists and Collections, into
//! LightGBM's own file format; LightGBM's command line trains on it, and the app
//! ranks with the result when it lies in the data folder as `ltr.txt`.

use crate::cdp::Page;
use crate::config::Config;
use crate::nexus_api::{self, http, int, name_of, Catalog};
use crate::util::Clock;
use crate::{collections, re, scorer, search, util, Res};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

const FEATURES: [&str; 7] = ["title_sim", "author", "downloads", "endorsement", "recency", "status", "semantic"];
const GALLERY: &str = "https://raw.githubusercontent.com/wabbajack-tools/mod-lists/master/modlists.json";

/// Rows of a JSON-lines file; damaged lines are skipped.
pub fn rows(path: &Path) -> Vec<Value> {
    util::read_text(path).unwrap_or_default().lines().filter_map(|l| serde_json::from_str(l.trim()).ok()).collect()
}

fn append(path: &Path, rows: &[Value]) -> Res<()> {
    std::fs::create_dir_all(path.parent().unwrap_or(Path::new("."))).map_err(util::err)?;
    let mut out = std::fs::OpenOptions::new().create(true).append(true).open(path).map_err(util::err)?;
    rows.iter().try_for_each(|r| writeln!(out, "{r}")).map_err(util::err)
}

/// Add {name, mod_id, file_id, source} rows not in the file yet; returns how many.
fn add_pairs(out: &Path, pairs: Vec<Value>) -> Res<usize> {
    let id = |r: &Value| format!("{}|{}|{}", r["source"], r["mod_id"], r["file_id"]);
    let mut seen: HashSet<String> = rows(out).iter().map(id).collect();
    let fresh: Vec<Value> = pairs.into_iter().filter(|r| seen.insert(id(r))).collect();
    append(out, &fresh)?;
    Ok(fresh.len())
}

fn pair(name: &str, mod_id: i64, file_id: i64, source: &str) -> Option<Value> {
    (!name.is_empty() && mod_id != 0 && file_id != 0)
        .then(|| json!({"name": name, "mod_id": mod_id, "file_id": file_id, "source": source}))
}

/// The files of the collections behind these links.
pub fn collection_pairs(cfg: &Config, links: &[String], out: &Path) -> Res<usize> {
    let mut found = Vec::new();
    for text in links {
        let link = collections::parse_link(text).ok_or_else(|| format!("not a collection link: {text}"))?;
        let rev = collections::fetch(cfg, &link)?;
        let source = format!("collection:{}@{}", link.1, int(&rev["revisionNumber"]));
        found.extend(rev["modFiles"].as_array().into_iter().flatten().filter_map(|f| {
            pair(name_of(&f["file"]["mod"]), int(&f["file"]["modId"]), int(&f["fileId"]), &source)
        }));
    }
    add_pairs(out, found)
}

/// Nexus archives of a Wabbajack modlist document.
pub fn wabbajack_pairs(modlist: &Value, source: &str) -> Vec<Value> {
    modlist["Archives"].as_array().into_iter().flatten()
        // "NexusDownloader" is Wabbajack's own format identifier.
        .filter(|a| a["State"]["$type"].as_str().unwrap_or("").contains("NexusDownloader"))
        .filter_map(|a| {
            let state = &a["State"];
            let name = [&a["Name"], &state["Name"]].iter().find_map(|n| n.as_str()).unwrap_or("");
            pair(name, int(&state["ModID"]), int(&state["FileID"]), source)
        }).collect()
}

/// Read the public Wabbajack lists for the configured game, smallest first.
pub fn scrape_wabbajack(cfg: &Config, out: &Path, limit: usize, max_gb: f64) -> Res<usize> {
    let plain = |s: &str| s.to_lowercase().replace(['-', '_'], "");
    let gallery: Value = http().get(GALLERY).call().map_err(util::err)?.into_json().map_err(util::err)?;
    let size = |e: &Value| e["download_metadata"]["Size"].as_f64().unwrap_or(0.0) / 1e9;
    let mut lists: Vec<&Value> = gallery.as_array().into_iter().flatten()
        .filter(|e| plain(e["game"].as_str().or(e["Game"].as_str()).unwrap_or("")) == plain(&cfg.game_domain()))
        .filter(|e| e["links"]["download"].as_str().unwrap_or("").contains(".wabbajack") && size(e) <= max_gb).collect();
    lists.sort_by(|a, b| size(a).total_cmp(&size(b)));
    let cache = out.with_extension("cache");
    std::fs::create_dir_all(&cache).map_err(util::err)?;
    let mut added = 0;
    for entry in lists.into_iter().take(limit) {
        let url = entry["links"]["download"].as_str().unwrap_or("");
        let machine = entry["links"]["machineURL"].as_str().or(entry["title"].as_str()).unwrap_or(url);
        eprintln!("{machine} ({:.1} GB)", size(entry));
        let file = cache.join(re!(r"[^\w.-]+").replace_all(machine, "_").into_owned() + ".wabbajack");
        let read = || -> Res<Value> {
            if !file.exists() {
                nexus_api::fetch_to(&url.replace(' ', "%20"), &file)?;
            }
            let mut zip = zip::ZipArchive::new(std::fs::File::open(&file).map_err(util::err)?).map_err(util::err)?;
            let name = zip.file_names().find(|n| matches!(n.to_lowercase().as_str(), "modlist" | "modlist.json"))
                .map(String::from).ok_or("no modlist in the file")?;
            let mut text = Vec::new();
            zip.by_name(&name).map_err(util::err)?.read_to_end(&mut text).map_err(util::err)?;
            serde_json::from_str(&util::decode_utf8(&text)).map_err(util::err)
        };
        match read() {
            Ok(list) => added += add_pairs(out, wabbajack_pairs(&list, &format!("wabbajack:{machine}")))?,
            Err(e) => eprintln!("  skipped: {e}"),
        }
    }
    Ok(added)
}

/// Search for every pair's name as the app would, and note what came back.
pub fn harvest(cfg: &Config, page: &dyn Page, clock: &dyn Clock, pairs: &Path, out: &Path, top: usize) -> Res<usize> {
    let mut done: HashSet<String> = rows(out).iter().map(|r| r["query"].to_string().to_lowercase()).collect();
    let mut written = 0;
    search::ensure_on_nexus(cfg, page, clock);
    for row in rows(pairs) {
        if !done.insert(row["name"].to_string().to_lowercase()) {
            continue;
        }
        let hits = search::find_mods(cfg, page, clock, name_of(&row));
        let ids: Vec<i64> = hits.iter().take(top).map(|h| h.mod_id).collect();
        append(out, &[json!({"query": row["name"], "true_mod_id": row["mod_id"], "candidates": ids, "source": row["source"]})])?;
        written += 1;
        clock.sleep(0.4);
    }
    Ok(written)
}

/// Convert the app's own log into the rows `featurize` reads. `kinds` filters by
/// label quality: "confirmed" by a person, "gemini", "auto".
pub fn from_log(log: &[Value], kinds: &[&str]) -> Vec<Value> {
    let mut seen = HashSet::new();
    log.iter().filter_map(|row| {
        let kind = row["kind"].as_str().unwrap_or("confirmed");
        let chosen = int(&row["chosen_mod_id"]);
        let slate: Vec<i64> = row["candidates"].as_array()?.iter().map(int).filter(|c| *c != 0).collect();
        let mut sorted = slate.clone();
        sorted.sort_unstable();
        let query = row["query"].as_str()?;
        let good = kinds.contains(&kind) && slate.len() >= 2 && slate.contains(&chosen)
            && seen.insert((query.to_lowercase().trim().to_string(), chosen, sorted));
        good.then(|| json!({"query": query, "true_mod_id": chosen, "candidates": slate,
                            "source": format!("log:{kind}"), "author": row["author"]}))
    }).collect()
}

/// Write LightGBM's training files: `<out>.train` and `<out>.valid` (the last
/// tenth of the queries), each with its `.query` group sizes, and `<out>.conf`.
pub fn featurize(nexus: &dyn Catalog, candidates: &[Value], out: &Path) -> Res<Value> {
    let mut groups: Vec<Vec<String>> = Vec::new();
    for row in candidates {
        let query = row["query"].as_str().unwrap_or("");
        let truth = int(&row["true_mod_id"]);
        let ids: Vec<i64> = row["candidates"].as_array().into_iter().flatten().map(int).collect();
        // Without the right answer among them there is nothing to rank towards.
        if !ids.contains(&truth) {
            continue;
        }
        let metas: Vec<(i64, Value)> = ids.iter().filter_map(|id| Some((*id, nexus.meta(*id)?))).collect();
        if !metas.iter().any(|(id, _)| *id == truth) {
            continue;
        }
        groups.push(metas.iter().map(|(id, meta)| {
            let row = scorer::features(query, meta, row["author"].as_str(), 0.0).row();
            let values: Vec<String> = row.iter().map(|v| format!("{v:.6}")).collect();
            format!("{}\t{}", i32::from(*id == truth), values.join("\t"))
        }).collect());
    }
    if groups.len() < 2 {
        return Err(format!("Training needs at least two usable queries; found {}", groups.len()));
    }
    let named = |suffix: &str| -> PathBuf { util::with_suffix(out, suffix) };
    let held = (groups.len() / 10).max(1);
    let (train, valid) = groups.split_at(groups.len() - held);
    std::fs::create_dir_all(out.parent().unwrap_or(Path::new("."))).map_err(util::err)?;
    for (suffix, part) in [(".train", train), (".valid", valid)] {
        let rows: Vec<&str> = part.iter().flatten().map(String::as_str).collect();
        let table = format!("label\t{}\n{}\n", FEATURES.join("\t"), rows.join("\n"));
        let sizes: String = part.iter().map(|g| format!("{}\n", g.len())).collect();
        std::fs::write(named(suffix), table).and_then(|_| std::fs::write(named(&format!("{suffix}.query")), sizes)).map_err(util::err)?;
    }
    std::fs::write(named(".conf"), format!(
        "task = train\nobjective = lambdarank\nmetric = ndcg,map\neval_at = 1,3,5\nheader = true\ndata = {}\nvalid = {}\n\
         output_model = {}\nnum_iterations = 600\nearly_stopping_round = 50\nlearning_rate = 0.05\nnum_leaves = 31\n\
         min_data_in_leaf = 20\nfeature_pre_filter = false\nseed = 7\nnum_threads = 2\n",
        named(".train").display(), named(".valid").display(), named(".ltr.txt").display())).map_err(util::err)?;
    Ok(json!({"features": FEATURES, "queries": groups.len(), "rows": groups.iter().map(Vec::len).sum::<usize>(),
              "config": named(".conf")}))
}
