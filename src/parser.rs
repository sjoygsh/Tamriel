//! Parse a freeform mod list.

use crate::{re, util};

/// One line from a mod list, normalized.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Entry {
    /// Set when the line carried an id.
    pub mod_id: Option<i64>,
    pub name: String,
    /// The section header the line stands under, without MO2's "_separator".
    pub section: String,
    /// Author hint, e.g. "Skyland by SkyrimGuy".
    pub author: Option<String>,
    /// The line ended in a "T" marker: translations are allowed.
    pub translations: bool,
    /// A specific file of the mod, not its main file.
    pub file_id: Option<i64>,
    /// That file's Nexus name.
    pub file_name: String,
    /// Position of the line in the list.
    pub order: i64,
}

pub const UNSORTED: &str = "Unsorted";

/// Replace typographic quotes, dashes and spaces with their plain forms:
/// Nexus search matches none of them.
pub fn clean(text: &str) -> String {
    text.chars().filter_map(|c| match c {
        '\u{2018}' | '\u{2019}' | '\u{201a}' | '\u{201b}' | '\u{2032}' | '\u{b4}' | '`' => Some('\''),
        '\u{201c}' | '\u{201d}' | '\u{201e}' | '\u{2033}' => Some('"'),
        '\u{2010}'..='\u{2014}' | '\u{2212}' => Some('-'),
        '\u{a0}' | '\u{2007}' | '\u{202f}' => Some(' '),
        '\u{200b}' | '\u{feff}' => None,
        other => Some(other),
    }).collect()
}

/// (entries with an id, entries whose name must be searched)
pub fn parse(text: &str) -> (Vec<Entry>, Vec<Entry>) {
    let (mut with_id, mut needs) = (Vec::new(), Vec::new());
    let mut section = UNSORTED.to_string();
    for raw in util::lines(&clean(text)) {
        let mut line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(m) = re!(r"^#\s*[-=]+\s*(.+?)\s*[-=]+\s*$").captures(line) {
            section = m[1].trim().to_string();
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        // "SkyUI T", "SkyUI [T]" or "SkyUI (T)": translations are hidden unless asked for.
        let marked = re!(r"\s+(?:T|\[T\]|\(T\))$").find(line).filter(|m| !line[..m.start()].trim().is_empty());
        if let Some(m) = &marked {
            line = line[..m.start()].trim();
        }
        let mut entry = entry(line);
        entry.section = section.clone();
        entry.translations = marked.is_some();
        entry.order = (with_id.len() + needs.len()) as i64;
        if entry.mod_id.is_some_and(|id| id != 0) { with_id.push(entry) } else { needs.push(entry) }
    }
    (with_id, needs)
}

fn entry(line: &str) -> Entry {
    let id = |s: &str| s.parse::<i64>().ok();
    // URL with mod id, optionally "Name | URL". Its file_id picks that exact file.
    if let Some(m) = re!(r"/mods/(\d+)").captures(line) {
        let named = line.contains('|') && !line.starts_with("http");
        let name = if named { line.split('|').next().unwrap_or("").trim() } else { line };
        // A Legendary Edition id is some other SE mod (or none): search by name.
        if re!(r"(?i)nexusmods\.com/skyrim/mods/").is_match(line) {
            let name = if name != line { split_author(name).0 } else { line.to_string() };
            return Entry { name, ..Entry::default() };
        }
        let file = re!(r"[?&](?:file_id|show_file)=(\d+)").captures(line);
        return Entry { mod_id: id(&m[1]), name: name.to_string(), file_id: file.and_then(|f| id(&f[1])), ..Entry::default() };
    }
    // Ids have two digits or more: USSEP is 266, while a lone digit is usually
    // a list number.
    if let Some(m) = re!(r"^(.+?)\s*[|]\s*(\d{2,})(?:\s*[|]\s*(\d{2,}))?\s*$").captures(line) {
        let (name, author) = split_author(m[1].trim());
        return Entry { mod_id: id(&m[2]), name, author, file_id: m.get(3).and_then(|f| id(f.as_str())), ..Entry::default() };
    }
    if let Some(m) = re!(r"^(\d{2,})\s*[|]\s*(.+)").captures(line) {
        let (name, author) = split_author(m[2].trim());
        return Entry { mod_id: id(&m[1]), name, author, ..Entry::default() };
    }
    if re!(r"^\d{2,}$").is_match(line) {
        return Entry { mod_id: id(line), name: format!("Mod_{line}"), ..Entry::default() };
    }
    let (name, author) = split_author(line);
    Entry { name, author, ..Entry::default() }
}

fn split_author(s: &str) -> (String, Option<String>) {
    match re!(r"(?i)^(.+?)\s+by\s+(.+?)$").captures(s) {
        Some(m) => (m[1].trim().to_string(), Some(m[2].trim().to_string())),
        None => (s.to_string(), None),
    }
}
