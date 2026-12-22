//! Reading lists, searching, scoring, and what is remembered between runs.
use crate::support::*;
use serde_json::{json, Value};
use std::collections::HashSet;
use tamriel::nexus_api::{self, Retry};
use tamriel::scorer::{self, Features, Scored};
use tamriel::{ltr, parser, persistence, search, util};

fn one(line: &str) -> parser::Entry {
    let (ids, names) = parser::parse(line);
    ids.into_iter().chain(names).next().unwrap()
}

#[test]
fn lines_are_read_in_every_form() {
    for (line, id, file, name, author) in [
        ("https://www.nexusmods.com/skyrimspecialedition/mods/12345", Some(12345), None, "https://www.nexusmods.com/skyrimspecialedition/mods/12345", None),
        ("Skyland AIO | 34698", Some(34698), None, "Skyland AIO", None),
        ("34698 | Skyland AIO", Some(34698), None, "Skyland AIO", None),
        ("266", Some(266), None, "Mod_266", None),
        ("99", Some(99), None, "Mod_99", None),
        ("9", None, None, "9", None),
        ("Immersive Citizens", None, None, "Immersive Citizens", None),
        ("Skyland by SkyrimGuy", None, None, "Skyland", Some("SkyrimGuy")),
        ("Skyland by SkyrimGuy | 34698", Some(34698), None, "Skyland", Some("SkyrimGuy")),
        ("Some Mod | 46531 | 192116", Some(46531), Some(192116), "Some Mod", None),
        ("Name | https://www.nexusmods.com/skyrimspecialedition/mods/115649?tab=files&file_id=519514", Some(115649), Some(519514), "Name", None),
        // The old game's mods are other mods: search for the name instead.
        ("Moss Rocks | https://www.nexusmods.com/skyrim/mods/103546?tab=files", None, None, "Moss Rocks", None),
        // Nexus search finds nothing for a curly apostrophe.
        ("Dlizzio\u{2019}s Mesh Fixes", None, None, "Dlizzio's Mesh Fixes", None),
        ("Spiders \u{2013} Transparency Fix", None, None, "Spiders - Transparency Fix", None),
    ] {
        let e = one(line);
        assert_eq!((e.mod_id, e.file_id, e.name.as_str(), e.author.as_deref()), (id, file, name, author), "{line}");
    }
    let shown = one("https://www.nexusmods.com/skyrimspecialedition/mods/37854?tab=files&show_file=148389");
    assert_eq!((shown.mod_id, shown.file_id), (Some(37854), Some(148389)));
}

#[test]
fn headers_comments_and_the_translation_mark() {
    let (_, names) = parser::parse("# --- Visuals ---\nSome Mod\n# a comment\n\n   \nReal Mod");
    assert_eq!(names.iter().map(|e| (e.name.as_str(), e.section.as_str())).collect::<Vec<_>>(),
               [("Some Mod", "Visuals"), ("Real Mod", "Visuals")]);
    assert_eq!(one("Alone").section, parser::UNSORTED);
    let (ids, names) = parser::parse("SkyUI T\nSkyUI [T]\nSkyUI\nSkyUI | 12604 T\nModel T Ford");
    assert_eq!(names.iter().map(|e| (e.name.as_str(), e.translations)).collect::<Vec<_>>(),
               [("SkyUI", true), ("SkyUI", true), ("SkyUI", false), ("Model T Ford", false)]);
    assert!(ids[0].translations && ids[0].mod_id == Some(12604));
    assert_eq!(parser::parse(""), (vec![], vec![]));
}

// ----- search -----------------------------------------------------------------------
#[test]
fn search_tells_failure_from_no_results() {
    let m = mo2();
    let found = |answer: Value| search::search_mods(&m.cfg, &page(move |_, _| Ok(answer.clone())), "x");
    let nodes = |n: Value| json!({"data": {"mods": {"nodes": n}}});
    let hits = found(nodes(json!([{"modId": 95203, "name": "Particle Patch (PTBR)", "tags": [{"name": "Translation"}]},
                                  {"modId": 65720, "name": "Particle Patch", "tags": null}, {"modId": 65720, "name": "again"}]))).unwrap();
    assert_eq!(hits.iter().map(|h| (h.mod_id, h.tags.len())).collect::<Vec<_>>(), [(95203, 1), (65720, 0)]);
    assert_eq!(found(nodes(json!([]))), Some(vec![]));
    for bad in [json!({"error": 503}), json!({"errors": [{"message": "rate limit"}]}), Value::Null] {
        assert_eq!(found(bad), None);
    }
    let asked = page(|js, arg| {
        assert!(arg["game"] == "skyrimspecialedition" && arg["q"] == "SkyUI" && !js.contains("search.nexusmods.com"));
        Ok(json!({"data": {"mods": {"nodes": []}}}))
    });
    // A genuine empty result must not cost a search in the page's own overlay.
    let asked = FakePage { clicked: Box::new(|_| panic!("overlay used")), ..asked };
    assert!(search::find_mods(&m.cfg, &asked, &clock(|_| ()), "SkyUI").is_empty());
    // Only a failed call falls back to it.
    let down = page(|js, _| Ok(if js.contains("graphql") { json!({"error": 500}) } else if js.contains("isFloating") { json!([99]) } else { true.into() }));
    assert_eq!(search::find_mods(&m.cfg, &down, &clock(|_| ()), "q")[0].mod_id, 99);
}

#[test]
fn relaxed_queries_drop_trailing_words_but_keep_two() {
    assert_eq!(search::relaxed_queries("Particle Patch for ENB"), ["Particle Patch"]);
    assert_eq!(search::relaxed_queries("Assorted Mesh Fixes parallax meshes"),
               ["Assorted Mesh Fixes parallax", "Assorted Mesh Fixes", "Assorted Mesh"]);
    assert!(search::relaxed_queries("SkyUI").is_empty() && search::relaxed_queries("Legacy of the Dragonborn").is_empty());
}

#[test]
fn translations_are_recognised_by_tag_or_title() {
    for title in ["Particle Patch for ENB (PTBR)", "Particle Patch for ENB - Simplified Chinese", "SkyUI  CHS", "SkyUI - RU",
                  "Archived - Particle Patch for ENB - Polish Translation", "Particle Patch for ENB in Spanish by xlwarrior v1.0.5",
                  "Wiseman303's Flora Fixes - Revamped Deutsch", "Particle Patch - Traduzione Italiana"] {
        assert!(search::is_translation(title, &[], ""), "{title}");
    }
    for title in ["Particle Patch", "Chinese Stealth Armor", "Weapon Polish Kit", "Russian Winter Overhaul", "SkyUI - VR",
                  "Dagger Display Patch For Particle Patch For ENB", "Fixed IT"] {
        assert!(!search::is_translation(title, &[], ""), "{title}");
    }
    assert!(search::is_translation("Some Mod", &strings(&["Lighting", "Translation"]), ""));
    assert!(!search::is_translation("SkyUI - Spanish", &strings(&["Translation"]), "SkyUI Spanish"));
}

// ----- scoring ------------------------------------------------------------------------
fn meta(id: i64, name: &str, downloads: i64, days: f64) -> Value {
    json!({"mod_id": id, "name": name, "author": "a", "mod_downloads": downloads, "mod_unique_downloads": downloads,
           "endorsement_count": downloads / 10, "updated_timestamp": util::unix_time() - days * 86400.0, "status": "published"})
}

fn rank(query: &str, metas: &[Value]) -> Vec<Scored> { scorer::rank(&mo2().cfg, query, metas, None) }
fn sure(scored: &[Scored]) -> bool { scorer::is_confident(scored, 0.85, 1.3) }

fn scored(score: f64) -> Scored {
    let parts = Features { title_sim: 1.0, ..scorer::features("x", &meta(1, "x", 1, 1.0), None, 0.0) };
    Scored { mod_id: 1, meta: Value::Null, score, parts }
}

#[test]
fn names_are_normalised_and_features_behave() {
    assert_eq!(scorer::normalize("Skyland AIO SSE"), "skyland aio");
    assert_eq!(scorer::normalize("A_B-C:D"), "a b c d");
    let v = scorer::normalize("Cool Mod v2.5"); // the version goes whole, not as "2" and "5"
    assert!(v.contains("cool mod") && !v.contains(['2', '5']));
    assert_eq!(scorer::title_similarity("immersive citizens", "immersive citizens"), 1.0);
    assert!(scorer::title_similarity("apples", "zzzzz") < 0.5);
    let f = |m: &Value, author| scorer::features("Test", m, author, 0.0);
    let (new, old) = (meta(1, "Test", 100_000, 0.0), meta(1, "Test", 10, 7.0 * 365.0));
    assert!(f(&new, None).downloads > f(&old, None).downloads && f(&new, None).recency > f(&old, None).recency);
    assert_eq!((f(&new, Some("A")).author, f(&new, None).author), (1.0, 0.0));
    let empty = f(&json!({}), None);
    assert_eq!((empty.downloads, empty.recency, empty.status), (0.0, 0.0, 0.0));
    assert_eq!(f(&json!({"status": "hidden"}), None).status, -1.0);
}

#[test]
fn the_best_title_ranks_first_and_weak_or_hidden_ones_need_review() {
    let top = rank("Immersive Citizens", &[meta(1, "Totally Unrelated Thing", 5, 1.0),
                                          meta(2, "Immersive Citizens AI Overhaul", 900_000, 1.0), meta(3, "Some Other Mod", 50, 1.0)]);
    assert_eq!(top[0].mod_id, 2);
    assert!(sure(&rank("SkyUI", &[meta(1, "SkyUI", 10_000_000, 1.0)])));
    assert!(!sure(&rank("Snow Textures", &[meta(1, "Dragon Combat", 10_000_000, 1.0)])));
    let mut hidden = meta(1, "Test Mod", 10_000_000, 1.0);
    hidden["status"] = "hidden".into();
    assert!(!sure(&rank("Test Mod", &[hidden])) && !sure(&[]));
    // Seen live: the newer "- SkyPatched" variant was picked instead.
    let merchants = rank("Rich Skyrim Merchants", &[
        meta(117119, "Rich Skyrim Merchants - SkyPatched", 23818, 30.0), meta(1772, "Rich Skyrim Merchants", 2792924, 3000.0),
        meta(127668, "Rich Skyrim Merchants - Traducao PTBR", 3163, 300.0)]);
    assert!(merchants[0].mod_id == 1772 && sure(&merchants));
}

#[test]
fn confidence_needs_a_margin_over_the_runner_up() {
    assert!(scorer::is_confident(&[scored(0.80), scored(0.40)], 0.99, 1.3));
    assert!(!scorer::is_confident(&[scored(0.60), scored(0.58)], 0.99, 1.3));
    assert!(!sure(&[scored(0.91), scored(0.90)]));
    assert!(sure(&[scored(0.91)]) && sure(&[scored(0.91), scored(0.80)]));
}

#[test]
fn a_line_is_matched_to_a_file_by_its_own_or_an_earlier_name() {
    let f = |id, name, category, chain| file(id, name, Some(category), chain);
    let r = scorer::rank_files("Patch SMIM Improvement Mod", "Static Mesh Improvement Mod - SMIM - Complex Parallax Addon", &[
        f(1, "SMIM - Complex Parallax Addon FOMOD", "MAIN", 0), f(2, "Patch - SMIM Improvement Mod", "OPTIONAL", 0),
        f(3, "Patch - SMIM Quality Addon", "OPTIONAL", 0)]);
    assert!(r.extras[0].1["file_id"] == 2 && r.extras[0].0 == 1.0 && r.main < 0.7 && r.extras[1].0 < 0.7);
    let files = [f(1, "Assorted Mesh Fixes", "MAIN", 0), f(2, "Assorted Mesh Fixes parallax meshes", "OLD_VERSION", 3),
                 f(3, "Assorted Mesh Fixes - parallax stuff (unsupported)", "OPTIONAL", 0)];
    let r = scorer::rank_files("Assorted Mesh Fixes parallax meshes", "Assorted mesh fixes", &files);
    assert!(r.extras[0].0 == 1.0 && r.main < 0.8);
    let r = scorer::rank_files("Assorted mesh fixes", "Assorted mesh fixes", &files);
    assert!(r.main == 1.0 && r.extras[0].0 < 1.0);
    let r = scorer::rank_files("Dlizzio's Mesh Fixes Parallax Mesh Patch", "Dlizzio's Mesh Fixes",
                               &[f(1, "Dlizzio's Mesh Fixes", "MAIN", 0), f(2, "Parallax Mesh Patch", "OPTIONAL", 0)]);
    assert_eq!(r.extras[0].0, 1.0);
    // A discontinued file's name is the mod's own former name.
    let r = scorer::rank_files("Particle Patch for ENB", "Particle Patch", &[
        f(1, "Particle Patch for ENB", "ARCHIVED", 0), f(2, "Particle Patch", "MAIN", 0), f(3, "Glow Maps for ENB", "OPTIONAL", 0)]);
    assert!(r.main == 1.0 && r.extras[0].0 < 1.0);
}

#[test]
fn a_lightgbm_model_is_read_and_followed() {
    let tree = "tree\nversion=v4\nnum_class=1\nmax_feature_idx=6\nobjective=lambdarank\n\nTree=0\nnum_leaves=3\nnum_cat=0\n\
                split_feature=0 2\nthreshold=0.5 0.25\ndecision_type=2 2\nleft_child=-1 -2\nright_child=1 -3\n\
                leaf_value=-1 0.5 2\nshrinkage=1\n\nend of trees\n";
    let model = ltr::Model::parse(tree).unwrap();
    let at = |title, used| model.predict(&[title, 0.0, used, 0.0, 0.0, 0.0, 0.0]);
    assert_eq!((model.features, at(0.4, 0.9), at(0.9, 0.2), at(0.9, 0.9)), (7, -1.0, 0.5, 2.0));
    assert!(ltr::Model::parse("junk").is_err());
}

// ----- files on Nexus --------------------------------------------------------------------
#[test]
fn the_newest_file_of_the_best_category_is_chosen() {
    let best = |list: &[(i64, Option<&str>)]| {
        let files: Vec<Value> = list.iter().map(|(id, c)| file(*id, "f", *c, 0)).collect();
        nexus_api::select_best_file(&files).map(nexus_api::file_id)
    };
    assert_eq!(best(&[(1, Some("OPTIONAL")), (2, Some("MAIN")), (3, Some("UPDATE"))]), Some(2));
    assert_eq!(best(&[(9, Some("OLD_VERSION")), (8, Some("ARCHIVED")), (7, Some("OPTIONAL"))]), Some(7));
    assert_eq!(best(&[(100, Some("MAIN")), (200, Some("MAIN"))]), Some(200));
    // Nexus reports a removed file with no category at all.
    assert_eq!((best(&[(9, None)]), best(&[])), (None, None));
}

#[test]
fn versions_of_a_file_share_a_chain_and_a_loop_does_not_hang() {
    let files = nexus_api::chain_files(json!({
        "files": [{"file_id": 1}, {"file_id": 2}, {"file_id": 3}, {"file_id": 7}, {"file_id": 8}],
        "file_updates": [{"old_file_id": 1, "new_file_id": 2}, {"old_file_id": 2, "new_file_id": 3},
                         {"old_file_id": 8, "new_file_id": 8}]}));
    assert_eq!(files.iter().map(|f| f["chain"].as_i64().unwrap()).collect::<Vec<_>>(), [3, 3, 3, 7, 8]);
}

#[test]
fn only_passing_troubles_are_retried_and_metadata_is_kept_a_day() {
    assert_eq!(nexus_api::retry_after(Some(429), 0, 7.0), Retry::Wait(7.0));
    assert_eq!(nexus_api::retry_after(None, 1, 7.0), Retry::Wait(2.0));
    assert_eq!(nexus_api::retry_after(Some(503), 2, 7.0), Retry::No);
    for code in [401, 403, 404] {
        assert_eq!(nexus_api::retry_after(Some(code), 0, 7.0), Retry::No);
    }
    let m = mo2();
    nexus_api::cache_put(&m.cfg, 555, &json!({"name": "Cached"}), 1000.0);
    assert_eq!(nexus_api::cache_get(&m.cfg, 555, 1000.0 + 3600.0).unwrap()["name"], "Cached");
    assert_eq!(nexus_api::cache_get(&m.cfg, 555, 1000.0 + 90000.0), None);
}

// ----- state -----------------------------------------------------------------------------
#[test]
fn state_and_decisions_survive_and_damaged_files_count_as_empty() {
    let m = mo2();
    let empty = json!({"completed": [], "failed": [], "skipped": []});
    assert_eq!(Value::Object(persistence::load_state(&m.cfg)), empty);
    persistence::remember_decision(&m.cfg, "Immersive Citizens", 8261.into());
    assert_eq!(persistence::load_decisions(&m.cfg)["immersive citizens"], 8261);
    std::fs::write(m.cfg.state_file(), "{\"completed\": [\"1\"").unwrap();
    std::fs::write(m.cfg.name_cache(), "").unwrap();
    std::fs::write(m.cfg.decisions(), "[1, 2]").unwrap();
    assert_eq!(Value::Object(persistence::load_state(&m.cfg)), empty);
    assert!(persistence::load_name_cache(&m.cfg).is_empty() && persistence::load_decisions(&m.cfg).is_empty());
}

#[test]
fn the_training_log_keeps_only_usable_examples() {
    let m = mo2();
    persistence::log_training_example(&m.cfg, "A", 8261, &[111, 8261], Some("Arthmoor"), "confirmed");
    persistence::log_training_example(&m.cfg, "B", 0, &[1, 2], None, "auto");
    persistence::log_training_example(&m.cfg, "C", 5, &[], None, "auto");
    let log = persistence::load_training_log(&m.cfg);
    assert_eq!(log.len(), 1);
    assert!(log[0]["chosen_mod_id"] == 8261 && log[0]["candidates"] == json!([111, 8261]) && log[0]["ts"].is_number());
}

#[test]
fn downloads_are_recognised_by_mo2s_metadata_then_by_either_name_style() {
    let m = mo2();
    let new_style = "Better Jumping NG 18967 1.9.5 2026-09-21T02-41Z oPpNfUSBd.zip";
    let has = |id| persistence::already_downloaded(&m.cfg, id, None, "");
    for name in ["SkyUI-12604-1.7z.unfinished", "SkyUI-12604-1.zip.part", "SkyUI-12604-1.log", "SkyUI-12604-1.zip.meta"] {
        m.write(&format!("downloads/{name}"), "partial");
    }
    m.write("downloads/SkyUI-12604-1.zip", "");
    assert!(persistence::existing_downloads(&m.cfg).is_empty() && has(12604).is_none());
    m.write(&format!("downloads/{new_style}"), "x");
    // "-5-" in the version would otherwise claim this archive for mod 5.
    m.write("downloads/Some Mod-173-0-5-1655813855.7z", "x");
    m.write("downloads/Some Mod-173-0-5-1655813855.7z.meta", "[General]\nmodID=173\nfileID=9\n");
    m.write("downloads/renamed by user.zip", "x");
    m.write("downloads/renamed by user.zip.meta", "[General]\nmodID=266\n");
    assert_eq!(has(18967).as_deref(), Some(new_style));
    assert_eq!((has(1896), has(5)), (None, None));
    assert!(has(173).is_some() && has(266).as_deref() == Some("renamed by user.zip"));
    let split = |name| persistence::split_archive_name(name);
    assert_eq!(split(new_style), ("Better Jumping NG".into(), 18967));
    assert_eq!(split("SkyUI_5_2_SE-12604-5-2SE.7z"), ("SkyUI_5_2_SE".into(), 12604));
    assert_eq!(split("Synthesis.zip"), ("Synthesis".into(), 0));
}

#[test]
fn a_downloaded_patch_does_not_pass_for_the_mod_itself() {
    let m = mo2();
    let has = |id, file| persistence::already_downloaded(&m.cfg, id, file, "").is_some();
    for (name, id, file, category) in [("Patch - SMIM Improvement Mod-117921-1-0-1714241420.7z", 117921, 21, 3),
                                       ("SMIM - Assorted Mesh Fixes Patch-45597-1-01-1613099926.7z", 45597, 40, 7)] {
        m.write(&format!("downloads/{name}"), "x");
        m.write(&format!("downloads/{name}.meta"), format!("[General]\nmodID={id}\nfileID={file}\nfileCategory={category}\n"));
        assert!(!has(id, None) && has(id, Some(file)) && !has(id, Some(file + 1)));
    }
}

#[test]
fn installed_mods_are_known_by_metadata_and_by_folder() {
    let m = mo2();
    m.write("mods/Custom Folder Name/meta.ini", "[General]\nmodid=12604\n\n[installedFiles]\n1\\modid=12604\nsize=1\n1\\fileid=10\n");
    m.write("mods/Local Mod/meta.ini", "[General]\nmodid=not a number\n");
    let have = persistence::installed(&m.cfg);
    assert_eq!((have.mods, have.files), (HashSet::from([12604]), HashSet::from([(12604, 10)])));
    let folders = HashSet::from(["skyui".to_string()]);
    assert!(persistence::is_duplicate("SkyUI", &folders) && persistence::is_duplicate("SkyUI - SSE", &folders));
    assert!(!persistence::is_duplicate("Totally New Mod", &folders));
}

#[test]
fn lines_sharing_a_name_keep_their_own_placements() {
    let m = mo2();
    let entries: Vec<parser::Entry> = (1..4).map(|f| parser::Entry {
        mod_id: Some(78809), name: "Shrines My Patches".into(), section: "Architecture".into(), file_id: Some(f),
        file_name: format!("patch {f}"), order: f, ..Default::default() }).collect();
    persistence::remember_placements(&m.cfg, &entries);
    assert_eq!(persistence::load_placements(&m.cfg).keys().collect::<Vec<_>>(), ["78809:1", "78809:2", "78809:3"]);
}

#[test]
fn invalid_settings_change_nothing() {
    let m = mo2();
    let save = |v: Value| m.cfg.save_from_ui(v.as_object().unwrap());
    save(json!({"candidate_count": 7, "browser": "chrome", "not_a_real_key": "x"})).unwrap();
    let before = std::fs::read(m.cfg.settings_file()).unwrap();
    for bad in [json!({"edge_debug_port": 0}), json!({"edge_debug_port": 9222.5}), json!({"candidate_count": null}),
                json!({"auto_pick_threshold": "NaN"}), json!({"delay_between": -1}), json!({"download_timeout": 0}),
                json!({"mods_dir": ""}), json!({"downloads_dir": null}), json!({"auto_launch_edge": "true"}),
                json!({"browser": "firefox"}), json!({"candidate_count": 3, "browser": "safari"})] {
        assert!(save(bad.clone()).is_err(), "{bad}");
    }
    assert_eq!(std::fs::read(m.cfg.settings_file()).unwrap(), before);
    assert_eq!((m.cfg.num("candidate_count"), m.cfg.text("browser")), (7.0, "chrome".into()));
    assert!(m.cfg.get("not_a_real_key").is_null());
    m.cfg.set("group_pages", "69150, https://www.nexusmods.com/skyrimspecialedition/mods/45597?tab=files");
    assert_eq!(m.cfg.group_pages(), [69150, 45597]);
}
