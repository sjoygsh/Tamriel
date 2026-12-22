//! Skyrim game tools: display mode, ENB / ReShade switches, launching through MO2.
//!
//! - MO2 profiles with local settings keep their own `skyrimprefs.ini`, and SSE
//!   Display Tweaks overrides window mode and resolution from its `_Custom` ini.
//!   Both must agree, so both are written.
//! - Root Builder copies a mod's `root` files into the game folder, and those
//!   copies stay after the mod is disabled, so an ENB or ReShade switch renames
//!   the DLL in the mod's `root` and its copy in the game folder.
//!
//! Every ini edit keeps the original as `<file>.nexus-auto-dl-<ns>.bak`.

use crate::config::Config;
use crate::ini::Ini;
use crate::{config, installer, re, util, Res};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Graphics injectors, by the DLLs that load them.
const INJECTORS: [(&str, &[&str]); 2] = [("ENB", &["d3d11.dll", "d3dcompiler_46e.dll"]), ("ReShade", &["dxgi.dll"])];
const OFF: &str = ".off";

pub fn game_dir(cfg: &Config) -> Option<PathBuf> {
    installer::game_data(cfg)?.parent().map(Path::to_path_buf)
}

/// skyrimprefs.ini the game will read: the profile's when it keeps local settings.
pub fn prefs_ini(cfg: &Config) -> PathBuf {
    let settings = Ini::read(&cfg.profile().join("settings.ini")).unwrap_or_default();
    let local = settings.get("General", "LocalSettings").unwrap_or("").to_lowercase();
    if matches!(local.as_str(), "true" | "1" | "yes" | "on") {
        return cfg.profile().join("skyrimprefs.ini");
    }
    config::home().join("Documents/My Games/Skyrim Special Edition/SkyrimPrefs.ini")
}

/// Enabled mod folders, highest priority first.
pub fn enabled_mods(cfg: &Config) -> Vec<PathBuf> {
    util::filled_lines(&util::read_text(&cfg.modlist()).unwrap_or_default()).iter()
        .filter(|l| !l.ends_with("_separator")).filter_map(|l| l.strip_prefix('+'))
        .map(|name| cfg.mods_dir().join(name.trim())).collect()
}

/// The copy of a Data-relative file that wins in MO2.
pub fn winning_file(cfg: &Config, relative: &str) -> Option<PathBuf> {
    enabled_mods(cfg).into_iter().chain(installer::game_data(cfg)).map(|m| m.join(relative)).find(|p| p.is_file())
}

// ----- ini editing --------------------------------------------------------------------
fn header(line: &str) -> Option<String> {
    re!(r"^\[(.+)\]$").captures(line.trim()).map(|m| m[1].trim().to_lowercase())
}

fn setting(line: &str) -> Option<(&str, &str)> {
    if line.trim_start().starts_with([';', '#']) { None } else { line.split_once('=') }
}

/// First value of the key, sections and keys matched without regard to case.
pub fn ini_get(path: &Path, section: &str, key: &str) -> Option<String> {
    let text = util::read_text(path).ok()?;
    let mut inside = false;
    for line in util::lines(&text) {
        if let Some(name) = header(line) {
            inside = name == section.to_lowercase();
        } else if let Some((k, v)) = setting(line).filter(|_| inside) {
            if k.trim().to_lowercase() == key.to_lowercase() {
                return Some(v.trim().to_string());
            }
        }
    }
    None
}

/// Set keys of one section keeping comments, order, spacing style, line endings
/// and BOM; a missing section or key is appended. Backs up first.
pub fn ini_set(path: &Path, section: &str, updates: &[(&str, String)]) -> Res<bool> {
    let original = fs::read(path).unwrap_or_default();
    let text = util::decode_utf8(&original);
    let newline = if text.is_empty() { "\r\n" } else { util::newline_of(&original) };
    let mut pending: Vec<&(&str, String)> = updates.iter().collect();
    let mut out: Vec<String> = Vec::new();
    let mut inside = false;
    let flush = |out: &mut Vec<String>, pending: &mut Vec<&(&str, String)>| {
        if !pending.is_empty() {
            while out.last().is_some_and(|l| l.trim().is_empty()) {
                out.pop();
            }
            out.extend(pending.drain(..).map(|(k, v)| format!("{k}={v}")));
            out.push(String::new());
        }
    };
    for line in util::lines(&text) {
        if let Some(name) = header(line) {
            if inside {
                flush(&mut out, &mut pending);
            }
            inside = name == section.to_lowercase();
        } else if let Some((key, _)) = setting(line).filter(|_| inside) {
            if let Some(i) = pending.iter().position(|(k, _)| k.to_lowercase() == key.trim().to_lowercase()) {
                let space = if key.ends_with(' ') { " " } else { "" };
                out.push(format!("{key}={space}{}", pending.remove(i).1));
                continue;
            }
        }
        out.push(line.to_string());
    }
    if inside {
        flush(&mut out, &mut pending);
    }
    if !pending.is_empty() {
        if out.last().is_some_and(|l| !l.trim().is_empty()) {
            out.push(String::new());
        }
        out.push(format!("[{section}]"));
        flush(&mut out, &mut pending);
    }
    let bom = if original.starts_with(b"\xef\xbb\xbf") { "\u{feff}" } else { "" };
    let updated = format!("{bom}{}{newline}", out.join(newline).trim_end());
    if updated.as_bytes() == original {
        return Ok(false);
    }
    if path.exists() {
        fs::write(util::with_suffix(path, &format!(".nexus-auto-dl-{}.bak", util::stamp())), &original).map_err(util::err)?;
    }
    fs::create_dir_all(path.parent().unwrap_or(Path::new("."))).and_then(|_| fs::write(path, updated)).map_err(util::err)?;
    Ok(true)
}

// ----- display ----------------------------------------------------------------------------
/// The Display Tweaks ini whose [Render] settings win (the _Custom one if any).
fn display_tweaks_ini(cfg: &Config) -> Option<PathBuf> {
    winning_file(cfg, "SKSE/Plugins/SSEDisplayTweaks_Custom.ini")
        .or_else(|| winning_file(cfg, "SKSE/Plugins/SSEDisplayTweaks.ini"))
}

pub fn display_status(cfg: &Config) -> Value {
    let (prefs, tweaks) = (prefs_ini(cfg), display_tweaks_ini(cfg));
    let pref = |key| ini_get(&prefs, "Display", key);
    let size = |key| pref(key).and_then(|v| v.parse::<u32>().ok());
    let render = |key| tweaks.as_ref().and_then(|p| ini_get(p, "Render", key));
    json!({
        "prefs": prefs, "display_tweaks": tweaks.clone().unwrap_or_default(),
        "width": size("iSize W"), "height": size("iSize H"),
        "fullscreen": pref("bFull Screen").as_deref() == Some("1"),
        "borderless": pref("bBorderless").as_deref() == Some("1"),
        "dt_resolution": render("Resolution"), "dt_fullscreen": render("Fullscreen"),
        "dt_borderless": render("Borderless"),
    })
}

/// mode: "fullscreen" (exclusive), "borderless" (fullscreen window) or "windowed"
/// (e.g. 1280x720 for Lossless Scaling).
pub fn set_display(cfg: &Config, mode: &str, width: i64, height: i64) -> Res<Value> {
    if !matches!(mode, "fullscreen" | "borderless" | "windowed") {
        return Err("mode must be fullscreen, borderless or windowed".into());
    }
    if !(640..=7680).contains(&width) || !(360..=4320).contains(&height) {
        return Err("resolution out of range".into());
    }
    let (full, borderless) = (mode == "fullscreen", mode == "borderless");
    let bit = |on: bool| if on { "1" } else { "0" }.to_string();
    let mut changed = Vec::new();
    let prefs = prefs_ini(cfg);
    if ini_set(&prefs, "Display", &[("iSize W", width.to_string()), ("iSize H", height.to_string()),
                                    ("bFull Screen", bit(full)), ("bBorderless", bit(borderless))])? {
        changed.push(prefs);
    }
    if let Some(tweaks) = display_tweaks_ini(cfg) {
        // Never edit the mod's shipped ini: put the override beside it.
        let custom = tweaks.with_file_name("SSEDisplayTweaks_Custom.ini");
        if ini_set(&custom, "Render", &[("Resolution", format!("{width}x{height}")), ("Fullscreen", full.to_string()),
                                        ("Borderless", borderless.to_string()), ("BorderlessUpscale", "false".into())])? {
            changed.push(custom);
        }
    }
    let mut status = display_status(cfg);
    status["changed"] = json!(changed);
    Ok(status)
}

// ----- ENB / ReShade ------------------------------------------------------------------------
/// Every copy of the DLLs, as (path when on, path when off), where one exists.
fn injector_files(cfg: &Config, dlls: &[&str]) -> Vec<(PathBuf, PathBuf)> {
    enabled_mods(cfg).into_iter().map(|m| m.join("root")).chain(game_dir(cfg))
        .flat_map(|folder| dlls.iter().map(move |dll| (folder.join(dll), folder.join(format!("{dll}{OFF}")))).collect::<Vec<_>>())
        .filter(|(on, off)| on.is_file() || off.is_file()).collect()
}

/// {name: "on" | "off" | "absent"}
pub fn injector_status(cfg: &Config) -> Value {
    Value::Object(INJECTORS.iter().map(|(name, dlls)| {
        let files = injector_files(cfg, dlls);
        let state = if files.is_empty() { "absent" } else if files.iter().any(|(on, _)| on.is_file()) { "on" } else { "off" };
        (name.to_string(), state.into())
    }).collect::<Map<_, _>>())
}

/// Switch ENB or ReShade by renaming its DLLs; returns the new paths.
pub fn set_injector(cfg: &Config, name: &str, on: bool) -> Res<Vec<PathBuf>> {
    let (_, dlls) = INJECTORS.iter().find(|(n, _)| *n == name).ok_or_else(|| format!("unknown injector {name}"))?;
    if cfg.game_running() {
        return Err("Close Skyrim first".into());
    }
    let mut renamed = Vec::new();
    for (lit, dark) in injector_files(cfg, dlls) {
        let (from, to) = if on { (dark, lit) } else { (lit, dark) };
        if from.is_file() {
            // Renaming replaces a stale copy of the other state.
            fs::rename(&from, &to).map_err(util::err)?;
            renamed.push(to);
        }
    }
    Ok(renamed)
}

// ----- MO2 executables ------------------------------------------------------------------------
/// A string as MO2's ini (Qt QSettings) stores it.
pub fn qs_escape(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

pub fn qs_unescape(value: &str) -> String {
    let value = value.trim();
    let value = value.strip_prefix('"').and_then(|v| v.strip_suffix('"')).unwrap_or(value);
    let mut out = String::new();
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        out.push(if c == '\\' { chars.next().unwrap_or('\\') } else { c });
    }
    out
}

pub struct Executable { pub title: String, pub binary: String, pub working_dir: String }

/// The instance's executables, in MO2's order.
pub fn mo2_executables(cfg: &Config) -> Vec<Executable> {
    let ini = Ini::read(&cfg.instance().join("ModOrganizer.ini")).unwrap_or_default();
    let mut rows: BTreeMap<u32, Executable> = BTreeMap::new();
    for (key, value) in ini.section("customExecutables") {
        let Some((Ok(index), field)) = key.split_once('\\').map(|(i, f)| (i.parse(), f)) else { continue };
        let row = rows.entry(index).or_insert(Executable { title: "".into(), binary: "".into(), working_dir: "".into() });
        match field {
            "title" => row.title = qs_unescape(value),
            "binary" => row.binary = qs_unescape(value),
            "workingdirectory" => row.working_dir = qs_unescape(value),
            _ => {}
        }
    }
    rows.into_values().filter(|r| !r.title.is_empty()).collect()
}

/// The command that makes MO2 run one of its executables inside its virtual file
/// system; None when the instance has no such executable.
pub fn mo2_command(cfg: &Config, title: &str) -> Option<Vec<String>> {
    mo2_executables(cfg).iter().any(|e| e.title == title).then(|| vec![
        cfg.instance().join("ModOrganizer.exe").to_string_lossy().into_owned(),
        "-p".into(), util::file_name(&cfg.profile()), format!("moshortcut://:{title}")])
}

/// Start one of MO2's executables through MO2. False when there is no such one.
pub fn run_mo2_tool(cfg: &Config, title: &str) -> Res<bool> {
    let Some(args) = mo2_command(cfg, title) else { return Ok(false) };
    if start_outside_job(&args, &cfg.instance()) {
        return Ok(true);
    }
    util::detached(Command::new(&args[0]).args(&args[1..]).current_dir(cfg.instance())).spawn()
        .map(|_| true).map_err(|e| format!("Could not start MO2: {e}"))
}

/// Quote arguments the way Windows programs split them again.
pub fn command_line(args: &[String]) -> String {
    args.iter().map(|arg| {
        if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
            return arg.clone();
        }
        // Backslashes count only before a quote, the closing one included.
        let quoted = re!(r#"(\\*)""#).replace_all(arg, r#"$1$1\""#);
        let slashes = quoted.len() - quoted.trim_end_matches('\\').len();
        format!("\"{quoted}{}\"", "\\".repeat(slashes))
    }).collect::<Vec<_>>().join(" ")
}

/// Start a process through WMI (Win32_Process.Create).
///
/// An MO2 started as a child of a scheduled task inherits the task's job object,
/// and then every tool it launches fails with "Error 5 ERROR_ACCESS_DENIED". A
/// process created by WMI belongs to no job.
fn start_outside_job(args: &[String], cwd: &Path) -> bool {
    let quote = |s: &str| s.replace('\'', "''");
    let script = format!("$r = Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments \
                          @{{CommandLine='{}'; CurrentDirectory='{}'}}; $r.ReturnValue",
                         quote(&command_line(args)), quote(&cwd.to_string_lossy()));
    util::powershell(&script, 60).is_ok_and(|out| out.split_whitespace().last() == Some("0"))
}

/// The executable that starts the game: SKSE when there is one.
pub fn game_title(cfg: &Config) -> Option<String> {
    let titles: Vec<String> = mo2_executables(cfg).into_iter().map(|e| e.title).collect();
    let find = |test: &dyn Fn(&str) -> bool| titles.iter().find(|t| test(&t.to_lowercase())).cloned();
    find(&|t| t == "skse" || t == "skse64").or_else(|| find(&|t| t.contains("skse")))
        .or_else(|| find(&|t| t == "skyrim special edition"))
}

pub fn launch_game(cfg: &Config, title: Option<&str>) -> Res<String> {
    let pick = title.filter(|t| !t.is_empty()).map(String::from).or_else(|| game_title(cfg)).unwrap_or_default();
    if !run_mo2_tool(cfg, &pick)? {
        return Err("No SKSE or Skyrim executable is set up in MO2".into());
    }
    Ok(pick)
}
