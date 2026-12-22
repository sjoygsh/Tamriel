//! Turns the Requirements listed on mod pages into queue entries.
//!
//! A Nexus requirement that is neither installed nor in the list is downloaded
//! just before the mod that needs it and installed in its section. Optional ones
//! (by the author's notes) and off-site ones are reported, not queued.

use crate::nexus_api::Requirement;
use crate::parser::Entry;
use crate::re;
use std::collections::{HashMap, HashSet};

/// (tag, message) for the log.
pub type Note = (&'static str, String);

pub fn is_optional(notes: &str) -> bool {
    re!(concat!(r"(?i)\b(optional|recommend\w*|not required|not needed|only (?:if|for|needed)|if you (?:use|want|have)",
        r"|for (?:the )?\w+ (?:version|users)|combo|suggested|compatib\w*|alternative)\b")).is_match(notes)
}

/// The list with missing required mods put before the first entry that needs
/// them (when `mode` is "add"), and what to tell the user.
pub fn plan(entries: &[Entry], reqs: &HashMap<i64, Vec<Requirement>>, installed: &HashSet<i64>, mode: &str) -> (Vec<Entry>, Vec<Note>) {
    let listed: HashSet<i64> = entries.iter().filter_map(|e| e.mod_id).collect();
    let mut added: HashSet<i64> = HashSet::new();
    let mut reported: HashSet<(i64, String)> = HashSet::new();
    let (mut out, mut notes): (Vec<Entry>, Vec<Note>) = (Vec::new(), Vec::new());
    for entry in entries {
        for req in entry.mod_id.and_then(|id| reqs.get(&id)).into_iter().flatten().filter(|r| !r.dlc) {
            let id = req.mod_id;
            let name = if req.name.is_empty() { "a requirement" } else { &req.name };
            let mut report = |tag, text: String| if reported.insert((id, name.to_string())) { notes.push((tag, text)) };
            if req.external || id == 0 {
                let link = if req.url.is_empty() { String::new() } else { format!(" ({})", req.url) };
                report("warn", format!("{} needs {name}{link}, which is not on Nexus: get it by hand.", entry.name));
            } else if installed.contains(&id) || listed.contains(&id) || added.contains(&id) {
                continue;
            } else if is_optional(&req.notes) {
                report("info", format!("Optional for {}: {name} (mod {id}) — {}", entry.name, req.notes.trim()));
            } else if mode != "add" {
                report("warn", format!("{} requires {name} (mod {id}), which is not installed or listed.", entry.name));
            } else {
                added.insert(id);
                out.push(Entry { mod_id: Some(id), name: name.to_string(), section: entry.section.clone(),
                                 order: entry.order, ..Entry::default() });
                notes.push(("info", format!("Added {name} (mod {id}): required by {}.", entry.name)));
            }
        }
        out.push(entry.clone());
    }
    (out, notes)
}

/// `plan`, following requirements of requirements a few levels deep.
pub fn with_requirements(entries: Vec<Entry>, fetch: &mut dyn FnMut(&[i64]) -> HashMap<i64, Vec<Requirement>>,
                         installed: &HashSet<i64>, mode: &str) -> (Vec<Entry>, Vec<Note>) {
    let mut reqs: HashMap<i64, Vec<Requirement>> = HashMap::new();
    let mut asked: HashSet<i64> = HashSet::new();
    let (mut current, mut all) = (entries, Vec::<Note>::new());
    for _ in 0..3 {
        let mut missing: Vec<i64> = current.iter().filter_map(|e| e.mod_id).filter(|id| asked.insert(*id)).collect();
        missing.sort_unstable();
        if !missing.is_empty() {
            reqs.extend(fetch(&missing));
        }
        let (updated, notes) = plan(&current, &reqs, installed, mode);
        // Mods added on an earlier round are listed by now and said nothing of.
        for note in notes {
            if !all.contains(&note) {
                all.push(note);
            }
        }
        let settled = updated.len() == current.len();
        current = updated;
        if settled {
            break;
        }
    }
    (current, all)
}
