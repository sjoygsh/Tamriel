//! Do the SKSE plugins in the load order support this game version?
//!
//! New-style plugins (AE era) export a `SKSEPlugin_Version` block: either
//! "version independent" flags or a list of exact game runtimes. Old-style ones
//! export only `SKSEPlugin_Query`; SKSE for 1.6.629+ does not load those at all.
//! Both are read from each DLL's export table.

use crate::config::Config;
use crate::{installer, re, skyrim, util};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

type Version = [u32; 4];
/// First runtime that refuses old-style plugins.
const AE_FIRST: Version = [1, 6, 629, 0];
/// Address Library (post-AE) or signature scanning.
const INDEPENDENT: u32 = 0b11;

pub fn encode([major, minor, build, sub]: Version) -> u32 {
    (major << 24) | (minor << 16) | ((build & 0xFFF) << 4) | (sub & 0xF)
}

pub fn decode(v: u32) -> String {
    format!("{}.{}.{}.{}", v >> 24, v >> 16 & 0xFF, v >> 4 & 0xFFF, v & 0xF)
}

pub fn parse_version(text: &str) -> Version {
    let mut out = [0; 4];
    for (slot, part) in out.iter_mut().zip(re!(r"\d+").find_iter(text)) {
        *slot = part.as_str().parse().unwrap_or(0);
    }
    out
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

fn u16_at(data: &[u8], at: usize) -> Option<usize> {
    Some(u16::from_le_bytes(data.get(at..at.checked_add(2)?)?.try_into().ok()?).into())
}

fn text_at(data: &[u8], at: usize) -> Option<String> {
    let rest = data.get(at..)?;
    Some(String::from_utf8_lossy(&rest[..rest.iter().position(|b| *b == 0)?]).into_owned())
}

/// {export name: file offset of what it points at}
fn exports(data: &[u8]) -> Option<HashMap<String, usize>> {
    let pe = u32_at(data, 0x3C)? as usize;
    if !data.starts_with(b"MZ") || data.get(pe..pe + 4)? != b"PE\0\0" {
        return None;
    }
    let (sections, header) = (u16_at(data, pe + 6)?, pe + 24);
    let table = header + u16_at(data, pe + 20)?;
    let dirs = header + if u16_at(data, header)? == 0x20B { 112 } else { 96 };
    let offset = |rva: u32| -> Option<usize> {
        (0..sections).find_map(|i| {
            let at = table + i * 40 + 8;
            let (vsize, vaddr) = (u32_at(data, at)?, u32_at(data, at + 4)?);
            let (rsize, raddr) = (u32_at(data, at + 8)?, u32_at(data, at + 12)?);
            let inside = rva.checked_sub(vaddr).filter(|d| *d < vsize.max(rsize))?;
            Some(inside as usize + raddr as usize)
        })
    };
    let mut out = HashMap::new();
    let rva = u32_at(data, dirs)?;
    if rva == 0 {
        return Some(out);
    }
    let at = offset(rva)?;
    let count = u32_at(data, at + 24)? as usize;
    let (funcs, names, ords) = (offset(u32_at(data, at + 28)?)?, offset(u32_at(data, at + 32)?)?, offset(u32_at(data, at + 36)?)?);
    for i in 0..count {
        let name = text_at(data, offset(u32_at(data, names + 4 * i)?)?)?;
        let target = u32_at(data, funcs + 4 * u16_at(data, ords + 2 * i)?)?;
        out.insert(name, offset(target).unwrap_or(0));
    }
    Some(out)
}

#[derive(Debug, PartialEq)]
pub struct Info {
    pub name: String,
    pub old_style: bool,
    pub independent: bool,
    pub versions: Vec<u32>,
}

/// What an SKSE plugin DLL declares; None for DLLs that are not SKSE plugins.
pub fn plugin_info(path: &Path) -> Option<Info> {
    let data = std::fs::read(path).ok()?;
    let exports = exports(&data)?;
    if let Some(&at) = exports.get("SKSEPlugin_Version") {
        let name = data.get(at + 8..at + 264)?;
        return Some(Info {
            name: String::from_utf8_lossy(name.split(|b| *b == 0).next()?).into_owned(), old_style: false,
            independent: u32_at(&data, at + 776)? & INDEPENDENT != 0,
            versions: (0..16).map(|i| u32_at(&data, at + 780 + 4 * i)).collect::<Option<Vec<_>>>()?
                .into_iter().filter(|v| *v != 0).collect(),
        });
    }
    (exports.contains_key("SKSEPlugin_Query") || exports.contains_key("SKSEPlugin_Load"))
        .then(|| Info { name: util::stem(path), old_style: true, independent: false, versions: vec![] })
}

/// Why the plugin cannot load on this game; None when it can.
pub fn verdict(info: &Info, game: Version) -> Option<String> {
    if info.old_style {
        return (game >= AE_FIRST).then(|| {
            "built for Skyrim SE 1.5.x (old SKSE plugin format); SKSE on this game does not load it".into()
        });
    }
    if info.independent || info.versions.contains(&encode(game)) {
        return None;
    }
    let known: Vec<String> = info.versions.iter().map(|v| decode(*v)).collect();
    Some(format!("built for game {}", if known.is_empty() { "an unknown version".into() } else { known.join(", ") }))
}

/// {dll name: path} for SKSE/Plugins/*.dll, the copy MO2 would serve.
pub fn winning_plugins(cfg: &Config) -> BTreeMap<String, PathBuf> {
    installer::game_data(cfg).into_iter().chain(skyrim::enabled_mods(cfg).into_iter().rev())
        .flat_map(|folder| util::dir(&folder.join("SKSE/Plugins"))).filter(|p| util::ext(p) == ".dll")
        .map(|p| (util::file_name(&p).to_lowercase(), p)).collect()
}

/// The mod folder a file belongs to, or None when it is the game's own.
pub fn owner(cfg: &Config, path: &Path) -> Option<String> {
    let inside = path.strip_prefix(cfg.mods_dir()).ok()?;
    inside.components().next().map(|c| c.as_os_str().to_string_lossy().into_owned())
}

/// File version of a program, e.g. "1.6.1170.0"; empty when unknown.
pub fn file_version(exe: &Path) -> String {
    if !exe.is_file() {
        return String::new();
    }
    let path = exe.to_string_lossy().replace('\'', "''");
    util::powershell(&format!("(Get-Item -LiteralPath '{path}').VersionInfo.FileVersion"), 30).unwrap_or_default()
}

pub fn game_version(cfg: &Config) -> String {
    skyrim::game_dir(cfg).map(|d| file_version(&d.join("SkyrimSE.exe"))).unwrap_or_default()
}

/// [{dll, mod, name, problem}] for plugins that will not load on this game.
pub fn check(cfg: &Config, game_version: &str) -> Vec<Value> {
    let game = parse_version(game_version);
    let mut problems: Vec<(String, Value)> = winning_plugins(cfg).values().filter_map(|dll| {
        let info = plugin_info(dll)?;
        let problem = verdict(&info, game)?;
        let from = owner(cfg, dll).unwrap_or_else(|| "game Data".into());
        let row = json!({"dll": util::file_name(dll), "mod": from, "name": info.name, "problem": problem});
        Some((from.to_lowercase(), row))
    }).collect();
    problems.sort_by(|a, b| a.0.cmp(&b.0));
    problems.into_iter().map(|p| p.1).collect()
}
