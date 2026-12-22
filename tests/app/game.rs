//! Display, ENB, MO2's executables, SKSE plugins, BodySlide, crash logs.
use crate::support::*;
use serde_json::json;
use std::sync::atomic::Ordering;
use std::sync::Mutex;
use tamriel::{bodyslide, diagnose, skse, skyrim};

#[test]
fn ini_edits_keep_style_comments_line_ends_and_bom() {
    let m = mo2();
    let f = m.write("t/a.ini", "; comment\r\n[Render]\r\nResolution = 1280x720\r\nVSync = false\r\n\r\n[Other]\r\nX=1\r\n");
    let backups = || names(&m.root.join("t")).iter().filter(|n| n.ends_with(".bak")).count();
    let set = |section, updates: &[(&str, &str)]| {
        skyrim::ini_set(&f, section, &updates.iter().map(|(k, v)| (*k, v.to_string())).collect::<Vec<_>>()).unwrap()
    };
    assert!(set("Render", &[("Resolution", "1920x1080"), ("Borderless", "true")]));
    assert_eq!(m.read("t/a.ini"), "; comment\r\n[Render]\r\nResolution = 1920x1080\r\nVSync = false\r\nBorderless=true\r\n\r\n[Other]\r\nX=1\r\n");
    assert!(!set("Render", &[("Resolution", "1920x1080")]) && backups() == 1); // no change, no backup
    set("New", &[("A", "1")]);
    assert!(m.read("t/a.ini").ends_with("[Other]\r\nX=1\r\n\r\n[New]\r\nA=1\r\n"));
    assert_eq!(skyrim::ini_get(&f, "render", "resolution").as_deref(), Some("1920x1080"));
    m.write("t/a.ini", b"\xef\xbb\xbf[Display]\nbFull Screen=0\n");
    set("Display", &[("bFull Screen", "1")]);
    assert_eq!(std::fs::read(&f).unwrap(), b"\xef\xbb\xbf[Display]\nbFull Screen=1\n");
}

#[test]
fn a_display_preset_writes_the_profile_and_only_the_custom_tweaks_ini() {
    let m = mo2();
    m.write("mods/SSE Display Tweaks/SKSE/Plugins/SSEDisplayTweaks.ini", "[Render]\nResolution=1280x720\n");
    m.write("profiles/P/skyrimprefs.ini", "[Display]\niSize W=1280\niSize H=720\nbFull Screen=0\n");
    m.modlist(&["+SSE Display Tweaks"]);
    let s = skyrim::set_display(&m.cfg, "borderless", 1920, 1080).unwrap();
    assert_eq!((&s["width"], &s["height"], &s["fullscreen"], &s["borderless"]), (&json!(1920), &json!(1080), &json!(false), &json!(true)));
    assert_eq!((&s["dt_resolution"], &s["dt_borderless"]), (&json!("1920x1080"), &json!("true")));
    assert!(m.read("mods/SSE Display Tweaks/SKSE/Plugins/SSEDisplayTweaks.ini").contains("1280x720"));
    let s = skyrim::set_display(&m.cfg, "windowed", 1280, 720).unwrap();
    assert_eq!((&s["width"], &s["borderless"], &s["dt_fullscreen"]), (&json!(1280), &json!(false), &json!("false")));
    assert!(skyrim::set_display(&m.cfg, "tiny", 1920, 1080).is_err() && skyrim::set_display(&m.cfg, "windowed", 10, 10).is_err());
}

#[test]
fn an_enb_switch_renames_the_mods_and_the_games_copies() {
    let m = mo2();
    for folder in ["mods/ENB Binaries/root", "Stock Game"] {
        m.write(&format!("{folder}/d3d11.dll"), "enb");
        m.write(&format!("{folder}/d3dcompiler_46e.dll"), "c");
    }
    m.write("mods/ReShade/root/dxgi.dll", "rs");
    m.modlist(&["+ENB Binaries", "+ReShade"]);
    assert_eq!(skyrim::injector_status(&m.cfg), json!({"ENB": "on", "ReShade": "on"}));
    assert_eq!(skyrim::set_injector(&m.cfg, "ENB", false).unwrap().len(), 4);
    assert!(m.exists("Stock Game/d3d11.dll.off") && !m.exists("Stock Game/d3d11.dll"));
    assert_eq!(skyrim::injector_status(&m.cfg), json!({"ENB": "off", "ReShade": "on"}));
    skyrim::set_injector(&m.cfg, "ENB", true).unwrap();
    assert!(m.exists("mods/ENB Binaries/root/d3d11.dll"));
    m.cfg.pretend_game_runs.store(true, Ordering::Relaxed);
    assert!(skyrim::set_injector(&m.cfg, "ENB", false).is_err());
}

#[test]
fn mo2s_executables_are_found_and_addressed() {
    let m = mo2();
    m.executables(&[("LOOT", "C:/x/LOOT.exe"), ("SKSE", "C:/x/skse64_loader.exe")]);
    assert_eq!(skyrim::mo2_executables(&m.cfg).iter().map(|e| e.title.as_str()).collect::<Vec<_>>(), ["LOOT", "SKSE"]);
    assert_eq!(skyrim::game_title(&m.cfg).as_deref(), Some("SKSE"));
    assert_eq!(skyrim::mo2_command(&m.cfg, "SKSE").unwrap()[1..], ["-p", "P", "moshortcut://:SKSE"]);
    assert!(!skyrim::run_mo2_tool(&m.cfg, "Nope").unwrap());
    assert_eq!(skyrim::command_line(&strings(&[r"C:\a b\x.exe", "-p", r#"say "hi""#, r"end \"])),
               r#""C:\a b\x.exe" -p "say \"hi\"" "end \\""#);
    assert_eq!(skyrim::qs_unescape(&skyrim::qs_escape(r#"/c "C:\Users\Name\b.bat""#)), r#"/c "C:\Users\Name\b.bat""#);
}

// ----- SKSE ---------------------------------------------------------------------------------------
/// A minimal PE32+ whose export table names these payloads.
fn dll(exports: &[(&str, Vec<u8>)]) -> Vec<u8> {
    const RVA: u32 = 0x1000;
    let n = exports.len();
    let put = |body: &mut Vec<u8>, at: usize, v: u32| body[at..at + 4].copy_from_slice(&v.to_le_bytes());
    let mut body = vec![0; 40 + 10 * n];
    for (at, v) in [(20, n as u32), (24, n as u32), (28, RVA + 40), (32, RVA + 40 + 4 * n as u32), (36, RVA + 40 + 8 * n as u32)] {
        put(&mut body, at, v);
    }
    for (i, (name, payload)) in exports.iter().enumerate() {
        let at = RVA + body.len() as u32;
        put(&mut body, 40 + 4 * n + 4 * i, at);
        body[40 + 8 * n + 2 * i] = i as u8;
        body.extend(name.bytes().chain([0]));
        let at = RVA + body.len() as u32;
        put(&mut body, 40 + 4 * i, at);
        body.extend(payload);
    }
    let mut head = vec![0; 0x200];
    head[..2].copy_from_slice(b"MZ");
    put(&mut head, 0x3C, 0x40);
    head[0x40..0x44].copy_from_slice(b"PE\0\0");
    head[0x46] = 1; // one section
    head[0x54] = 240; // optional header size
    head[0x58..0x5A].copy_from_slice(&0x20Bu16.to_le_bytes());
    put(&mut head, 0x58 + 112, RVA);
    for (at, v) in [(8, body.len() as u32), (12, RVA), (16, body.len() as u32), (20, 0x200)] {
        put(&mut head, 0x58 + 240 + at, v);
    }
    [head, body].concat()
}

fn version_block(name: &str, independent: u8, version: [u32; 4]) -> Vec<u8> {
    let mut block = vec![0; 848];
    block[8..8 + name.len()].copy_from_slice(name.as_bytes());
    block[776] = independent;
    block[780..784].copy_from_slice(&skse::encode(version).to_le_bytes());
    block
}

#[test]
fn skse_plugins_are_judged_against_the_game_version() {
    assert_eq!((skse::encode([1, 6, 1170, 0]), skse::decode(skse::encode([1, 5, 97, 0]))), (0x01064920, "1.5.97.0".into()));
    let m = mo2();
    let (ae, se) = (skse::parse_version("1.6.1170.0"), [1, 5, 97, 0]);
    let info = |name: &str, exports: &[(&str, Vec<u8>)]| skse::plugin_info(&m.write(name, dll(exports)));
    let po3 = info("po3.dll", &[("SKSEPlugin_Load", vec![0xc3]), ("SKSEPlugin_Version", version_block("po3", 1, [0; 4]))]).unwrap();
    assert!(po3.name == "po3" && !po3.old_style && po3.independent && skse::verdict(&po3, ae).is_none());
    let exact = info("x.dll", &[("SKSEPlugin_Version", version_block("x", 0, [1, 6, 640, 0]))]).unwrap();
    assert_eq!(skse::verdict(&exact, ae).as_deref(), Some("built for game 1.6.640.0"));
    assert!(skse::verdict(&exact, [1, 6, 640, 0]).is_none());
    let old = info("old.dll", &[("SKSEPlugin_Load", vec![0xc3]), ("SKSEPlugin_Query", vec![0xc3])]).unwrap();
    assert!(skse::verdict(&old, ae).unwrap().contains("old SKSE plugin format") && skse::verdict(&old, se).is_none());
    assert!(info("helper.dll", &[("DoThing", vec![0xc3])]).is_none());
    assert!(skse::plugin_info(&m.write("junk.dll", "not a dll")).is_none());

    m.write("mods/AddItemMenu/SKSE/Plugins/AddItemMenu.dll", dll(&[("SKSEPlugin_Query", vec![0xc3])]));
    m.write("mods/Modex/SKSE/Plugins/Modex.dll", dll(&[("SKSEPlugin_Version", version_block("Modex", 1, [0; 4]))]));
    m.modlist(&["+Modex", "+AddItemMenu"]);
    let bad = skse::check(&m.cfg, "1.6.1170.0");
    assert!(bad.len() == 1 && bad[0]["mod"] == "AddItemMenu" && bad[0]["dll"] == "AddItemMenu.dll");
}

// ----- BodySlide -------------------------------------------------------------------------------------
const OSP: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<SliderSetInfo version="1">
    <SliderSet name="[Ashtoreth] Barbarian Armor">
        <DataFolder>[Ashtoreth] Barbarian Armor</DataFolder>
        <OutputPath>meshes\[Ashtoreth] Barbarian Armor</OutputPath>
        <OutputFile GenWeights="true">[Ashtoreth] Barbarian Armor</OutputFile>
    </SliderSet>
    <SliderSet name="Fleet Knight Boots">
        <OutputPath>meshes\fleet</OutputPath>
        <OutputFile GenWeights="true">boots</OutputFile>
    </SliderSet>
</SliderSetInfo>
"#;
const HELPER: &str = "mods/Nexus Auto-dl BodySlide Sets/CalienteTools/BodySlide";
const PRESET: &str = "mods/Demonic/CalienteTools/BodySlide/SliderPresets/Demonic Body.xml";

fn with_bodyslide() -> Mo2 {
    let m = mo2();
    m.write("mods/BodySlide and Outfit Studio/CalienteTools/BodySlide/BodySlide x64.exe", "");
    m.write("mods/Ashtoreth/CalienteTools/BodySlide/SliderSets/[Ashtoreth] Barbarian Armor.osp", OSP);
    m.write("mods/Ashtoreth/CalienteTools/BodySlide/SliderGroups/g.xml",
            r#"<SliderGroups><Group name="Ash"><Member name="[Ashtoreth] Barbarian Armor"/></Group></SliderGroups>"#);
    m.write(PRESET, "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<SliderPresets>\n    <Preset name=\"Demonic Body\" set=\"x\">\n        \
                     <Group name=\"3BA\"/>\n    </Preset>\n</SliderPresets>\n");
    m.modlist(&["+Ashtoreth", "+Demonic", "+BodySlide and Outfit Studio"]);
    m.write("ModOrganizer.ini", "[General]\r\nx=1\r\n\r\n[customExecutables]\r\nsize=1\r\n1\\binary=C:/LOOT.exe\r\n1\\title=LOOT\r\n\r\n[Settings]\r\ny=2\r\n");
    m
}

#[test]
fn bracketed_sets_are_copied_and_the_group_joins_the_preset() {
    let m = with_bodyslide();
    assert_eq!(bodyslide::groups(&m.cfg)["Ash"], ["[Ashtoreth] Barbarian Armor"]);
    assert_eq!(bodyslide::presets(&m.cfg).keys().collect::<Vec<_>>(), ["Demonic Body"]);
    let plan = bodyslide::prepare(&m.cfg, &strings(&["[Ashtoreth] Barbarian Armor", "Fleet Knight Boots"]), "Demonic Body").unwrap();
    assert_eq!(plan.sets.iter().map(|s| s.1.as_str()).collect::<Vec<_>>(), ["NADL Ashtoreth Barbarian Armor", "Fleet Knight Boots"]);
    let copy = m.read(&format!("{HELPER}/SliderSets/NADL Ashtoreth Barbarian Armor.osp"));
    assert!(copy.contains(r#"<SliderSet name="NADL Ashtoreth Barbarian Armor">"#));
    assert!(copy.contains("<DataFolder>[Ashtoreth] Barbarian Armor</DataFolder>")); // same shape data
    let group = m.read(&format!("{HELPER}/SliderGroups/Nexus Auto-dl.xml"));
    assert!(group.contains(bodyslide::BUILD_GROUP) && group.contains(r#"name="NADL Ashtoreth Barbarian Armor""#));
    bodyslide::prepare(&m.cfg, &strings(&["Fleet Knight Boots"]), "Demonic Body").unwrap();
    let preset = m.read(PRESET);
    assert!(preset.matches(bodyslide::BUILD_GROUP).count() == 1 && preset.contains(r#"<Group name="3BA"/>"#));
    assert!(m.exists(&format!("{PRESET}.nexus-auto-dl.bak")));
    assert!(m.read("profiles/P/modlist.txt").contains("+Nexus Auto-dl BodySlide Sets"));
    assert!(bodyslide::prepare(&m.cfg, &strings(&["Nope"]), "Demonic Body").is_err());
    assert!(bodyslide::prepare(&m.cfg, &strings(&["Fleet Knight Boots"]), "Nope").is_err());
}

#[test]
fn of_sets_writing_one_mesh_the_higher_mods_is_built() {
    let m = with_bodyslide();
    m.write("mods/Override/CalienteTools/BodySlide/SliderSets/o.osp", OSP.replace("Fleet Knight Boots", "Fleet Knight Boots (better)"));
    m.modlist(&["+Override", "+Ashtoreth", "+Demonic", "+BodySlide and Outfit Studio"]);
    let plan = bodyslide::prepare(&m.cfg, &strings(&["Fleet Knight Boots", "Fleet Knight Boots (better)"]), "Demonic Body").unwrap();
    assert!(plan.sets.len() == 1 && plan.sets[0].1 == "Fleet Knight Boots (better)" && plan.dropped == ["Fleet Knight Boots"]);
}

#[test]
fn the_build_tool_is_added_to_mo2_once() {
    let m = with_bodyslide();
    let bat = m.root.join("User Name").join("b.bat");
    bodyslide::register_tool(&m.cfg, &bat).unwrap();
    let ini = m.read("ModOrganizer.ini");
    assert_eq!(skyrim::mo2_executables(&m.cfg).iter().map(|e| e.title.clone()).collect::<Vec<_>>(), ["LOOT", bodyslide::TOOL_TITLE]);
    assert!(ini.contains("size=2") && ini.contains("\r\n\r\n[Settings]") && !ini.replace("\r\n", "").contains(['\n', '\r']));
    // Single backslashes would reach cmd.exe as "C:sersName".
    assert!(ini.contains(&format!("2\\arguments={}\r\n", skyrim::qs_escape(&format!("/c \"{}\"", bat.display())))));
    m.mo2_runs(true);
    bodyslide::register_tool(&m.cfg, &bat).unwrap(); // identical: untouched, MO2 may run
    assert_eq!(m.read("ModOrganizer.ini"), ini);
    assert!(bodyslide::register_tool(&m.cfg, &m.root.join("other.bat")).is_err());
}

#[test]
fn sets_that_produced_no_mesh_are_built_again() {
    let m = with_bodyslide();
    let runs = Mutex::new(0);
    let run = |title: &str| {
        assert_eq!(title, bodyslide::TOOL_TITLE);
        *runs.lock().unwrap() += 1;
        m.write("mods/BodySlide Output/meshes/fleet/boots_1.nif", "m");
        if *runs.lock().unwrap() == 2 { // the bracketed set only builds on the second pass
            m.write("mods/BodySlide Output/meshes/[Ashtoreth] Barbarian Armor/[Ashtoreth] Barbarian Armor_1.nif", "m");
        }
        m.write("data/bodyslide-build.done", "done");
        Ok(true)
    };
    let made = bodyslide::build(&m.cfg, &clock(|_| ()), &strings(&["[Ashtoreth] Barbarian Armor", "Fleet Knight Boots"]), "Demonic Body",
                                &|_, _| (), &run).unwrap();
    assert_eq!(made, json!({"built": ["Fleet Knight Boots", "[Ashtoreth] Barbarian Armor"], "missing": [], "same_output": []}));
    assert_eq!(*runs.lock().unwrap(), 2);
    let bat = m.read("data/bodyslide-build.bat");
    assert!(bat.contains(&format!("--groupbuild \"{}\"", bodyslide::BUILD_GROUP)) && bat.contains("--preset \"Demonic Body\""));
}

// ----- diagnosis -----------------------------------------------------------------------------------------
#[test]
fn performance_advice_depends_on_the_card() {
    assert_eq!((diagnose::parse_vram("[8589934592,null]"), diagnose::parse_vram("")), (8.0, 0.0));
    let tight = diagnose::advise(8.0, (176.0, 20.0), true);
    assert!(tight["advice"].as_array().unwrap().len() == 2 && tight["advice"][0].as_str().unwrap().contains("LAST step"));
    assert_eq!(diagnose::advise(24.0, (30.0, 5.0), false)["advice"], json!([]));
}

#[test]
fn a_crash_log_names_the_mods_involved() {
    let m = mo2();
    let log = m.write("overwrite/SKSE/crash-2026-11-27.log", "Skyrim SSE v1.6.1170\n\n\
        Unhandled exception \"EXCEPTION_ACCESS_VIOLATION\" at 0x7FF6A1B2C3D4 SkyrimSE.exe+0123456\n\nPROBABLE CALL STACK:\n\
        \t[ 0] 0x7FF6A1B2C3D4       SkyrimSE.exe+0123456\n\t[ 1] 0x7FFB11112222 AddItemMenuSE.dll+0012345\n\
        \t[ 2] 0x7FFB33334444      po3_Tweaks.dll+0001111\n\t[ 3] 0x7FFB55556666         KERNELBASE.dll+0002222\n\nREGISTERS:\n\
        \tRAX 0x0 (size_t) [0]\n\nPOSSIBLE RELEVANT OBJECTS:\n\
        \t[RCX] TESNPC(FullName: `Sigrid`, File: `Skyrim.esm`, Modified by: `Claude NPC Fixes.esp`)\n\t File: \"Bea_follower.esp\"\n");
    m.write("mods/AddItemMenu/SKSE/Plugins/AddItemMenuSE.dll", "x");
    m.write("mods/Bea/Bea_follower.esp", plugin(&[]));
    m.modlist(&["+Bea", "+AddItemMenu"]);
    assert!(diagnose::crash_logs(&m.cfg).contains(&log));
    let r = diagnose::read_crash(&m.cfg, &log).unwrap();
    assert!(r["exception"].as_str().unwrap().starts_with("Unhandled exception \"EXCEPTION_ACCESS_VIOLATION\""));
    assert_eq!(r["dlls"], json!([{"name": "AddItemMenuSE.dll", "mod": "AddItemMenu"}, {"name": "po3_Tweaks.dll", "mod": ""}]));
    let plugins = r["plugins"].as_array().unwrap();
    assert!(plugins.contains(&json!({"name": "Bea_follower.esp", "mod": "Bea"})) && plugins.iter().any(|p| p["name"] == "Skyrim.esm"));
}
