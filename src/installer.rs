//! Previews and installs archives into MO2 without overwriting mods.
//!
//! Simple archives and FOMOD installers (answered by `fomod::plan`) are handled;
//! scripted FOMODs, root-game installers and ambiguous layouts are left to MO2's
//! own dialogs. Extraction happens in a private staging folder; profile changes
//! are backed up. A mod goes under the separator its list header named.

use crate::config::Config;
use crate::ini::Ini;
use crate::{fomod, persistence, re, util, Res};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

const DATA_DIRS: [&str; 28] = [
    "meshes", "textures", "scripts", "interface", "sound", "music", "seq", "strings", "video", "shaders", "skse",
    "grass", "lodsettings", "calientetools", "netscriptframework", "nemesis_engine", "tools", "dyndolod", "source",
    "mcm", "lightplacer", "pbrnifpatcher", "pbrtexturesets", "particlelights", "platform", "facegen",
    "dialogueviews", "edit scripts",
];
const DATA_EXTS: [&str; 6] = [".esp", ".esm", ".esl", ".bsa", ".bs2", ".ini"];
const README_EXTS: [&str; 4] = [".txt", ".md", ".pdf", ".html"];
/// Loose files at an archive's root that are not game data but do not make the
/// layout ambiguous either (screenshots, an author's info .json, shortcuts).
const HARMLESS_EXTS: [&str; 11] =
    [".txt", ".md", ".pdf", ".html", ".json", ".jpg", ".jpeg", ".png", ".gif", ".webp", ".url"];
const DOC_DIRS: [&str; 4] = ["fomod", "docs", "documentation", "readme"];
const DOC_EXTS: [&str; 9] = [".txt", ".md", ".pdf", ".html", ".jpg", ".jpeg", ".png", ".gif", ".xml"];
/// In the order the game loads them.
const PLUGIN_EXTS: [&str; 3] = [".esm", ".esl", ".esp"];
/// Status of an archive whose FOMOD questions this app answers itself.
pub const FOMOD: &str = "ready: FOMOD, options chosen automatically";
const SIZE_LIMIT: u64 = 50 << 30;

type Parts = Vec<String>;

fn is_data_dir(name: &str) -> bool { DATA_DIRS.contains(&name.to_lowercase().as_str()) }
fn is_doc_dir(name: &str) -> bool { DOC_DIRS.contains(&name.to_lowercase().as_str()) }
fn has_ext(name: &str, exts: &[&str]) -> bool { exts.contains(&util::ext(name).as_str()) }
pub fn is_plugin(path: &Path) -> bool { PLUGIN_EXTS.contains(&util::ext(path).as_str()) }

// ----- reading archives --------------------------------------------------------------
fn is_reserved(name: &str) -> bool {
    re!(r"(?i)^(con|prn|aux|nul|com[1-9]|lpt[1-9])$").is_match(name.split('.').next().unwrap_or(""))
}

/// The parts of an archive member's path, if Windows can hold it safely.
pub fn safe_parts(name: &str) -> Res<Parts> {
    let name = name.replace('\\', "/");
    if name.starts_with('/') || name.as_bytes().get(1) == Some(&b':') {
        return Err("Archive contains an absolute path".into());
    }
    let parts: Parts = name.trim_end_matches('/').split('/').map(String::from).collect();
    let bad = |p: &String| p.is_empty() || re!(r#"[<>:"|?*\x00-\x1f]"#).is_match(p) || p.ends_with(['.', ' ']) || is_reserved(p);
    if parts.iter().any(bad) {
        return Err("Archive contains an unsafe Windows path".into());
    }
    Ok(parts)
}

fn sevenzip(cfg: &Config) -> Res<String> {
    let set = cfg.text("sevenzip_path");
    if !set.is_empty() {
        return Ok(set);
    }
    ["ProgramFiles", "ProgramFiles(x86)"].iter().filter_map(std::env::var_os)
        .map(|folder| Path::new(&folder).join("7-Zip/7z.exe")).find(|p| p.is_file())
        .or_else(|| util::which("7z")).or_else(|| util::which("7zz"))
        .map(|p| p.to_string_lossy().into_owned())
        .ok_or_else(|| "Install 7-Zip or set its executable path in Settings".into())
}

fn open_zip(archive: &Path) -> Res<zip::ZipArchive<std::io::BufReader<fs::File>>> {
    let file = fs::File::open(archive).map_err(util::err)?;
    zip::ZipArchive::new(std::io::BufReader::new(file)).map_err(util::err)
}

/// Collects members, refusing what must not reach the disk.
#[derive(Default)]
struct Members { files: Vec<Parts>, seen: HashSet<String>, total: u64 }

impl Members {
    fn add(&mut self, name: &str, size: u64, is_dir: bool) -> Res<()> {
        let parts = safe_parts(name)?;
        if !self.seen.insert(parts.join("/").to_lowercase()) {
            return Err("Archive contains duplicate Windows paths".into());
        }
        if !is_dir {
            self.total = self.total.saturating_add(size);
            self.files.push(parts);
        }
        if self.total > SIZE_LIMIT {
            return Err("Archive expands beyond the 50 GB installation limit".into());
        }
        Ok(())
    }
}

fn members(cfg: &Config, archive: &Path) -> Res<Vec<Parts>> {
    let mut found = Members::default();
    if util::ext(archive) == ".zip" {
        let mut zip = open_zip(archive)?;
        for i in 0..zip.len() {
            let member = zip.by_index_raw(i).map_err(util::err)?;
            if member.is_symlink() {
                return Err("Archive contains a symbolic link".into());
            }
            found.add(member.name(), member.size(), member.is_dir())?;
        }
        return Ok(found.files);
    }
    // -sccUTF-8 keeps non-ASCII member names decodable on any console code page.
    let mut args: Vec<String> = ["l", "-slt", "-ba", "-sccUTF-8"].map(String::from).into();
    args.push(archive.to_string_lossy().into_owned());
    let out = util::run(&sevenzip(cfg)?, &args, 60)?;
    if !out.ok {
        return Err("7-Zip could not inspect this archive".into());
    }
    for block in re!(r"\r?\n\r?\n").split(&out.text()) {
        let fields: HashMap<&str, &str> = util::lines(block).into_iter().filter_map(|l| l.split_once(" = ")).collect();
        let get = |key: &str| fields.get(key).copied().unwrap_or("");
        let Some(path) = fields.get("Path") else { continue };
        let attributes = get("Attributes");
        let unix_link = attributes.split_whitespace().any(|a| a.len() == 10 && a.starts_with('l'));
        if !get("Symbolic Link").is_empty() || !get("Hard Link").is_empty() || unix_link {
            return Err("Archive contains a link".into());
        }
        found.add(path, get("Size").parse().unwrap_or(0), get("Folder") == "+" || attributes.starts_with('D'))?;
    }
    Ok(found.files)
}

/// (status, folders to strip before the game data starts)
pub fn layout(members: &[Parts]) -> (&'static str, Parts) {
    if members.is_empty() {
        return ("manual: empty archive", vec![]);
    }
    let in_fomod = |p: &Parts| p[..p.len() - 1].iter().any(|v| v.to_lowercase() == "fomod");
    if members.iter().any(|p| in_fomod(p) && has_ext(&p[p.len() - 1], &[".cs", ".dll", ".exe"])) {
        return ("manual: scripted FOMOD requires MO2", vec![]);
    }
    let is_config = |p: &&Parts| p.len() > 1 && p[p.len() - 2].to_lowercase() == "fomod"
        && p[p.len() - 1].to_lowercase() == "moduleconfig.xml";
    if let Some(config) = members.iter().filter(is_config).min_by_key(|p| p.len()) {
        return (FOMOD, config[..config.len() - 2].to_vec());
    }
    let mut prefix: Parts = vec![];
    let mut current: Vec<&[String]> = members.iter().map(Vec::as_slice).collect();
    // Unwrap packaging folders and Data, but preserve genuine Data subfolders.
    // Loose screenshots and readmes beside the one wrapper folder do not stop it.
    loop {
        let nested: Vec<&[String]> = current.iter().copied().filter(|p| p.len() > 1).collect();
        let Some(first) = nested.first().map(|p| p[0].clone()) else { break };
        let alone = nested.iter().all(|p| p[0].to_lowercase() == first.to_lowercase());
        let clutter = current.iter().any(|p| p.len() == 1 && !has_ext(&p[0], &HARMLESS_EXTS));
        if !alone || clutter || is_data_dir(&first) {
            break;
        }
        prefix.push(first);
        current = nested.into_iter().map(|p| &p[1..]).collect();
    }
    let is_doc = |p: &[String]| is_doc_dir(&p[0]) && has_ext(&p[p.len() - 1], &DOC_EXTS);
    let (data, outside): (Vec<_>, Vec<_>) = current.iter().copied().partition(|p| p.len() > 1 && p[0].to_lowercase() == "data");
    if !data.is_empty() && outside.iter().all(|p| (p.len() == 1 && has_ext(&p[0], &README_EXTS)) || is_doc(p)) {
        prefix.push(data[0][0].clone());
        current = data.into_iter().map(|p| &p[1..]).collect();
    }
    let mut recognized = false;
    for p in current {
        let single = p.len() == 1;
        if (!single && is_data_dir(&p[0])) || (single && has_ext(&p[0], &DATA_EXTS)) {
            recognized = true;
        } else if !(single && has_ext(&p[0], &HARMLESS_EXTS) || is_doc(p)) {
            return ("manual: root-game files or ambiguous archive layout", prefix);
        }
    }
    (if recognized { "ready" } else { "manual: no recognized game data" }, prefix)
}

/// `layout` of an archive, remembered until the file changes: listing a few
/// hundred archives through 7-Zip on every visit to the Install tab is slow.
fn archive_layout(cfg: &Config, archive: &Path) -> Res<(&'static str, Parts)> {
    type Seen = HashMap<(PathBuf, u64, Option<SystemTime>), (&'static str, Parts)>;
    static CACHE: Mutex<Option<Seen>> = Mutex::new(None);
    let info = fs::metadata(archive).map_err(util::err)?;
    let key = (archive.to_path_buf(), info.len(), info.modified().ok());
    if let Some(known) = CACHE.lock().unwrap().get_or_insert_with(HashMap::new).get(&key) {
        return Ok(known.clone());
    }
    let found = layout(&members(cfg, archive)?);
    CACHE.lock().unwrap().get_or_insert_with(HashMap::new).insert(key, found.clone());
    Ok(found)
}

// ----- one archive ----------------------------------------------------------------------
/// An archive in Downloads: what it is, where it goes, whether it can be installed.
#[derive(Clone, Debug)]
pub struct Item {
    pub archive: String,
    pub mod_id: i64,
    pub file_id: i64,
    pub name: String,
    pub version: String,
    pub section: String,
    pub after: String,
    pub order: Value,
    pub folder: String,
    pub status: String,
    pub prefix: Parts,
}

impl Item {
    pub fn json(&self) -> Value {
        json!({"archive": self.archive, "mod_id": self.mod_id, "file_id": self.file_id, "name": self.name,
               "version": self.version, "section": self.section, "after": self.after, "order": self.order,
               "folder": self.folder, "status": self.status, "prefix": self.prefix})
    }
    pub fn ready(&self) -> bool { self.status.starts_with("ready") }

    fn with(&self, extra: Value) -> Value {
        let mut all = self.json();
        if let (Value::Object(all), Value::Object(extra)) = (&mut all, extra) {
            all.extend(extra);
        }
        all
    }
}

fn mod_folder(name: &str) -> Res<String> {
    let name = re!(r#"[<>:"/\\|?*\x00-\x1f]"#).replace_all(name, "_");
    let name = name.trim().trim_end_matches(['.', ' ']);
    if name.is_empty() || is_reserved(name) {
        return Err("Mod has an invalid folder name".into());
    }
    Ok(util::first_chars(name, 180).trim_end_matches(['.', ' ']).to_string())
}

pub fn inspect_archive(cfg: &Config, filename: &str) -> Res<Item> {
    inspect(cfg, filename, &persistence::installed_archive_names(cfg))
}

fn inspect(cfg: &Config, filename: &str, installed: &HashSet<String>) -> Res<Item> {
    // A bare file name only, never an arbitrary path to extract from.
    if safe_parts(filename)?.len() != 1 || filename.ends_with(['/', '\\']) {
        return Err("Choose an archive from the Downloads folder".into());
    }
    let archive = cfg.downloads_dir().join(filename);
    let plain = fs::symlink_metadata(&archive).is_ok_and(|m| m.is_file());
    if !plain || !persistence::ARCHIVE_EXTS.contains(&util::ext(filename).as_str()) {
        return Err("Archive is missing or unsupported".into());
    }
    let meta = Ini::read(&util::with_suffix(&archive, ".meta")).unwrap_or_default();
    let text = |key| meta.get("General", key).unwrap_or("").trim().to_string();
    let (title, guessed) = persistence::split_archive_name(filename);
    let mod_id = Some(meta.int("General", "modID")).filter(|id| *id != 0).unwrap_or(guessed);
    let file_id = meta.int("General", "fileID");
    let placed = persistence::placement(cfg, mod_id, file_id, meta.int("General", "fileCategory"));
    let place = |key: &str| placed[key].as_str().unwrap_or("").to_string();
    // A list line that named one file of a mod installs under that file's name.
    let name = [place("file_name"), text("modName"), title].into_iter().find(|n| !n.is_empty()).unwrap_or_default();
    let folder = mod_folder(&name)?;
    let (mut status, prefix) = archive_layout(cfg, &archive)?;
    if util::find_child(&cfg.mods_dir(), &folder).is_some() {
        status = "installed: destination already exists";
    }
    // MO2 mod folders are often renamed, so also trust its record of the source.
    if installed.contains(&filename.to_lowercase()) {
        status = "installed: this archive is already installed in MO2";
    }
    Ok(Item { archive: filename.into(), mod_id, file_id, name, version: text("version"), section: place("section"),
              after: place("after"), order: placed["order"].clone(), folder, status: status.into(), prefix })
}

pub fn preview(cfg: &Config) -> Vec<Value> {
    let installed = persistence::installed_archive_names(cfg);
    let choices = fomod_choices(cfg);
    persistence::existing_downloads(cfg).into_iter().map(|name| {
        let mut row = match inspect(cfg, &name, &installed) {
            Ok(item) => item.json(),
            Err(e) => json!({"archive": name, "name": name, "status": format!("error: {e}")}),
        };
        row["choice"] = choices.get(&name).cloned().unwrap_or_else(|| "".into());
        row
    }).collect()
}

// ----- FOMOD options ----------------------------------------------------------------------
pub fn fomod_choices(cfg: &Config) -> serde_json::Map<String, Value> {
    persistence::read_dict(&cfg.fomod_choices()).unwrap_or_default()
}

/// Remember FOMOD options for one archive (empty text forgets them).
pub fn set_fomod_choice(cfg: &Config, filename: &str, prefer: &str) {
    let mut choices = fomod_choices(cfg);
    if prefer.trim().is_empty() {
        choices.shift_remove(filename);
    } else {
        choices.insert(filename.into(), prefer.trim().into());
    }
    persistence::write_dict(&cfg.fomod_choices(), &choices);
}

/// The archive's own saved options, then what the call asked for, then Settings.
fn preferences(cfg: &Config, filename: &str, prefer: &str) -> String {
    let own = fomod_choices(cfg).get(filename).and_then(Value::as_str).unwrap_or("").to_string();
    [own, prefer.to_string(), cfg.text("fomod_prefer")].into_iter()
        .filter(|p| !p.trim().is_empty()).collect::<Vec<_>>().join(", ")
}

/// ModuleConfig.xml straight from the archive, without extracting the rest.
fn fomod_xml(cfg: &Config, archive: &Path, prefix: &[String]) -> Res<Vec<u8>> {
    const MISSING: &str = "The FOMOD installer file is missing";
    let wanted = [prefix, &["fomod".into(), "moduleconfig.xml".into()]].concat().join("/").to_lowercase();
    if util::ext(archive) == ".zip" {
        let mut zip = open_zip(archive)?;
        let name = zip.file_names().find(|n| n.replace('\\', "/").trim_matches('/').to_lowercase() == wanted)
            .map(String::from).ok_or(MISSING)?;
        let mut out = Vec::new();
        zip.by_name(&name).map_err(util::err)?.read_to_end(&mut out).map_err(util::err)?;
        return Ok(out);
    }
    let member = members(cfg, archive)?.into_iter().find(|p| p.join("/").to_lowercase() == wanted).ok_or(MISSING)?;
    let args = ["e".to_string(), "-so".into(), archive.to_string_lossy().into_owned(),
                member.join(std::path::MAIN_SEPARATOR_STR)];
    let out = util::run(&sevenzip(cfg)?, &args, 120)?;
    if !out.ok || out.stdout.is_empty() {
        return Err("7-Zip could not read the FOMOD installer file".into());
    }
    Ok(out.stdout)
}

/// Is a Data-relative file provided by the game or an enabled mod?
fn provider(cfg: &Config) -> impl Fn(&str) -> bool {
    let mut roots = crate::skyrim::enabled_mods(cfg);
    roots.extend(game_data(cfg));
    move |path: &str| {
        let path = path.replace('\\', "/");
        let path = path.trim_matches('/');
        !path.is_empty() && roots.iter().any(|r| r.join(path).exists())
    }
}

/// What installing this FOMOD archive would choose: the item, `steps`, `chosen`.
pub fn fomod_plan(cfg: &Config, filename: &str, prefer: &str) -> Res<Value> {
    let item = inspect_archive(cfg, filename)?;
    let archive = cfg.downloads_dir().join(filename);
    let (status, prefix) = archive_layout(cfg, &archive)?;
    if status != FOMOD {
        return Ok(item.with(json!({"steps": [], "chosen": []})));
    }
    let xml = fomod_xml(cfg, &archive, &prefix)?;
    let plan = fomod::plan(&xml, &provider(cfg), &preferences(cfg, filename, prefer))?;
    Ok(item.with(json!({"chosen": plan.chosen(), "steps": plan.steps})))
}

// ----- MO2 profile files --------------------------------------------------------------------
/// Trimmed, non-empty lines of a profile file, and its bytes.
pub fn read_lines(path: &Path) -> Res<(Vec<String>, Vec<u8>)> {
    let bytes = fs::read(path).map_err(util::err)?;
    Ok((util::filled_lines(&util::decode_strict(&bytes)?), bytes))
}

/// Swap a profile file for `lines`, keeping its line endings and a backup of
/// what was there. False when nothing changed.
pub fn write_lines(path: &Path, original: &[u8], lines: &[String]) -> Res<bool> {
    let newline = util::newline_of(original);
    let updated = lines.join(newline) + newline;
    if updated.as_bytes() == original {
        return Ok(false);
    }
    fs::write(util::with_suffix(path, &format!(".nexus-auto-dl-{}.bak", util::stamp())), original).map_err(util::err)?;
    if fs::read(path).map_err(util::err)? != original {
        return Err("MO2 profile changed during installation; retry with MO2 closed".into());
    }
    util::write_atomic(path, updated.as_bytes())?;
    Ok(true)
}

fn separator(lines: &[String], section: &str) -> Option<usize> {
    let wanted = format!("{section}_separator").to_lowercase();
    lines.iter().position(|l| l.get(1..).is_some_and(|name| name.to_lowercase() == wanted))
}

/// First line of the section whose separator is at `index`. modlist.txt runs from
/// highest priority to lowest, so a section's mods sit above its separator.
fn block_start(lines: &[String], mut index: usize) -> usize {
    while index > 0 && !lines[index - 1].ends_with("_separator") && !lines[index - 1].starts_with('#') {
        index -= 1;
    }
    index
}

/// Add the mod to the profile: last in its section (so a list installs in its own
/// order), or on top when it has none. A section that does not exist yet is
/// created right after the section of the list's previous header.
fn add_to_profile(cfg: &Config, folder: &str, enabled: bool, section: &str, after: &str) -> Res<()> {
    let path = cfg.modlist();
    let (mut lines, original) = read_lines(&path)?;
    if lines.iter().any(|l| l.trim_start_matches(['+', '-']).to_lowercase() == folder.to_lowercase()) {
        return Ok(());
    }
    let top = lines.iter().position(|l| !l.starts_with('#')).unwrap_or(lines.len());
    let mut at = top;
    if !section.is_empty() {
        let index = match separator(&lines, section) {
            Some(index) => index,
            None => {
                let anchor = if after.is_empty() { None } else { separator(&lines, after) };
                let index = anchor.map(|a| block_start(&lines, a)).unwrap_or(top);
                lines.insert(index, format!("-{section}_separator"));
                let made = cfg.mods_dir().join(format!("{section}_separator"));
                if !made.exists() {
                    fs::create_dir_all(&made).and_then(|_| fs::write(made.join("meta.ini"), "[General]\r\nmodid=0\r\n"))
                        .map_err(util::err)?;
                }
                index
            }
        };
        at = block_start(&lines, index);
    }
    lines.insert(at, format!("{}{folder}", if enabled { '+' } else { '-' }));
    write_lines(&path, &original, &lines).map(|_| ())
}

/// The game's Data folder, from the MO2 instance the profile belongs to.
pub fn game_data(cfg: &Config) -> Option<PathBuf> {
    let ini = util::read_text(&cfg.instance().join("ModOrganizer.ini")).ok()?;
    let found = re!(r"(?m)^gamePath=(?:@ByteArray\((.*)\)|(.*?))\r?$").captures(&ini)?;
    let path = found.get(1).or(found.get(2))?.as_str().replace("\\\\", "\\");
    Some(Path::new(&path).join("Data"))
}

// ----- plugins --------------------------------------------------------------------------------
/// The plugins a plugin file names as its masters, from its TES4 header.
pub fn plugin_masters(path: &Path) -> Vec<String> {
    let read = || -> std::io::Result<Vec<u8>> {
        let mut file = fs::File::open(path)?;
        let mut head = [0u8; 24];
        file.read_exact(&mut head)?;
        let mut data = Vec::new();
        if head.starts_with(b"TES4") {
            file.take(u32::from_le_bytes(head[4..8].try_into().unwrap()).into()).read_to_end(&mut data)?;
        }
        Ok(data)
    };
    let data = read().unwrap_or_default();
    let (mut masters, mut at) = (Vec::new(), 0);
    while at + 6 <= data.len() {
        let size = u16::from_le_bytes([data[at + 4], data[at + 5]]) as usize;
        if &data[at..at + 4] == b"MAST" {
            let value = &data[at + 6..(at + 6 + size).min(data.len())];
            let value = value.split(|b| *b == 0).next().unwrap_or(b"");
            masters.push(encoding_rs::WINDOWS_1252.decode(value).0.into_owned());
        }
        at += 6 + size;
    }
    masters
}

/// {plugin name, lowercased: path} over the game's Data and every listed mod.
pub fn plugin_files(cfg: &Config) -> HashMap<String, PathBuf> {
    let mut folders: Vec<PathBuf> = game_data(cfg).into_iter().collect();
    // Lowest priority first, so a higher mod's copy of a plugin wins.
    let listed = util::filled_lines(&util::read_text(&cfg.modlist()).unwrap_or_default());
    folders.extend(listed.iter().rev().filter_map(|l| l.strip_prefix(['+', '-'])).map(|name| cfg.mods_dir().join(name)));
    folders.iter().flat_map(|f| util::dir(f)).filter(|p| is_plugin(p))
        .map(|p| (util::file_name(&p).to_lowercase(), p)).collect()
}

fn plugin_name(line: &str) -> String {
    line.trim_start_matches('*').to_lowercase()
}

/// Move every plugin that is listed before one of its masters to just after the
/// last of them; the game needs masters loaded first.
fn masters_first(mut lines: Vec<String>, files: &HashMap<String, PathBuf>) -> Vec<String> {
    let mut names: Vec<String> = lines.iter().map(|l| plugin_name(l)).collect();
    let needs: HashMap<String, Vec<String>> = names.iter().filter_map(|n| {
        Some((n.clone(), plugin_masters(files.get(n)?).iter().map(|m| m.to_lowercase()).collect()))
    }).collect();
    for _ in 0..lines.len() * 2 {
        let mut place: HashMap<&str, usize> = HashMap::new();
        for (i, name) in names.iter().enumerate() {
            place.entry(name).or_insert(i);
        }
        let late = names.iter().enumerate().find_map(|(i, name)| {
            let last = needs.get(name)?.iter().filter_map(|m| place.get(m.as_str()).copied()).max()?;
            (last > i).then_some((i, last))
        });
        let Some((from, to)) = late else { break };
        lines[from..=to].rotate_left(1);
        names[from..=to].rotate_left(1);
    }
    lines
}

/// Apply `masters_first` to the profile's plugin lists; returns the files changed.
pub fn repair_plugin_order(cfg: &Config) -> Res<Vec<String>> {
    let files = plugin_files(cfg);
    let mut changed = Vec::new();
    for name in ["plugins.txt", "loadorder.txt"] {
        let path = cfg.profile().join(name);
        if path.is_file() {
            let (lines, original) = read_lines(&path)?;
            if write_lines(&path, &original, &masters_first(lines, &files))? {
                changed.push(name.to_string());
            }
        }
    }
    Ok(changed)
}

/// Activate the plugins of a newly enabled mod. Each goes after the last plugin
/// of the mods it overrides, so load order follows mod order.
fn register_plugins(cfg: &Config, folder: &str) -> Res<Vec<String>> {
    let plugins_in = |name: &str| -> Vec<String> {
        util::dir(&cfg.mods_dir().join(name)).iter().filter(|p| is_plugin(p)).map(|p| util::file_name(p)).collect()
    };
    let mut new = plugins_in(folder);
    if new.is_empty() {
        return Ok(new);
    }
    new.sort_by_key(|n| (PLUGIN_EXTS.iter().position(|e| *e == util::ext(n)), n.to_lowercase()));
    let listed = read_lines(&cfg.modlist())?.0;
    let below = listed.iter().filter(|l| !l.ends_with("_separator")).filter_map(|l| l.strip_prefix(['+', '-']))
        .skip_while(|name| name.to_lowercase() != folder.to_lowercase()).skip(1);
    let earlier: HashSet<String> = below.flat_map(plugins_in).map(|n| n.to_lowercase()).collect();
    let files = plugin_files(cfg);
    for (filename, mark) in [("plugins.txt", "*"), ("loadorder.txt", "")] {
        let path = cfg.profile().join(filename);
        if !path.is_file() {
            continue;
        }
        let (mut lines, original) = read_lines(&path)?;
        for plugin in &new {
            let names: Vec<String> = lines.iter().map(|l| plugin_name(l)).collect();
            if names.contains(&plugin.to_lowercase()) {
                continue;
            }
            let after_last = |test: &dyn Fn(&String) -> bool| names.iter().rposition(test).map(|i| i + 1);
            let mut at = after_last(&|n| earlier.contains(n)).unwrap_or(lines.len());
            if util::ext(plugin) == ".esm" {
                let comments = lines.iter().filter(|l| l.starts_with('#')).count();
                at = at.min(after_last(&|n| n.ends_with(".esm")).unwrap_or(comments));
            }
            lines.insert(at, format!("{mark}{plugin}"));
        }
        write_lines(&path, &original, &masters_first(lines, &files))?;
    }
    Ok(new)
}

// ----- installing -----------------------------------------------------------------------------
/// Tell MO2's Downloads tab the archive is installed.
fn mark_installed(archive: &Path) {
    let meta = util::with_suffix(archive, ".meta");
    let Ok(text) = util::read_text(&meta) else { return };
    let pattern = re!(r"(?m)^installed=[^\r\n]*");
    let text = if pattern.is_match(&text) {
        pattern.replace_all(&text, "installed=true").into_owned()
    } else {
        let newline = util::newline_of(text.as_bytes());
        format!("{}{newline}installed=true{newline}", text.trim_end_matches(['\r', '\n']))
    };
    let _ = fs::write(meta, text);
}

/// Beside the mods folder, not in it: MO2 lists every folder in mods, so a
/// staging folder that could not be removed showed up as a mod.
fn staging_root(cfg: &Config) -> PathBuf {
    cfg.mods_dir().parent().map(Path::to_path_buf).unwrap_or_default().join(".nexus-auto-dl-staging")
}

fn is_game_data(path: &Path) -> bool {
    let name = util::file_name(path);
    if path.is_dir() { is_data_dir(&name) } else { has_ext(&name, &DATA_EXTS) }
}

/// Descend through lone wrapper folders ("patch", "Mod Name 1.2") that hold the
/// real game data, so it does not land one level too deep in the mod.
fn unwrap_single_folder(mut source: PathBuf) -> PathBuf {
    for _ in 0..3 {
        let items = util::dir(&source);
        let folders: Vec<&PathBuf> = items.iter().filter(|p| p.is_dir()).collect();
        let clutter = items.iter().any(|p| {
            let name = util::file_name(p);
            p.is_file() && name.to_lowercase() != "meta.ini" && !has_ext(&name, &HARMLESS_EXTS)
        });
        let [inner] = folders[..] else { break };
        if clutter || is_game_data(inner) || !util::dir(inner).iter().any(|c| is_game_data(c)) {
            break;
        }
        source = inner.clone();
    }
    source
}

fn extract(cfg: &Config, archive: &Path, stage: &Path) -> Res<()> {
    let is_zip = util::ext(archive) == ".zip";
    if !(is_zip && unzip(archive, stage)?) {
        let args = ["x".to_string(), archive.to_string_lossy().into_owned(), format!("-o{}", stage.display()), "-y".into()];
        if !util::run(&sevenzip(cfg)?, &args, 3600)?.ok {
            return Err("7-Zip extraction failed; no mod was installed".into());
        }
    }
    if util::walk(stage).iter().any(|p| fs::symlink_metadata(p).is_ok_and(|m| m.is_symlink())) {
        return Err("Extracted archive contains a link".into());
    }
    Ok(())
}

/// False when the zip uses a compression method only 7-Zip knows.
fn unzip(archive: &Path, stage: &Path) -> Res<bool> {
    let mut zip = open_zip(archive)?;
    for i in 0..zip.len() {
        let mut member = match zip.by_index(i) {
            Err(zip::result::ZipError::UnsupportedArchive(_)) => return Ok(false),
            other => other.map_err(util::err)?,
        };
        let dest = safe_parts(member.name())?.iter().fold(stage.to_path_buf(), |at, part| at.join(part));
        let folder = if member.is_dir() { dest.as_path() } else { dest.parent().unwrap_or(stage) };
        fs::create_dir_all(folder).map_err(util::err)?;
        if !member.is_dir() {
            let mut out = fs::File::create(&dest).map_err(util::err)?;
            std::io::copy(&mut member, &mut out).map_err(util::err)?;
        }
    }
    Ok(true)
}

#[derive(Default, Clone, Copy)]
pub struct Options<'a> {
    pub enabled: bool,
    /// Steers FOMOD choices.
    pub prefer: &'a str,
    /// Delete the archive once the mod is in place.
    pub remove: bool,
    /// Installs this folder ("Folder/Sub") of an archive whose layout was judged
    /// manual, once a person has looked and knows where the game data starts.
    pub root: Option<&'a str>,
}

/// Install one archive from Downloads. The answer is the item with its new
/// status, or unchanged when it is not one this app can install.
pub fn install(cfg: &Config, filename: &str, options: Options) -> Res<Value> {
    if cfg.mo2_running()? {
        return Err("Close MO2 before installing so its profile changes are preserved".into());
    }
    let mut item = inspect_archive(cfg, filename)?;
    if let Some(root) = options.root.filter(|_| item.status.starts_with("manual")) {
        item.status = "ready".into();
        item.prefix = root.replace('\\', "/").split('/').filter(|p| !p.is_empty()).map(String::from).collect();
        if !item.prefix.is_empty() {
            safe_parts(&item.prefix.join("/"))?;
        }
    }
    if !item.ready() {
        return Ok(item.json());
    }
    if !cfg.modlist().is_file() {
        return Err("Set the MO2 profile modlist.txt path in Settings".into());
    }
    fs::create_dir_all(cfg.mods_dir()).map_err(util::err)?;
    let temp = staging_root(cfg).join(util::stamp().to_string());
    let done = install_from(cfg, &item, options, &temp);
    let _ = fs::remove_dir_all(&temp);
    let _ = fs::remove_dir(staging_root(cfg)); // only when nothing else is staged
    let chosen = done?;
    let plugins = if options.enabled { register_plugins(cfg, &item.folder)? } else { vec![] };
    let archive = cfg.downloads_dir().join(filename);
    if options.remove {
        let _ = fs::remove_file(&archive);
        let _ = fs::remove_file(util::with_suffix(&archive, ".meta"));
    } else {
        mark_installed(&archive);
    }
    Ok(item.with(json!({"status": "installed", "enabled": options.enabled, "chosen": chosen,
                        "plugins": plugins, "removed": options.remove})))
}

/// Extract, choose, and move into place; returns the FOMOD options chosen.
fn install_from(cfg: &Config, item: &Item, options: Options, temp: &Path) -> Res<Vec<String>> {
    let stage = temp.join("extract");
    fs::create_dir_all(&stage).map_err(util::err)?;
    extract(cfg, &cfg.downloads_dir().join(&item.archive), &stage)?;
    let mut source = item.prefix.iter().fold(stage, |at, part| at.join(part));
    let mut chosen = vec![];
    if item.status == FOMOD {
        let xml = fomod::find(&source, "fomod/ModuleConfig.xml")?.ok_or("The FOMOD installer file is missing")?;
        let plan = fomod::plan(&fs::read(xml).map_err(util::err)?, &provider(cfg),
                               &preferences(cfg, &item.archive, options.prefer))?;
        let laid = temp.join("chosen");
        plan.lay_out(&source, &laid)?;
        if util::walk(&laid).is_empty() {
            return Err("The FOMOD choices install no files; install this one in MO2".into());
        }
        chosen = plan.chosen();
        source = laid;
    }
    let source = unwrap_single_folder(source);
    let mut meta = format!("[General]\r\ngameName=SkyrimSE\r\nmodid={}\r\nversion={}\r\ninstallationFile={}\r\n\
                            repository=Nexus\r\nnexusFileStatus=1\r\n", item.mod_id, item.version, item.archive);
    if item.mod_id != 0 && item.file_id != 0 {
        // MO2's own record of which Nexus file a mod folder came from.
        meta += &format!("\r\n[installedFiles]\r\n1\\modid={}\r\n1\\fileid={}\r\nsize=1\r\n", item.mod_id, item.file_id);
    }
    fs::write(source.join("meta.ini"), meta).map_err(util::err)?;
    // create_dir claims the destination: it fails when the folder already exists.
    let target = cfg.mods_dir().join(&item.folder);
    fs::create_dir(&target).map_err(util::err)?;
    let placed = util::dir(&source).iter()
        .try_for_each(|c| util::move_path(c, &target.join(c.file_name().unwrap_or_default())).map_err(util::err))
        .and_then(|_| add_to_profile(cfg, &item.folder, options.enabled, &item.section, &item.after));
    if let Err(e) = placed {
        let _ = fs::remove_dir_all(&target);
        return Err(e);
    }
    Ok(chosen)
}
