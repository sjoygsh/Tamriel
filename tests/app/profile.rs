//! MO2 profile upkeep: masters, placement, backups, cleaning, pruning, archives.
use crate::support::*;
use serde_json::{json, Value};
use std::io::Write;
use tamriel::{bsa, mo2tools};

fn mods(m: &Mo2, list: &[(&str, &str, &[&str])]) {
    for (name, file, masters) in list {
        m.write(&format!("mods/{name}/{file}"), plugin(masters));
    }
    m.write("Stock Game/Data/Skyrim.esm", plugin(&[]));
    m.write("Stock Game/Skyrim.ccc", "ccBGSSSE001-Fish.esm\r\n_ResourcePack.esl\r\n");
}

#[test]
fn master_problems_are_told_apart() {
    let m = mo2();
    mods(&m, &[("Outfit", "Outfit.esp", &["Skyrim.esm", "heels sound.esm", "ccBGSSSE001-Fish.esm"]),
               ("Patch", "Patch.esp", &["Skyrim.esm", "Late.esp"]), ("Late", "Late.esp", &["Skyrim.esm"])]);
    m.modlist(&["+Late", "+Patch", "+Outfit"]);
    m.plugins(&["*Outfit.esp", "*Patch.esp", "*Late.esp"]);
    let mut got: Vec<String> = mo2tools::check_masters(&m.cfg).iter().map(|p| format!("{} {} {}", p["plugin"], p["master"], p["problem"])).collect();
    got.sort();
    assert_eq!(got, [r#""Outfit.esp" "heels sound.esm" "missing""#, r#""Patch.esp" "Late.esp" "loads after""#]);

    let m = mo2();
    mods(&m, &[("Heels", "Heels Sound.esm", &["Skyrim.esm"]), ("Outfit", "Outfit.esp", &["Heels Sound.esm"])]);
    m.modlist(&["+Outfit", "-Heels"]);
    m.plugins(&["Heels Sound.esm", "*Outfit.esp"]);
    assert_eq!(mo2tools::check_masters(&m.cfg), [json!({"plugin": "Outfit.esp", "master": "Heels Sound.esm", "problem": "not active"})]);
    for (name, terms) in [("heels sound.esm", "heels sound"), ("[QH]JYQW.esp", "JYQW"), ("RaceCompatibility.esm", "Race Compatibility"),
                          ("Sacrosanct - Vampires of Skyrim.esp", "Sacrosanct Vampires of Skyrim")] {
        assert_eq!(mo2tools::master_search_terms(name), terms);
    }
}

#[test]
fn plugins_are_placed_before_generated_patches() {
    let m = mo2();
    m.plugins(&["*A.esp", "*Sacrosanct.esp", "*B.esp", "*Race Forward Patch.esp", "*Lists.esp"]);
    mo2tools::place_before(&m.cfg, &strings(&["Sacrosanct.esp", "New.esp"]), "Race Forward Patch.esp").unwrap();
    assert_eq!(m.read("profiles/P/plugins.txt"), "# x\r\n*A.esp\r\n*B.esp\r\n*Sacrosanct.esp\r\n*New.esp\r\n*Race Forward Patch.esp\r\n*Lists.esp\r\n");
    let order = m.lines("profiles/P/loadorder.txt");
    assert_eq!(order.iter().position(|l| l == "New.esp").unwrap() + 1, order.iter().position(|l| l == "Race Forward Patch.esp").unwrap());
    m.mo2_runs(true);
    assert!(mo2tools::place_before(&m.cfg, &strings(&["A.esp"]), "B.esp").is_err());
}

#[test]
fn a_profile_is_backed_up_under_a_tidy_name() {
    let m = mo2();
    m.plugins(&["*A.esp"]);
    let mut made = mo2tools::backup_profile(&m.cfg, "before firefox").unwrap();
    made.sort();
    assert_eq!(made, ["loadorder.txt.pre-before-firefox", "modlist.txt.pre-before-firefox", "plugins.txt.pre-before-firefox"]);
}

#[test]
fn only_installed_archives_are_cleaned_away() {
    let m = mo2();
    m.archive("Done-1-1.zip", &[("a.esp", b"p")]);
    m.write("mods/Done/meta.ini", "[General]\nmodid=1\ninstallationFile=Done-1-1.zip\n");
    m.zip("Held-2-1.zip", &[("b.esp", b"p")]);
    let size = std::fs::metadata(m.downloads.join("Done-1-1.zip")).unwrap().len();
    let trial = mo2tools::clean_downloads(&m.cfg, true).unwrap();
    assert!(trial["archives"] == json!(["Done-1-1.zip"]) && trial["bytes"] == size && m.exists("downloads/Done-1-1.zip"));
    mo2tools::clean_downloads(&m.cfg, false).unwrap();
    assert_eq!(names(&m.downloads), ["Held-2-1.zip"]);
}

#[test]
fn pruning_keeps_tool_folders_and_lod_resources() {
    let m = mo2();
    for name in ["Old Mod", "Tool Mod", "DynDOLOD Resources SE", "Enabled", ".nexus-auto-dl-123"] {
        m.write(&format!("mods/{name}/x.txt"), "data");
    }
    m.executables(&[("Tool", &m.mods.join("Tool Mod/tool.exe").to_string_lossy().replace('\\', "/"))]);
    m.modlist(&["+Enabled", "-Old Mod", "-Tool Mod", "-DynDOLOD Resources SE", "-Sep_separator"]);
    let rows = mo2tools::prunable_mods(&m.cfg).unwrap();
    let kept = |name: &str| rows.iter().find(|r| r["name"] == name).map(|r| r["kept"].as_str().unwrap());
    assert_eq!((rows.len(), kept("Old Mod"), kept(".nexus-auto-dl-123")), (4, Some(""), Some("")));
    assert_eq!((kept("Tool Mod"), kept("DynDOLOD Resources SE")), (Some("an MO2 tool runs from it"), Some("LOD generation resource")));
    assert_eq!(mo2tools::prune(&m.cfg, &strings(&["Old Mod", "Tool Mod", "Enabled"])).unwrap(),
               json!({"deleted": ["Old Mod"], "refused": ["Tool Mod", "Enabled"]}));
    assert!(!m.exists("mods/Old Mod") && m.exists("mods/Tool Mod/x.txt") && m.exists("mods/Enabled/x.txt"));
    let list = m.read("profiles/P/modlist.txt");
    assert!(!list.contains("Old Mod") && list.contains("-Tool Mod"));
}

// ----- BSA archives -----------------------------------------------------------------------------
fn make_bsa(files: &[(&str, &str, &[u8])], version: u32, pack: bool) -> Vec<u8> {
    let mut folders: Vec<(&str, Vec<(&str, Vec<u8>)>)> = Vec::new();
    for (folder, name, data) in files {
        let blob = if pack {
            let mut out = (data.len() as u32).to_le_bytes().to_vec();
            if version == 105 {
                let mut lz = lz4_flex::frame::FrameEncoder::new(Vec::new());
                lz.write_all(data).unwrap();
                out.extend(lz.finish().unwrap());
            } else {
                let mut z = flate2::write::ZlibEncoder::new(Vec::new(), Default::default());
                z.write_all(data).unwrap();
                out.extend(z.finish().unwrap());
            }
            out
        } else { data.to_vec() };
        match folders.iter_mut().find(|f| f.0 == *folder) {
            Some(f) => f.1.push((name, blob)),
            None => folders.push((folder, vec![(name, blob)])),
        }
    }
    let record = if version == 105 { 24 } else { 16 };
    let file_names: Vec<u8> = folders.iter().flat_map(|f| &f.1).flat_map(|(n, _)| [n.as_bytes(), b"\0"].concat()).collect();
    let header = 36 + record * folders.len();
    let block: usize = folders.iter().map(|(n, l)| n.len() + 2 + 16 * l.len()).sum();
    let mut out = b"BSA\0".to_vec();
    for n in [version, 36, 3 | if pack { 4 } else { 0 }, folders.len() as u32, files.len() as u32,
              folders.iter().map(|f| f.0.len() as u32 + 1).sum(), file_names.len() as u32, 0] {
        out.extend(n.to_le_bytes());
    }
    let mut offset = header;
    for (name, list) in &folders {
        out.extend([0; 8]);
        out.extend((list.len() as u32).to_le_bytes());
        if version == 105 {
            out.extend([0; 4]);
            out.extend((offset as u64).to_le_bytes());
        } else {
            out.extend((offset as u32).to_le_bytes());
        }
        offset += name.len() + 2 + 16 * list.len();
    }
    let mut at = header + block + file_names.len();
    for (name, list) in &folders {
        out.push(name.len() as u8 + 1);
        out.extend(name.as_bytes());
        out.push(0);
        for (_, blob) in list {
            out.extend([0; 8]);
            out.extend((blob.len() as u32).to_le_bytes());
            out.extend((at as u32).to_le_bytes());
            at += blob.len();
        }
    }
    out.extend(file_names);
    folders.iter().flat_map(|f| &f.1).for_each(|(_, blob)| out.extend(blob));
    out
}

#[test]
fn archives_are_listed_and_extracted_in_every_format() {
    for (version, pack) in [(105, false), (105, true), (104, true)] {
        let m = mo2();
        let text = b"AAAA".repeat(50);
        let f = m.write("Mod.bsa", make_bsa(&[("scripts", "a.pex", &text), ("meshes\\x", "b.nif", b"nif")], version, pack));
        assert_eq!(bsa::list_files(&f).unwrap(), ["scripts\\a.pex", "meshes\\x\\b.nif"]);
        assert_eq!(bsa::extract(&f, &|r| r.starts_with("scripts\\"), &m.root.join("out")).unwrap(), ["scripts\\a.pex"]);
        assert!(std::fs::read(m.root.join("out/scripts/a.pex")).unwrap() == text && !m.exists("out/meshes"));
    }
    let m = mo2();
    assert!(bsa::list_files(&m.write("x.bsa", [b"BTDX".as_slice(), &[0; 40]].concat())).is_err());
    let whole = make_bsa(&[("scripts", "a.pex", b"data")], 105, true);
    for cut in [10, 40, 70, whole.len() - 2] { // damaged files are an error, never a crash
        assert!(bsa::extract(&m.write("x.bsa", &whole[..cut]), &|_| true, &m.root.join("out")).is_err());
    }
}

#[test]
fn archived_scripts_under_lower_loose_files_are_found_and_fixed() {
    let m = mo2();
    m.write("mods/Sacrosanct/Sacrosanct.esp", plugin(&[]));
    m.write("mods/Sacrosanct/Sacrosanct.bsa", make_bsa(&[("scripts", "playervampirequestscript.pex", b"sac"), ("scripts", "other.pex", b"o")], 105, true));
    m.write("mods/Sacrosanct/Unloaded.bsa", make_bsa(&[("scripts", "x.pex", b"x")], 105, false));
    m.write("mods/RaceCompatibility/scripts/PlayerVampireQuestScript.pex", "rc");
    m.write("mods/Top Mod/scripts/other.pex", "top"); // higher priority: an intended override
    m.modlist(&["+Top Mod", "+Sacrosanct", "+RaceCompatibility"]);
    m.plugins(&["*Sacrosanct.esp"]);
    assert_eq!(Value::from(mo2tools::script_shadowing(&m.cfg)), json!([{
        "mod": "Sacrosanct", "archive": "Sacrosanct.bsa", "scripts": ["playervampirequestscript.pex"], "by": ["RaceCompatibility"]}]));
    assert_eq!(mo2tools::unshadow(&m.cfg, "Sacrosanct").unwrap(), json!({"mod": "Sacrosanct - Loose Scripts", "scripts": 2}));
    assert_eq!(m.read("mods/Sacrosanct - Loose Scripts/scripts/playervampirequestscript.pex"), "sac");
    assert_eq!(m.lines("profiles/P/modlist.txt")[1..4], ["+Top Mod", "+Sacrosanct - Loose Scripts", "+Sacrosanct"]);
    assert!(mo2tools::script_shadowing(&m.cfg).is_empty());
}
