//! Tamriel's windows: the app's own page and the built-in Nexus browser.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use serde_json::{json, Value};
use std::borrow::Cow;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tamriel::api::{Api, Ui, METHODS};
use tamriel::browser::{self, Kind};
use tamriel::cdp::{by_css, by_text, Browser, Page};
use tamriel::config::Config;
use tamriel::downloader::open_with_system;
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy, EventLoopWindowTarget};
use tao::window::{Window, WindowBuilder};
use wry::{http, NewWindowResponse, WebContext, WebView, WebViewBuilder};

/// What other threads ask of the window thread.
enum Ask {
    Js(String),
    /// Evaluate and send back the JSON result.
    Eval(String, Sender<String>),
    ShowNexus,
    Quit(i32),
}

struct Windows(EventLoopProxy<Ask>);

impl Ui for Windows {
    fn js(&self, code: String) {
        let _ = self.0.send_event(Ask::Js(code));
    }
    fn pick_file(&self) -> Option<PathBuf> {
        rfd::FileDialog::new().add_filter("Text files", &["txt"]).add_filter("All files", &["*"]).pick_file()
    }
    fn show_nexus(&self) -> bool {
        self.0.send_event(Ask::ShowNexus).is_ok()
    }
}

/// The page's side of the bridge: `window.tamriel.<name>(...)` returns a promise.
fn bridge() -> String {
    format!(r#"(() => {{
  const waiting = new Map();
  let next = 1;
  window.tamriel = Object.fromEntries({}.map(name => [name, (...args) => new Promise((resolve, reject) => {{
    waiting.set(next, {{resolve, reject}});
    window.ipc.postMessage(JSON.stringify({{id: next++, name, args}}));
  }})]));
  window.__answer = (id, ok, value) => {{
    const call = waiting.get(id);
    waiting.delete(id);
    if (call) ok ? call.resolve(value) : call.reject(new Error(value));
  }};
}})();"#, json!(METHODS))
}

fn asset(path: &str) -> (&'static str, &'static [u8]) {
    match path {
        "/tailwind.js" => ("text/javascript", include_bytes!("../webui/tailwind.js")),
        "/icon-mark.svg" => ("image/svg+xml", include_bytes!("../webui/icon-mark.svg")),
        _ => ("text/html; charset=utf-8", include_bytes!("../webui/index.html")),
    }
}

/// Links that leave the app open in the user's own browser.
fn open_outside(url: &str) {
    if url.starts_with("https://") || url.starts_with("http://") {
        let _ = open_with_system(url);
    }
}

/// Both windows must ask WebView2 for the same flags, or the second gets none.
fn flags<'a>(builder: WebViewBuilder<'a>, args: &str) -> WebViewBuilder<'a> {
    #[cfg(windows)]
    let builder = {
        use wry::WebViewBuilderExtWindows;
        builder.with_additional_browser_args(args)
    };
    let _ = args;
    builder
}

fn answer(api: Arc<Api>, proxy: EventLoopProxy<Ask>, message: String) {
    // Calls may take minutes; the window thread must never wait for one.
    std::thread::spawn(move || {
        let Ok(call) = serde_json::from_str::<Value>(&message) else { return };
        let args = call["args"].as_array().cloned().unwrap_or_default();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| api.call(call["name"].as_str().unwrap_or(""), &args)))
            .unwrap_or_else(|_| Err("Tamriel hit an unexpected error in this action".into()));
        let (ok, value) = match result {
            Ok(value) => (true, value),
            Err(e) => (false, e.into()),
        };
        let value = value.to_string().replace('\u{2028}', "\\u2028").replace('\u{2029}', "\\u2029");
        let _ = proxy.send_event(Ask::Js(format!("window.__answer({}, {ok}, {value})", call["id"])));
    });
}

fn window(target: &EventLoopWindowTarget<Ask>, title: &str, size: (f64, f64), least: (f64, f64)) -> Window {
    let builder = WindowBuilder::new().with_title(title)
        .with_inner_size(LogicalSize::new(size.0, size.1)).with_min_inner_size(LogicalSize::new(least.0, least.1));
    #[cfg(windows)]
    let builder = {
        use tao::platform::windows::IconExtWindows;
        builder.with_window_icon(tao::window::Icon::from_resource(1, None).ok())
    };
    builder.build(target).expect("a window")
}

fn main() {
    let cfg = Arc::new(Config::open());
    let smoke = std::env::args().any(|a| a == "--smoke-test");
    let profile = Kind::Builtin.profile_dir(&cfg);
    // Before the browser engine starts: it reads its preferences only then.
    browser::allow_nxm_links(&profile);
    let args = browser::webview2_args(std::env::var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS").ok().as_deref(),
                                      Kind::Builtin.port(&cfg));
    std::env::set_var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS", &args);

    let events = EventLoopBuilder::<Ask>::with_user_event().build();
    let proxy = events.create_proxy();
    let api = Api::new(cfg.clone(), Box::new(Windows(proxy.clone())));
    // Keeps the Nexus sign-in between runs.
    let mut context = WebContext::new(Some(profile));

    let main_window = window(&events, "Tamriel", (1180.0, 860.0), (960.0, 720.0));
    let handler = { let (api, proxy) = (api.clone(), proxy.clone()); move |r: http::Request<String>| answer(api.clone(), proxy.clone(), r.into_body()) };
    let main_view = flags(WebViewBuilder::new_with_web_context(&mut context), &args)
        .with_background_color((10, 10, 10, 255))
        .with_initialization_script(bridge())
        .with_custom_protocol("tamriel".into(), |_, request| {
            let (kind, body) = asset(request.uri().path());
            http::Response::builder().header("Content-Type", kind).body(Cow::Borrowed(body)).expect("a response")
        })
        .with_new_window_req_handler(|url, _| { open_outside(&url); NewWindowResponse::Deny })
        .with_ipc_handler(handler)
        .with_url("tamriel://localhost/")
        .build(&main_window).expect("WebView2 is needed: install Microsoft Edge WebView2 Runtime");

    if smoke {
        let (cfg, proxy) = (cfg.clone(), proxy.clone());
        std::thread::spawn(move || smoke_test(&cfg, &proxy));
    }
    let home = format!("https://www.nexusmods.com/{}", cfg.game_domain());
    let mut nexus: Option<(WebView, Window)> = None;
    events.run(move |event, target, flow| {
        *flow = ControlFlow::Wait;
        match event {
            Event::UserEvent(Ask::Js(code)) => { let _ = main_view.evaluate_script(&code); }
            Event::UserEvent(Ask::Eval(code, reply)) => {
                let _ = main_view.evaluate_script_with_callback(&code, move |result| { let _ = reply.send(result); });
            }
            Event::UserEvent(Ask::ShowNexus) => {
                if let Some((_, window)) = &nexus {
                    window.set_minimized(false);
                    window.set_visible(true);
                    return;
                }
                let window = window(target, browser::BUILTIN_TITLE, (1400.0, 900.0), (800.0, 600.0));
                match flags(WebViewBuilder::new_with_web_context(&mut context), &args).with_url(&home).build(&window) {
                    Ok(view) => nexus = Some((view, window)),
                    Err(e) => api.log(&format!("Could not open the Nexus window: {e}"), "fail"),
                }
            }
            Event::UserEvent(Ask::Quit(code)) => *flow = ControlFlow::ExitWithCode(code),
            Event::WindowEvent { event: WindowEvent::CloseRequested, window_id, .. } => {
                if window_id == main_window.id() { *flow = ControlFlow::Exit } else { nexus = None }
            }
            _ => {}
        }
    });
}

/// `--smoke-test`: does the packaged app start, draw its page and answer it?
/// Writes native-smoke.json to the data folder and exits 0 or 1.
fn smoke_test(cfg: &Config, proxy: &EventLoopProxy<Ask>) {
    let end = Instant::now() + Duration::from_secs(60);
    let eval = |code: &str| -> Value {
        let (tx, rx) = channel();
        let _ = proxy.send_event(Ask::Eval(code.into(), tx));
        rx.recv_timeout(Duration::from_secs(5)).ok().and_then(|r| serde_json::from_str(&r).ok()).unwrap_or(Value::Null)
    };
    let until = |code: &str| loop {
        let value = eval(code);
        if !matches!(value, Value::Null | Value::Bool(false)) || Instant::now() > end {
            return value;
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    let ready = until("Boolean(window.tamriel && window.frontend)");
    eval("window.tamriel.preview('SkyUI').then(r => window.__preview = r); \
          window.tamriel.save_settings({browser: 'x'}).catch(e => window.__refused = e.message); 1");
    let preview = until("window.__preview || null");
    let refused = until("window.__refused || null");
    let ui = eval("({tabs: document.querySelectorAll('.tab-btn').length, install: !!document.getElementById('install-list'), \
                    settings: !!document.getElementById('set-modlist'), tools: !!document.getElementById('tab-tools'), \
                    skyrim: !!document.getElementById('tab-skyrim'), styled: getComputedStyle(document.body).display !== ''})");
    // The built-in browser is driven through this port: press a tab the way a
    // download button is pressed.
    let driven = if cfg!(windows) { drive(Kind::Builtin.port(cfg)).err() } else { None };
    let passed = ready == true && preview == json!({"total": 1, "need_search": 1}) && refused.is_string()
        && ui["tabs"] == 6 && ["install", "settings", "tools", "skyrim"].iter().all(|k| ui[*k] == true) && driven.is_none();
    let report = json!({"passed": passed, "version": tamriel::VERSION, "preview": preview, "refused": refused, "ui": ui,
                        "driving": driven.unwrap_or_else(|| if cfg!(windows) { "ok" } else { "not tried" }.into())});
    let _ = std::fs::write(cfg.file("native-smoke.json"), format!("{report:#}"));
    println!("{report:#}");
    let _ = proxy.send_event(Ask::Quit(i32::from(!passed)));
}

fn drive(port: u16) -> tamriel::Res<()> {
    let session = Browser::connect(port)?;
    let (id, _) = session.pages()?.into_iter().find(|p| p.1.contains("tamriel")).ok_or("Tamriel's own page is not listed")?;
    let page = session.attach(&id)?;
    if !page.click(by_text("button", "Settings"), 10.0) || !page.visible(&[by_css("#set-modlist")]) {
        return Err("the Settings tab could not be pressed".into());
    }
    if page.visible(&[by_css("#install-list")]) {
        return Err("a hidden tab counts as visible".into());
    }
    Ok(())
}
