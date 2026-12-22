//! Resolving list lines that no mod title matches word for word, against a small
//! made-up Nexus. Its search has the real one's defining property: a title is a
//! hit only if it contains every word.
use crate::support::*;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use tamriel::api::Api;
use tamriel::parser::{self, Entry};
use tamriel::persistence;

const TITLES: [(i64, &str); 21] = [
    (65720, "Particle Patch"), (95203, "Particle Patch for ENB (PTBR)"), (66495, "Particle Patch for ENB - Simplified Chinese"),
    (108407, "Dagger Display Patch For Particle Patch For ENB"), (76417, "Dark Elf Lantern ENB Light - Particle Patch for ENB - Patch"),
    (36198, "Less Distracting Blowing Snow Effects for ENB Particle Patch"), (32117, "Assorted mesh fixes"),
    (62900, "Cities of the North - Assorted Mesh Fixes Patch"), (117921, "Static Mesh Improvement Mod - SMIM - Complex Parallax Addon"),
    (659, "Static Mesh Improvement Mod - SMIM"), (55543, "Static Mesh Improvement Mod Improvement Mod"),
    (69150, "A collection of mesh patches by Andrias Bartlett"), (45597, "Mesh Patch for Various Mods"), (12604, "SkyUI"),
    (95983, "SkyUI - Spanish"), (85055, "Little Things"), (67880, "LITTLE THINGS by someone"), (45999, "Diziet's Little Things"),
    (500, "Sanguine - Enhanced Blood Retexture"), (501, "Enhanced Blood Textures"), (502, "SC - Cubemaps"),
];

fn site() -> Site {
    let (main, old, optional) = (Some("MAIN"), Some("ARCHIVED"), Some("OPTIONAL"));
    Site {
        names: TITLES.to_vec(),
        downloads: [(67880, 1_100_000), (659, 17_000_000), (55543, 2_600_000), (65720, 2_000_000), (32117, 900_000),
                    (117921, 300_000), (12604, 9_000_000)].into(),
        files: [
            (65720, vec![file(1, "Particle Patch for ENB", old, 0), file(2, "Particle Patch", main, 0), file(3, "Glow Maps for ENB", optional, 0)]),
            (32117, vec![file(10, "Assorted Mesh Fixes", main, 0), file(11, "Assorted Mesh Fixes parallax meshes", Some("OLD_VERSION"), 12),
                         file(12, "Assorted Mesh Fixes - parallax stuff (unsupported)", optional, 0)]),
            (117921, vec![file(20, "SMIM - Complex Parallax Addon FOMOD", main, 0), file(21, "Patch - SMIM Improvement Mod", optional, 0),
                          file(22, "Patch - SMIM Quality Addon", optional, 0)]),
            // Group pages: many patches, each its own main file; older ones archived.
            (69150, vec![file(30, "Assorted mesh fixes - UMF - SMIM QA - SMIM IM", old, 31), file(31, "Assorted mesh fixes - UMFi - SMIM QA - SMIM IM", main, 0),
                         file(32, "Assorted mesh fixes - Major Cities Mesh Overhaul", main, 0), file(33, "Unofficial Material Fix - SMIM - Quality Addon", main, 0),
                         file(34, "Assorted mesh fixes - Unofficial Material Fix - SMIM - Quality Addon (parallax)", old, 0),
                         file(35, "Assorted mesh fixes - Unofficial Material Fix - SMIM - Quality Addon (parallax)", old, 0),
                         file(36, "Windhelm Fake Windows Fix - Assorted mesh fixes", None, 0)]), // removed
            (45597, vec![file(40, "SMIM - Assorted Mesh Fixes Patch", old, 0), file(41, "SMIM - Quality Addon - Unofficial Material Fix Patch", old, 0),
                         file(42, "Mesh Patch For Various Mods", main, 0)]),
            (500, vec![file(50, "Sanguine - Enhanced Blood Retexture 2K", main, 0), file(51, "Sanguine - Enhanced Blood Retexture 8K", main, 0)]),
            (501, vec![file(52, "_Enhanced Blood Textures (LITE VERSION)", main, 0), file(53, "Enhanced Blood Textures", main, 0)]),
            (502, vec![file(54, "SC - Cubemaps - 512", main, 0), file(55, "SC - Cubemaps - 1024", main, 0)]),
        ].into(),
    }
}

fn words(text: &str) -> HashSet<String> {
    text.to_lowercase().split(|c: char| !c.is_alphanumeric() && c != '_').filter(|w| !w.is_empty()).map(String::from).collect()
}

/// A signed-in page whose search answers from TITLES, and the queries it got.
fn nexus() -> (FakePage, Arc<Mutex<Vec<String>>>) {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let log = asked.clone();
    (page(move |js, arg| {
        if !js.contains("graphql") {
            return Ok(true.into());
        }
        let query = arg["q"].as_str().unwrap();
        log.lock().unwrap().push(query.to_string());
        let nodes: Vec<Value> = TITLES.iter().filter(|(_, title)| words(query).is_subset(&words(title))).map(|(id, title)| {
            let tags = if [95203, 66495, 95983].contains(id) { json!([{"name": "Translation"}]) } else { json!([]) };
            json!({"modId": id, "name": title, "tags": tags})
        }).collect();
        Ok(json!({"data": {"mods": {"nodes": nodes}}}))
    }), asked)
}

fn resolve(api: &Api, list: &str) -> Vec<(String, i64, Option<i64>)> {
    let (ids, names) = parser::parse(list);
    api.resolve(&nexus().0, &names, &ids).into_iter().map(|e| (e.name, e.mod_id.unwrap(), e.file_id)).collect()
}

fn found(list: &str) -> Vec<(i64, Option<i64>)> {
    resolve(&api(&mo2(), site()).0, list).into_iter().map(|e| (e.1, e.2)).collect()
}

fn queue(api: &Arc<Api>) -> Vec<Value> { ask(api, "get_review_queue", json!([])).as_array().unwrap().clone() }

fn grouped() -> Mo2 {
    let m = mo2();
    m.cfg.set("group_pages", "69150, 45597");
    m
}

fn entry(id: i64, name: &str, file_id: Option<i64>, file_name: &str) -> Entry {
    Entry { mod_id: Some(id), name: name.into(), file_id, file_name: file_name.into(), section: "Fixes".into(), ..Default::default() }
}

#[test]
fn a_renamed_mod_is_found_by_dropping_trailing_words() {
    let m = mo2();
    let (api, _) = api(&m, site());
    let (page, asked) = nexus();
    let got = api.resolve(&page, &parser::parse("Particle Patch for ENB").1, &[]);
    assert_eq!((got[0].mod_id, got[0].file_id), (Some(65720), None));
    assert_eq!(*asked.lock().unwrap(), ["Particle Patch for ENB", "Particle Patch"]);
    assert!(queue(&api).is_empty());
}

#[test]
fn a_line_naming_a_renamed_optional_file_takes_that_file() {
    let m = mo2();
    let (api, _) = api(&m, site());
    assert_eq!(resolve(&api, "Assorted mesh fixes\nAssorted Mesh Fixes parallax meshes").iter().map(|e| (e.1, e.2)).collect::<Vec<_>>(),
               [(32117, None), (32117, Some(12))]);
    assert_eq!(persistence::load_name_cache(&m.cfg)["assorted mesh fixes parallax meshes"],
               json!({"mod_id": 32117, "file_id": 12, "file_name": "Assorted Mesh Fixes - parallax stuff (unsupported)"}));
}

#[test]
fn a_file_is_found_under_another_mod_of_the_same_list() {
    assert!(found("Static Mesh Improvement Mod Complex Parallax Addon\nPatch SMIM Improvement Mod").contains(&(117921, Some(21))));
    // A parent given by id serves just as well.
    assert_eq!(found("Parallax Addon | 117921\nPatch SMIM Improvement Mod"), [(117921, Some(21))]);
}

#[test]
fn unexplained_extra_words_go_to_review_not_to_the_parent_mod() {
    let (api, _) = api(&mo2(), site());
    assert!(resolve(&api, "Assorted mesh fixes UMF SMIM QA SMIM IM").is_empty());
    assert_eq!(queue(&api)[0]["candidates"][0]["mod_id"], 32117);
    assert_eq!(ask(&api, "get_results", json!([]))["failed"], json!([]));
}

#[test]
fn mods_are_told_from_other_mods_patches_and_namesakes() {
    assert!(found("Static Mesh Improvement Mod Complex Parallax Addon\nStatic Mesh Improvement Mod").contains(&(659, None)));
    // "... - SMIM" is the title's own acronym; the runner-up merely contains the name.
    assert_eq!(found("Static Mesh Improvement Mod"), [(659, None)]);
    assert_eq!(found("LITTLE THINGS"), [(67880, None)]); // vastly more used than its namesake
}

#[test]
fn nothing_related_is_reported_as_not_found() {
    let (api, _) = api(&mo2(), site());
    assert!(resolve(&api, "Completely Unknown Thing Nobody Made").is_empty() && queue(&api).is_empty());
    assert_eq!(ask(&api, "get_results", json!([]))["failed"],
               json!([{"name": "Completely Unknown Thing Nobody Made", "detail": "not found on Nexus", "stage": "search"}]));
}

#[test]
fn translations_need_a_marked_line_and_are_remembered_apart() {
    assert_eq!(found("SkyUI"), [(12604, None)]);
    assert_eq!(found("SkyUI Spanish"), [(95983, None)]); // naming the language asks for it
    let m = mo2();
    let (api, _) = api(&m, site());
    persistence::remember_decision(&m.cfg, "skyui [t]", 95983.into());
    assert_eq!(resolve(&api, "SkyUI")[0].1, 12604);
    assert_eq!(resolve(&api, "SkyUI T")[0].1, 95983);
}

#[test]
fn a_confirmed_pick_is_pinned_logged_and_taken_next_time() {
    let m = mo2();
    let (api, _) = api(&m, site());
    resolve(&api, "Assorted mesh fixes UMF SMIM QA SMIM IM\nSC Something Else Entirely");
    let line = "Assorted mesh fixes UMF SMIM QA SMIM IM";
    ask(&api, "confirm_pick", json!([line, 32117, null]));
    assert!(queue(&api).is_empty());
    assert_eq!(persistence::load_decisions(&m.cfg)[&line.to_lowercase()], 32117);
    let log = persistence::load_training_log(&m.cfg);
    assert!(log.last().unwrap()["kind"] == "confirmed" && log.last().unwrap()["chosen_mod_id"] == 32117);
    // The next run takes it without searching.
    let (page, asked) = nexus();
    assert_eq!(api.resolve(&page, &parser::parse(line).1, &[])[0].mod_id, Some(32117));
    assert!(asked.lock().unwrap().is_empty());
    // Confirming something that is not in the queue (a double click) is harmless.
    assert_eq!(ask(&api, "confirm_pick", json!(["Ghost Entry", 5, 0])), true);
}

#[test]
fn a_confirmed_file_is_pinned_as_that_file_and_not_logged_as_a_mod() {
    let m = grouped();
    let (api, _) = api(&m, site());
    resolve(&api, "SMIM Assorted Mesh Fixes Patch");
    ask(&api, "confirm_pick", json!(["SMIM Assorted Mesh Fixes Patch", 45597, 40]));
    assert!(persistence::load_training_log(&m.cfg).is_empty());
    assert_eq!(resolve(&api, "SMIM Assorted Mesh Fixes Patch"), [("SMIM Assorted Mesh Fixes Patch".into(), 45597, Some(40))]);
}

#[test]
fn a_patch_is_found_as_a_main_file_of_a_group_page() {
    let (api, _) = api(&grouped(), site());
    let got = resolve(&api, "Assorted mesh fixes\nAssorted mesh fixes UMF SMIM QA SMIM IM");
    assert!(got.contains(&("Assorted mesh fixes UMF SMIM QA SMIM IM".into(), 69150, Some(31))) && queue(&api).is_empty());
}

#[test]
fn an_archived_file_is_offered_in_review_never_taken() {
    let (api, _) = api(&grouped(), site());
    assert!(resolve(&api, "Assorted mesh fixes Unofficial Material Fix SMIM Quality Addon (parallax)").is_empty());
    let shown = queue(&api)[0]["candidates"].clone();
    // The newest upload of that name, flagged; the removed file is never offered.
    assert_eq!((&shown[0]["file_id"], &shown[0]["archived"], &shown[0]["category"]), (&json!(35), &json!(true), &json!("archived")));
    assert!(shown.as_array().unwrap().iter().all(|c| c["file_id"] != 36));
    resolve(&api, "SMIM Assorted Mesh Fixes Patch");
    let shown = queue(&api)[1]["candidates"].clone();
    assert_eq!(shown[0]["file_id"], 40);
    // It comes with its page's one current download.
    assert!(shown.as_array().unwrap().iter().any(|c| c["mod_id"] == 45597 && c["current"] == true && c["file_id"].is_null()));
}

#[test]
fn none_of_these_looks_wider_once_then_fails() {
    let (api, _) = api(&grouped(), site());
    let line = "Assorted mesh fixes Major Cities UMF overhaul Bartlett";
    resolve(&api, &format!("Assorted mesh fixes\n{line}"));
    let first = queue(&api);
    assert_eq!(first.len(), 1, "{first:?}");
    let shown = |q: &[Value]| q[0]["candidates"].as_array().unwrap().iter().map(|c| c["file_id"].clone()).filter(|f| !f.is_null()).collect::<Vec<_>>();
    assert_eq!(ask(&api, "reject_review", json!([line])), "review");
    let second = queue(&api);
    assert!(second[0]["attempt"] == 2 && !shown(&second).is_empty() && shown(&second).iter().all(|f| !shown(&first).contains(f)));
    assert_eq!(ask(&api, "reject_review", json!([line])), "failed");
    assert!(queue(&api).is_empty());
    assert_eq!(ask(&api, "get_results", json!([]))["failed"], json!([{"name": line, "detail": "no candidate was right", "stage": "match"}]));
    assert_eq!(ask(&api, "reject_review", json!([line])), "failed");
}

#[test]
fn one_of_several_main_files_is_chosen_by_the_lines_words_or_the_mods_name() {
    let (api, _) = api(&mo2(), site());
    let pick = |id, name| api.main_file(&entry(id, name, None, ""), true).and_then(|e| e.file_id);
    assert_eq!(pick(500, "Sanguine Enhanced Blood Retexture 2K"), Some(50));
    assert_eq!(pick(501, "Enhanced Blood Textures"), Some(53));
    assert!(api.main_file(&entry(12604, "SkyUI", None, ""), true).unwrap().file_id.is_none() && queue(&api).is_empty());
    assert!(api.main_file(&entry(502, "SC Cubemaps", None, ""), true).is_none());
    assert_eq!(queue(&api)[0]["candidates"].as_array().unwrap().iter().map(|c| c["file_id"].as_i64().unwrap()).collect::<Vec<_>>(), [54, 55]);
    assert!(api.main_file(&entry(502, "SC Cubemaps", None, ""), false).unwrap().file_id.is_none());
    ask(&api, "skip_review", json!(["SC Cubemaps"]));
    assert_eq!(ask(&api, "get_results", json!([]))["skipped"], json!([{"name": "SC Cubemaps", "detail": "skipped in Review"}]));
}

#[test]
fn an_extra_file_is_not_skipped_because_its_mod_is_present() {
    let m = mo2();
    let (api, _) = api(&m, site());
    m.write("downloads/Assorted Mesh Fixes-10.7z", "x");
    m.write("downloads/Assorted Mesh Fixes-10.7z.meta", "[General]\nmodID=32117\nfileID=10\nfileCategory=1\n");
    let install = |file| m.write("mods/Assorted mesh fixes/meta.ini",
        format!("[General]\nmodid=32117\n\n[installedFiles]\n1\\modid=32117\nsize=1\n1\\fileid={file}\n"));
    install(10);
    let (main, extra) = (entry(32117, "Assorted mesh fixes", None, ""), entry(32117, "AMF parallax", Some(12), "parallax stuff"));
    let have = persistence::installed(&m.cfg);
    assert_eq!(api.skip_reason(&main, Some(&have), true), Some("installed"));
    assert_eq!(api.skip_reason(&main, None, true), Some("downloaded"));
    assert_eq!((api.skip_reason(&main, None, false), api.skip_reason(&extra, Some(&have), true)), (None, None));
    // Once the extra file itself is there (known only by Nexus's archive name), it is.
    m.write("downloads/Assorted Mesh Fixes - parallax stuff (unsupported)-12.7z", "x");
    assert_eq!(api.skip_reason(&extra, Some(&have), true), Some("downloaded"));
    install(12);
    assert_eq!(api.skip_reason(&extra, Some(&persistence::installed(&m.cfg)), true), Some("installed"));
}

#[test]
fn a_run_downloads_in_list_order_reports_and_takes_picks_from_review() {
    let m = grouped();
    m.write("downloads/SMIM - Quality Addon - Unofficial Material Fix Patch-41.7z.unfinished", "");
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    std::fs::File::options().write(true).open(m.downloads.join("SMIM - Quality Addon - Unofficial Material Fix Patch-41.7z.unfinished"))
        .unwrap().set_modified(old).unwrap();
    // "MO2" finishes whatever file page was opened last.
    let visited: Arc<Mutex<Vec<String>>> = Arc::default();
    let (seen, folder) = (visited.clone(), m.downloads.clone());
    let clock = clock(move |_| {
        if let Some(url) = seen.lock().unwrap().last() {
            let id = url.split("/mods/").nth(1).unwrap().split('?').next().unwrap();
            std::fs::write(folder.join(format!("Mod-{id}-1.7z")), "archive").unwrap();
        }
    });
    let (api, screen) = api_at(&m, site(), clock);
    struct Tracked(FakePage, Arc<Mutex<Vec<String>>>);
    impl tamriel::cdp::Page for Tracked {
        fn url(&self) -> String { self.0.url() }
        fn call(&self, f: &str, a: Value) -> tamriel::Res<Value> { self.0.call(f, a) }
        fn goto(&self, url: &str, _: f64) -> tamriel::Res<()> { self.1.lock().unwrap().push(url.into()); Ok(()) }
        fn visible(&self, t: &[tamriel::cdp::Target]) -> bool { self.0.visible(t) }
        fn click(&self, t: tamriel::cdp::Target, s: f64) -> bool { self.0.click(t, s) }
        fn type_text(&self, t: &str) -> tamriel::Res<()> { self.0.type_text(t) }
        fn press_escape(&self) {}
        fn navigations(&self) -> tamriel::Res<std::sync::mpsc::Receiver<String>> { Err("no events".into()) }
    }
    let page = Tracked(nexus().0, visited.clone());
    let (ids, names) = parser::parse("# --- Fixes ---\nSkyUI\nPatch | 45597 | 41\nGone | 69150 | 36\nAssorted mesh fixes | 32117\nSC Cubemaps");
    let runner = api.clone();
    let run = std::thread::spawn(move || runner.run_list(&page, "built-in Nexus", ids, names, &Default::default(), true, true));
    // SC Cubemaps waits in Review; choosing its file lets the live run finish.
    screen.wait("Confirmed Review-tab picks will download");
    ask(&api, "confirm_pick", json!(["SC Cubemaps", 502, 55]));
    run.join().unwrap();
    let got = ask(&api, "get_results", json!([]));
    let named = |kind: &str| got[kind].as_array().unwrap().iter().map(|r| r["name"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    // SkyUI has no files on the made-up site; an unfinished file is not asked for twice.
    assert_eq!(named("failed"), ["SkyUI", "Patch", "Gone"]);
    assert!(got["failed"][1]["detail"].as_str().unwrap().contains("unfinished"));
    assert_eq!(named("done"), ["Assorted mesh fixes", "SC Cubemaps"]);
    assert_eq!(visited.lock().unwrap().iter().map(|u| u.split("file_id=").nth(1).unwrap().split('&').next().unwrap().to_string()).collect::<Vec<_>>(), ["10", "55"]);
    assert_eq!(persistence::placement(&m.cfg, 502, 55, 0)["section"], "Fixes");
    assert!(screen.has("Session complete"));
}

#[test]
fn a_run_waits_for_the_nexus_sign_in_and_ends_when_stopped() {
    let m = mo2();
    let stop: Arc<Mutex<Option<Arc<Api>>>> = Arc::default();
    let handle = stop.clone();
    let (api, screen) = api_at(&m, site(), clock(move |now| {
        if now > 20.0 {
            if let Some(api) = handle.lock().unwrap().take() { api.call("stop_download", &[]).unwrap(); }
        }
    }));
    *stop.lock().unwrap() = Some(api.clone());
    let signed_out = page(|_, _| Ok(false.into()));
    api.run_list(&signed_out, "built-in Nexus", parser::parse("X | 12604").0, vec![], &Default::default(), true, true);
    assert!(screen.has("Sign into Nexus Mods") && screen.has("Not signed in") && signed_out.visited.lock().unwrap().is_empty());
}

#[test]
fn messages_to_the_page_survive_awkward_text() {
    let (api, screen) = api(&mo2(), site());
    api.log("Fatal: it's\r\nbroken \\ \u{2028} </script>", "fail");
    let sent = screen.0.lock().unwrap()[0].clone();
    assert!(!sent.contains(['\n', '\r', '\u{2028}']));
    assert_eq!(sent, r#"window.frontend.log("Fatal: it's\r\nbroken \\ \u2028 </script>", "fail")"#);
}

#[test]
fn the_page_calls_only_what_the_app_answers() {
    let html = include_str!("../../webui/index.html");
    let called: HashSet<&str> = regex::Regex::new(r"api\(\)\.(\w+)").unwrap().captures_iter(html).map(|c| c.extract::<1>().1[0]).collect();
    assert!(called.len() > 20);
    for name in called {
        assert!(tamriel::api::METHODS.contains(&name), "{name}");
    }
    let (api, _) = api(&mo2(), site());
    assert!(api.call("nope", &[]).is_err());
    assert_eq!(ask(&api, "preview", json!(["SkyUI\nX | 12"])), json!({"total": 2, "need_search": 1}));
    assert!(api.call("save_settings", &[json!({"browser": "x"})]).unwrap_err().contains("browser"));
    assert_eq!(ask(&api, "tools_unshadow", json!(["No Such Mod"]))["ok"], false);
    assert!(ask(&api, "copy_report", json!([]))["result"].as_str().unwrap().starts_with("Tamriel report"));
}
