//! The "Copy report" text: one run's setup, failures and recent activity.
//!
//! Built for pasting into a GitHub issue, so it has fixed field names (`parse`
//! reads them back) and is scrubbed of what identifies the user. Nothing is ever
//! sent by Tamriel itself; the user copies the text.

use crate::config::{self, Config};
use crate::{re, skse, skyrim, util};
use serde_json::Value;

const FIELDS: [&str; 7] = ["version", "windows", "mo2", "game", "browser", "list", "results"];

/// What identifies the user or their accounts.
#[derive(Default)]
pub struct Scrubber {
    pub secrets: Vec<String>,
    /// (folder, placeholder)
    pub places: Vec<(String, &'static str)>,
    pub users: Vec<String>,
}

impl Scrubber {
    pub fn of(cfg: &Config) -> Scrubber {
        let home = config::home();
        let env = |name| std::env::var(name).unwrap_or_default();
        Scrubber {
            secrets: vec![cfg.api_key(), cfg.text("gemini_api_key"), env("GEMINI_API_KEY"), env("GOOGLE_API_KEY")],
            places: vec![(home.to_string_lossy().into_owned(), "<home>"), (cfg.text("mods_dir"), "<mods>"),
                         (cfg.text("downloads_dir"), "<downloads>"),
                         (cfg.profile().to_string_lossy().into_owned(), "<profile>")],
            users: vec![env("USERNAME"), env("USER"), util::file_name(&home)],
        }
    }

    pub fn clean(&self, text: &str) -> String {
        let replace = |text: String, pattern: &str, with: &str| {
            fancy_regex::Regex::new(pattern).unwrap().replace_all(&text, fancy_regex::NoExpand(with)).into_owned()
        };
        let mut text = text.to_string();
        for secret in self.secrets.iter().filter(|s| s.len() >= 8) {
            text = text.replace(secret.as_str(), "<key>");
        }
        let mut places: Vec<_> = self.places.iter().filter(|(folder, _)| folder.len() > 3).collect();
        places.sort_by_key(|(folder, _)| std::cmp::Reverse(folder.len())); // the innermost folder names itself
        for (folder, name) in places {
            let parts: Vec<String> = re!(r"[\\/]+").split(folder.trim_end_matches(['\\', '/']))
                .map(|p| fancy_regex::escape(p).into_owned()).collect();
            text = replace(text, &format!("(?i){}", parts.join(r"[\\/]+")), name);
        }
        for user in self.users.iter().filter(|u| u.chars().count() >= 2) {
            text = replace(text, &format!(r"(?i)(?<=[\\/]){}(?=[\\/]|\b)", fancy_regex::escape(user)), "<user>");
        }
        text = replace(text, r"(?i)nxm://\S+", "nxm://<link>");
        text = replace(text, r"[\w.+-]+@[\w-]+\.[\w.-]+", "<email>");
        // Long base64 runs with a digit. Not "_" or "-", so long mod file names survive.
        replace(text, r"(?<![\w/])(?=[A-Za-z0-9+/=]*\d)[A-Za-z0-9+/=]{40,}", "<token>")
    }
}

/// The user's setup, as far as Tamriel can tell: (field, value) pairs.
pub fn setup(cfg: &Config) -> Vec<(&'static str, String)> {
    let windows = if cfg!(windows) {
        util::run("cmd", &["/c".into(), "ver".into()], 10).map(|o| o.text().trim().to_string()).unwrap_or_default()
    } else {
        std::env::consts::OS.to_string()
    };
    vec![("version", crate::VERSION.into()), ("windows", windows),
         ("mo2", skse::file_version(&cfg.instance().join("ModOrganizer.exe"))),
         ("game", skyrim::game_dir(cfg).map(|d| skse::file_version(&d.join("SkyrimSE.exe"))).unwrap_or_default()),
         ("browser", cfg.text("browser"))]
}

/// `results` is the UI's {done, failed, skipped}; `log` holds (tag, message).
pub fn build(scrub: &Scrubber, setup: &[(&str, String)], results: &Value, log: &[(String, String)], listed: usize) -> String {
    const TAIL: usize = 60;
    let rows = |key: &str| results[key].as_array().cloned().unwrap_or_default();
    let mut out = vec!["Tamriel report".to_string()];
    for (field, value) in setup {
        out.push(format!("{field}: {}", if value.is_empty() { "?".into() } else { scrub.clean(value) }));
    }
    out.push(format!("list: {listed} line(s)"));
    out.push(format!("results: {} done, {} failed, {} skipped\n\nfailed:", rows("done").len(), rows("failed").len(), rows("skipped").len()));
    for row in rows("failed") {
        let text = |key: &str| row[key].as_str().unwrap_or("").to_string();
        let stage = Some(text("stage")).filter(|s| !s.is_empty()).unwrap_or_else(|| "other".into());
        out.push(format!("- [{stage}] {} — {}", scrub.clean(&text("name")), scrub.clean(&text("detail"))));
    }
    if rows("failed").is_empty() {
        out.push("- none".into());
    }
    let errors: Vec<&String> = log.iter().filter(|(tag, _)| tag == "fail").map(|(_, m)| m).collect();
    if !errors.is_empty() {
        out.push("\nerrors:".into());
        out.extend(errors[errors.len().saturating_sub(20)..].iter().map(|m| format!("- {}", scrub.clean(m))));
    }
    let recent = &log[log.len().saturating_sub(TAIL)..];
    out.push(format!("\nrecent activity (last {} lines):", recent.len()));
    out.extend(recent.iter().map(|(tag, m)| format!("{tag:4} {}", scrub.clean(m))));
    out.join("\n")
}

#[derive(Debug, Default, PartialEq)]
pub struct Parsed {
    pub fields: Vec<(String, String)>,
    /// (stage, name, reason)
    pub failures: Vec<(String, String, String)>,
}

impl Parsed {
    pub fn get(&self, field: &str) -> &str {
        self.fields.iter().find(|(k, _)| k == field).map(|(_, v)| v.as_str()).unwrap_or("")
    }
}

/// Read a report (or an issue body holding one) back.
pub fn parse(text: &str) -> Parsed {
    let mut out = Parsed::default();
    let mut section = "";
    for line in util::lines(text).into_iter().map(str::trim) {
        if line == "failed:" || line == "errors:" || line.starts_with("recent activity") {
            section = if line == "failed:" { "failed" } else { "log" };
        } else if section == "failed" {
            if let Some(m) = re!(r"^- \[([a-z]+)\] (.*?) — (.*)$").captures(line) {
                out.failures.push((m[1].into(), m[2].into(), m[3].into()));
            } else if line.is_empty() {
                section = "";
            }
        } else if let Some((key, value)) = line.split_once(": ").filter(|_| section.is_empty()) {
            if FIELDS.contains(&key) && out.get(key).is_empty() {
                out.fields.push((key.into(), value.into()));
            }
        }
    }
    out
}

/// Counts over issue bodies, most frequent first, by what they count.
pub fn tally<'a>(bodies: impl Iterator<Item = &'a str>) -> Vec<(&'static str, Vec<(String, usize)>)> {
    const TITLES: [&str; 8] = ["Issues by 'Failed at'", "Failed mods by stage (from reports)", "Top failure reasons",
                               "Mods failing most", "MO2 versions", "Game versions", "Browser setting", "Tamriel versions"];
    let mut counts: Vec<Vec<(String, usize)>> = vec![vec![]; TITLES.len()];
    let mut add = |at: usize, value: &str| match counts[at].iter_mut().find(|(v, _)| v == value) {
        Some(slot) => slot.1 += 1,
        None => counts[at].push((value.into(), 1)),
    };
    for body in bodies {
        if let Some(m) = re!(r"(?mi)^###\s*Failed at\s*\n+\s*(\w+)").captures(body) {
            add(0, &m[1].to_lowercase());
        }
        let report = parse(body);
        for (stage, name, reason) in &report.failures {
            add(1, stage);
            add(2, &format!("{stage}: {reason}"));
            add(3, name);
        }
        for (i, field) in ["mo2", "game", "browser", "version"].iter().enumerate() {
            if !matches!(report.get(field), "" | "?") {
                add(4 + i, report.get(field));
            }
        }
    }
    counts.iter_mut().for_each(|c| c.sort_by_key(|(_, n)| std::cmp::Reverse(*n)));
    TITLES.into_iter().zip(counts).collect()
}
