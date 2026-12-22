//! What the page can call, and the run it starts: parse, resolve names, score,
//! queue what is ambiguous for the user, download through the browser.

use crate::cdp::{Browser, Page};
use crate::config::Config;
use crate::downloader::{self, Job};
use crate::installer::{self, Options};
use crate::nexus_api::{self, category, file_id, mod_id, name_of, Catalog, Nexus};
use crate::parser::{Entry, UNSORTED};
use crate::persistence::{self, Installed};
use crate::scorer::{self, Scored};
use crate::util::{Clock, RealClock};
use crate::{bodyslide, browser, collections, diagnose, mo2tools, parser, report, requirements, search, semantic, skse,
            skyrim, tabs, tiebreaker, util, Res};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

// A line names one of a mod's extra files when that file explains it at least
// this well and better than the mod itself does; above FILE_AUTO it is taken
// without asking.
const FILE_MIN: f64 = 0.7;
const FILE_AUTO: f64 = 0.9;
const FILE_MARGIN: f64 = 0.03;
/// The looser match used when the user rejected everything Review first offered.
const FILE_LOOSE: f64 = 0.5;
/// Of two mods with the same name, the one downloaded this many times more is meant.
const FAR_MORE_USED: i64 = 50;
/// Words too common in mod titles to suggest that two lines are related.
const COMMON_WORDS: [&str; 20] = [
    "a", "an", "and", "the", "of", "for", "to", "in", "on", "with", "mod", "mods", "patch", "patches", "fix", "fixes",
    "addon", "se", "sse", "ae",
];
/// Seconds to wait for the user to sign into Nexus.
const LOGIN_LIMIT: f64 = 900.0;

/// The app's windows, as the run sees them.
pub trait Ui: Send + Sync {
    /// Run JavaScript in the main window.
    fn js(&self, code: String);
    /// Let the user choose a text file.
    fn pick_file(&self) -> Option<PathBuf>;
    /// Open the built-in Nexus window, or bring it back.
    fn show_nexus(&self) -> bool;
}

/// A file a line may name: (score, the mod's metadata, the file).
type Hit = (f64, Value, Value);

/// One more step through the list, or the user's Stop.
#[derive(PartialEq)]
enum Step { Done, Stopped }

#[derive(Default)]
struct Hits {
    /// How well each mod itself explains the line.
    explains: HashMap<i64, f64>,
    /// Current files that explain the line better than any mod does.
    live: Vec<Hit>,
    /// Archived ones.
    retired: Vec<Hit>,
    /// Current files that came close on a page with an archived hit: what
    /// replaced it, if anything did.
    near: Vec<Hit>,
}

enum Search {
    /// The full name alone was a confident match for the first candidate.
    Sure(Vec<Scored>),
    Unsure(Vec<Scored>),
    /// No metadata could be fetched at all: take this mod blindly.
    Blind(i64),
}

pub struct Api {
    pub cfg: Arc<Config>,
    ui: Box<dyn Ui>,
    nexus: Box<dyn Catalog>,
    clock: Box<dyn Clock>,
    stop: AtomicBool,
    downloading: AtomicBool,
    installing_all: AtomicBool,
    building: AtomicBool,
    install_lock: Mutex<()>,
    /// A run holds a live browser session and takes picks confirmed in Review.
    worker_active: AtomicBool,
    /// Lines awaiting the user's choice, by lowercased name.
    review: Mutex<Map<String, Value>>,
    confirmed: Mutex<VecDeque<Entry>>,
    /// What happened to each mod this run: {done, failed, skipped}.
    results: Mutex<Value>,
    files: Mutex<HashMap<i64, Arc<Vec<Value>>>>,
    /// Entries the current run's list resolved to.
    listed: Mutex<Vec<Entry>>,
    /// Recent Activity lines as (tag, message), for "Copy report".
    history: Mutex<VecDeque<(String, String)>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Clears a "busy" flag however its work ends.
struct Busy<'a>(&'a AtomicBool);
impl Drop for Busy<'_> {
    fn drop(&mut self) { self.0.store(false, Ordering::Release) }
}

fn no_results() -> Value { json!({"done": [], "failed": [], "skipped": []}) }

fn text<'a>(v: &'a Value, key: &str) -> &'a str { v[key].as_str().unwrap_or("") }

/// Cache and decision key of a list line.
fn key(entry: &Entry) -> String {
    format!("{}{}", entry.name.to_lowercase().trim(), if entry.translations { " [t]" } else { "" })
}

/// A remembered pick (a mod id, or {mod_id, file_id, file_name}) as an entry.
fn picked(entry: &Entry, pick: &Value) -> Option<Entry> {
    let id = |v: &Value| Some(nexus_api::int(v)).filter(|id| *id != 0);
    if pick.is_object() {
        return Some(Entry { mod_id: Some(id(&pick["mod_id"])?), file_id: Some(id(&pick["file_id"])?),
                            file_name: text(pick, "file_name").into(), ..entry.clone() });
    }
    Some(Entry { mod_id: Some(id(pick)?), file_id: None, file_name: String::new(), ..entry.clone() })
}

fn file_pick(meta: &Value, file: &Value) -> Value {
    json!({"mod_id": mod_id(meta), "file_id": file_id(file), "file_name": name_of(file)})
}

fn best_first(hits: &mut [Hit]) {
    hits.sort_by(|a, b| b.0.total_cmp(&a.0));
}

fn same_file(a: &Hit, b: &Hit) -> bool {
    (mod_id(&a.1), file_id(&a.2)) == (mod_id(&b.1), file_id(&b.2))
}

fn tool(result: Res<Value>) -> Value {
    match result {
        Ok(v) => json!({"ok": true, "result": v}),
        Err(e) => json!({"ok": false, "error": e}),
    }
}

/// Every name `Api::call` answers to; the page gets one function for each.
pub const METHODS: &[&str] = &[
    "preview", "open_file", "reset_progress", "stop_download", "get_settings", "save_settings", "preview_installs",
    "semantic_status", "prepare_semantic", "fomod_plan", "install_archive", "tools_check_masters", "tools_place_before",
    "tools_backup_profile", "tools_clean_downloads", "tools_prunable", "tools_prune", "tools_check_skse",
    "tools_script_shadowing", "tools_unshadow", "open_tabs", "tools_performance", "tools_crash_logs",
    "expand_collections", "tools_repair_order", "skyrim_status", "skyrim_set_display", "skyrim_set_injector",
    "skyrim_launch", "skyrim_run_tool", "bodyslide_build", "set_fomod_choice", "install_all", "get_review_queue",
    "copy_report", "get_results", "confirm_pick", "skip_review", "reject_review", "start_download", "open_nexus_window",
];

impl Api {
    pub fn new(cfg: Arc<Config>, ui: Box<dyn Ui>) -> Arc<Api> {
        let nexus = Box::new(Nexus(cfg.clone()));
        Api::with(cfg, ui, nexus, Box::new(RealClock::new()))
    }

    pub fn with(cfg: Arc<Config>, ui: Box<dyn Ui>, nexus: Box<dyn Catalog>, clock: Box<dyn Clock>) -> Arc<Api> {
        let flag = || AtomicBool::new(false);
        Arc::new(Api {
            cfg, ui, nexus, clock, stop: flag(), downloading: flag(), installing_all: flag(), building: flag(),
            install_lock: Mutex::default(), worker_active: flag(), review: Mutex::default(), confirmed: Mutex::default(),
            results: Mutex::new(no_results()), files: Mutex::default(), listed: Mutex::default(), history: Mutex::default(),
        })
    }

    // ----- telling the page --------------------------------------------------------
    fn front(&self, function: &str, args: &[Value]) {
        // JSON is valid JavaScript once the two line separators JavaScript treats
        // as newlines are escaped.
        let args = args.iter().map(Value::to_string).collect::<Vec<_>>().join(", ")
            .replace('\u{2028}', "\\u2028").replace('\u{2029}', "\\u2029");
        self.ui.js(format!("window.frontend.{function}({args})"));
    }

    pub fn log(&self, message: &str, tag: &str) {
        let mut history = lock(&self.history);
        if history.len() >= 400 {
            history.pop_front();
        }
        history.push_back((tag.into(), message.into()));
        drop(history);
        self.front("log", &[message.into(), tag.into()]);
    }

    fn set_now(&self, name: &str, meta: &str) { self.front("setNow", &[name.into(), meta.into()]) }
    fn set_progress(&self, done: usize, total: usize) { self.front("setProgress", &[done.into(), total.into()]) }
    fn set_connected(&self, ok: bool) { self.front("setEdge", &[ok.into()]) }

    fn count(&self, kind: &str) -> usize { lock(&self.results)[kind].as_array().map_or(0, Vec::len) }
    fn set_stats(&self) { self.front("setStats", &["done", "failed", "skipped"].map(|k| self.count(k).into())) }

    /// `stage` says where a failure happened, by the names the issue form uses.
    fn record(&self, kind: &str, name: &str, detail: &str, stage: &str) {
        let mut row = json!({"name": name, "detail": detail});
        if !stage.is_empty() {
            row["stage"] = stage.into();
        }
        if let Some(rows) = lock(&self.results)[kind].as_array_mut() {
            rows.push(row);
        }
        self.set_stats();
    }

    fn stopped(&self) -> bool { self.stop.load(Ordering::Acquire) }

    // ----- calls from the page --------------------------------------------------------
    /// Answer a call from the page. An error reaches it as a rejected promise.
    pub fn call(self: &Arc<Self>, method: &str, args: &[Value]) -> Res<Value> {
        let cfg = &*self.cfg;
        let arg = |i: usize| args.get(i).unwrap_or(&Value::Null);
        let word = |i: usize| arg(i).as_str().unwrap_or("");
        let flag = |i: usize, default: bool| arg(i).as_bool().unwrap_or(default);
        let list = |i: usize| -> Vec<String> {
            arg(i).as_array().into_iter().flatten().filter_map(|v| v.as_str().map(String::from)).collect()
        };
        Ok(match method {
            "preview" => {
                let (with_id, needs) = parser::parse(word(0));
                json!({"total": with_id.len() + needs.len(), "need_search": needs.len()})
            }
            "open_file" => self.open_file(),
            "reset_progress" => {
                for file in [cfg.state_file(), cfg.name_cache(), cfg.failed_log()] {
                    let _ = std::fs::remove_file(file);
                }
                let _ = std::fs::remove_dir_all(cfg.meta_cache());
                true.into()
            }
            "stop_download" => {
                self.stop.store(true, Ordering::Release);
                true.into()
            }
            "get_settings" => cfg.all(),
            "save_settings" => {
                cfg.save_from_ui(arg(0).as_object().ok_or("no settings given")?)?;
                true.into()
            }
            "preview_installs" => installer::preview(cfg).into(),
            "semantic_status" => semantic::status(cfg),
            "prepare_semantic" => match semantic::prepare(cfg) {
                Ok(()) => semantic::status(cfg),
                Err(e) => json!({"available": false, "error": e}),
            },
            "fomod_plan" => installer::fomod_plan(cfg, word(0), word(1)).unwrap_or_else(|e| {
                json!({"archive": word(0), "status": format!("error: {e}"), "steps": [], "chosen": []})
            }),
            "install_archive" => self.install_archive(
                word(0), Options { enabled: flag(1, false), prefer: word(2), remove: flag(3, false), root: None }),
            "tools_check_masters" => tool(Ok(self.check_masters())),
            "tools_place_before" => {
                let names = if arg(0).is_array() { list(0) } else { util::filled_lines(word(0)) };
                tool(mo2tools::place_before(cfg, &names, word(1).trim()).map(Value::from))
            }
            "tools_backup_profile" => tool(mo2tools::backup_profile(cfg, word(0)).map(Value::from)),
            "tools_clean_downloads" => tool(mo2tools::clean_downloads(cfg, flag(0, true))),
            "tools_prunable" => tool(mo2tools::prunable_mods(cfg).map(Value::from)),
            "tools_prune" => tool(mo2tools::prune(cfg, &list(0))),
            "tools_check_skse" => {
                let version = skse::game_version(cfg);
                let problems = if version.is_empty() { vec![] } else { skse::check(cfg, &version) };
                tool(Ok(json!({"game": version, "problems": problems})))
            }
            "tools_script_shadowing" => tool(Ok(mo2tools::script_shadowing(cfg).into())),
            "tools_unshadow" => tool(mo2tools::unshadow(cfg, word(0))),
            "open_tabs" => tool(Ok(tabs::open_tabs(cfg))),
            "tools_performance" => tool(Ok(diagnose::performance(cfg))),
            "tools_crash_logs" => {
                let logs = diagnose::crash_logs(cfg);
                let latest = logs.first().map(|p| diagnose::read_crash(cfg, p)).transpose();
                tool(latest.map(|latest| json!({"count": logs.len(), "latest": latest})))
            }
            "expand_collections" => {
                let (text, notes) = collections::expand_text(cfg, word(0), flag(1, false), &|link| collections::fetch(cfg, link));
                tool(Ok(json!([text, notes])))
            }
            "tools_repair_order" => tool(installer::repair_plugin_order(cfg).map(Value::from)),
            "skyrim_status" => tool(Ok(json!({
                "display": skyrim::display_status(cfg), "injectors": skyrim::injector_status(cfg),
                "tools": skyrim::mo2_executables(cfg).iter().map(|e| e.title.as_str()).collect::<Vec<_>>(),
                "presets": bodyslide::presets(cfg).keys().collect::<Vec<_>>(),
                "groups": bodyslide::groups(cfg).keys().collect::<Vec<_>>(),
            }))),
            "skyrim_set_display" => {
                tool(skyrim::set_display(cfg, word(0), nexus_api::int(arg(1)), nexus_api::int(arg(2))))
            }
            "skyrim_set_injector" => tool(skyrim::set_injector(cfg, word(0), flag(1, false)).map(|f| json!(f))),
            "skyrim_launch" => tool(skyrim::launch_game(cfg, None).map(Value::from)),
            "skyrim_run_tool" => tool(skyrim::run_mo2_tool(cfg, word(0)).map(Value::from)),
            "bodyslide_build" => tool(self.bodyslide_build(&list(0), word(1))),
            "set_fomod_choice" => {
                installer::set_fomod_choice(cfg, word(0), word(1));
                tool(Ok(Value::Null))
            }
            "install_all" => tool(self.install_all(flag(0, true), word(1), flag(2, false), list(3))),
            "get_review_queue" => lock(&self.review).values().cloned().collect::<Vec<_>>().into(),
            "copy_report" => {
                let history: Vec<_> = lock(&self.history).iter().cloned().collect();
                let (results, listed) = (lock(&self.results).clone(), lock(&self.listed).len());
                let setup = report::setup(cfg);
                tool(Ok(report::build(&report::Scrubber::of(cfg), &setup, &results, &history, listed).into()))
            }
            "get_results" => lock(&self.results).clone(),
            "confirm_pick" => self.confirm_pick(word(0), nexus_api::int(arg(1)), nexus_api::int(arg(2))),
            "skip_review" => {
                let item = lock(&self.review).shift_remove(word(0).to_lowercase().trim());
                if let Some(item) = item {
                    self.record("skipped", text(&item, "query"), "skipped in Review", "");
                }
                true.into()
            }
            "reject_review" => self.reject_review(word(0)).into(),
            "start_download" => self.start_download(word(0), flag(1, true), flag(2, true)).into(),
            "open_nexus_window" => self.ui.show_nexus().into(),
            _ => return Err(format!("no such call: {method}")),
        })
    }

    fn open_file(&self) -> Value {
        let Some(path) = self.ui.pick_file() else { return Value::Null };
        util::read_text(&path).map(Value::from).unwrap_or_else(|e| {
            self.log(&format!("Could not open file: {e}"), "fail");
            Value::Null
        })
    }

    fn install_archive(&self, filename: &str, options: Options) -> Value {
        let Ok(_guard) = self.install_lock.try_lock() else {
            return json!({"status": "error: another installation is running"});
        };
        if self.downloading.load(Ordering::Acquire) {
            return json!({"status": "error: wait for downloads to finish before installing"});
        }
        installer::install(&self.cfg, filename, options)
            .unwrap_or_else(|e| json!({"archive": filename, "status": format!("error: {e}")}))
    }

    /// Install every ready archive in list order, in the background.
    fn install_all(self: &Arc<Self>, enabled: bool, prefer: &str, remove: bool, skip: Vec<String>) -> Res<Value> {
        if self.downloading.load(Ordering::Acquire) {
            return Err("Wait for downloads to finish before installing".into());
        }
        if self.installing_all.swap(true, Ordering::AcqRel) {
            return Err("An installation run is already going".into());
        }
        let (api, prefer) = (self.clone(), prefer.to_string());
        std::thread::spawn(move || {
            let _busy = Busy(&api.installing_all);
            let Ok(_guard) = api.install_lock.try_lock() else {
                return api.log("Another installation is running.", "fail");
            };
            let mut rows = installer::preview(&api.cfg);
            rows.retain(|r| text(r, "status").starts_with("ready") && !skip.iter().any(|s| s == text(r, "archive")));
            rows.sort_by_key(|r| r["order"].as_i64().unwrap_or(i64::MAX));
            let mut done = 0;
            for row in &rows {
                let name = name_of(row);
                let options = Options { enabled, prefer: &prefer, remove, root: None };
                match installer::install(&api.cfg, text(row, "archive"), options) {
                    Err(e) => {
                        api.log(&format!("{name}: {e}"), "fail");
                        if e.contains("Close MO2") {
                            break;
                        }
                    }
                    Ok(made) if made["status"] == "installed" => {
                        done += 1;
                        let chosen: Vec<&str> = made["chosen"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
                        let extra = if chosen.is_empty() { String::new() } else { format!(" (chose {})", chosen.join("; ")) };
                        let place = Some(text(&made, "section")).filter(|s| !s.is_empty()).unwrap_or("its section");
                        api.log(&format!("Installed {name} under {place}{extra}"), "ok");
                    }
                    Ok(other) => api.log(&format!("{name}: {}", text(&other, "status")), "warn"),
                }
            }
            let tag = if done == rows.len() { "ok" } else { "warn" };
            api.log(&format!("Installed {done} of {} ready archive(s).", rows.len()), tag);
        });
        Ok(true.into())
    }

    /// Master problems, each missing master with Nexus mods that may provide it.
    fn check_masters(&self) -> Value {
        let mut rows = mo2tools::check_masters(&self.cfg);
        let mut looked: HashMap<String, Vec<Value>> = HashMap::new();
        for row in rows.iter_mut().filter(|r| r["problem"] == "missing") {
            let terms = mo2tools::master_search_terms(text(row, "master"));
            let found = looked.entry(terms.clone()).or_insert_with(|| {
                if terms.is_empty() { vec![] } else { nexus_api::search_mods(&self.cfg, &terms, 5) }
            });
            row["candidates"] = found.clone().into();
            row["search"] = terms.into();
        }
        rows.into()
    }

    /// Build every set of the chosen groups with the preset, in the background.
    fn bodyslide_build(self: &Arc<Self>, groups: &[String], preset: &str) -> Res<Value> {
        let known = bodyslide::groups(&self.cfg);
        let sets: Vec<String> = groups.iter().filter_map(|g| known.get(g)).flatten().cloned().collect();
        if sets.is_empty() {
            return Err("Pick at least one group with slider sets".into());
        }
        if self.building.swap(true, Ordering::AcqRel) {
            return Err("A BodySlide build is already running".into());
        }
        let (api, preset, count) = (self.clone(), preset.to_string(), sets.len());
        std::thread::spawn(move || {
            let _busy = Busy(&api.building);
            let run = |title: &str| skyrim::run_mo2_tool(&api.cfg, title);
            match bodyslide::build(&api.cfg, &*api.clock, &sets, &preset, &|m, t| api.log(m, t), &run) {
                Err(e) => api.log(&format!("BodySlide build failed: {e}"), "fail"),
                Ok(made) => {
                    let missing: Vec<&str> = made["missing"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
                    let tail = if missing.is_empty() { ".".into() } else {
                        format!("; no mesh for: {}", missing[..missing.len().min(8)].join(", "))
                    };
                    api.log(&format!("BodySlide: built {} set(s){tail}", made["built"].as_array().map_or(0, Vec::len)),
                            if missing.is_empty() { "ok" } else { "warn" });
                }
            }
        });
        Ok(count.into())
    }

    // ----- Review -----------------------------------------------------------------------
    /// The user chose a mod, or one file of a mod. It is pinned for future runs
    /// and, when a run is live, downloaded in it.
    fn confirm_pick(&self, query: &str, mod_id: i64, file_id: i64) -> Value {
        let plain = query.to_lowercase().trim().to_string();
        let mut review = lock(&self.review);
        let item = review.shift_remove(&plain).unwrap_or(Value::Null);
        let candidates = item["candidates"].as_array().cloned().unwrap_or_default();
        let pick = if file_id != 0 {
            let chosen = candidates.iter().find(|c| c["mod_id"] == mod_id && c["file_id"] == file_id);
            json!({"mod_id": mod_id, "file_id": file_id, "file_name": chosen.map(name_of).unwrap_or("")})
        } else {
            mod_id.into()
        };
        let live = self.worker_active.load(Ordering::Acquire).then(|| picked(&reviewed(query, &item), &pick)).flatten();
        // Queued before Review is let go: a run ends once both are empty.
        lock(&self.confirmed).extend(live.clone());
        drop(review);
        let key = item["key"].as_str().unwrap_or(&plain);
        persistence::remember_decision(&self.cfg, key, pick.clone());
        let mut cache = persistence::load_name_cache(&self.cfg);
        cache.insert(key.into(), pick.clone());
        persistence::save_name_cache(&self.cfg, &cache);
        if file_id == 0 {
            // A person's pick from the slate they were shown is the best training data.
            let slate: Vec<i64> = candidates.iter().filter(|c| c["file_id"].is_null()).map(nexus_api::mod_id).collect();
            persistence::log_training_example(&self.cfg, query, mod_id, &slate, item["author"].as_str(), "confirmed");
        }
        if let Some(entry) = live {
            let all = [lock(&self.listed).clone(), vec![entry]].concat();
            persistence::remember_placements(&self.cfg, &all);
        }
        true.into()
    }

    /// None of the candidates is right. The first time, look again more widely:
    /// every mod in the list and every group page, with a looser match. Whatever
    /// that finds comes back for review once; after that the line is failed.
    fn reject_review(&self, query: &str) -> &'static str {
        let Some(item) = lock(&self.review).shift_remove(query.to_lowercase().trim()) else { return "failed" };
        let entry = reviewed(text(&item, "query"), &item);
        if item["attempt"].as_i64().unwrap_or(1) < 2 {
            let shown: Vec<(i64, i64)> = item["candidates"].as_array().into_iter().flatten()
                .map(|c| (mod_id(c), file_id(c))).collect();
            let listed = lock(&self.listed).clone();
            let hits = self.file_hits(&entry, &self.related(&entry, &[], &listed, true), &[], FILE_LOOSE, true);
            let mut files: Vec<Hit> = hits.live.into_iter().chain(hits.retired)
                .filter(|h| !shown.contains(&(mod_id(&h.1), file_id(&h.2)))).collect();
            best_first(&mut files);
            if !files.is_empty() {
                self.queue_review(&entry, &files, &[], 2);
                self.log(&format!("Looked again for: {} — {} more possible file(s) in Review", entry.name, files.len().min(6)), "warn");
                return "review";
            }
        }
        self.log(&format!("Failed: {} (nothing in Review was right)", entry.name), "fail");
        self.record("failed", &entry.name, "no candidate was right", "match");
        "failed"
    }

    /// Put a line in the Review tab, files listed ahead of mods.
    fn queue_review(&self, entry: &Entry, files: &[Hit], scored: &[Scored], attempt: i64) {
        let round = |score: f64| (score * 1000.0).round() / 1000.0;
        let summary = |v: &Value, key: &str| util::first_chars(text(v, key), 240);
        let of_mod = |meta: &Value| json!({
            "mod_id": mod_id(meta), "name": name_of(meta), "author": text(meta, "author"), "summary": summary(meta, "summary"),
            "downloads": meta["mod_downloads"].as_i64().unwrap_or(0),
            "endorsements": meta["endorsement_count"].as_i64().unwrap_or(0),
            "updated": meta["updated_timestamp"].as_i64().unwrap_or(0), "picture_url": text(meta, "picture_url"),
            "score": null, "components": null,
        });
        let files = &files[..files.len().min(6)];
        let scored = &scored[..scored.len().min(6)];
        let mut candidates: Vec<Value> = files.iter().map(|(score, meta, f)| json!({
            "mod_id": mod_id(meta), "file_id": file_id(f), "name": name_of(f), "parent": name_of(meta),
            "category": category(f).to_lowercase().replace('_', " "), "archived": nexus_api::is_retired(f),
            "version": text(f, "version"), "size_mb": (f["size_kb"].as_f64().unwrap_or(0.0) / 1024.0).round() as i64,
            "summary": summary(f, "description"), "picture_url": text(meta, "picture_url"), "score": round(*score),
        })).collect();
        // An archived patch has often been folded into its page's one current
        // download; offer that next to it.
        let mut parents: Vec<i64> = scored.iter().map(|s| s.mod_id).collect();
        for (_, meta, f) in files {
            let id = mod_id(meta);
            if nexus_api::is_retired(f) && !parents.contains(&id) && nexus_api::main_files(&self.mod_files(id)).len() == 1 {
                parents.push(id);
                let mut row = of_mod(meta);
                row["current"] = true.into();
                candidates.push(row);
            }
        }
        candidates.extend(scored.iter().map(|s| {
            let mut row = of_mod(&s.meta);
            row["score"] = round(s.score).into();
            row["components"] = s.parts.json();
            row
        }));
        lock(&self.review).insert(entry.name.to_lowercase().trim().into(), json!({
            "query": entry.name, "key": key(entry), "author": entry.author, "translations": entry.translations,
            "section": entry.section, "order": entry.order, "attempt": attempt, "candidates": candidates,
        }));
    }

    // ----- the run ------------------------------------------------------------------------
    fn start_download(self: &Arc<Self>, list: &str, skip_installed: bool, skip_downloaded: bool) -> bool {
        if self.downloading.swap(true, Ordering::AcqRel) {
            self.log("Already running.", "warn");
            return false;
        }
        self.stop.store(false, Ordering::Release);
        let (api, mut list) = (self.clone(), list.to_string());
        std::thread::spawn(move || {
            let _busy = Busy(&api.downloading);
            let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                if collections::parse_link(&list).is_some() {
                    let (text, notes) = collections::expand_text(&api.cfg, &list, api.cfg.flag("collection_optional"),
                                                                 &|link| collections::fetch(&api.cfg, link));
                    notes.iter().for_each(|(tag, m)| api.log(m, tag));
                    list = text;
                }
                let (with_id, needs) = parser::parse(&list);
                api.download_all(with_id, needs, skip_installed, skip_downloaded);
            }));
            if let Err(e) = run {
                let why = e.downcast_ref::<String>().map(String::as_str).or(e.downcast_ref::<&str>().copied());
                api.log(&format!("Fatal: {}", why.unwrap_or("unexpected error")), "fail");
            }
            api.worker_active.store(false, Ordering::Release);
            lock(&api.confirmed).clear();
            api.front("finished", &[]);
        });
        true
    }

    fn download_all(&self, with_id: Vec<Entry>, needs: Vec<Entry>, skip_installed: bool, skip_downloaded: bool) {
        let have = persistence::installed(&self.cfg);
        *lock(&self.results) = no_results();
        lock(&self.files).clear();
        self.set_stats();
        self.log(&format!("{} mods already installed", have.folders.len()), "info");
        self.log(&format!("Queue: {} with IDs, {} need name search", with_id.len(), needs.len()), "info");
        if self.cfg.api_key().is_empty() {
            return self.log("Add your Nexus Personal API key in Settings before downloading; it is required for metadata and \
                             file selection.", "fail");
        }
        let kind = browser::Kind::chosen(&self.cfg);
        let page = match self.connect(kind) {
            Ok(Some(page)) => page,
            Ok(None) => return,
            Err(e) => {
                self.set_connected(false);
                return self.log(&e, "fail");
            }
        };
        self.run_list(&*page, kind.label(), with_id, needs, &have, skip_installed, skip_downloaded);
    }

    /// The page to drive. None when the run should end without an error.
    fn connect(&self, kind: browser::Kind) -> Res<Option<Box<dyn Page>>> {
        let (port, label) = (kind.port(&self.cfg), kind.label());
        let builtin = kind == browser::Kind::Builtin;
        if builtin {
            if !browser::is_debug_port_open(port) {
                return Err("The built-in Nexus window is not available: restart Tamriel (its browser engine starts with \
                            the app).".into());
            }
            self.ui.show_nexus();
        } else if !browser::is_debug_port_open(port) {
            if !self.cfg.flag("auto_launch_edge") {
                return Err(format!("{label} isn't running in debug mode. Enable auto-launch in Settings."));
            }
            let first_run = !kind.profile_dir(&self.cfg).exists();
            if !browser::ensure_running(&self.cfg, kind, &|m, t| self.log(m, t)) {
                self.set_connected(false);
                return Ok(None);
            }
            if first_run {
                // A fresh profile is not signed in yet, and downloads need it.
                self.set_connected(true);
                self.log(&format!("A clean {label} window just opened. Log into Nexus Mods in it, then click Start download \
                                   again."), "warn");
                return Ok(None);
            }
        }
        self.log(&format!("Connecting to {label}…"), "info");
        let failed = |e| format!("Cannot connect to {label}: {e}");
        let session = Browser::connect(port).map_err(failed)?;
        let page = if builtin { self.nexus_page(&session)? } else {
            let pages = session.pages().map_err(failed)?;
            let urls: Vec<String> = pages.iter().map(|p| p.1.clone()).collect();
            match browser::pick_page(&urls) {
                Some(i) => session.attach(&pages[i].0),
                None => session.new_page().and_then(|id| session.attach(&id)),
            }.map_err(failed)?
        };
        self.set_connected(true);
        Ok(Some(Box::new(page)))
    }

    /// The Nexus window's page; Tamriel's own page shares the browser and must
    /// never be driven.
    fn nexus_page(&self, session: &Browser) -> Res<crate::cdp::Tab> {
        for _ in 0..30 {
            if let Some((id, _)) = session.pages()?.into_iter().find(|p| browser::is_nexus_page(&p.1)) {
                return session.attach(&id);
            }
            self.clock.sleep(1.0);
        }
        Err("The Nexus window did not open.".into())
    }

    fn wait_for_login(&self, page: &dyn Page, label: &str) -> bool {
        if search::is_logged_in(page, &*self.clock) {
            return true;
        }
        self.log(&format!("Sign into Nexus Mods in the {label} window that opened; the run continues by itself once you are \
                           signed in."), "warn");
        let start = self.clock.now();
        while self.clock.now() - start < LOGIN_LIMIT && !self.stopped() {
            self.clock.sleep(5.0);
            if search::is_logged_in(page, &*self.clock) {
                self.log("Signed in.", "ok");
                return true;
            }
        }
        self.log("Not signed in — run stopped.", "fail");
        false
    }

    /// Resolve the list on a connected page and download it.
    #[allow(clippy::too_many_arguments)]
    pub fn run_list(&self, page: &dyn Page, label: &str, with_id: Vec<Entry>, needs: Vec<Entry>, have: &Installed,
                    skip_installed: bool, skip_downloaded: bool) {
        self.worker_active.store(true, Ordering::Release);
        let builtin = browser::Kind::chosen(&self.cfg) == browser::Kind::Builtin;
        if builtin && !self.wait_for_login(page, label) {
            return;
        }
        self.log("Connected.", "ok");
        let mut entries = with_id;
        *lock(&self.listed) = entries.clone();
        if !needs.is_empty() {
            self.log(&format!("Resolving {} names…", needs.len()), "info");
            if !search::ensure_on_nexus(&self.cfg, page, &*self.clock) {
                self.set_connected(false);
                return self.log(&format!("Couldn't open Nexus Mods in {label}. Check your internet connection and that you're \
                                          signed in."), "fail");
            }
            if !builtin && !search::is_logged_in(page, &*self.clock) {
                // Resolving works logged out; only the downloads need the session.
                self.log(&format!("Not signed into Nexus Mods in this {label} window — downloads will fail until you sign in \
                                   there."), "warn");
            }
            let resolved = self.resolve(page, &needs, &entries);
            entries.extend(resolved);
        }
        entries.sort_by_key(|e| e.order); // download in the list's own order
        let mode = self.cfg.text("requirements_mode");
        if mode != "off" && !entries.is_empty() && !self.stopped() {
            self.log("Checking each mod's requirements…", "info");
            let (all, notes) = requirements::with_requirements(
                entries, &mut |ids| self.nexus.requirements(ids), &have.mods, &mode);
            entries = all;
            notes.iter().for_each(|(tag, m)| self.log(m, tag));
        }
        let waiting = |api: &Api| lock(&api.review).len();
        if waiting(self) > 0 {
            self.front("reviewReady", &[waiting(self).into()]);
            self.log(&format!("{} ambiguous match(es) need review. Confident matches download now; open the Review tab to \
                               approve the rest — they download as you confirm.", waiting(self)), "warn");
        }

        let mut state = persistence::load_state(&self.cfg);
        let have = skip_installed.then_some(have);
        let (mut pending, mut placed) = (Vec::new(), Vec::new());
        for entry in entries.into_iter().filter(|e| e.mod_id.is_some()) {
            if self.skip(&entry, have, skip_downloaded, &mut state) {
                placed.push(entry);
                continue;
            }
            // Which of the mod's files, when it offers several main ones.
            let Some(entry) = self.main_file(&entry, true) else { continue };
            if entry.file_id.is_none() || !self.skip(&entry, have, skip_downloaded, &mut state) {
                pending.push(entry.clone());
            }
            placed.push(entry);
        }
        // So the Install tab can put each mod under its header.
        persistence::remember_placements(&self.cfg, &placed);
        let had_reviews = waiting(self) > 0;
        if had_reviews {
            self.front("reviewReady", &[waiting(self).into()]);
        }

        let mut total = pending.len();
        let mut done = 0;
        self.log(&format!("{total} mods to download"), "info");
        self.set_progress(0, total);
        let pause = self.cfg.num("delay_between");
        for entry in pending {
            if self.stopped() {
                self.log("Stopped.", "warn");
                break;
            }
            self.set_now(&entry.name, &format!("[{}/{total}] · {}", done + 1, entry.section));
            // A download left running in MO2 may be this very file.
            downloader::wait_until_idle(&self.job(&|| self.stopped(), &|m, t| self.log(m, t)));
            let skipped = self.skip(&entry, have, skip_downloaded, &mut state);
            if !skipped && self.download_one(page, &entry, &mut state) == Step::Stopped {
                break;
            }
            done += 1;
            self.set_progress(done, total);
            if !skipped {
                self.clock.sleep(pause);
            }
        }

        // Stay for the lines still in Review, so confirmed ones download in this run.
        if had_reviews && !self.stopped() {
            self.log("Confirmed Review-tab picks will download as you approve them.", "info");
        }
        while had_reviews && !self.stopped() {
            // Read before the queue: a pick is queued before it leaves Review.
            let open = waiting(self) > 0;
            let next = lock(&self.confirmed).pop_front();
            let Some(entry) = next else {
                if !open {
                    break;
                }
                self.clock.sleep(0.5);
                continue;
            };
            // A confirmed pick may well be a mod that is already there.
            if self.skip(&entry, have, skip_downloaded, &mut state) {
                continue;
            }
            let entry = self.main_file(&entry, false).unwrap_or(entry);
            total += 1;
            self.set_now(&entry.name, &format!("[review {}/{total}] · {}", done + 1, entry.section));
            if self.download_one(page, &entry, &mut state) == Step::Stopped {
                break;
            }
            done += 1;
            self.set_progress(done, total);
            self.clock.sleep(pause);
        }
        let (ok, failed, skipped) = (self.count("done"), self.count("failed"), self.count("skipped"));
        self.set_now("Idle", &format!("Session complete · {ok} ok / {failed} failed"));
        self.log(&format!("Session complete · ok={ok} fail={failed} skip={skipped}"), "ok");
    }

    fn job<'a>(&'a self, stop: &'a (dyn Fn() -> bool + Sync), log: &'a (dyn Fn(&str, &str) + Sync)) -> Job<'a> {
        Job { cfg: &self.cfg, clock: &*self.clock, stop, log,
              open_link: if cfg!(windows) { Some(&downloader::open_with_system) } else { None } }
    }

    /// Record and report an entry that needs no download.
    fn skip(&self, entry: &Entry, have: Option<&Installed>, skip_downloaded: bool, state: &mut Map<String, Value>) -> bool {
        let Some(reason) = self.skip_reason(entry, have, skip_downloaded) else { return false };
        self.log(&format!("Skip ({reason}): {}", entry.name), "dim");
        self.record("skipped", &entry.name, &format!("already {reason}"), "");
        if reason == "downloaded" {
            self.remember_done(entry, state);
        }
        true
    }

    fn remember_done(&self, entry: &Entry, state: &mut Map<String, Value>) {
        let id = Value::from(entry.mod_id.unwrap_or(0).to_string());
        if let Some(done) = state.entry("completed").or_insert_with(|| json!([])).as_array_mut() {
            if !done.contains(&id) {
                done.push(id);
            }
        }
        persistence::write_dict(&self.cfg.state_file(), state);
    }

    /// Why this entry needs no download: "installed" or "downloaded". An extra
    /// file is judged on its own: its mod being there says nothing about it.
    pub fn skip_reason(&self, entry: &Entry, have: Option<&Installed>, skip_downloaded: bool) -> Option<&'static str> {
        let id = entry.mod_id?;
        if let Some(have) = have {
            let there = match entry.file_id {
                Some(file) => {
                    let name = if entry.file_name.is_empty() { &entry.name } else { &entry.file_name };
                    have.files.contains(&(id, file)) || persistence::is_duplicate(name, &have.folders)
                }
                None => have.mods.contains(&id) || persistence::is_duplicate(&entry.name, &have.folders),
            };
            if there {
                return Some("installed");
            }
        }
        if !skip_downloaded {
            return None;
        }
        let files = if entry.file_id.is_some() { self.mod_files(id) } else { Arc::default() };
        let archive = files.iter().find(|f| Some(file_id(f)) == entry.file_id).map(|f| text(f, "file_name")).unwrap_or("");
        persistence::already_downloaded(&self.cfg, id, entry.file_id, archive).map(|_| "downloaded")
    }

    /// A mod's file list, fetched once per run.
    fn mod_files(&self, mod_id: i64) -> Arc<Vec<Value>> {
        if let Some(known) = lock(&self.files).get(&mod_id) {
            return known.clone();
        }
        let files = Arc::new(self.nexus.files(mod_id));
        lock(&self.files).insert(mod_id, files.clone());
        files
    }

    /// Settle which main file a line means when its mod has several (texture
    /// sizes, variants): the one carrying the line's own extra words ("2K"), else
    /// the one named like the mod. Otherwise the choice is the user's: the line
    /// goes to Review and None is returned (unless `ask` is off).
    pub fn main_file(&self, entry: &Entry, ask: bool) -> Option<Entry> {
        let id = entry.mod_id?;
        let files = self.mod_files(id);
        if entry.file_id.is_some() {
            // A line that names its file by id only: the file's own name makes its
            // MO2 folder, so a second file of a mod does not collide with the first.
            let own = files.iter().find(|f| Some(file_id(f)) == entry.file_id).map(name_of).unwrap_or("");
            let file_name = if entry.file_name.is_empty() { own } else { &entry.file_name };
            return Some(Entry { file_name: file_name.into(), ..entry.clone() });
        }
        let mains = nexus_api::main_files(&files);
        if mains.len() < 2 {
            return Some(entry.clone());
        }
        let mut meta = self.nexus.meta(id).unwrap_or_else(|| json!({"name": entry.name}));
        meta["mod_id"] = id.into();
        let title = name_of(&meta);
        let known = scorer::words(title);
        let extra: Vec<String> = scorer::words(&entry.name).into_iter().filter(|w| !known.contains(w)).collect();
        let carried = |f: &Value| {
            let words = scorer::words(name_of(f));
            extra.iter().filter(|w| words.contains(w)).count()
        };
        let best = mains.iter().map(|f| carried(f)).max().unwrap_or(0);
        let mut chosen: Vec<&Value> = mains.iter().copied().filter(|f| best > 0 && carried(f) == best).collect();
        if chosen.len() != 1 {
            chosen = mains.iter().copied()
                .filter(|f| scorer::same_words(name_of(f), title) || scorer::same_words(name_of(f), &entry.name)).collect();
        }
        if let [file] = chosen[..] {
            self.log(&format!("Of {} main files, taking '{}' for: {}", mains.len(), name_of(file), entry.name), "info");
            return picked(entry, &file_pick(&meta, file));
        }
        if !ask {
            return Some(entry.clone());
        }
        let mut hits: Vec<Hit> = mains.iter()
            .map(|f| (scorer::plain_similarity(&entry.name, name_of(f)), meta.clone(), (*f).clone())).collect();
        hits.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.2["size_kb"].as_i64().cmp(&b.2["size_kb"].as_i64())));
        self.queue_review(entry, &hits, &[], 1);
        self.log(&format!("Needs review: {} ('{title}' has {} main files to choose from)", entry.name, mains.len()), "warn");
        None
    }

    fn download_one(&self, page: &dyn Page, entry: &Entry, state: &mut Map<String, Value>) -> Step {
        let (id, name) = (entry.mod_id.unwrap_or(0), &entry.name);
        let mut failed = |reason: &str, message: &str| {
            self.log(&format!("{message}: {name}"), "fail");
            self.record("failed", name, reason, "download");
            if let Some(rows) = state.entry("failed").or_insert_with(|| json!([])).as_array_mut() {
                rows.push(json!({"id": id.to_string(), "name": name}));
            }
            persistence::write_dict(&self.cfg.state_file(), state);
            Step::Done
        };
        let files = self.mod_files(id);
        if files.is_empty() {
            return failed("the mod has no files", "No files");
        }
        let best = match entry.file_id {
            // A file asked for by id may be an archived one, confirmed in Review.
            Some(file) => match files.iter().find(|f| file_id(f) == file && (nexus_api::is_live(f) || nexus_api::is_retired(f))) {
                Some(f) => f,
                None => return failed(&format!("'{}' is no longer offered by the mod", entry.file_name), "File withdrawn"),
            },
            None => match nexus_api::select_best_file(&files) {
                Some(f) => f,
                None => return failed("the mod has no current file", "No suitable file"),
            },
        };
        let archive = text(best, "file_name");
        if !archive.is_empty() && self.cfg.downloads_dir().join(format!("{archive}.unfinished")).exists() {
            // Asking again only makes MO2 answer "Already Queued".
            return failed("MO2 has an unfinished download of this file; resume or remove it in MO2's Downloads tab",
                          "Stuck in MO2");
        }
        let (stop, log) = (|| self.stopped(), |m: &str, t: &str| self.log(m, t));
        if !downloader::download_file(&self.job(&stop, &log), page, id, file_id(best), name) {
            if self.stopped() {
                self.log(&format!("Cancelled: {name}"), "warn");
                return Step::Stopped;
            }
            persistence::append_line(&self.cfg.failed_log(), &format!("{name} (ID:{id})"));
            return failed("the download did not complete", "Failed");
        }
        self.log(&format!("Downloaded: {name}"), "ok");
        let file = Some(name_of(best)).filter(|n| !n.is_empty()).unwrap_or(name);
        self.record("done", name, &format!("{file} · mod {id}"), "");
        self.remember_done(entry, state);
        Step::Done
    }

    // ----- names to mods ----------------------------------------------------------------------
    /// For each name: pinned decision, cache, search (relaxing the query if
    /// needed), metadata, score; auto-pick if confident. What is left is tried as
    /// one file of a related mod, and finally queued for review.
    pub fn resolve(&self, page: &dyn Page, needs: &[Entry], known: &[Entry]) -> Vec<Entry> {
        let mut cache = persistence::load_name_cache(&self.cfg);
        let decisions = persistence::load_decisions(&self.cfg);
        let (mut resolved, mut unsettled) = (Vec::new(), Vec::new());
        for (i, entry) in needs.iter().enumerate() {
            if self.stopped() {
                break;
            }
            let key = key(entry);
            self.set_now(&format!("Resolving: {}", entry.name), &format!("[{}/{}]", i + 1, needs.len()));
            let remembered = [decisions.get(&key), cache.get(&key)].into_iter().flatten().find_map(|p| picked(entry, p));
            if let Some(entry) = remembered {
                resolved.push(entry);
                continue;
            }
            match self.candidates(page, entry) {
                Search::Blind(id) => self.take(entry, id.into(), &mut cache, &mut resolved),
                Search::Sure(scored) => {
                    let top = &scored[0];
                    self.take(entry, top.mod_id.into(), &mut cache, &mut resolved);
                    self.log(&format!("Auto-picked '{}' for: {} ({:.2})", name_of(&top.meta), entry.name, top.score), "ok");
                    if scored.len() > 1 {
                        self.log_example(entry, top.mod_id, &scored, "auto");
                    }
                }
                Search::Unsure(scored) => unsettled.push((entry, scored)),
            }
        }
        // Done last, so every mod the list resolved to can be the parent of a file.
        let count = unsettled.len();
        for (i, (entry, scored)) in unsettled.into_iter().enumerate() {
            if self.stopped() {
                break;
            }
            self.set_now(&format!("Resolving: {}", entry.name), &format!("[files {}/{count}]", i + 1));
            let listed = [known, &resolved].concat();
            self.settle(entry, &scored, &mut resolved, &listed, &mut cache);
        }
        *lock(&self.listed) = known.iter().chain(&resolved).filter(|e| e.mod_id.is_some()).cloned().collect();
        resolved
    }

    fn take(&self, entry: &Entry, pick: Value, cache: &mut Map<String, Value>, resolved: &mut Vec<Entry>) {
        resolved.extend(picked(entry, &pick));
        cache.insert(key(entry), pick);
        persistence::save_name_cache(&self.cfg, cache);
    }

    fn log_example(&self, entry: &Entry, chosen: i64, scored: &[Scored], kind: &str) {
        let slate: Vec<i64> = scored.iter().map(|s| s.mod_id).collect();
        persistence::log_training_example(&self.cfg, &entry.name, chosen, &slate, entry.author.as_deref(), kind);
    }

    fn confident(&self, scored: &[Scored]) -> bool {
        scorer::is_confident(scored, self.cfg.num("auto_pick_threshold"), self.cfg.num("ratio_threshold"))
    }

    /// Search for `entry`, dropping trailing words until something matches.
    fn candidates(&self, page: &dyn Page, entry: &Entry) -> Search {
        let wanted = |name: &str, tags: &[String]| entry.translations || !search::is_translation(name, tags, &entry.name);
        let (mut pool, mut scored, mut first) = (Vec::<Value>::new(), Vec::new(), None);
        let queries = [vec![entry.name.clone()], search::relaxed_queries(&entry.name)].concat();
        for (step, query) in queries.iter().enumerate() {
            if self.stopped() {
                break;
            }
            let mut hits = search::find_mods(&self.cfg, page, &*self.clock, query);
            hits.retain(|h| !pool.iter().any(|m| mod_id(m) == h.mod_id) && wanted(&h.name, &h.tags));
            if step == 0 {
                first = hits.first().map(|h| h.mod_id);
            }
            // Search relevance favours long titles that merely contain the words;
            // spend the metadata calls on the titles closest to the line.
            hits.sort_by_cached_key(|h| std::cmp::Reverse((scorer::title_similarity(&entry.name, &h.name) * 1e9) as i64));
            hits.truncate(if step == 0 { self.cfg.num("candidate_count") as usize } else { 3 });
            let before = pool.len();
            pool.extend(hits.iter().filter_map(|h| {
                let mut meta = self.nexus.meta(h.mod_id).filter(|m| wanted(name_of(m), &[]))?;
                meta["mod_id"] = h.mod_id.into();
                Some(meta)
            }));
            if pool.len() == before {
                continue;
            }
            scored = scorer::rank(&self.cfg, &entry.name, &pool, entry.author.as_deref());
            if self.confident(&scored) {
                return if step == 0 { Search::Sure(scored) } else { Search::Unsure(scored) };
            }
            // Near-ties are settled by the one mod the line names outright; if
            // several carry that exact name, by one being vastly more used.
            let used = |s: &Scored| s.meta["mod_downloads"].as_i64().unwrap_or(0);
            let named: Vec<usize> = (0..scored.len())
                .filter(|i| step == 0 && scored[*i].parts.status >= 0.0 && scorer::named_exactly(&entry.name, &scored[*i].meta)).collect();
            if let Some(&lead) = named.iter().rev().max_by_key(|i| used(&scored[**i])) {
                if named.iter().all(|i| *i == lead || used(&scored[lead]) >= FAR_MORE_USED * used(&scored[*i]).max(1)) {
                    let lead = scored.remove(lead);
                    scored.insert(0, lead);
                    return Search::Sure(scored);
                }
            }
            // The shortened name is itself a mod's whole title: that is the mod this
            // line grew out of, and shorter queries would only add noise.
            if step > 0 && pool.iter().any(|m| scorer::same_words(query, name_of(m))) {
                break;
            }
        }
        match first {
            Some(id) if pool.is_empty() => Search::Blind(id),
            _ => Search::Unsure(scored),
        }
    }

    /// Mods whose files `entry` might name: the best candidates found for it, mods
    /// elsewhere in the list that share its words (all of them when `wide`), and
    /// the saved group pages, which no search for a patch's own name returns.
    fn related(&self, entry: &Entry, scored: &[Scored], listed: &[Entry], wide: bool) -> Vec<Value> {
        let mut metas: Vec<Value> = scored.iter().take(2).map(|s| s.meta.clone()).collect();
        let has = |metas: &[Value], id: i64| metas.iter().any(|m| mod_id(m) == id);
        let fetch = |id: i64| {
            let mut meta = self.nexus.meta(id)?;
            meta["mod_id"] = id.into();
            Some(meta)
        };
        let words: HashSet<String> = scorer::words(&entry.name).into_iter()
            .filter(|w| !COMMON_WORDS.contains(&w.as_str()) && w != "skyrim").collect();
        let mut seen = HashSet::new();
        let mut shared: Vec<(usize, Value)> = listed.iter().filter_map(|e| e.mod_id)
            .filter(|id| seen.insert(*id) && !has(&metas, *id)).filter_map(fetch)
            .map(|m| (scorer::words(name_of(&m)).into_iter().collect::<HashSet<_>>().intersection(&words).count(), m))
            .filter(|(common, _)| wide || *common > 0).collect();
        shared.sort_by_key(|(common, _)| std::cmp::Reverse(*common));
        metas.extend(shared.into_iter().take(if wide { usize::MAX } else { 8 }).map(|s| s.1));
        for id in self.cfg.group_pages() {
            if !has(&metas, id) {
                metas.extend(fetch(id));
            }
        }
        metas
    }

    /// Files of `metas` that `entry` may name. `loose` keeps every file above
    /// `floor`, however well some mod explains the line.
    fn file_hits(&self, entry: &Entry, metas: &[Value], scored: &[Scored], floor: f64, loose: bool) -> Hits {
        let mut hits = Hits::default();
        for meta in metas {
            let ranks = scorer::rank_files(&entry.name, name_of(meta), &self.mod_files(mod_id(meta)));
            hits.explains.insert(mod_id(meta), ranks.main);
            let keep = |found: Vec<scorer::FileScore>, most: usize| -> Vec<Hit> {
                found.into_iter().take(most).filter(|(s, _)| *s >= floor).map(|(s, f)| (s, meta.clone(), f)).collect()
            };
            let (current, old) = (keep(ranks.extras, 3), keep(ranks.retired, 2));
            if !old.is_empty() {
                hits.near.extend(current.iter().cloned());
            }
            hits.live.extend(current);
            hits.retired.extend(old);
        }
        // A file has to beat every mod on offer, not only the one it belongs to:
        // "Static Mesh Improvement Mod" is a mod, however close one of another
        // mod's patches comes to those words.
        let title = metas.iter().chain(scored.iter().map(|s| &s.meta))
            .map(|m| scorer::plain_similarity(&entry.name, name_of(m))).fold(0.0, f64::max);
        // An archived file's name already counts towards its own mod's score, so it
        // is measured against the titles alone.
        let (title, rival) = if loose { (0.0, 0.0) } else { (title, hits.explains.values().copied().fold(title, f64::max)) };
        hits.live.retain(|h| h.0 > rival + FILE_MARGIN);
        hits.retired.retain(|h| h.0 > title + FILE_MARGIN);
        if hits.retired.is_empty() {
            hits.near.clear();
        }
        let live = &hits.live;
        hits.near.retain(|h| !live.iter().any(|l| same_file(l, h)));
        best_first(&mut hits.live);
        best_first(&mut hits.retired);
        best_first(&mut hits.near);
        hits
    }

    /// Resolve a line no mod title matched outright: as one file of a related mod,
    /// as a renamed mod, through Gemini, or by review.
    fn settle(&self, entry: &Entry, scored: &[Scored], resolved: &mut Vec<Entry>, listed: &[Entry], cache: &mut Map<String, Value>) {
        let hits = self.file_hits(entry, &self.related(entry, scored, listed, false), scored, FILE_MIN, false);
        let found = &hits.live;
        if let Some((score, meta, f)) = found.first() {
            if *score >= FILE_AUTO && found.get(1).is_none_or(|next| score - next.0 >= FILE_MARGIN) {
                self.take(entry, file_pick(meta, f), cache, resolved);
                return self.log(&format!("Auto-picked file '{}' of '{}' for: {} ({score:.2})", name_of(f), name_of(meta), entry.name), "ok");
            }
        }
        if scored.is_empty() && found.is_empty() && hits.retired.is_empty() {
            self.take(entry, Value::Null, cache, resolved);
            self.log(&format!("Not found: {}", entry.name), "warn");
            return self.record("failed", &entry.name, "not found on Nexus", "search");
        }
        if let Some(top) = scored.first().filter(|_| found.is_empty()) {
            // Confident only after words were dropped. Take it when the mod accounts
            // for those words too (it used to be called that); otherwise the line
            // asked for something more and a person decides.
            if self.confident(scored) && hits.explains.get(&top.mod_id).is_some_and(|e| *e >= FILE_AUTO) {
                self.take(entry, top.mod_id.into(), cache, resolved);
                return self.log(&format!("Auto-picked '{}' for: {} (its former name, {:.2})", name_of(&top.meta), entry.name, top.score), "ok");
            }
            // Gemini knows nothing of files, so an archived match goes to review.
            if let Some((id, reason)) = hits.retired.is_empty().then(|| tiebreaker::disambiguate(&self.cfg, &entry.name, scored)).flatten() {
                let name = scored.iter().find(|s| s.mod_id == id).map(|s| name_of(&s.meta)).unwrap_or("");
                self.take(entry, id.into(), cache, resolved);
                self.log(&format!("Gemini picked '{name}' for: {} — {reason}", entry.name), "ok");
                return self.log_example(entry, id, scored, "gemini");
            }
        }
        let mut files = [hits.live, hits.retired, hits.near].concat();
        best_first(&mut files);
        self.queue_review(entry, &files, scored, 1);
        self.log(&match files.first() {
            Some((_, meta, f)) => format!("Needs review: {} (may be the {} '{}' of '{}')", entry.name,
                                          if nexus_api::is_retired(f) { "archived file" } else { "file" }, name_of(f), name_of(meta)),
            None => format!("Needs review: {} (top score {:.2})", entry.name, scored.first().map_or(0.0, |s| s.score)),
        }, "warn");
    }
}

/// The list line behind a Review item.
fn reviewed(query: &str, item: &Value) -> Entry {
    Entry {
        name: query.into(), section: item["section"].as_str().unwrap_or(UNSORTED).into(),
        author: item["author"].as_str().map(String::from), translations: item["translations"] == true,
        order: item["order"].as_i64().unwrap_or(0), ..Entry::default()
    }
}
