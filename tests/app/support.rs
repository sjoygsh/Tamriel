use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use tamriel::api::{Api, Ui};
use tamriel::cdp::{Page, Target};
use tamriel::config::Config;
use tamriel::nexus_api::{Catalog, Requirement};
use tamriel::util::Clock;
use tamriel::Res;

/// An MO2 instance: profiles/P, mods, downloads, Stock Game/Data, ModOrganizer.ini.
pub struct Mo2 {
    _tmp: tempfile::TempDir,
    pub cfg: Arc<Config>,
    pub root: PathBuf,
    pub prof: PathBuf,
    pub mods: PathBuf,
    pub downloads: PathBuf,
    pub game: PathBuf,
}

pub fn mo2() -> Mo2 {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    let cfg = Config::at(root.join("data"));
    let m = Mo2 { prof: root.join("profiles/P"), mods: root.join("mods"), downloads: root.join("downloads"),
                  game: root.join("Stock Game"), cfg: Arc::new(cfg), root, _tmp: tmp };
    for folder in [&m.prof, &m.mods, &m.downloads, &m.game.join("Data")] {
        std::fs::create_dir_all(folder).unwrap();
    }
    for (key, path) in [("downloads_dir", &m.downloads), ("mods_dir", &m.mods), ("modlist_path", &m.prof.join("modlist.txt")),
                        ("nxm_log", &m.root.join("nxm.log"))] {
        m.cfg.set(key, path.to_string_lossy().into_owned());
    }
    for key in ["rate_limit_wait", "delay_between"] {
        m.cfg.set(key, 0.0);
    }
    m.cfg.set("nexus_api_key", "TEST_KEY");
    m.cfg.set("group_pages", "");
    m.write("profiles/P/modlist.txt", "# MO2\r\n");
    m.write("profiles/P/settings.ini", "[General]\nLocalSettings=true\n");
    m.executables(&[]);
    m
}

impl Mo2 {
    pub fn write(&self, path: &str, content: impl AsRef<[u8]>) -> PathBuf {
        let path = self.root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, content).unwrap();
        path
    }
    pub fn read(&self, path: &str) -> String { std::fs::read_to_string(self.root.join(path)).unwrap() }
    pub fn lines(&self, path: &str) -> Vec<String> { self.read(path).lines().map(String::from).collect() }
    pub fn exists(&self, path: &str) -> bool { self.root.join(path).exists() }

    pub fn executables(&self, list: &[(&str, &str)]) {
        let mut ini = format!("[General]\ngamePath=@ByteArray({})\n\n[customExecutables]\nsize={}\n",
                              self.game.to_string_lossy().replace('\\', "\\\\"), list.len());
        for (i, (title, binary)) in list.iter().enumerate() {
            ini += &format!("{0}\\binary={binary}\n{0}\\title={title}\n", i + 1);
        }
        self.write("ModOrganizer.ini", ini);
    }
    pub fn modlist(&self, lines: &[&str]) {
        self.write("profiles/P/modlist.txt", format!("# MO2\r\n{}\r\n", lines.join("\r\n")));
    }
    /// plugins.txt and a loadorder.txt with the same plugins.
    pub fn plugins(&self, lines: &[&str]) {
        self.write("profiles/P/plugins.txt", format!("# x\r\n{}\r\n", lines.join("\r\n")));
        self.write("profiles/P/loadorder.txt", format!("{}\r\n", lines.join("\r\n").replace('*', "")));
    }
    /// A zip in Downloads, with MO2's .meta beside it.
    pub fn archive(&self, name: &str, files: &[(&str, &[u8])]) -> String {
        self.zip(name, files);
        self.write(&format!("downloads/{name}.meta"), "[General]\nmodID=123\nfileID=456\nmodName=Test Mod\nversion=1.0\n");
        name.into()
    }
    pub fn zip(&self, name: &str, files: &[(&str, &[u8])]) {
        let mut zip = zip::ZipWriter::new(std::fs::File::create(self.downloads.join(name)).unwrap());
        for (path, content) in files {
            zip.start_file(*path, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(content).unwrap();
        }
        zip.finish().unwrap();
    }
    pub fn mo2_runs(&self, yes: bool) { self.cfg.pretend_mo2_runs.store(yes, Ordering::Relaxed) }
}

pub fn names(folder: &Path) -> Vec<String> {
    let mut all: Vec<String> = std::fs::read_dir(folder).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    all.sort();
    all
}

/// A plugin file whose header lists these masters.
pub fn plugin(masters: &[&str]) -> Vec<u8> {
    let mut body = Vec::new();
    for m in masters {
        body.extend(b"MAST");
        body.extend((m.len() as u16 + 1).to_le_bytes());
        body.extend(m.as_bytes());
        body.extend(b"\0DATA\x08\0\0\0\0\0\0\0\0\0");
    }
    [b"TES4".as_slice(), &(body.len() as u32).to_le_bytes(), &[0; 16], &body].concat()
}

pub fn strings(list: &[&str]) -> Vec<String> { list.iter().map(|s| s.to_string()).collect() }

/// Time that passes only when someone sleeps; `tick(now)` plays the outside world.
pub struct FakeClock { now: Mutex<f64>, tick: Box<dyn Fn(f64) + Send + Sync> }

pub fn clock(tick: impl Fn(f64) + Send + Sync + 'static) -> FakeClock {
    FakeClock { now: Mutex::new(0.0), tick: Box::new(tick) }
}

impl Clock for FakeClock {
    fn now(&self) -> f64 { *self.now.lock().unwrap() }
    fn sleep(&self, seconds: f64) {
        let now = { let mut now = self.now.lock().unwrap(); *now += seconds; *now };
        (self.tick)(now);
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

/// A scripted browser page.
pub struct FakePage {
    pub answer: Box<dyn Fn(&str, &Value) -> Res<Value> + Send + Sync>,
    pub shown: Box<dyn Fn(&Target) -> bool + Send + Sync>,
    pub clicked: Box<dyn Fn(&Target) + Send + Sync>,
    pub visited: Mutex<Vec<String>>,
    pub links: Mutex<Option<Receiver<String>>>,
}

pub fn page(answer: impl Fn(&str, &Value) -> Res<Value> + Send + Sync + 'static) -> FakePage {
    FakePage { answer: Box::new(answer), shown: Box::new(|_| true), clicked: Box::new(|_| ()), visited: Mutex::default(),
               links: Mutex::new(Some(channel().1)) }
}

impl Page for FakePage {
    fn url(&self) -> String { "https://www.nexusmods.com/".into() }
    fn call(&self, function: &str, arg: Value) -> Res<Value> { (self.answer)(function, &arg) }
    fn goto(&self, url: &str, _: f64) -> Res<()> { self.visited.lock().unwrap().push(url.into()); Ok(()) }
    fn visible(&self, targets: &[Target]) -> bool { targets.iter().any(|t| (self.shown)(t)) }
    fn click(&self, target: Target, _: f64) -> bool {
        let there = (self.shown)(&target);
        if there { (self.clicked)(&target) }
        there
    }
    fn type_text(&self, _: &str) -> Res<()> { Ok(()) }
    fn press_escape(&self) {}
    fn navigations(&self) -> Res<Receiver<String>> { self.links.lock().unwrap().take().ok_or("taken".into()) }
}

#[derive(Default)]
pub struct Site {
    pub names: Vec<(i64, &'static str)>,
    pub downloads: HashMap<i64, i64>,
    pub files: HashMap<i64, Vec<Value>>,
}

impl Catalog for Site {
    fn meta(&self, id: i64) -> Option<Value> {
        let name = self.names.iter().find(|n| n.0 == id)?.1;
        let used = self.downloads.get(&id).copied().unwrap_or(500);
        Some(json!({"mod_id": id, "name": name, "author": "someone", "summary": "", "mod_downloads": used,
                    "mod_unique_downloads": used, "endorsement_count": used / 20, "status": "published",
                    "updated_timestamp": tamriel::util::unix_time() as i64 - 86400 * 30}))
    }
    fn files(&self, id: i64) -> Vec<Value> { self.files.get(&id).cloned().unwrap_or_default() }
    fn requirements(&self, _: &[i64]) -> HashMap<i64, Vec<Requirement>> { HashMap::new() }
}

pub fn file(id: i64, name: &str, category: Option<&str>, chain: i64) -> Value {
    json!({"file_id": id, "name": name, "category_name": category, "file_name": format!("{name}-{id}.7z"),
           "chain": if chain == 0 { id } else { chain }})
}

/// Collects what the app tells its page.
#[derive(Clone, Default)]
pub struct Screen(pub Arc<Mutex<Vec<String>>>);

impl Ui for Screen {
    fn js(&self, code: String) { self.0.lock().unwrap().push(code) }
    fn pick_file(&self) -> Option<PathBuf> { None }
    fn show_nexus(&self) -> bool { true }
}

impl Screen {
    pub fn has(&self, text: &str) -> bool { self.0.lock().unwrap().iter().any(|l| l.contains(text)) }
    /// Wait for a background job to say something.
    pub fn wait(&self, text: &str) {
        for _ in 0..500 {
            if self.has(text) { return }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("never said {text:?}: {:#?}", self.0.lock().unwrap());
    }
}

pub fn api(m: &Mo2, site: Site) -> (Arc<Api>, Screen) { api_at(m, site, clock(|_| ())) }

pub fn api_at(m: &Mo2, site: Site, clock: FakeClock) -> (Arc<Api>, Screen) {
    let screen = Screen::default();
    (Api::with(m.cfg.clone(), Box::new(screen.clone()), Box::new(site), Box::new(clock)), screen)
}

/// Call the app as its page does.
pub fn ask(api: &Arc<Api>, method: &str, args: Value) -> Value { api.call(method, args.as_array().unwrap()).unwrap() }
