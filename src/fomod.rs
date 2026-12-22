//! Answers a FOMOD installer's questions without its wizard.
//!
//! `plan` reads ModuleConfig.xml and decides every group: options the installer
//! itself marks Required or Recommended (including the ones it recommends because
//! a file of another mod is present), steered by the user's preferred terms.
//! Scripted installers are not handled here.

use crate::{re, util, Res};
use roxmltree::Node;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub source: String,
    pub destination: String,
    pub is_folder: bool,
    pub priority: i64,
}

#[derive(Debug)]
pub struct Plan {
    pub name: String,
    /// [{name, groups: [{name, type, options: [{name, type, selected}]}]}]
    pub steps: Value,
    /// What to lay out, lowest priority first.
    pub files: Vec<Item>,
}

fn child<'a, 'i>(node: Option<Node<'a, 'i>>, name: &str) -> Option<Node<'a, 'i>> {
    node?.children().find(|c| c.is_element() && c.tag_name().name() == name)
}

fn children<'a, 'i>(node: Option<Node<'a, 'i>>, name: &'static str) -> impl Iterator<Item = Node<'a, 'i>> {
    node.into_iter().flat_map(|n| n.children()).filter(move |c| c.is_element() && c.tag_name().name() == name)
}

fn attr<'a>(node: Node<'a, '_>, name: &str) -> &'a str {
    node.attribute(name).unwrap_or("")
}

/// Lowercased words between spaces, so `contains` matches whole words only.
fn words(text: &str) -> String {
    let text = text.to_lowercase();
    let found: Vec<&str> = re!("[a-z0-9]+").find_iter(&text).map(|m| m.as_str()).collect();
    format!(" {} ", found.join(" "))
}

struct Term { exact: bool, words: String }

impl Term {
    fn matches(&self, option: &Choice) -> bool {
        if self.exact { self.words == option.exact } else { option.path.contains(&self.words) }
    }
}

/// (wanted, unwanted) from "NAT 3, =Vanilla, !Vivid Weathers".
///
/// A term matches an option whose "step / group / option" contains its words;
/// "=term" only an option named exactly that, "!term" keeps options unchosen.
fn terms(prefer: &str) -> (Vec<Term>, Vec<Term>) {
    let (mut wanted, mut unwanted) = (Vec::new(), Vec::new());
    for term in prefer.split([',', ';', '\n']).map(str::trim) {
        let found = words(term);
        if found.trim().is_empty() {
            continue;
        }
        let exact = term.trim_start_matches('!').starts_with('=');
        (if term.starts_with('!') { &mut unwanted } else { &mut wanted }).push(Term { exact, words: found });
    }
    (wanted, unwanted)
}

type Active<'a> = &'a dyn Fn(&str) -> bool;

fn holds(node: Option<Node>, flags: &HashMap<String, String>, active: Active) -> bool {
    let Some(node) = node else { return true };
    let results: Vec<bool> = node.children().filter(|c| c.is_element()).filter_map(|c| match c.tag_name().name() {
        "fileDependency" => {
            let present = active(attr(c, "file"));
            Some(match c.attribute("state").unwrap_or("Active") {
                "Active" => present,
                "Missing" => !present,
                _ => false,
            })
        }
        "flagDependency" => Some(flags.get(attr(c, "flag")).map(String::as_str).unwrap_or("") == attr(c, "value")),
        "dependencies" => Some(holds(Some(c), flags, active)),
        _ => None,
    }).collect();
    results.is_empty() || if attr(node, "operator") == "Or" { results.contains(&true) } else { !results.contains(&false) }
}

fn option_type(plugin: Node, flags: &HashMap<String, String>, active: Active) -> String {
    let descriptor = child(Some(plugin), "typeDescriptor");
    let dependent = child(descriptor, "dependencyType");
    let stated = child(descriptor, "type").or_else(|| {
        let mut patterns = children(child(dependent, "patterns"), "pattern");
        match patterns.find(|p| holds(child(Some(*p), "dependencies"), flags, active)) {
            Some(pattern) => child(Some(pattern), "type"),
            None => child(dependent, "defaultType"),
        }
    });
    stated.and_then(|t| t.attribute("name")).unwrap_or("Optional").to_string()
}

/// The entries of a <files>-like element.
fn files(node: Option<Node>) -> Vec<Item> {
    let tidy = |s: &str| s.replace('\\', "/").trim_matches('/').to_string();
    node.into_iter().flat_map(|n| n.children())
        .filter(|c| c.is_element() && matches!(c.tag_name().name(), "file" | "folder")).map(|c| {
            let source = tidy(attr(c, "source"));
            Item {
                destination: c.attribute("destination").map(tidy).unwrap_or_else(|| source.clone()), source,
                is_folder: c.tag_name().name() == "folder",
                priority: attr(c, "priority").trim().parse().unwrap_or(0),
            }
        }).collect()
}

struct Choice<'a, 'i> {
    node: Node<'a, 'i>,
    kind: String,
    path: String,
    exact: String,
}

/// Which options of one group are selected, by the group's own rule.
fn choose(kind: &str, options: &[Choice], wanted: &[Term], unwanted: &[Term]) -> Vec<usize> {
    let all: Vec<usize> = (0..options.len()).collect();
    let pick = |test: &dyn Fn(&Choice) -> bool| -> Vec<usize> { all.iter().copied().filter(|i| test(&options[*i])).collect() };
    let rank = |o: &Choice| wanted.iter().position(|t| t.matches(o));
    let usable = |o: &Choice| o.kind != "NotUsable";
    let fine = |o: &Choice| usable(o) && !unwanted.iter().any(|t| t.matches(o));
    let mut liked = pick(&|o| fine(o) && rank(o).is_some());
    liked.sort_by_key(|i| rank(&options[*i]));
    let suggested = pick(&|o| fine(o) && o.kind == "Recommended");
    let required = pick(&|o| o.kind == "Required");
    let mut acceptable = pick(&fine);
    if acceptable.is_empty() {
        acceptable = pick(&usable);
    }
    acceptable.truncate(1);
    match kind {
        "SelectAll" => all,
        "SelectExactlyOne" | "SelectAtMostOne" => {
            let first = required.first().or(liked.first()).or(suggested.first());
            match first {
                Some(i) => vec![*i],
                None if kind == "SelectExactlyOne" => acceptable,
                None => vec![],
            }
        }
        _ => {
            let chosen = [required, liked, suggested].concat();
            if chosen.is_empty() && kind == "SelectAtLeastOne" { acceptable } else { chosen }
        }
    }
}

/// `active(path)` says whether a Data-relative file of another mod is present.
pub fn plan(xml: &[u8], active: Active, prefer: &str) -> Res<Plan> {
    util::with_xml(&util::decode_xml(xml), |root| plan_root(Some(root), active, prefer))
        .ok_or_else(|| "The FOMOD installer file could not be read".to_string())
}

fn plan_root(root: Option<Node>, active: Active, prefer: &str) -> Plan {
    let (wanted, unwanted) = terms(prefer);
    let mut flags = HashMap::new();
    let mut laid = files(child(root, "requiredInstallFiles"));
    let mut steps = Vec::new();
    for step in children(child(root, "installSteps"), "installStep") {
        if !holds(child(Some(step), "visible"), &flags, active) {
            continue;
        }
        let mut groups = Vec::new();
        for group in children(child(Some(step), "optionalFileGroups"), "group") {
            let kind = group.attribute("type").unwrap_or("SelectAny");
            let options: Vec<Choice> = children(child(Some(group), "plugins"), "plugin").map(|plugin| Choice {
                node: plugin, kind: option_type(plugin, &flags, active), exact: words(attr(plugin, "name")),
                path: words(&format!("{} / {} / {}", attr(step, "name"), attr(group, "name"), attr(plugin, "name"))),
            }).collect();
            let chosen = choose(kind, &options, &wanted, &unwanted);
            let mut shown = Vec::new();
            for (i, option) in options.iter().enumerate() {
                let selected = chosen.contains(&i);
                if selected {
                    laid.extend(files(child(Some(option.node), "files")));
                    for flag in children(child(Some(option.node), "conditionFlags"), "flag") {
                        flags.insert(attr(flag, "name").to_string(), flag.text().unwrap_or("").trim().to_string());
                    }
                }
                shown.push(json!({"name": attr(option.node, "name"), "type": option.kind, "selected": selected}));
            }
            groups.push(json!({"name": attr(group, "name"), "type": kind, "options": shown}));
        }
        steps.push(json!({"name": attr(step, "name"), "groups": groups}));
    }
    for pattern in children(child(child(root, "conditionalFileInstalls"), "patterns"), "pattern") {
        if holds(child(Some(pattern), "dependencies"), &flags, active) {
            laid.extend(files(child(Some(pattern), "files")));
        }
    }
    laid.sort_by_key(|f| f.priority);
    let name = child(root, "moduleName").and_then(|n| n.text()).unwrap_or("").trim().to_string();
    Plan { name, steps: Value::Array(steps), files: laid }
}

impl Plan {
    /// The selected options as "Group: Option" lines, for display.
    pub fn chosen(&self) -> Vec<String> {
        let list = |v: &Value| v.as_array().cloned().unwrap_or_default();
        let mut out = Vec::new();
        for group in list(&self.steps).iter().flat_map(|s| list(&s["groups"])) {
            for option in list(&group["options"]).iter().filter(|o| o["selected"] == true) {
                out.push(format!("{}: {}", group["name"].as_str().unwrap_or(""), option["name"].as_str().unwrap_or("")));
            }
        }
        out
    }

    /// Copy the planned files from the extracted archive into `target`; returns
    /// how many entries were found.
    pub fn lay_out(&self, base: &Path, target: &Path) -> Res<usize> {
        std::fs::create_dir_all(target).map_err(util::err)?;
        let mut count = 0;
        for item in &self.files {
            // Installers routinely list files they do not ship.
            let Some(found) = find(base, &item.source)?.filter(|f| f.is_dir() == item.is_folder) else { continue };
            let mut parts: Vec<String> = item.destination.split('/').filter(|p| !p.is_empty()).map(String::from).collect();
            if parts.iter().any(|p| p == "." || p == ".." || p.contains(':')) {
                return Err("The FOMOD installer writes outside the mod folder".into());
            }
            if !item.is_folder && parts.is_empty() {
                parts.push(util::file_name(&found)); // no destination name: it keeps its own
            }
            let place = parts.iter().fold(target.to_path_buf(), |at, part| {
                util::find_child(&at, part).unwrap_or_else(|| at.join(part))
            });
            merge(&found, &place)?;
            count += 1;
        }
        Ok(count)
    }
}

/// `relative` under `base`, matching each part without regard to case.
pub fn find(base: &Path, relative: &str) -> Res<Option<PathBuf>> {
    let mut current = base.to_path_buf();
    for part in relative.split('/').filter(|p| !p.is_empty()) {
        if part == "." || part == ".." || part.contains(':') {
            return Err("The FOMOD installer points outside its archive".into());
        }
        match util::find_child(&current, part) {
            Some(next) => current = next,
            None => return Ok(None),
        }
    }
    Ok(Some(current))
}

fn merge(source: &Path, target: &Path) -> Res<()> {
    if source.is_dir() {
        std::fs::create_dir_all(target).map_err(util::err)?;
        for child in util::dir(source) {
            let name = util::file_name(&child);
            merge(&child, &util::find_child(target, &name).unwrap_or_else(|| target.join(&name)))?;
        }
        return Ok(());
    }
    if target.is_dir() {
        return Err("The FOMOD installer puts a file where a folder is".into());
    }
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).map_err(util::err)?;
    }
    std::fs::copy(source, target).map(|_| ()).map_err(util::err)
}
