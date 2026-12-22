//! The installer and the developer tools on the command line.

use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::ExitCode;
use tamriel::cdp::Browser;
use tamriel::config::Config;
use tamriel::installer::{self, Options};
use tamriel::nexus_api::Nexus;
use tamriel::{browser, report, semantic, training, util, Res};

const HELP: &str = "tamriel-cli <command> [options]

Installer (existing mods are never overwritten):
  install [--archive NAME | --mod-id ID] [--enable] [--dry-run] [--fomod-only]
      Without --archive or --mod-id, or with --dry-run, only lists the archives
      in Downloads. FOMOD installers are listed but left to the app.

Developer tools:
  semantic prepare|status              the local language model
  issue-stats [--repo OWNER/NAME]      where Tamriel fails most, from GitHub issues
  wabbajack --out PAIRS [--limit N] [--max-size-gb N]
  collections --out PAIRS LINK...      known (name, mod) pairs for training
  harvest --pairs PAIRS --out CANDIDATES [--top N]
      Search for each pair; needs Edge or Chrome open on its debug port.
  from-log --out CANDIDATES [--kinds confirmed,gemini,auto]
  featurize --candidates CANDIDATES --out PREFIX
      Writes LightGBM files; then: lightgbm config=PREFIX.conf, and copy
      PREFIX.ltr.txt to the data folder as ltr.txt.
";

/// `--name value` and `--switch` arguments; the rest stay in order.
struct Args { named: HashMap<String, String>, rest: Vec<String> }

impl Args {
    fn read(mut args: impl Iterator<Item = String>) -> Res<Args> {
        const SWITCHES: [&str; 3] = ["enable", "dry-run", "fomod-only"];
        let mut out = Args { named: HashMap::new(), rest: vec![] };
        while let Some(arg) = args.next() {
            match arg.strip_prefix("--") {
                Some(name) if SWITCHES.contains(&name) => { out.named.insert(name.into(), String::new()); }
                Some(name) => { out.named.insert(name.into(), args.next().ok_or(format!("--{name} needs a value"))?); }
                None => out.rest.push(arg),
            }
        }
        Ok(out)
    }
    fn has(&self, name: &str) -> bool { self.named.contains_key(name) }
    fn path(&self, name: &str) -> Res<PathBuf> { self.named.get(name).map(PathBuf::from).ok_or(format!("--{name} is needed")) }
    fn number(&self, name: &str, default: f64) -> Res<f64> {
        self.named.get(name).map_or(Ok(default), |v| v.parse().map_err(|_| format!("--{name} must be a number")))
    }
}

fn install(cfg: &Config, args: &Args) -> Res<bool> {
    let id = args.number("mod-id", 0.0)? as i64;
    let mut rows = match args.named.get("archive") {
        Some(name) => vec![installer::inspect_archive(cfg, name)?.json()],
        None => installer::preview(cfg),
    };
    rows.retain(|r| (id == 0 || r["mod_id"] == id) && (!args.has("fomod-only") || r["status"].as_str().unwrap_or("").contains("FOMOD")));
    let act = (args.has("archive") || id != 0) && !args.has("dry-run") && !args.has("fomod-only");
    let mut good = true;
    for mut row in rows {
        if act && row["status"] == "ready" {
            let name = row["archive"].as_str().unwrap_or("").to_string();
            match installer::install(cfg, &name, Options { enabled: args.has("enable"), ..Options::default() }) {
                Ok(done) => row = done,
                Err(e) => row["status"] = format!("error: {e}").into(),
            }
        }
        good &= !row["status"].as_str().unwrap_or("").starts_with("error:");
        println!("{row}");
    }
    Ok(good)
}

/// Counts by stage, failure reason, mod and setup over every bug issue.
fn issue_stats(repo: &str) -> Res<()> {
    let args = ["issue", "list", "--repo", repo, "--label", "bug", "--state", "all", "--limit", "1000", "--json", "body"];
    let out = util::run("gh", &args.map(String::from), 60)?;
    if !out.ok {
        return Err("gh could not list the issues".into());
    }
    let issues: Vec<Value> = serde_json::from_slice(&out.stdout).map_err(util::err)?;
    println!("{} bug issue(s) in {repo}", issues.len());
    for (title, counts) in report::tally(issues.iter().map(|i| i["body"].as_str().unwrap_or(""))) {
        if !counts.is_empty() {
            println!("\n{title}:");
            counts.iter().take(15).for_each(|(value, n)| println!("  {n:4}  {value}"));
        }
    }
    Ok(())
}

fn run() -> Res<bool> {
    let mut words = std::env::args().skip(1);
    let command = words.next().unwrap_or_default();
    let args = Args::read(words)?;
    let cfg = Config::open();
    let count = |n: usize| println!("{n} new row(s)");
    match command.as_str() {
        "install" => return install(&cfg, &args),
        "semantic" => {
            if args.rest.first().is_some_and(|a| a == "prepare") {
                semantic::prepare(&cfg)?;
            }
            println!("{:#}", semantic::status(&cfg));
        }
        "issue-stats" => issue_stats(args.named.get("repo").map_or("sjoygsh/Tamriel", String::as_str))?,
        "wabbajack" => count(training::scrape_wabbajack(
            &cfg, &args.path("out")?, args.number("limit", f64::MAX)? as usize, args.number("max-size-gb", f64::MAX)?)?),
        "collections" => count(training::collection_pairs(&cfg, &args.rest, &args.path("out")?)?),
        "harvest" => {
            let session = Browser::connect(browser::Kind::Edge.port(&cfg))?;
            let page = session.attach(&session.new_page()?)?;
            count(training::harvest(&cfg, &page, &util::RealClock::new(), &args.path("pairs")?, &args.path("out")?,
                                    args.number("top", 8.0)? as usize)?);
        }
        "from-log" => {
            let kinds = args.named.get("kinds").map_or("confirmed,gemini,auto", String::as_str);
            let rows = training::from_log(&training::rows(&cfg.training_log()), &kinds.split(',').map(str::trim).collect::<Vec<_>>());
            let text: String = rows.iter().map(|r| format!("{r}\n")).collect();
            std::fs::write(args.path("out")?, text).map_err(util::err)?;
            count(rows.len());
        }
        "featurize" => {
            let nexus = Nexus(std::sync::Arc::new(Config::open()));
            println!("{:#}", training::featurize(&nexus, &training::rows(&args.path("candidates")?), &args.path("out")?)?);
        }
        _ => print!("{HELP}"),
    }
    Ok(true)
}

fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
