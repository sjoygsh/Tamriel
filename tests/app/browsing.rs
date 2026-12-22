//! The download itself, and the browser underneath it.
use crate::support::*;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use tamriel::browser::{self, Kind};
use tamriel::cdp::{by_css, Browser, Page};
use tamriel::downloader::{self, Job};
use tamriel::search;

const LINK: &str = "nxm://skyrimspecialedition/mods/12604/files/1?key=private&expires=1";
type Said = Mutex<Vec<String>>;

fn job<'a>(m: &'a Mo2, clock: &'a FakeClock, log: &'a (dyn Fn(&str, &str) + Sync)) -> Job<'a> {
    Job { cfg: &m.cfg, clock, stop: &|| false, log, open_link: None }
}

#[test]
fn only_the_requested_files_link_is_accepted() {
    let ours = |uri| downloader::matching_nxm(uri, "skyrimspecialedition", 12604, 1);
    assert!(ours(LINK));
    for other in ["https://skyrimspecialedition/mods/12604/files/1", "nxm://othergame/mods/12604/files/1", "nxm://skyrimspecialedition/mods/12604/files/2",
                  "nxm://skyrimspecialedition/mods/12604/files/10", "nxm://evil@skyrimspecialedition/mods/12604/files/1"] {
        assert!(!ours(other), "{other}");
    }
}

#[test]
fn waiting_is_judged_by_progress_not_by_time() {
    let m = mo2();
    let (dir, quiet) = (m.downloads.clone(), |_: &str, _: &str| ());
    m.write("downloads/Big-123-1.7z.unfinished", "");
    let growing = clock(move |now| {
        let part = dir.join("Big-123-1.7z.unfinished");
        if now < 50.0 { std::fs::write(part, vec![b'x'; now as usize]).unwrap() } else if part.exists() { std::fs::rename(part, dir.join("Big-123-1.7z")).unwrap() }
    });
    let wait = |clock: &FakeClock, id, initial: &[String], limit| downloader::wait_for_file(&job(&m, clock, &quiet), id, initial, &HashSet::new(), limit);
    assert_eq!(wait(&growing, 123, &[], 5.0).as_deref(), Some("Big-123-1.7z"));
    // One that does not move fails fast.
    m.write("downloads/Stuck-456-1.7z.unfinished", "");
    let still = clock(|_| ());
    assert_eq!(wait(&still, 456, &[], 5.0), None);
    assert!(tamriel::util::Clock::now(&still) < 10.0);
    let name = "Better Jumping NG 18967 1.9.5 2026-09-21T02-41Z oPpNfUSBd.zip".to_string();
    m.write(&format!("downloads/{name}"), "archive");
    assert_eq!(wait(&clock(|_| ()), 18967, &[], 5.0), Some(name.clone()));
    assert_eq!(wait(&clock(|_| ()), 18967, &[name], 0.0), None);
    let never = clock(|_| panic!("must not sleep"));
    let stopped = Job { stop: &|| true, ..job(&m, &never, &quiet) };
    assert_eq!(downloader::wait_for_file(&stopped, 12604, &[], &HashSet::new(), 1800.0), None);
}

#[test]
fn a_running_download_is_waited_for_and_leftovers_ignored() {
    let m = mo2();
    let dir = m.downloads.clone();
    m.write("downloads/Other-1-1.7z.unfinished", "");
    m.write("downloads/Leftover-2-1.7z.unfinished", "");
    let old = m.write("downloads/Abandoned-3-1.7z.unfinished", "");
    let hour_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    std::fs::File::options().write(true).open(old).unwrap().set_modified(hour_ago).unwrap();
    assert!(!downloader::partials(&m.cfg, Some(60.0)).contains_key("Abandoned-3-1.7z.unfinished"));
    let clock = clock(move |now| {
        let part = dir.join("Other-1-1.7z.unfinished");
        if now < 100.0 { std::fs::write(part, vec![b'x'; now as usize]).unwrap() } else if part.exists() { std::fs::rename(part, dir.join("Other-1-1.7z")).unwrap() }
    });
    let said = Said::default();
    downloader::wait_until_idle(&job(&m, &clock, &|m, _| said.lock().unwrap().push(m.into())));
    assert!(m.exists("downloads/Other-1-1.7z") && said.lock().unwrap().len() == 1);
    assert!(tamriel::util::Clock::now(&clock) < 130.0); // the leftover got 20 quiet seconds
}

/// Download mod 12604, file 1. The page sends `link` at the click number `works`;
/// MO2 finishes the archive when `finish` is set. Returns (done, links opened,
/// clicks, what was said).
fn run(m: &Mo2, works: usize, links: &'static [&'static str], finish: bool, handler: bool) -> (bool, Vec<String>, usize, String) {
    let (tx, rx) = channel();
    let clicks = Arc::new(Mutex::new(0));
    let (count, dir, log_file) = (clicks.clone(), m.downloads.clone(), m.root.join("nxm.log"));
    let page = FakePage {
        shown: Box::new(|t| t.css == "a#slowDownloadButton"), links: Mutex::new(Some(rx)),
        clicked: Box::new(move |_| {
            let mut n = count.lock().unwrap();
            *n += 1;
            if *n == works {
                links.iter().for_each(|l| tx.send(l.to_string()).unwrap());
                if handler {
                    let mut f = std::fs::File::options().append(true).open(&log_file).unwrap();
                    writeln!(f, "\"nxmhandler.exe\" \"{LINK}\"").unwrap();
                }
                if finish { std::fs::write(dir.join("SkyUI-12604-1.zip"), "archive").unwrap() }
            }
        }),
        ..page(|_, _| Ok(Value::Null))
    };
    let (opened, said) = (Said::default(), Said::default());
    let clock = clock(|_| std::thread::sleep(std::time::Duration::from_millis(4)));
    let open = |uri: &str| { opened.lock().unwrap().push(uri.to_string()); Ok(()) };
    let log = |m: &str, _: &str| said.lock().unwrap().push(m.into());
    m.cfg.set("download_timeout", 30);
    let done = downloader::download_file(&Job { open_link: Some(&open), ..job(m, &clock, &log) }, &page, 12604, 1, "SkyUI");
    let clicks = *clicks.lock().unwrap();
    (done, opened.into_inner().unwrap(), clicks, said.into_inner().unwrap().join("\n"))
}

#[test]
fn success_is_the_finished_archive_and_the_link_is_sent_once() {
    let m = mo2();
    let (done, opened, clicks, _) = run(&m, 1, &["nxm://othergame/mods/12604/files/1", LINK, LINK], true, false);
    // MO2 had the archive at once here, so the link may or may not still be sent; never twice.
    assert!(done && opened.len() <= 1 && clicks == 1);
    assert!(m.read("downloads/SkyUI-12604-1.zip.meta").contains("fileID=1"));

    let (done, opened, clicks, _) = run(&mo2(), 1, &[LINK, LINK], false, false);
    assert_eq!((done, opened, clicks), (false, vec![LINK.to_string()], 1)); // handed over is not downloaded
}

#[test]
fn a_link_the_browser_already_handed_over_is_not_sent_again() {
    let m = mo2();
    m.write("nxm.log", format!("\"nxmhandler.exe\" \"{LINK}\"\n")); // an earlier download
    assert!(run(&m, 1, &[LINK], false, true).1.is_empty());
    assert_eq!(run(&m, 1, &[LINK], false, false).1.len(), 1);
}

#[test]
fn a_click_that_did_nothing_is_repeated_until_the_link_comes() {
    let (_, opened, clicks, said) = run(&mo2(), 2, &[LINK], false, false);
    assert!(clicks == 2 && opened.len() == 1 && said.contains("clicking again") && !said.contains("private"));
}

#[test]
fn dialogs_over_the_button_are_dismissed_and_a_page_without_one_fails() {
    let m = mo2();
    let clicked = Arc::new(Said::default());
    let seen = clicked.clone();
    let page = FakePage { shown: Box::new(|t| t.text == "Reject all"), clicked: Box::new(move |t| seen.lock().unwrap().push(t.text.into())),
                          ..page(|_, _| Ok(Value::Null)) };
    assert!(!downloader::download_file(&job(&m, &clock(|_| ()), &|_, _| ()), &page, 1, 2, "x"));
    let clicked = clicked.lock().unwrap();
    assert!(!clicked.is_empty() && clicked.iter().all(|t| t == "Reject all"));
    assert_eq!(page.visited.lock().unwrap()[0], "https://www.nexusmods.com/skyrimspecialedition/mods/1?tab=files&file_id=2&nmm=1");
}

#[test]
fn signed_in_is_what_the_page_shows() {
    let shows = |answers: Vec<Value>| {
        let left = Mutex::new(answers);
        let page = page(move |_, _| { let mut l = left.lock().unwrap(); Ok(if l.len() > 1 { l.remove(0) } else { l[0].clone() }) });
        search::is_logged_in(&page, &clock(|_| ()))
    };
    assert!(shows(vec![Value::Null, Value::Null, true.into()])); // the header came late
    assert!(!shows(vec![Value::Null, false.into()]) && !shows(vec![Value::Null]));
}

// ----- choosing and starting the browser ------------------------------------------------------------
#[test]
fn the_built_in_browser_is_the_default_and_each_has_its_own_profile() {
    let m = mo2();
    for (set, kind) in [("", Kind::Builtin), ("Opera", Kind::Builtin), ("firefox", Kind::Builtin), ("Chrome", Kind::Chrome), ("edge", Kind::Edge)] {
        m.cfg.set("browser", set);
        assert_eq!(Kind::chosen(&m.cfg), kind);
    }
    let dirs: HashSet<_> = [Kind::Builtin, Kind::Edge, Kind::Chrome].map(|k| k.profile_dir(&m.cfg)).into();
    assert!(dirs.len() == 3 && dirs.contains(&m.cfg.file("webview")));
    let exe = m.write("my-chrome.exe", "");
    m.cfg.set("chrome_path", exe.to_string_lossy().into_owned());
    assert_eq!((Kind::Chrome.find_exe(&m.cfg), Kind::Builtin.find_exe(&m.cfg)), (Some(exe), None));
}

#[test]
fn the_app_window_carries_the_debug_port_and_nexus_pages_are_preferred() {
    assert_eq!(browser::webview2_args(None, 9223), "--disable-gpu --remote-debugging-port=9223");
    assert_eq!(browser::webview2_args(Some("--enable-gpu"), 9300), "--enable-gpu --remote-debugging-port=9300");
    assert_eq!(browser::webview2_args(Some("--remote-debugging-port=9555"), 9223), "--remote-debugging-port=9555");
    let pick = |urls: &[&str]| browser::pick_page(&strings(urls));
    assert_eq!(pick(&["edge://newtab", "https://a.b", "https://www.nexusmods.com/x"]), Some(2));
    assert_eq!((pick(&["edge://newtab", "https://example.com"]), pick(&["edge://newtab"]), pick(&[])), (Some(1), Some(0), None));
    // Tamriel's own page shares the browser and must never be driven.
    assert!(!browser::is_nexus_page("http://tamriel.localhost/") && !browser::is_nexus_page("tamriel://localhost/"));
}

#[test]
fn nxm_links_open_without_a_prompt_and_other_preferences_stay() {
    let m = mo2();
    let read = || serde_json::from_str::<Value>(&m.read("EBWebView/Default/Preferences")).unwrap();
    assert!(browser::allow_nxm_links(&m.root));
    assert_eq!(read()["protocol_handler"]["allowed_origin_protocol_pairs"], json!({"https://www.nexusmods.com": {"nxm": true}}));
    m.write("EBWebView/Default/Preferences", r#"{"profile":{"name":"x"},"protocol_handler":{"allowed_origin_protocol_pairs":{"https://a.b":{"steam":true}}}}"#);
    assert!(browser::allow_nxm_links(&m.root) && !browser::allow_nxm_links(&m.root));
    assert_eq!(read()["profile"]["name"], "x");
    assert_eq!(read()["protocol_handler"]["allowed_origin_protocol_pairs"]["https://a.b"]["steam"], true);
}

// ----- the DevTools client --------------------------------------------------------------------------------
/// A stand-in browser: answers /json/version, then one WebSocket.
fn devtools() -> (u16, Arc<Mutex<Vec<Value>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let asked = Arc::new(Mutex::new(Vec::new()));
    let log = asked.clone();
    std::thread::spawn(move || {
        let (mut http, _) = listener.accept().unwrap();
        let _ = http.read(&mut [0; 4096]).unwrap();
        let body = format!("{{\"webSocketDebuggerUrl\":\"ws://127.0.0.1:{port}/devtools/browser/x\"}}");
        write!(http, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
        drop(http);
        let mut ws = tungstenite::accept(listener.accept().unwrap().0).unwrap();
        while let Ok(message) = ws.read() {
            let Ok(text) = message.into_text() else { break };
            let Ok(ask) = serde_json::from_str::<Value>(&text) else { break };
            log.lock().unwrap().push(ask.clone());
            let result = match ask["method"].as_str().unwrap() {
                "Target.getTargets" => json!({"targetInfos": [{"type": "page", "targetId": "T1", "url": "https://www.nexusmods.com/"},
                                                              {"type": "service_worker", "targetId": "W", "url": "x"}]}),
                "Target.attachToTarget" => json!({"sessionId": "S1"}),
                "Runtime.evaluate" => {
                    let code = ask["params"]["expression"].as_str().unwrap();
                    if code.contains("boom") { json!({"exceptionDetails": {"exception": {"description": "Error: boom"}}}) }
                    else if code.contains("scrollIntoView") { json!({"result": {"value": {"found": true, "x": 10, "y": 20, "clear": true}}}) }
                    else { json!({"result": {"value": 42}}) }
                }
                "Input.insertText" => {
                    let event = json!({"method": "Page.frameRequestedNavigation", "sessionId": "S1", "params": {"url": LINK}});
                    ws.send(event.to_string().into()).unwrap();
                    json!({})
                }
                "Browser.close" => break,
                _ => json!({}),
            };
            ws.send(json!({"id": ask["id"], "result": result}).to_string().into()).unwrap();
        }
    });
    (port, asked)
}

#[test]
fn a_page_is_driven_over_the_debug_port() {
    let (port, asked) = devtools();
    let browser = Browser::connect(port).unwrap();
    let pages = browser.pages().unwrap();
    assert_eq!(pages, [("T1".to_string(), "https://www.nexusmods.com/".to_string())]);
    let tab = browser.attach(&pages[0].0).unwrap();
    assert_eq!(tab.call("() => 1", Value::Null).unwrap(), 42);
    assert_eq!(tab.call("() => boom", Value::Null).unwrap_err(), "Error: boom");
    assert!(tab.visible(&[by_css("a")]) && tab.click(by_css("a"), 1.0));
    let kinds: Vec<String> = asked.lock().unwrap().iter().filter(|a| a["method"] == "Input.dispatchMouseEvent")
        .map(|a| { assert!(a["sessionId"] == "S1" && a["params"]["x"] == 10.0); a["params"]["type"].as_str().unwrap().into() }).collect();
    assert_eq!(kinds, ["mouseMoved", "mousePressed", "mouseReleased"]);
    let links = tab.navigations().unwrap();
    tab.type_text("go").unwrap();
    assert_eq!(links.recv_timeout(std::time::Duration::from_secs(5)).unwrap(), LINK);
    // A browser that goes away is an error, not a hang.
    assert!(browser.send(None, "Browser.close", json!({}), 5.0).is_err() && tab.call("() => 1", Value::Null).is_err());
    assert!(!browser::is_debug_port_open(1));
}
