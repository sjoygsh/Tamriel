//! Ranks candidate Nexus mods for a list line, with a confidence in [0, 1].
//!
//! Heuristic by default (a weighted sum of features); a trained LightGBM model
//! scores the same features when one is present in the data folder.

use crate::config::Config;
use crate::ltr::Model;
use crate::nexus_api::{self, category, file_id, name_of};
use crate::{re, semantic, util};
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap};

// ----- string likeness -----------------------------------------------------------
/// Lowercased, without version and edition tags or punctuation.
pub fn normalize(s: &str) -> String {
    let s = s.to_lowercase();
    // Version tags go first, while their dots are still there.
    let s = re!(concat!(r"(?i)\b(sse|se|ae|ng|le|legendary|special edition|anniversary|",
        r"patch|fix|addon|update|reinstall.*|v?\d+(\.\d+)+|\d{4,})\b")).replace_all(&s, " ");
    join(re!(r"[\-_:.,()\[\]|/]+").replace_all(&s, " ").split_whitespace())
}

fn join<'a>(words: impl IntoIterator<Item = &'a str>) -> String {
    words.into_iter().collect::<Vec<_>>().join(" ")
}

/// Edit distance counting insertions and deletions only.
fn indel(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut row = vec![0usize; b.len() + 1];
    for x in &a {
        let mut diagonal = 0;
        for (j, y) in b.iter().enumerate() {
            let above = row[j + 1];
            row[j + 1] = if x == y { diagonal + 1 } else { above.max(row[j]) };
            diagonal = above;
        }
    }
    a.len() + b.len() - 2 * row[b.len()]
}

fn likeness(distance: usize, total: usize) -> f64 {
    if total == 0 { 1.0 } else { 1.0 - distance as f64 / total as f64 }
}

fn sorted_words(s: &str) -> String {
    let mut words: Vec<&str> = s.split_whitespace().collect();
    words.sort_unstable();
    join(words)
}

/// Likeness with word order ignored.
fn token_sort(a: &str, b: &str) -> f64 {
    let (a, b) = (sorted_words(a), sorted_words(b));
    likeness(indel(&a, &b), a.chars().count() + b.chars().count())
}

/// Likeness giving full credit when one side contains every word of the other.
fn token_set(a: &str, b: &str) -> f64 {
    let (a, b): (BTreeSet<&str>, BTreeSet<&str>) = (a.split_whitespace().collect(), b.split_whitespace().collect());
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let shared = join(a.intersection(&b).copied()).chars().count();
    let only_a = join(a.difference(&b).copied());
    let only_b = join(b.difference(&a).copied());
    if shared > 0 && (only_a.is_empty() || only_b.is_empty()) {
        return 1.0;
    }
    let gap = usize::from(shared > 0);
    let (len_a, len_b) = (only_a.chars().count(), only_b.chars().count());
    let (full_a, full_b) = (shared + gap + len_a, shared + gap + len_b);
    let mut best = likeness(indel(&only_a, &only_b), full_a + full_b);
    if shared > 0 {
        best = best.max(likeness(gap + len_a, shared + full_a)).max(likeness(gap + len_b, shared + full_b));
    }
    best
}

/// `token_set` alone is 1.0 for every title that merely contains the query
/// ("SkyUI" vs "SkyUI - Spanish"); `token_sort` restores the preference for the
/// title that says nothing more than the query.
fn string_sim(a: &str, b: &str) -> f64 {
    (0.7 * (token_set(a, b) * 100.0) + 0.3 * (token_sort(a, b) * 100.0)) / 100.0
}

/// The title feature on its own: enough to order search hits before any
/// metadata has been fetched for them.
pub fn title_similarity(query: &str, title: &str) -> f64 {
    string_sim(&normalize(query), &normalize(title))
}

/// Lowercased words only. Unlike `normalize`, keeps "patch", "fix" and "addon":
/// between the files of one mod those are the words that differ.
fn plain(s: &str) -> String {
    let s = s.replace('\'', "").to_lowercase();
    join(re!(r"[^\w\s]+|_+").replace_all(&s, " ").split_whitespace())
}

pub fn words(s: &str) -> Vec<String> {
    plain(s).split_whitespace().map(String::from).collect()
}

pub fn same_words(a: &str, b: &str) -> bool {
    let a = plain(a);
    !a.is_empty() && a == plain(b)
}

/// Word-for-word likeness, with no credit for one merely containing the other.
pub fn plain_similarity(a: &str, b: &str) -> f64 {
    token_sort(&plain(a), &plain(b))
}

/// The line is the mod's whole title, give or take what titles append to a
/// name: its own acronym ("Static Mesh Improvement Mod - SMIM") or "by <author>".
pub fn named_exactly(query: &str, meta: &Value) -> bool {
    let (line, title) = (words(query), words(name_of(meta)));
    if line.is_empty() || !title.starts_with(&line) {
        return false;
    }
    let rest = &title[line.len()..];
    let acronym: String = line.iter().filter_map(|w| w.chars().next()).collect();
    rest.is_empty() || *rest == [acronym]
        || (rest[0] == "by" && ["author", "uploaded_by"].iter().any(|k| rest[1..] == words(meta[*k].as_str().unwrap_or(""))))
}

// ----- features --------------------------------------------------------------------
/// In the order the ranking model was trained on.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Features {
    pub title_sim: f64,
    pub author: f64,
    pub downloads: f64,
    pub endorsement: f64,
    pub recency: f64,
    /// -1 for a hidden or removed mod.
    pub status: f64,
    pub semantic: f64,
}

impl Features {
    pub fn row(&self) -> [f64; 7] {
        [self.title_sim, self.author, self.downloads, self.endorsement, self.recency, self.status, self.semantic]
    }
    pub fn json(&self) -> Value {
        json!({"title_sim": self.title_sim, "author": self.author, "downloads": self.downloads,
               "endorsement": self.endorsement, "recency": self.recency, "status": self.status,
               "semantic": self.semantic})
    }
}

pub fn features(query: &str, meta: &Value, author: Option<&str>, semantic: f64) -> Features {
    let num = |key: &str| meta[key].as_f64().unwrap_or(0.0);
    let by = meta["author"].as_str().unwrap_or("").to_lowercase();
    let hint = author.unwrap_or("").trim().to_lowercase();
    let downloads = num("mod_downloads");
    let unique = if num("mod_unique_downloads") > 0.0 { num("mod_unique_downloads") } else { downloads };
    let updated = num("updated_timestamp");
    Features {
        title_sim: title_similarity(query, name_of(meta)),
        author: if hint.is_empty() || by.is_empty() { 0.0 } else if hint == by { 1.0 } else { string_sim(&hint, &by) },
        // Saturates around 10M downloads.
        downloads: if downloads <= 0.0 { 0.0 } else { ((downloads + 1.0).log10() / 7.0).min(1.0) },
        endorsement: if unique <= 0.0 { 0.0 } else { (num("endorsement_count") / unique * 50.0).min(1.0) },
        // Falls to 0 at eight years old.
        recency: if updated == 0.0 { 0.0 } else { (1.0 - (util::unix_time() - updated) / 86400.0 / (8.0 * 365.0)).max(0.0) },
        status: match meta["status"].as_str().unwrap_or("").to_lowercase().as_str() {
            "hidden" | "under_moderation" | "removed" | "wastebinned" => -1.0,
            _ => 0.0,
        },
        semantic,
    }
}

/// Evidence that is absent (no author hint, no language model) does not lower
/// every candidate's confidence.
fn heuristic(f: &Features, author: bool) -> f64 {
    let raw = f.title_sim * 3.0 + f.author * 1.5 + f.downloads * 0.8 + f.endorsement * 0.4 + f.recency * 0.3
        + f.status * 4.0 + f.semantic;
    let best = 3.0 + if author { 1.5 } else { 0.0 } + 0.8 + 0.4 + 0.3 + if f.semantic > 0.0 { 1.0 } else { 0.0 };
    (raw / best).clamp(0.0, 1.0)
}

fn model(cfg: &Config) -> Option<&'static Model> {
    static MODEL: std::sync::OnceLock<Option<Model>> = std::sync::OnceLock::new();
    if std::env::var("ND_DISABLE_LTR").is_ok_and(|v| v == "1") {
        return None;
    }
    MODEL.get_or_init(|| Model::parse(&util::read_text(&cfg.file("ltr.txt")).ok()?).ok()).as_ref()
}

// ----- scoring ---------------------------------------------------------------------
#[derive(Clone, Debug)]
pub struct Scored {
    pub mod_id: i64,
    pub meta: Value,
    pub score: f64,
    pub parts: Features,
}

/// Candidates best first.
pub fn rank(cfg: &Config, query: &str, metas: &[Value], author: Option<&str>) -> Vec<Scored> {
    let mut scored: Vec<Scored> = metas.iter().map(|meta| {
        let similar = semantic::similarity(cfg, query, name_of(meta), meta["summary"].as_str().unwrap_or(""));
        let parts = features(query, meta, author, similar);
        let score = match model(cfg).filter(|m| m.features == 6 || m.features == 7) {
            // Ranking models give unbounded relevance; squash it into [0, 1].
            Some(m) => 1.0 / (1.0 + (-m.predict(&parts.row())).exp()),
            None => heuristic(&parts, author.is_some_and(|a| !a.is_empty())),
        };
        Scored { mod_id: nexus_api::mod_id(meta), meta: meta.clone(), score, parts }
    }).collect();
    scored.sort_by(|a, b| b.score.total_cmp(&a.score));
    scored
}

/// Is the first candidate clearly the right pick?
pub fn is_confident(scored: &[Scored], auto: f64, ratio: f64) -> bool {
    let Some(top) = scored.first() else { return false };
    if top.parts.status < 0.0 || top.parts.title_sim < 0.5 || top.score < 0.55 {
        return false;
    }
    let Some(next) = scored.get(1) else { return true };
    if top.score >= auto {
        // Two candidates that both clear the bar are a tie, not a decision,
        // unless only the leader's title is exactly what was asked for.
        return top.score - next.score >= 0.03 || (top.parts.title_sim >= 0.999 && next.parts.title_sim < 0.999);
    }
    next.score > 0.0 && top.score / next.score >= ratio
}

// ----- files within a mod ------------------------------------------------------------
pub type FileScore = (f64, Value);

/// How well each file of a mod explains a list line.
pub struct FileRanks {
    /// How well the mod itself explains the line; a line means one particular
    /// file only when that file beats this.
    pub main: f64,
    /// Live files a line can single out, best first: optional and miscellaneous
    /// ones, and the main files too when the mod has several.
    pub extras: Vec<FileScore>,
    /// The same for archived files nothing replaced.
    pub retired: Vec<FileScore>,
}

/// A file may be named in full ("Patch - SMIM Improvement Mod") or as an
/// addition to its mod ("Parallax Mesh Patch"), and by any name an earlier
/// version of it had (`chain`). Names of discontinued files also count for the
/// mod: "Particle Patch for ENB" is what "Particle Patch" used to ship.
pub fn rank_files(line: &str, mod_name: &str, files: &[Value]) -> FileRanks {
    let (q, title) = (plain(line), plain(mod_name));
    let chain = |f: &Value| f["chain"].as_i64().unwrap_or_else(|| file_id(f));
    let score = |known: &[String]| known.iter()
        .map(|n| token_sort(&q, n).max(token_sort(&q, &format!("{title} {n}")))).fold(0.0, f64::max);

    let mut names: HashMap<i64, Vec<String>> = HashMap::new();
    for f in files {
        let known = names.entry(chain(f)).or_default();
        let name = plain(name_of(f));
        if !name.is_empty() && !known.contains(&name) {
            known.push(name);
        }
    }
    let live = nexus_api::live_files(files);
    let continued: Vec<i64> = live.iter().map(|f| chain(f)).collect();
    let mut main = token_sort(&q, &title);
    for (key, known) in &names {
        if !continued.contains(key) {
            main = known.iter().map(|n| token_sort(&q, n)).fold(main, f64::max);
        }
    }
    let several = live.iter().filter(|f| category(f) == "MAIN").count() > 1;
    let mut extras = Vec::new();
    for f in &live {
        let known = &names[&chain(f)];
        if known.is_empty() {
            continue;
        }
        if category(f) == "MAIN" && !several {
            main = known.iter().map(|n| token_sort(&q, n)).fold(main, f64::max);
        } else {
            extras.push((score(known), (*f).clone()));
        }
    }
    // One entry per retired name: its latest upload.
    let mut newest: Vec<(String, &Value)> = Vec::new();
    for f in files {
        let name = plain(name_of(f));
        if name.is_empty() || continued.contains(&chain(f)) || !nexus_api::is_retired(f) {
            continue;
        }
        match newest.iter_mut().find(|(n, _)| *n == name) {
            Some(slot) if file_id(f) >= file_id(slot.1) => slot.1 = f,
            Some(_) => {}
            None => newest.push((name, f)),
        }
    }
    let mut retired: Vec<FileScore> = newest.into_iter().map(|(n, f)| (score(&[n]), f.clone())).collect();
    let order = |a: &FileScore, b: &FileScore| b.0.total_cmp(&a.0).then(file_id(&b.1).cmp(&file_id(&a.1)));
    extras.sort_by(order);
    retired.sort_by(order);
    FileRanks { main, extras, retired }
}
