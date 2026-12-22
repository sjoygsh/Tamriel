//! Installing is all or nothing, never overwrites, and leaves to MO2 what it
//! cannot judge.
use crate::support::*;
use serde_json::{json, Value};
use tamriel::installer::{self, Options};
use tamriel::parser::Entry;
use tamriel::{fomod, persistence, Res};

fn install(m: &Mo2, name: &str) -> Res<Value> { installer::install(&m.cfg, name, Options::default()) }
fn enable(m: &Mo2, name: &str) -> Value { installer::install(&m.cfg, name, Options { enabled: true, ..Options::default() }).unwrap() }
fn status(m: &Mo2, name: &str) -> String { installer::inspect_archive(&m.cfg, name).unwrap().status }
fn text<'a>(v: &'a Value, key: &str) -> &'a str { v[key].as_str().unwrap() }

#[test]
fn an_archive_is_unwrapped_and_listed_with_the_old_profile_kept() {
    let m = mo2();
    m.write("profiles/P/modlist.txt", "# Existing profile\r\n+Existing Mod\r\n");
    let a = m.archive("Test-123-1.zip", &[("Wrapper/Data/Test.esp", b"plugin"), ("Wrapper/Data/textures/x.dds", b"texture")]);
    assert_eq!(status(&m, &a), "ready");
    assert_eq!(install(&m, &a).unwrap()["status"], "installed");
    assert_eq!((m.read("mods/Test Mod/Test.esp"), m.read("mods/Test Mod/textures/x.dds")), ("plugin".into(), "texture".into()));
    let meta = m.read("mods/Test Mod/meta.ini");
    assert!(meta.contains("modid=123") && meta.contains("1\\fileid=456"));
    assert_eq!(m.read("profiles/P/modlist.txt"), "# Existing profile\r\n-Test Mod\r\n+Existing Mod\r\n");
    assert!(m.read("downloads/Test-123-1.zip.meta").contains("installed=true"));
    let backups = || names(&m.prof).into_iter().filter(|n| n.ends_with(".bak")).collect::<Vec<_>>();
    assert_eq!(backups().len(), 1);
    assert_eq!(m.read(&format!("profiles/P/{}", backups()[0])), "# Existing profile\r\n+Existing Mod\r\n");
    assert!(text(&install(&m, &a).unwrap(), "status").starts_with("installed:") && backups().len() == 1);
    // Staging never leaves a folder MO2 would list as a mod.
    assert_eq!(names(&m.mods), ["Test Mod"]);
}

#[test]
fn layouts_nobody_can_judge_are_left_to_mo2() {
    for files in [&[("skse64_loader.exe", b"x".as_slice()), ("Data/Test.esp", b"p")][..], &[("00 Core/Test.esp", b"p"), ("01 Option/Test.esp", b"p")],
                  &[("readme.txt", b"docs only")], &[("fomod/Script.cs", b"c"), ("Test.esp", b"p")]] {
        let m = mo2();
        let a = m.archive("T-1-1.zip", files);
        assert!(text(&install(&m, &a).unwrap(), "status").starts_with("manual:"), "{files:?}");
        assert!(names(&m.mods).is_empty() && m.read("profiles/P/modlist.txt") == "# MO2\r\n");
    }
    // Unless a person has looked and says where the data starts.
    let m = mo2();
    let a = m.archive("T-1-1.zip", &[("00 Core/Test.esp", b"plugin"), ("01 Option/Test.esp", b"other"), ("readme.txt", b"x")]);
    installer::install(&m.cfg, &a, Options { root: Some("00 Core"), ..Options::default() }).unwrap();
    assert_eq!(m.read("mods/Test Mod/Test.esp"), "plugin");
}

#[test]
fn ordinary_extras_do_not_make_an_archive_manual() {
    for files in [&[("fomod/screenshot.jpg", b"i".as_slice()), ("Test.esp", b"p")][..], &[("Data/Test.esp", b"p"), ("readme.txt", b"d")],
                  &[("meshes/actors/x.nif", b"m"), ("info.json", b"{}")]] {
        let m = mo2();
        let a = m.archive("T-1-1.zip", files);
        assert_eq!(install(&m, &a).unwrap()["status"], "installed", "{files:?}");
    }
    // A patch packed as patch/... with a preview image at the root.
    let m = mo2();
    let a = m.archive("T-1-1.zip", &[("patch/Fleet UBE patch.esp", b"p"), ("patch/meshes/!UBE/a.nif", b"m"),
                                     ("patch/CalienteTools/BodySlide/SliderSets/x.osp", b"o"), ("preview.png", b"i")]);
    install(&m, &a).unwrap();
    assert_eq!(names(&m.mods.join("Test Mod")), ["CalienteTools", "Fleet UBE patch.esp", "meshes", "meta.ini"]);
}

#[test]
fn unsafe_paths_and_links_are_refused() {
    for bad in ["../escape.esp", "/absolute.esp", "C:/escape.esp", "folder/../../escape.esp", "folder/file:stream", "CON.esp",
                "folder./file.esp", r"..\escape.esp"] {
        let m = mo2();
        let a = m.archive("T-1-1.zip", &[(bad, b"bad")]);
        assert!(install(&m, &a).is_err() && names(&m.mods).is_empty(), "{bad}");
        assert!(!m.exists("escape.esp") && !m.exists("mods/escape.esp"));
    }
    let m = mo2();
    let mut zip = zip::ZipWriter::new(std::fs::File::create(m.downloads.join("L-1-1.zip")).unwrap());
    zip.add_symlink("link", "../outside", zip::write::SimpleFileOptions::default()).unwrap();
    zip.finish().unwrap();
    assert!(install(&m, "L-1-1.zip").unwrap_err().contains("link"));
}

#[test]
fn nothing_is_overwritten_and_failures_leave_no_trace() {
    let m = mo2();
    let a = m.archive("T-1-1.zip", &[("Test.esp", b"new")]);
    m.write("mods/test mod/Test.esp", "old");
    assert!(text(&install(&m, &a).unwrap(), "status").starts_with("installed:") && m.read("mods/test mod/Test.esp") == "old");

    let m = mo2();
    let a = m.archive("T-1-1.zip", &[("Test.esp", b"p")]);
    m.mo2_runs(true);
    assert!(install(&m, &a).unwrap_err().contains("Close MO2"));
    m.mo2_runs(false);
    // The profile cannot be written: the new mod folder goes away again.
    std::fs::remove_file(m.prof.join("modlist.txt")).unwrap();
    std::fs::create_dir(m.prof.join("modlist.txt")).unwrap();
    assert!(install(&m, &a).is_err() && names(&m.mods).is_empty());
}

#[test]
fn an_archive_installed_under_another_name_is_not_offered_again() {
    let m = mo2();
    let new_style = "Better Jumping NG 18967 1.9.5 2026-09-21T02-41Z oPpNfUSBd.zip";
    m.zip(new_style, &[("SKSE/Plugins/BetterJumping.dll", b"x")]);
    let item = installer::inspect_archive(&m.cfg, new_style).unwrap();
    assert_eq!((item.mod_id, item.folder.as_str(), item.status.as_str()), (18967, "Better Jumping NG", "ready"));
    let name = "SkyUI_5_2_SE-12604-5-2SE.zip";
    m.zip(name, &[("SkyUI_SE.esp", b"x")]);
    assert_eq!(status(&m, name), "ready");
    m.write("mods/My UI/meta.ini", format!("[General]\nmodid=12604\ninstallationFile=D:/dl/{}\n", name.to_uppercase()));
    let row = installer::preview(&m.cfg).into_iter().find(|r| r["archive"] == name).unwrap();
    assert!(text(&row, "status").starts_with("installed:") && text(&install(&m, name).unwrap(), "status").starts_with("installed:"));
    assert_eq!(names(&m.mods), ["My UI"]);
}

#[cfg(unix)]
#[test]
fn seven_zip_listings_are_read_once_and_links_refused() {
    use std::os::unix::fs::PermissionsExt;
    let m = mo2();
    let tool = m.write("7z", format!("#!/bin/sh\necho \"$@\" >> '{0}/calls'\ncat '{0}/listing'\n", m.root.display()));
    std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
    m.cfg.set("sevenzip_path", tool.to_string_lossy().into_owned());
    m.write("listing", "Path = Données/textures/épée.dds\nSize = 10\nAttributes = A\n\nPath = Données\nSize = 0\nAttributes = D\n");
    m.write("downloads/One-1-1.7z", "7z");
    m.write("downloads/Two-2-1.7z", "7z");
    for _ in 0..2 {
        assert!(installer::preview(&m.cfg).iter().all(|r| r["status"] == "ready"));
    }
    let calls = m.lines("calls");
    assert!(calls.len() == 2 && calls[0].contains("-sccUTF-8"));
    m.write("listing", "Path = a.esp\nSize = 1\nAttributes = A\nSymbolic Link = C:\\Windows\n");
    m.write("downloads/Bad-3-1.7z", "7zz");
    assert!(status(&m, "One-1-1.7z") == "ready" && installer::inspect_archive(&m.cfg, "Bad-3-1.7z").map_or_else(|e| e, |i| i.status).contains("link"));
}

// ----- FOMOD ------------------------------------------------------------------------------
const FOMOD: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<config><moduleName>Test</moduleName>
<requiredInstallFiles><folder source="Core" destination=""/></requiredInstallFiles>
<installSteps><installStep name="Options"><optionalFileGroups>
 <group name="Weather" type="SelectExactlyOne"><plugins>
  <plugin name="Vanilla"><files><file source="w/vanilla.esp" destination="Weather.esp"/></files>
   <typeDescriptor><type name="Recommended"/></typeDescriptor></plugin>
  <plugin name="NAT 3"><conditionFlags><flag name="nat">on</flag></conditionFlags>
   <files><file source="w/nat.esp" destination="Weather.esp"/></files>
   <typeDescriptor><type name="Optional"/></typeDescriptor></plugin>
 </plugins></group>
 <group name="Patches" type="SelectAny"><plugins>
  <plugin name="Existing Mod patch"><files><folder source="patch" destination="meshes"/></files>
   <typeDescriptor><dependencyType><defaultType name="Optional"/><patterns><pattern>
    <dependencies><fileDependency file="Existing.esp" state="Active"/></dependencies><type name="Recommended"/>
   </pattern></patterns></dependencyType></typeDescriptor></plugin>
  <plugin name="Absent Mod patch"><files><file source="absent.esp"/></files>
   <typeDescriptor><dependencyType><defaultType name="Optional"/><patterns><pattern>
    <dependencies><fileDependency file="Absent.esp" state="Active"/></dependencies><type name="Recommended"/>
   </pattern></patterns></dependencyType></typeDescriptor></plugin>
 </plugins></group>
</optionalFileGroups></installStep>
<installStep name="Hidden"><visible><flagDependency flag="nat" value="off"/></visible><optionalFileGroups>
 <group name="Never" type="SelectAll"><plugins><plugin name="Never"><files><file source="absent.esp"/></files>
  <typeDescriptor><type name="Optional"/></typeDescriptor></plugin></plugins></group>
</optionalFileGroups></installStep></installSteps>
<conditionalFileInstalls><patterns><pattern>
 <dependencies><flagDependency flag="nat" value="on"/></dependencies>
 <files><file source="w/nat.ini" destination="nat.ini"/></files></pattern></patterns></conditionalFileInstalls>
</config>"#;

fn with_fomod(m: &Mo2) -> String {
    m.archive("T-1-1.zip", &[("Wrap/fomod/ModuleConfig.xml", FOMOD.as_bytes()), ("Wrap/Core/textures/a.dds", b"core"),
                             ("Wrap/w/vanilla.esp", b"vanilla"), ("Wrap/w/nat.esp", b"nat"), ("Wrap/w/nat.ini", b"ini"),
                             ("Wrap/patch/x.nif", b"patch"), ("Wrap/absent.esp", b"absent")])
}

#[test]
fn a_fomod_takes_what_its_installer_recommends() {
    let m = mo2();
    m.write("mods/Existing Mod/Existing.esp", "plugin");
    m.modlist(&["+Existing Mod"]);
    let a = with_fomod(&m);
    let expected = json!(["Weather: Vanilla", "Patches: Existing Mod patch"]);
    assert!(status(&m, &a).starts_with("ready: FOMOD") && installer::fomod_plan(&m.cfg, &a, "").unwrap()["chosen"] == expected);
    assert_eq!(install(&m, &a).unwrap()["chosen"], expected);
    assert_eq!(names(&m.mods.join("Test Mod")), ["Weather.esp", "meshes", "meta.ini", "textures"]);
    assert_eq!(m.read("mods/Test Mod/Weather.esp"), "vanilla");
}

#[test]
fn a_fomod_follows_preferred_terms() {
    let m = mo2();
    let a = with_fomod(&m);
    m.cfg.set("fomod_prefer", "NAT 3");
    assert_eq!(install(&m, &a).unwrap()["chosen"], json!(["Weather: NAT 3"]));
    assert!(m.read("mods/Test Mod/Weather.esp") == "nat" && m.exists("mods/Test Mod/nat.ini"));

    let pick = |prefer: &str| fomod::plan(FOMOD.as_bytes(), &|_: &str| true, prefer).unwrap().chosen();
    assert_eq!(pick(""), ["Weather: Vanilla", "Patches: Existing Mod patch", "Patches: Absent Mod patch"]);
    assert_eq!(pick("!Absent, =NAT 3"), ["Weather: NAT 3", "Patches: Existing Mod patch"]);
    assert_eq!(pick("=NAT"), pick("")); // "=" needs the whole option name
    assert_eq!(pick("!Vanilla")[0], "Weather: NAT 3"); // avoided, so the other one is taken
}

#[test]
fn options_saved_for_one_archive_come_first_and_can_be_forgotten() {
    let m = mo2();
    let a = with_fomod(&m);
    let chosen = |prefer| installer::fomod_plan(&m.cfg, &a, prefer).unwrap()["chosen"][0].clone();
    installer::set_fomod_choice(&m.cfg, &a, "=NAT 3");
    assert_eq!(chosen("=Vanilla"), "Weather: NAT 3");
    installer::set_fomod_choice(&m.cfg, &a, "");
    assert!(installer::fomod_choices(&m.cfg).is_empty() && chosen("") == "Weather: Vanilla");
}

#[test]
fn odd_fomods_install_wholly_or_not_at_all() {
    let m = mo2();
    let a = m.archive("T-1-1.zip", &[("fomod/ModuleConfig.xml", b"choices"), ("Test.esp", b"p")]);
    assert!(install(&m, &a).is_err() && names(&m.mods).is_empty());
    let xml = r#"<?xml version="1.0"?><config><moduleName>Test</moduleName><requiredInstallFiles>
        <folder source="Data" destination=""/><file source="Read me.txt" destination=""/></requiredInstallFiles></config>"#;
    let a = m.archive("U-1-1.zip", &[("fomod/ModuleConfig.xml", xml.as_bytes()), ("Data/textures/t.dds", b"tex"), ("Read me.txt", b"readme")]);
    install(&m, &a).unwrap();
    assert!(m.exists("mods/Test Mod/textures/t.dds") && m.read("mods/Test Mod/Read me.txt") == "readme");
}

// ----- where it goes --------------------------------------------------------------------------
fn placed(m: &Mo2, section: &str, file_id: Option<i64>, file_name: &str) {
    let line = |id, section: &str, order| Entry { mod_id: Some(id), name: "Test line".into(), section: section.into(), order, ..Entry::default() };
    persistence::remember_placements(&m.cfg, &[
        line(1, "Fixes", 0), Entry { file_id, file_name: file_name.into(), ..line(123, section, 1) }]);
    m.modlist(&["+Top", "-Outputs_separator", "+Fix B", "+Fix A", "-Fixes_separator", "+Base", "-Base_separator"]);
}

#[test]
fn a_mod_goes_last_in_the_section_its_header_named() {
    let m = mo2();
    placed(&m, "Fixes", None, "");
    let a = m.archive("T-1-1.zip", &[("Test.esp", b"p")]);
    enable(&m, &a);
    assert_eq!(m.lines("profiles/P/modlist.txt"), ["# MO2", "+Top", "-Outputs_separator", "+Test Mod", "+Fix B", "+Fix A",
                                                    "-Fixes_separator", "+Base", "-Base_separator"]);
    // A header MO2 does not have yet is made after the one before it.
    let m = mo2();
    placed(&m, "Landscape", None, "");
    let a = m.archive("T-1-1.zip", &[("Test.esp", b"p")]);
    install(&m, &a).unwrap();
    assert_eq!(m.lines("profiles/P/modlist.txt")[2..6], ["-Outputs_separator", "-Test Mod", "-Landscape_separator", "+Fix B"]);
    assert!(m.exists("mods/Landscape_separator/meta.ini"));
    // A line that named one file of a mod gives it that file's name.
    let m = mo2();
    placed(&m, "Fixes", Some(456), "Patch for X");
    let a = m.archive("T-1-1.zip", &[("Test.esp", b"p")]);
    assert_eq!(install(&m, &a).unwrap()["folder"], "Patch for X");
}

#[test]
fn an_enabled_mod_has_its_plugins_activated_in_mod_order() {
    let m = mo2();
    placed(&m, "Fixes", None, "");
    for (path, name) in [("Top", "Top.esp"), ("Fix A", "FixA.esp"), ("Base", "Base.esm")] {
        m.write(&format!("mods/{path}/{name}"), "plugin");
    }
    m.write("profiles/P/plugins.txt", "# MO2\n*Base.esm\n*FixA.esp\n*Top.esp\n");
    m.write("profiles/P/loadorder.txt", "# MO2\nSkyrim.esm\nBase.esm\nFixA.esp\nTop.esp\n");
    let a = m.archive("T-1-1.zip", &[("Test.esp", b"p"), ("Master.esm", b"p")]);
    assert_eq!(enable(&m, &a)["plugins"], json!(["Master.esm", "Test.esp"]));
    assert_eq!(m.lines("profiles/P/plugins.txt"), ["# MO2", "*Base.esm", "*Master.esm", "*FixA.esp", "*Test.esp", "*Top.esp"]);
    assert_eq!(m.lines("profiles/P/loadorder.txt"), ["# MO2", "Skyrim.esm", "Base.esm", "Master.esm", "FixA.esp", "Test.esp", "Top.esp"]);
}

#[test]
fn a_disabled_mod_leaves_plugins_alone_and_remove_deletes_the_archive() {
    let m = mo2();
    m.write("profiles/P/plugins.txt", "# MO2\n");
    let a = m.archive("T-1-1.zip", &[("Test.esp", b"p")]);
    assert_eq!(installer::install(&m.cfg, &a, Options { remove: true, ..Options::default() }).unwrap()["removed"], true);
    assert!(m.read("profiles/P/plugins.txt") == "# MO2\n" && names(&m.downloads).is_empty());
}

#[test]
fn plugins_are_listed_after_their_masters() {
    let m = mo2();
    m.write("profiles/P/plugins.txt", "# MO2\n");
    // The patch sorts before its own mod's main plugin by name.
    let a = m.archive("T-123-1.zip", &[("Main - Patch.esp", &plugin(&["Main.esp", "Later.esp"])), ("Main.esp", &plugin(&["Skyrim.esm"]))]);
    enable(&m, &a);
    assert_eq!(m.lines("profiles/P/plugins.txt"), ["# MO2", "*Main.esp", "*Main - Patch.esp"]);
    assert_eq!(installer::plugin_masters(&m.mods.join("Test Mod/Main - Patch.esp")), ["Main.esp", "Later.esp"]);
    // The other master arrives with a later mod: the patch moves behind it.
    let a = m.archive("Later-124-1.zip", &[("Later.esp", &plugin(&[]))]);
    m.write("downloads/Later-124-1.zip.meta", "[General]\nmodID=124\nfileID=1\nmodName=Later Mod\n");
    enable(&m, &a);
    let order = m.lines("profiles/P/plugins.txt");
    let at = |name: &str| order.iter().position(|l| l == name).unwrap();
    assert!(at("*Main - Patch.esp") > at("*Later.esp") && at("*Main - Patch.esp") > at("*Main.esp"));
    m.write("profiles/P/plugins.txt", "# MO2\n*Main - Patch.esp\n*Main.esp\n*Later.esp\n");
    assert!(installer::repair_plugin_order(&m.cfg).unwrap().contains(&"plugins.txt".to_string()));
    assert_eq!(m.lines("profiles/P/plugins.txt").last().unwrap(), "*Main - Patch.esp");
}

#[test]
fn install_all_follows_list_order_and_skips_what_is_held() {
    let m = mo2();
    let mut entries = Vec::new();
    for (order, name) in ["Held", "Alpha", "Beta"].iter().enumerate() {
        let id = order as i64 + 1;
        m.zip(&format!("{name}-{id}-1.zip"), &[(&format!("{name}.esp"), b"p")]);
        entries.push(Entry { mod_id: Some(id), name: name.to_string(), section: "S".into(), order: order as i64, ..Entry::default() });
    }
    m.zip("Manual-9-1.zip", &[("readme.txt", b"d")]);
    persistence::remember_placements(&m.cfg, &entries);
    let (api, screen) = api(&m, Site::default());
    assert_eq!(ask(&api, "install_all", json!([true, "", false, ["Held-1-1.zip"]]))["ok"], true);
    screen.wait("Installed 2 of 2 ready archive(s).");
    let said = screen.0.lock().unwrap().join("\n");
    assert!(said.find("Installed Alpha").unwrap() < said.find("Installed Beta").unwrap());
    assert_eq!(names(&m.mods), ["Alpha", "Beta", "S_separator"]);
}
