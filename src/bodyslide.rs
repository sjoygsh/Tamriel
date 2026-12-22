//! BodySlide batch builds that actually build.
//!
//! BodySlide's command-line build silently produces nothing in three cases:
//!
//! 1. `--groupbuild` only builds groups the chosen preset lists. The app adds its
//!    own build group to the preset, keeping a backup.
//! 2. Slider sets with `[` or `]` in their names never build: group members are
//!    matched as wildcard patterns. The app writes copies of those sets with
//!    bracket-free names into a helper mod.
//! 3. Sets building in parallel into a folder that does not exist yet can fail
//!    behind a dialog. The app checks every output and builds missing ones again.
//!
//! BodySlide must run inside MO2's virtual file system to see every mod's sets, so
//! the build goes through an MO2 executable the app registers.

use crate::config::Config;
use crate::util::Clock;
use crate::{installer, re, skyrim, util, Res};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

const HELPER_MOD: &str = "Nexus Auto-dl BodySlide Sets";
pub const BUILD_GROUP: &str = "Nexus Auto-dl Build";
pub const TOOL_TITLE: &str = "Nexus Auto-dl BodySlide";
const SUB: &str = "CalienteTools/BodySlide";

/// BodySlide folders of enabled mods, lowest priority first.
fn roots(cfg: &Config) -> Vec<PathBuf> {
    installer::game_data(cfg).into_iter().chain(skyrim::enabled_mods(cfg).into_iter().rev())
        .map(|m| m.join(SUB)).filter(|p| p.is_dir()).collect()
}

fn exe(cfg: &Config) -> Option<PathBuf> {
    roots(cfg).iter().rev().flat_map(|r| ["BodySlide x64.exe", "BodySlide.exe"].map(|n| r.join(n))).find(|p| p.is_file())
}

/// Files of one kind in a folder, by name.
fn listed(folder: PathBuf, extension: &str) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = util::dir(&folder).into_iter().filter(|p| util::ext(p) == extension).collect();
    out.sort();
    out
}

/// Visit every element called `tag` in an XML file; unreadable files are skipped.
fn each(path: &Path, tag: &str, visit: &mut dyn FnMut(roxmltree::Node)) {
    let Ok(bytes) = fs::read(path) else { return };
    util::with_xml(&util::decode_xml(&bytes), |root| {
        root.descendants().filter(|n| n.is_element() && n.tag_name().name() == tag).for_each(visit);
    });
}

pub struct SliderSet {
    pub osp: PathBuf,
    /// "meshes/.../File"
    pub output: String,
    rank: usize,
}

/// {set name: set}; higher mods win.
pub fn slider_sets(cfg: &Config) -> HashMap<String, SliderSet> {
    let mut found = HashMap::new();
    for (rank, root) in roots(cfg).into_iter().enumerate() {
        for osp in listed(root.join("SliderSets"), ".osp") {
            each(&osp, "SliderSet", &mut |set| {
                let text = |tag: &str| set.children().find(|c| c.tag_name().name() == tag)
                    .and_then(|c| c.text()).unwrap_or("").trim().replace('\\', "/");
                if let Some(name) = set.attribute("name").filter(|n| !n.is_empty()) {
                    let output = format!("{}/{}", text("OutputPath").trim_end_matches('/'), text("OutputFile"));
                    found.insert(name.to_string(), SliderSet { osp: osp.clone(), output, rank });
                }
            });
        }
    }
    found
}

/// {group name: member set names} merged over every SliderGroups file.
pub fn groups(cfg: &Config) -> BTreeMap<String, Vec<String>> {
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for file in roots(cfg).into_iter().flat_map(|r| listed(r.join("SliderGroups"), ".xml")) {
        each(&file, "Group", &mut |group| {
            let members = out.entry(group.attribute("name").unwrap_or("").to_string()).or_default();
            for name in group.children().filter(|c| c.tag_name().name() == "Member").filter_map(|m| m.attribute("name")) {
                if !members.iter().any(|m| m == name) {
                    members.push(name.to_string());
                }
            }
        });
    }
    out
}

/// {preset name: preset file}
pub fn presets(cfg: &Config) -> BTreeMap<String, PathBuf> {
    let mut found = BTreeMap::new();
    for file in roots(cfg).into_iter().flat_map(|r| listed(r.join("SliderPresets"), ".xml")) {
        each(&file, "Preset", &mut |p| {
            if let Some(name) = p.attribute("name").filter(|n| !n.is_empty()) {
                found.insert(name.to_string(), file.clone());
            }
        });
    }
    found
}

fn without_brackets(name: &str) -> String {
    name.replace(['[', ']'], "").trim().to_string()
}

/// The name a set is built under.
pub fn member_name(name: &str) -> String {
    if name.contains(['[', ']']) { format!("NADL {}", without_brackets(name)) } else { name.to_string() }
}

/// As it stands inside a double-quoted XML attribute.
fn xml(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('"', "&quot;")
}

pub struct Prepared {
    /// (set, name it is built under, output)
    pub sets: Vec<(String, String, String)>,
    /// Sets left out because a higher mod's set writes the same mesh.
    pub dropped: Vec<String>,
}

/// Write the helper mod (bracket-free set copies and one build group) and add the
/// group to the preset.
pub fn prepare(cfg: &Config, names: &[String], preset: &str) -> Res<Prepared> {
    let sets = slider_sets(cfg);
    let unknown: Vec<&str> = names.iter().filter(|n| !sets.contains_key(*n)).take(5).map(String::as_str).collect();
    if !unknown.is_empty() {
        return Err(format!("Unknown slider sets: {}", unknown.join(", ")));
    }
    let preset_file = presets(cfg).remove(preset).ok_or_else(|| format!("Preset '{preset}' not found"))?;
    // Two sets writing the same mesh make BodySlide stop at a "Choose output set"
    // dialog nobody answers. Keep the set of the highest-priority mod, whose mesh
    // MO2 would use anyway.
    let mut by_output: HashMap<String, &String> = HashMap::new();
    for name in names {
        let slot = by_output.entry(sets[name].output.to_lowercase()).or_insert(name);
        if sets[name].rank > sets[*slot].rank {
            *slot = name;
        }
    }
    let (built, dropped): (Vec<&String>, Vec<&String>) = names.iter().partition(|n| by_output.values().any(|b| b == n));
    let mut copies: BTreeMap<&PathBuf, String> = BTreeMap::new();
    let mut group = format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<SliderGroups>\n  <Group name=\"{BUILD_GROUP}\">\n");
    let mut out = Vec::new();
    for name in built {
        let (set, member) = (&sets[name], member_name(name));
        if member != *name {
            if !copies.contains_key(&set.osp) {
                copies.insert(&set.osp, util::decode_xml(&fs::read(&set.osp).map_err(util::err)?));
            }
            let text = copies.get_mut(&set.osp).unwrap();
            *text = text.replace(&format!("<SliderSet name=\"{}\"", xml(name)), &format!("<SliderSet name=\"{}\"", xml(&member)));
        }
        group += &format!("    <Member name=\"{}\" />\n", xml(&member));
        out.push((name.clone(), member, set.output.clone()));
    }
    group += "  </Group>\n</SliderGroups>";
    let write = |relative: String, text: &str| {
        let path = cfg.mods_dir().join(HELPER_MOD).join(relative);
        fs::create_dir_all(path.parent().unwrap()).and_then(|_| fs::write(path, text)).map_err(util::err)
    };
    // Other sets in a copied file keep their names; the group leaves them out.
    for (osp, text) in &copies {
        write(format!("{SUB}/SliderSets/NADL {}", without_brackets(&util::file_name(osp))), text)?;
    }
    write(format!("{SUB}/SliderGroups/Nexus Auto-dl.xml"), &group)?;
    write("meta.ini".into(), "[General]\r\nmodid=0\r\nversion=1.0\r\ncomments=Nexus Auto-dl: BodySlide build group\r\n")?;
    add_group_to_preset(&preset_file, preset)?;
    enable_helper_mod(cfg)?;
    Ok(Prepared { sets: out, dropped: dropped.into_iter().cloned().collect() })
}

fn add_group_to_preset(path: &Path, preset: &str) -> Res<()> {
    let raw = fs::read(path).map_err(util::err)?;
    let text = util::decode_utf8(&raw);
    let entry = format!("<Group name=\"{BUILD_GROUP}\"");
    let pattern = regex::Regex::new(&format!("<Preset name=\"{}\"[^>]*>\r?\n", regex::escape(&xml(preset)))).map_err(util::err)?;
    let Some(open) = pattern.find(&text) else {
        return Err(format!("Could not add the build group to preset '{preset}'"));
    };
    let body = &text[open.end()..];
    if body[..body.find("</Preset>").unwrap_or(body.len())].contains(&entry) {
        return Ok(());
    }
    let backup = util::with_suffix(path, ".nexus-auto-dl.bak");
    if !backup.exists() {
        fs::write(backup, &raw).map_err(util::err)?;
    }
    let newline = util::newline_of(&raw);
    fs::write(path, format!("{}        {entry}/>{newline}{body}", &text[..open.end()])).map_err(util::err)
}

fn enable_helper_mod(cfg: &Config) -> Res<()> {
    let (mut lines, original) = installer::read_lines(&cfg.modlist())?;
    if lines.iter().any(|l| l.strip_prefix('+') == Some(HELPER_MOD)) {
        return Ok(());
    }
    lines.retain(|l| l.strip_prefix('-') != Some(HELPER_MOD));
    let at = lines.iter().position(|l| !l.starts_with('#')).unwrap_or(lines.len());
    lines.insert(at, format!("+{HELPER_MOD}"));
    installer::write_lines(&cfg.modlist(), &original, &lines).map(|_| ())
}

pub fn output_mod(cfg: &Config) -> PathBuf {
    let name = cfg.text("bodyslide_output");
    cfg.mods_dir().join(if name.is_empty() { "BodySlide Output" } else { &name })
}

/// build.bat: BodySlide's batch build of the app's group, then a done marker.
fn write_batch(cfg: &Config, preset: &str, marker: &Path) -> Res<PathBuf> {
    let bodyslide = exe(cfg).ok_or("BodySlide is not installed in this MO2 profile")?;
    let out = output_mod(cfg);
    fs::create_dir_all(&out).map_err(util::err)?;
    let bat = cfg.file("bodyslide-build.bat");
    fs::write(&bat, format!(
        "@echo off\r\nstart \"\" /wait \"{}\" --groupbuild \"{BUILD_GROUP}\" --targetdir \"{}\" --preset \"{preset}\" \
         --trimorphs\r\necho done > \"{}\"\r\n", bodyslide.display(), out.display(), marker.display())).map_err(util::err)?;
    Ok(bat)
}

/// Add (or update) the MO2 executable that runs build.bat. Changing it needs MO2
/// closed, as MO2 rewrites its ini on exit; an identical entry is left alone.
pub fn register_tool(cfg: &Config, bat: &Path) -> Res<()> {
    let path = cfg.instance().join("ModOrganizer.ini");
    let raw = fs::read(&path).map_err(util::err)?;
    let text = util::decode_strict(&raw)?;
    let mut lines: Vec<String> = util::lines(&text).into_iter().map(String::from).collect();
    let start = lines.iter().position(|l| l == "[customExecutables]").unwrap_or_else(|| {
        lines.extend(["".into(), "[customExecutables]".into(), "size=0".into()]);
        lines.len() - 2
    });
    let end = (start + 1..lines.len()).find(|i| lines[*i].starts_with('[')).unwrap_or(lines.len());
    let mut entries: BTreeMap<u32, BTreeMap<String, String>> = BTreeMap::new();
    for line in &lines[start + 1..end] {
        if let Some(m) = re!(r"^(\d+)\\(\w+)=(.*)$").captures(line) {
            entries.entry(m[1].parse().unwrap_or(0)).or_default().insert(m[2].into(), m[3].into());
        }
    }
    let mine = entries.iter().find(|(_, e)| e.get("title").is_some_and(|t| t == TOOL_TITLE)).map(|(k, _)| *k)
        .unwrap_or_else(|| entries.keys().max().unwrap_or(&0) + 1);
    let folder = bat.parent().unwrap_or(Path::new("")).to_string_lossy().replace('\\', "/");
    let wanted: BTreeMap<String, String> = [
        // Unescaped, "C:\Users\Name" would reach cmd.exe as "C:sersName".
        ("arguments", skyrim::qs_escape(&format!("/c \"{}\"", bat.display()))),
        ("binary", "C:/Windows/System32/cmd.exe".into()), ("hide", "false".into()), ("ownicon", "false".into()),
        ("steamAppID", "".into()), ("title", TOOL_TITLE.into()), ("toolbar", "false".into()), ("workingDirectory", folder),
    ].into_iter().map(|(k, v)| (k.to_string(), v)).collect();
    if entries.get(&mine) == Some(&wanted) {
        return Ok(());
    }
    if cfg.mo2_running()? {
        return Err("Close MO2 first: the BodySlide build is added to its executables".into());
    }
    entries.insert(mine, wanted);
    let mut block = vec![format!("size={}", entries.len())];
    for (i, entry) in entries.values().enumerate() {
        block.extend(entry.iter().map(|(field, value)| format!("{}\\{field}={value}", i + 1)));
    }
    if end > start + 1 && lines[end - 1].trim().is_empty() {
        block.push(String::new()); // the blank line before the next section
    }
    lines.splice(start + 1..end, block);
    let newline = util::newline_of(&raw);
    fs::write(path.with_file_name("ModOrganizer.ini.nexus-auto-dl.bak"), &raw).map_err(util::err)?;
    util::write_atomic(&path, (lines.join(newline) + newline).as_bytes())
}

/// Was the set's mesh written after `since`?
fn was_built(cfg: &Config, output: &str, since: f64) -> bool {
    ["_1.nif", ".nif"].iter().map(|suffix| output_mod(cfg).join(format!("{output}{suffix}")))
        .any(|f| f.is_file() && util::mtime(&f) >= since - 2.0)
}

/// Build the sets with the preset through MO2, re-running missing ones once.
pub fn build(cfg: &Config, clock: &dyn Clock, names: &[String], preset: &str, log: &dyn Fn(&str, &str),
             run: &dyn Fn(&str) -> Res<bool>) -> Res<Value> {
    let mut left: Vec<String> = Vec::new();
    for name in names {
        if !left.contains(name) {
            left.push(name.clone());
        }
    }
    let (mut built, mut same_output) = (Vec::new(), Vec::new());
    for pass in 1..=2 {
        let plan = prepare(cfg, &left, preset)?;
        same_output.extend(plan.dropped);
        let marker = cfg.file("bodyslide-build.done");
        let _ = fs::remove_file(&marker);
        register_tool(cfg, &write_batch(cfg, preset, &marker)?)?;
        log(&format!("BodySlide: building {} set(s) with {preset} (pass {pass})…", plan.sets.len()), "info");
        let (since, start) = (util::unix_time(), clock.now());
        if !run(TOOL_TITLE)? {
            return Err("MO2 could not start the BodySlide build".into());
        }
        while !marker.exists() && clock.now() - start < 3600.0 {
            clock.sleep(2.0);
        }
        let (done, missing): (Vec<_>, Vec<_>) = plan.sets.into_iter().partition(|(_, _, output)| was_built(cfg, output, since));
        built.extend(done.into_iter().map(|s| s.0));
        left = missing.into_iter().map(|s| s.0).collect();
        if left.is_empty() {
            break;
        }
        if pass == 1 {
            log(&format!("BodySlide: {} set(s) produced no mesh; building them again.", left.len()), "warn");
        }
    }
    Ok(json!({"built": built, "missing": left, "same_output": same_output}))
}
