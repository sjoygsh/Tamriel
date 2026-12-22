//! Paths and user settings. File names and formats are those of the Python
//! version, so both read the same data folder.

use crate::{util, Res};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::RwLock;

pub struct Config {
    pub data_dir: PathBuf,
    settings: RwLock<Map<String, Value>>,
    /// Tests stand in for a running MO2 or game with these.
    pub pretend_mo2_runs: AtomicBool,
    pub pretend_game_runs: AtomicBool,
}

fn defaults(data: &Path) -> Map<String, Value> {
    let dir = |name: &str| data.join(name).to_string_lossy().into_owned();
    let v = json!({
        // Examples only: set your own MO2 folders in Settings.
        "downloads_dir": r"C:\Modding\MO2\downloads",
        "mods_dir": r"C:\Modding\MO2\mods",
        "modlist_path": r"C:\Modding\MO2\profiles\Default\modlist.txt",
        "sevenzip_path": "",
        "nxm_log": r"C:\Modding\MO2\nxmhandler.log",
        "nexus_api_key": "",
        "gemini_api_key": "",
        "game_domain": "skyrimspecialedition",
        "nexus_game_id": 1704,
        "delay_between": 4.0,
        "download_timeout": 300,        // seconds a download may make no progress
        "delay_nxm_wait": 30.0,
        "rate_limit_wait": 60.0,
        "candidate_count": 5,
        "auto_pick_threshold": 0.85,
        "ratio_threshold": 1.30,
        // Pages that collect many small patches as separate files. Search never
        // returns them for a patch's own name, so their files are always checked.
        "group_pages": "69150, 45597",
        "fomod_prefer": "",
        "edge_debug_port": 9222,
        "edge_path": "",
        "auto_launch_edge": true,
        // A dedicated profile: a browser already running on a profile ignores
        // the debug flag, so the everyday one would never open the port.
        "edge_debug_profile": dir("edge-debug-profile"),
        "browser": "builtin",
        "builtin_debug_port": 9223,
        "chrome_path": "",
        "chrome_debug_profile": dir("chrome-debug-profile"),
        "requirements_mode": "add",
        "collection_optional": false,
    });
    let Value::Object(map) = v else { unreachable!() };
    map
}

/// Settings the UI may change.
const EDITABLE: &[&str] = &[
    "nexus_api_key", "gemini_api_key", "downloads_dir", "mods_dir", "nxm_log", "modlist_path", "sevenzip_path",
    "delay_between", "download_timeout", "candidate_count", "auto_pick_threshold", "ratio_threshold", "group_pages",
    "fomod_prefer", "edge_debug_port", "edge_path", "auto_launch_edge", "edge_debug_profile", "game_domain",
    "nexus_game_id", "browser", "chrome_path", "chrome_debug_profile", "builtin_debug_port", "requirements_mode",
    "collection_optional",
];

/// (key, low, high, whole numbers only)
const NUMERIC: &[(&str, f64, f64, bool)] = &[
    ("candidate_count", 1.0, 20.0, true), ("edge_debug_port", 1024.0, 65535.0, true),
    ("builtin_debug_port", 1024.0, 65535.0, true), ("nexus_game_id", 1.0, 1_000_000.0, true),
    ("delay_between", 0.0, 60.0, false), ("download_timeout", 30.0, 86400.0, true),
    ("auto_pick_threshold", 0.0, 1.0, false), ("ratio_threshold", 1.0, 10.0, false),
];

/// The installed app keeps its data in %LOCALAPPDATA%\Tamriel, or in the folder
/// of its former name when that is the one that exists; a debug build in the
/// repository's data folder.
fn default_data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("ND_DATA_DIR") {
        return dir.into();
    }
    if cfg!(debug_assertions) {
        return Path::new(env!("CARGO_MANIFEST_DIR")).join("data");
    }
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(home);
    let (old, new) = (base.join("Nexus Auto-dl"), base.join("Tamriel"));
    if old.is_dir() && !new.exists() { old } else { new }
}

pub fn home() -> PathBuf {
    std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from).unwrap_or_default()
}

impl Config {
    pub fn open() -> Config {
        Config::at(default_data_dir())
    }

    pub fn at(data_dir: PathBuf) -> Config {
        let _ = std::fs::create_dir_all(&data_dir);
        let cfg = Config {
            settings: RwLock::new(Map::new()), data_dir,
            pretend_mo2_runs: AtomicBool::new(false), pretend_game_runs: AtomicBool::new(false),
        };
        *cfg.settings.write().unwrap() = cfg.load();
        cfg
    }

    fn load(&self) -> Map<String, Value> {
        let mut all = defaults(&self.data_dir);
        if let Ok(Value::Object(user)) = std::fs::read(self.file("settings.json"))
            .map_err(|_| ()).and_then(|b| serde_json::from_slice(&b).map_err(|_| ())) {
            all.extend(user);
        }
        all
    }

    pub fn file(&self, name: &str) -> PathBuf { self.data_dir.join(name) }
    pub fn state_file(&self) -> PathBuf { self.file("downloader_state.json") }
    pub fn failed_log(&self) -> PathBuf { self.file("download_failures.txt") }
    pub fn name_cache(&self) -> PathBuf { self.file("name_id_cache.json") }
    pub fn meta_cache(&self) -> PathBuf { self.file("nexus_meta") }
    pub fn decisions(&self) -> PathBuf { self.file("user_decisions.json") }
    pub fn settings_file(&self) -> PathBuf { self.file("settings.json") }
    pub fn training_log(&self) -> PathBuf { self.file("training_log.jsonl") }
    pub fn placements(&self) -> PathBuf { self.file("placements.json") }
    pub fn fomod_choices(&self) -> PathBuf { self.file("fomod_choices.json") }

    pub fn all(&self) -> Value { Value::Object(self.settings.read().unwrap().clone()) }
    pub fn get(&self, key: &str) -> Value { self.settings.read().unwrap().get(key).cloned().unwrap_or(Value::Null) }
    /// Change a setting for this session only.
    pub fn set(&self, key: &str, value: impl Into<Value>) {
        self.settings.write().unwrap().insert(key.to_string(), value.into());
    }
    pub fn text(&self, key: &str) -> String { self.get(key).as_str().unwrap_or("").to_string() }
    pub fn num(&self, key: &str) -> f64 {
        self.get(key).as_f64()
            .or_else(|| defaults(&self.data_dir).get(key).and_then(Value::as_f64)).unwrap_or(0.0)
    }
    pub fn flag(&self, key: &str) -> bool { self.get(key).as_bool().unwrap_or(false) }

    pub fn downloads_dir(&self) -> PathBuf { self.text("downloads_dir").into() }
    pub fn mods_dir(&self) -> PathBuf { self.text("mods_dir").into() }
    pub fn modlist(&self) -> PathBuf { self.text("modlist_path").into() }
    /// Folder of the configured MO2 profile.
    pub fn profile(&self) -> PathBuf { self.modlist().parent().map(Path::to_path_buf).unwrap_or_default() }
    /// The MO2 instance the profile belongs to: <instance>/profiles/<profile>.
    pub fn instance(&self) -> PathBuf {
        self.profile().ancestors().nth(2).map(Path::to_path_buf).unwrap_or_default()
    }
    pub fn nxm_log(&self) -> PathBuf { self.text("nxm_log").into() }
    pub fn game_domain(&self) -> String { self.text("game_domain") }
    pub fn api_key(&self) -> String {
        let key = self.text("nexus_api_key");
        if key.is_empty() { std::env::var("NEXUS_API_KEY").unwrap_or_default() } else { key }
    }

    /// Mod ids of the saved group pages, from a free-form list of ids or URLs.
    pub fn group_pages(&self) -> Vec<i64> {
        let pattern = fancy_regex::Regex::new(r"mods/(\d+)|(?<![\w=/])(\d+)(?![\w.])").unwrap();
        let mut out = Vec::new();
        for found in pattern.captures_iter(&self.text("group_pages")).flatten() {
            let id = found.get(1).or(found.get(2)).and_then(|m| m.as_str().parse().ok());
            if let Some(id) = id.filter(|id| !out.contains(id)) {
                out.push(id);
            }
        }
        out
    }

    /// Save what the UI's Settings form sent; unknown keys are dropped.
    pub fn save_from_ui(&self, updates: &Map<String, Value>) -> Res<()> {
        self.save(updates.iter().filter(|(k, _)| EDITABLE.contains(&k.as_str()))
            .map(|(k, v)| (k.clone(), v.clone())).collect())
    }

    /// Validate and save settings; nothing changes if any value is invalid.
    pub fn save(&self, updates: Map<String, Value>) -> Res<()> {
        let known = defaults(&self.data_dir);
        for (key, value) in &updates {
            let name = key.as_str();
            if let Some(&(_, low, high, whole)) = NUMERIC.iter().find(|n| n.0 == name) {
                let ok = value.as_f64().is_some_and(|n| n >= low && n <= high && (!whole || n.fract() == 0.0));
                if !ok {
                    let kind = if whole { "an integer" } else { "a number" };
                    return Err(format!("{key} must be {kind} between {low} and {high}"));
                }
            } else if name == "requirements_mode" && !matches!(value.as_str(), Some("add" | "warn" | "off")) {
                return Err("requirements_mode must be add, warn or off".into());
            } else if name == "browser" && !matches!(value.as_str(), Some("builtin" | "edge" | "chrome")) {
                return Err("browser must be builtin, edge or chrome".into());
            } else if matches!(name, "auto_launch_edge" | "collection_optional") && !value.is_boolean() {
                return Err(format!("{key} must be a checkbox value"));
            } else if known.get(name).is_some_and(Value::is_string) && !value.is_string() {
                return Err(format!("{key} must be text"));
            }
            let needed = ["downloads_dir", "mods_dir", "modlist_path", "edge_debug_profile", "chrome_debug_profile"];
            if needed.contains(&name) && value.as_str().unwrap_or("").trim().is_empty() {
                return Err(format!("{key} cannot be empty"));
            }
        }
        let mut current = self.load();
        current.extend(updates);
        util::write_atomic(&self.settings_file(), &serde_json::to_vec_pretty(&current).map_err(|e| e.to_string())?)?;
        self.settings.write().unwrap().extend(current);
        Ok(())
    }

    pub fn mo2_running(&self) -> Res<bool> {
        if self.pretend_mo2_runs.load(Ordering::Relaxed) {
            return Ok(true);
        }
        util::process_running("ModOrganizer.exe").map_err(|_| "Could not check whether MO2 is running".into())
    }

    pub fn game_running(&self) -> bool {
        self.pretend_game_runs.load(Ordering::Relaxed) || util::process_running("SkyrimSE.exe").unwrap_or(false)
    }
}
