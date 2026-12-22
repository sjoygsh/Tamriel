//! Collections, requirements, browser tabs, reports, Gemini, training data.
use crate::support::*;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use tamriel::nexus_api::Requirement;
use tamriel::parser::{self, Entry};
use tamriel::report::{self, Scrubber};
use tamriel::{collections, requirements, semantic, tabs, tiebreaker, training};

#[test]
fn a_collection_becomes_its_exact_files_under_its_own_header() {
    let link = |t: &str| collections::parse_link(t);
    assert_eq!(link("https://www.nexusmods.com/games/skyrimspecialedition/collections/rqhcxy"), Some(("skyrimspecialedition".into(), "rqhcxy".into(), None)));
    assert_eq!(link("nexusmods.com/skyrimspecialedition/collections/ABC123/revisions/7").unwrap().2, Some(7));
    assert_eq!(link("https://www.nexusmods.com/skyrimspecialedition/mods/12604"), None);
    let m = mo2();
    let rev = json!({"revisionNumber": 3, "collection": {"name": "The Great Cities"}, "modFiles": [
        {"optional": false, "fileId": 232153, "file": {"name": "Karthwasten Patch", "modId": 37471, "mod": {"name": "Great Town of Karthwasten"}}},
        {"optional": true, "fileId": 9, "file": {"name": "Extra", "modId": 5, "mod": {"name": "Optional | Thing"}}}]});
    let text = "SkyUI | 12604\nhttps://www.nexusmods.com/games/skyrimspecialedition/collections/rqhcxy\nLast line";
    let (out, notes) = collections::expand_text(&m.cfg, text, false, &|_| Ok(rev.clone()));
    assert_eq!(out.lines().collect::<Vec<_>>(), ["SkyUI | 12604", "# --- The Great Cities ---",
        "Great Town of Karthwasten | https://www.nexusmods.com/skyrimspecialedition/mods/37471?tab=files&file_id=232153", "Last line"]);
    assert_eq!(notes, [("info", "Collection The Great Cities (revision 3): 1 files, 1 optional left out".to_string())]);
    let pinned = parser::parse(&out).0.into_iter().find(|e| e.mod_id == Some(37471)).unwrap();
    assert_eq!((pinned.file_id, pinned.section.as_str()), (Some(232153), "The Great Cities"));
    let (full, _) = collections::expand_text(&m.cfg, text, true, &|_| Ok(rev.clone()));
    assert!(full.contains("Optional / Thing | https://www.nexusmods.com/skyrimspecialedition/mods/5?tab=files&file_id=9"));
    // Another game's, or a missing one, stays as it was.
    let (out, notes) = collections::expand_text(&m.cfg, "nexusmods.com/games/fallout4/collections/aa\nnexusmods.com/games/skyrimspecialedition/collections/zz",
                                                false, &|_| Err("not found".into()));
    assert!(out.lines().next().unwrap().ends_with("fallout4/collections/aa"));
    assert_eq!(notes.iter().map(|n| n.0).collect::<Vec<_>>(), ["warn", "fail"]);
}

// ----- requirements ---------------------------------------------------------------------------------
fn line(id: i64, name: &str, order: i64) -> Entry {
    Entry { mod_id: Some(id), name: name.into(), section: "Outfits".into(), order, ..Entry::default() }
}
fn needs(id: i64, name: &str, notes: &str) -> Requirement { Requirement { mod_id: id, name: name.into(), notes: notes.into(), ..Default::default() } }
fn listed() -> HashMap<i64, Vec<Requirement>> {
    [(156420, vec![needs(92989, "UBE 2.0", "For this Body"), needs(154912, "QH Verdant Phoenix Cloth 3BA", "Original outfit, you need it to work."),
                   needs(201, "BodySlide and Outfit Studio", "Dont forget to build armor in Bodyslide!")]),
     (153775, vec![needs(122633, "Heels Sound Volume", "Great combo to tweak sounds individually")]),
     (999, vec![Requirement { external: true, url: "https://www.loverslab.com/x".into(), ..needs(0, "SexLab Framework", "") }])].into()
}
fn ids(e: &[Entry]) -> Vec<i64> { e.iter().map(|e| e.mod_id.unwrap()).collect() }

#[test]
fn missing_requirements_are_queued_before_the_mod_in_its_section() {
    let have = HashSet::from([92989, 201]);
    let (out, notes) = requirements::plan(&[line(10, "Other", 1), line(156420, "Verdant UBE", 2)], &listed(), &have, "add");
    assert_eq!((ids(&out), out[1].section.as_str(), out[1].order), (vec![10, 154912, 156420], "Outfits", 2));
    assert_eq!(notes, [("info", "Added QH Verdant Phoenix Cloth 3BA (mod 154912): required by Verdant UBE.".to_string())]);
    let (out, notes) = requirements::plan(&[line(154912, "Base", 1), line(156420, "UBE", 2)], &listed(), &have, "add");
    assert!(ids(&out) == [154912, 156420] && notes.is_empty());
    let (out, notes) = requirements::plan(&[line(156420, "UBE", 1)], &listed(), &HashSet::new(), "warn");
    assert!(ids(&out) == [156420] && notes.len() == 3 && notes.iter().all(|n| n.0 == "warn"));
}

#[test]
fn optional_and_off_site_requirements_are_only_reported() {
    let (out, notes) = requirements::plan(&[line(153775, "Heels Sound", 1)], &listed(), &HashSet::new(), "add");
    assert!(ids(&out) == [153775] && notes[0].0 == "info" && notes[0].1.contains("Optional for Heels Sound"));
    let (out, notes) = requirements::plan(&[line(999, "A", 1), line(999, "A again", 2)], &listed(), &HashSet::new(), "add");
    assert_eq!((out.len(), notes), (2, vec![("warn", "A needs SexLab Framework (https://www.loverslab.com/x), which is not on Nexus: get it by hand.".to_string())]));
    for (text, optional) in [("Recommended for best results", true), ("only if you use the CBBE version", true),
                             ("Original outfit, you need it to work.", false), ("Hard requirement!", false)] {
        assert_eq!(requirements::is_optional(text), optional, "{text}");
    }
}

#[test]
fn requirements_of_requirements_are_followed() {
    let mut calls = Vec::new();
    let (out, _) = requirements::with_requirements(vec![line(1, "A", 1)], &mut |ids: &[i64]| {
        calls.push(ids.to_vec());
        ids.iter().map(|i| (*i, if *i < 3 { vec![needs(i + 1, "next", "")] } else { vec![] })).collect()
    }, &HashSet::new(), "add");
    assert_eq!((ids(&out), calls), (vec![3, 2, 1], vec![vec![1], vec![2], vec![3]]));
}

// ----- tabs ---------------------------------------------------------------------------------------------
#[test]
fn nexus_pages_open_in_browsers_become_list_lines() {
    let m = mo2();
    let session = |tabs: Value| {
        let raw = json!({"windows": [{"tabs": tabs}]}).to_string();
        [b"mozLz40\0".as_slice(), &lz4_flex::block::compress_prepend_size(raw.as_bytes())].concat()
    };
    m.write("Mozilla/Firefox/Profiles/abc.default-release/sessionstore-backups/recovery.jsonlz4", session(json!([
        {"index": 2, "entries": [{"url": "https://www.nexusmods.com/skyrimspecialedition/mods/1", "title": "old"},
                                 {"url": "https://www.nexusmods.com/skyrimspecialedition/mods/156420",
                                  "title": "QH Verdant UBE Conversion at Skyrim Special Edition Nexus - Mods and Community"}]},
        {"index": 1, "entries": [{"url": "https://example.com", "title": "x"}]}])));
    m.write("Mozilla/Firefox/Profiles/x.default/sessionstore.jsonlz4", // a closed Firefox
            session(json!([{"index": 1, "entries": [{"url": "https://www.nexusmods.com/skyrimspecialedition/mods/42", "title": "T"}]}])));
    let files = tabs::firefox_session_files(&m.root);
    assert_eq!(files.len(), 2);
    let mut rows: Vec<Value> = files.iter().flat_map(|f| {
        tabs::collect(&m.cfg, &tabs::firefox_tabs(&tabs::read_mozlz4(&std::fs::read(f).unwrap()).unwrap()))
    }).collect();
    rows.sort_by_key(|r| -r["mod_id"].as_i64().unwrap());
    assert_eq!(rows[0], json!({"mod_id": 156420, "file_id": null, "name": "QH Verdant UBE Conversion", "url": "https://www.nexusmods.com/skyrimspecialedition/mods/156420"}));
    assert!(rows.len() == 2 && rows[1]["mod_id"] == 42 && tabs::read_mozlz4(b"junk").is_err());

    m.write("Microsoft/Edge/User Data/Default/Sessions/Session_1", b"\x00\x10junk https://www.nexusmods.com/skyrimspecialedition/mods/100646?tab=files&file_id=425889\x00https://www.nexusmods.com/skyrim/mods/5\x00https://www.nexusmods.com/skyrimspecialedition/mods/100646\x00");
    let files = tabs::chromium_session_files(&m.root);
    let mut rows = tabs::collect(&m.cfg, &tabs::chromium_urls(&m.cfg, &std::fs::read(&files[0].1).unwrap()));
    assert_eq!(rows.iter().map(|r| (r["mod_id"].clone(), r["file_id"].clone())).collect::<Vec<_>>(), [(json!(100646), json!(425889)), (json!(100646), Value::Null)]);
    assert!(rows[0]["url"].as_str().unwrap().ends_with("/mods/100646?tab=files&file_id=425889"));
    rows[1]["name"] = "Kept".into();
    tabs::fill_names(&mut rows, &|_| vec![json!({"modId": "100646", "name": "Named"})]);
    assert_eq!((&rows[0]["name"], &rows[1]["name"]), (&json!("Named"), &json!("Kept")));
}

// ----- the report -----------------------------------------------------------------------------------------
#[test]
fn a_report_holds_nothing_personal() {
    let scrub = Scrubber { secrets: vec!["abcDEF123ghiJKL456mnoPQR789stuVWX000yz11".into()], users: vec!["JaneDoe".into()],
                           places: vec![(r"D:\Games\MO2\mods".into(), "<mods>"), (r"C:\Users\JaneDoe".into(), "<home>")] };
    let out = scrub.clean(r"Moved C:\Users\JaneDoe\AppData\x.zip to D:\Games\MO2\mods\SkyUI; key abcDEF123ghiJKL456mnoPQR789stuVWX000yz11 sent nxm://skyrimspecialedition/mods/1/files/2?key=q mail jane@example.com");
    assert!(!out.contains("JaneDoe") && !out.contains("Games") && !out.contains("key=q"));
    for kept in [r"<home>\AppData", r"<mods>\SkyUI", "<key>", "nxm://<link>", "<email>"] {
        assert!(out.contains(kept), "{kept}: {out}");
    }
    assert_eq!(scrub.clean("d:/games/mo2/MODS/x"), "<mods>/x");
    assert_eq!(scrub.clean(r"E:\JaneDoe\mods"), r"E:\<user>\mods");
    let name = "Unofficial_Skyrim_Special_Edition_Patch-266-4-3-2-1700000000.7z";
    assert_eq!(scrub.clean(name), name);
}

#[test]
fn a_report_reads_back_and_is_counted() {
    let results = json!({"done": [{"name": "SkyUI"}], "skipped": [], "failed": [
        {"name": "Foo Bar", "detail": "not found on Nexus", "stage": "search"}, {"name": "Baz", "detail": "the download did not complete", "stage": "download"}]});
    let setup = [("version", "1.0.1".to_string()), ("mo2", "2.5.2".into()), ("game", "".into()), ("browser", "edge".into())];
    let text = report::build(&Scrubber::default(), &setup, &results, &[("fail".into(), "Failed: Baz".into())], 3);
    assert!(text.contains("results: 1 done, 2 failed, 0 skipped") && text.contains("- [search] Foo Bar — not found on Nexus"));
    let body = format!("### Failed at\n\ndownload\n\n### Tamriel report\n\n```text\n{text}\n```");
    let read = report::parse(&body);
    assert_eq!((read.get("mo2"), read.get("browser"), read.get("list")), ("2.5.2", "edge", "3 line(s)"));
    assert_eq!(read.failures[1], ("download".into(), "Baz".into(), "the download did not complete".into()));
    let counts = report::tally([body.as_str(), "### Failed at\n\nsearch (a mod was not found)\n"].into_iter());
    assert_eq!(counts[0].1, [("download".to_string(), 1), ("search".to_string(), 1)]);
    assert!(counts[3].1.contains(&("Baz".to_string(), 1)) && counts[5].1.is_empty() && counts[6].1 == [("edge".to_string(), 1)]);
}

// ----- Gemini, the language model, training -----------------------------------------------------------------
#[test]
fn gemini_may_only_pick_from_what_it_was_shown() {
    let answer = |text: &str| tiebreaker::read_answer(&json!({"candidates": [{"content": {"parts": [{"text": text}]}}]}), &[42, 7]);
    assert_eq!(answer(r#"{"mod_id": 42, "reason": "best match"}"#), Some((42, "best match".into())));
    for bad in [r#"{"mod_id": 999, "reason": "x"}"#, r#"{"mod_id": null}"#, "this is not json{{{"] {
        assert_eq!(answer(bad), None);
    }
    assert_eq!(tiebreaker::read_answer(&json!({}), &[42]), None);
    assert_eq!(tiebreaker::disambiguate(&mo2().cfg, "q", &[]), None);
}

#[test]
fn without_a_prepared_model_meaning_counts_for_nothing() {
    let m = mo2();
    assert_eq!(semantic::similarity(&m.cfg, "query", "title", ""), 0.0);
    assert_eq!(semantic::status(&m.cfg)["available"], false);
}

#[test]
fn wabbajack_lists_give_only_whole_nexus_pairs() {
    let list = json!({"Archives": [
        {"Name": "SkyUI_5_2_SE.7z", "State": {"$type": "NexusDownloader, Wabbajack.Lib", "ModID": 12604, "FileID": 35407}},
        {"Name": "something.7z", "State": {"$type": "GoogleDriveDownloader", "Id": "abc"}},
        {"Name": "broken.7z", "State": {"$type": "NexusDownloader", "ModID": 1}}]});
    assert_eq!(training::wabbajack_pairs(&list, "wabbajack:t"), [json!({"name": "SkyUI_5_2_SE.7z", "mod_id": 12604, "file_id": 35407, "source": "wabbajack:t"})]);
}

#[test]
fn the_apps_log_becomes_lightgbm_files() {
    let row = |q: &str, chosen: i64, slate: Value, kind: &str| json!({"query": q, "chosen_mod_id": chosen, "candidates": slate, "kind": kind});
    let log = [row("Immersive Citizens", 8261, json!([111, 8261, 222]), "confirmed"), row("Immersive Citizens", 8261, json!([8261, 111, 222]), "confirmed"),
               row("SkyUI", 12604, json!([12604, 111]), "auto"), row("Bad", 99, json!([1, 2]), "confirmed"), row("Solo", 7, json!([7]), "confirmed")];
    assert_eq!(training::from_log(&log, &["confirmed"]).len(), 1);
    let rows = training::from_log(&log, &["confirmed", "auto"]);
    assert_eq!(rows.len(), 2);
    let site = Site { names: vec![(8261, "Immersive Citizens AI Overhaul"), (111, "Random"), (222, "Other"), (12604, "SkyUI")], ..Site::default() };
    let m = mo2();
    let stats = training::featurize(&site, &rows, &m.root.join("ds")).unwrap();
    assert_eq!((&stats["queries"], &stats["rows"]), (&json!(2), &json!(5)));
    let train = m.lines("ds.train");
    assert_eq!(train[0].split('\t').count(), 8);
    assert_eq!(train[1..].iter().filter(|l| l.starts_with('1')).count(), 1);
    assert_eq!((m.read("ds.train.query"), m.read("ds.valid.query")), ("3\n".into(), "2\n".into()));
    assert!(m.read("ds.conf").contains("objective = lambdarank"));
    assert!(training::featurize(&site, &rows[..1], &m.root.join("ds")).is_err());
}
