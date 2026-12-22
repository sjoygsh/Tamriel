//! Nexus Collections as list lines: each file of a revision becomes a
//! "Mod Name | link with file_id" line, pinning that exact file, under a section
//! header named after the collection.

use crate::config::Config;
use crate::requirements::Note;
use crate::{nexus_api, re, util, Res};
use serde_json::{json, Value};

const QUERY: &str = "query($slug: String!, $domain: String!, $rev: Int) {
  collectionRevision(slug: $slug, domainName: $domain, revision: $rev, viewAdultContent: true) {
    revisionNumber collection { name }
    modFiles { optional fileId file { name modId mod { name } } }
  }
}";

/// (game, slug, revision)
pub type Link = (String, String, Option<i64>);

pub fn parse_link(text: &str) -> Option<Link> {
    let m = re!(r"(?i)nexusmods\.com/(?:games/)?([\w-]+)/collections/([a-z0-9]+)(?:/revisions/(\d+))?").captures(text)?;
    Some((m[1].to_lowercase(), m[2].to_lowercase(), m.get(3).and_then(|r| r.as_str().parse().ok())))
}

pub fn fetch(cfg: &Config, (domain, slug, revision): &Link) -> Res<Value> {
    nexus_api::graphql(cfg, QUERY, json!({"slug": slug, "domain": domain, "rev": revision}))
        .map(|mut d| d["collectionRevision"].take()).filter(|r| !r.is_null())
        .ok_or_else(|| format!("Collection {slug} was not found (or is hidden)"))
}

fn lines_for(rev: &Value, domain: &str, optional: bool) -> Vec<String> {
    rev["modFiles"].as_array().into_iter().flatten().filter(|f| optional || f["optional"] != true).filter_map(|f| {
        let id = nexus_api::int(&f["file"]["modId"]);
        if id == 0 {
            return None;
        }
        let name = [&f["file"]["mod"]["name"], &f["file"]["name"]].iter().find_map(|n| n.as_str().filter(|n| !n.is_empty()))
            .map(|n| n.replace('|', "/")).unwrap_or_else(|| format!("Mod {id}"));
        Some(format!("{name} | https://www.nexusmods.com/{domain}/mods/{id}?tab=files&file_id={}", nexus_api::int(&f["fileId"])))
    }).collect()
}

/// Replace every collection link in a list with the collection's files.
pub fn expand_text(cfg: &Config, text: &str, optional: bool, get: &dyn Fn(&Link) -> Res<Value>) -> (String, Vec<Note>) {
    let (mut out, mut notes): (Vec<String>, Vec<Note>) = (Vec::new(), Vec::new());
    for line in util::lines(text) {
        let Some(link) = parse_link(line).filter(|_| !line.contains("/mods/")) else {
            out.push(line.into());
            continue;
        };
        let (domain, slug) = (&link.0, &link.1);
        if *domain != cfg.game_domain() {
            out.push(line.into());
            notes.push(("warn", format!("Collection {slug} is for {domain}, not {}; left as is.", cfg.game_domain())));
            continue;
        }
        match get(&link) {
            Ok(rev) => {
                let name = rev["collection"]["name"].as_str().filter(|n| !n.is_empty()).unwrap_or("Collection");
                let files = lines_for(&rev, domain, optional);
                let skipped = if optional { 0 } else {
                    rev["modFiles"].as_array().into_iter().flatten().filter(|f| f["optional"] == true).count()
                };
                let left = if skipped > 0 { format!(", {skipped} optional left out") } else { String::new() };
                notes.push(("info", format!("Collection {name} (revision {}): {} files{left}",
                                            nexus_api::int(&rev["revisionNumber"]), files.len())));
                out.push(format!("# --- {name} ---"));
                out.extend(files);
            }
            Err(e) => {
                out.push(line.into());
                notes.push(("fail", e));
            }
        }
    }
    (out.join("\n"), notes)
}
