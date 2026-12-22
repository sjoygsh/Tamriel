//! The browser the downloader drives: Tamriel's built-in window (WebView2, the
//! Edge engine), Microsoft Edge or Google Chrome.
//!
//! Edge and Chrome run on a dedicated profile: a browser already running on a
//! profile forwards the launch, ignores the debug flag and exits. Firefox was
//! dropped: Nexus's Cloudflare check refuses the build automation can drive.

use crate::config::Config;
use crate::{cdp, util};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

pub const BUILTIN_TITLE: &str = "Sign in to Nexus Mods — Tamriel";

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind { Builtin, Edge, Chrome }

impl Kind {
    /// The browser chosen in Settings; built-in when unset or unknown.
    pub fn chosen(cfg: &Config) -> Kind {
        match cfg.text("browser").trim().to_lowercase().as_str() {
            "edge" => Kind::Edge,
            "chrome" => Kind::Chrome,
            _ => Kind::Builtin,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Kind::Builtin => "built-in Nexus",
            Kind::Edge => "Microsoft Edge",
            Kind::Chrome => "Google Chrome",
        }
    }

    pub fn port(self, cfg: &Config) -> u16 {
        cfg.num(if self == Kind::Builtin { "builtin_debug_port" } else { "edge_debug_port" }) as u16
    }

    pub fn profile_dir(self, cfg: &Config) -> PathBuf {
        let (key, folder) = match self {
            Kind::Builtin => return cfg.file("webview"),
            Kind::Edge => ("edge_debug_profile", "edge-debug-profile"),
            Kind::Chrome => ("chrome_debug_profile", "chrome-debug-profile"),
        };
        let set = cfg.text(key);
        if set.is_empty() { cfg.file(folder) } else { set.into() }
    }

    pub fn find_exe(self, cfg: &Config) -> Option<PathBuf> {
        let (key, relative, names) = match self {
            Kind::Builtin => return None,
            Kind::Edge => ("edge_path", "Microsoft/Edge/Application/msedge.exe", ["msedge", "microsoft-edge"]),
            Kind::Chrome => ("chrome_path", "Google/Chrome/Application/chrome.exe", ["chrome", "google-chrome"]),
        };
        let set = PathBuf::from(cfg.text(key));
        if !set.as_os_str().is_empty() && set.exists() {
            return Some(set);
        }
        ["PROGRAMFILES", "PROGRAMFILES(X86)", "LOCALAPPDATA"].iter().filter_map(std::env::var_os)
            .map(|base| Path::new(&base).join(relative)).find(|p| p.exists())
            .or_else(|| names.iter().find_map(|n| util::which(n)))
    }
}

pub fn is_debug_port_open(port: u16) -> bool {
    cdp::version(port, 1.0).is_some()
}

/// Browser flags for the app's own windows. GPU off, because WebView2 hangs at
/// startup on some drivers, unless the user set flags of their own; plus the
/// debug port the built-in browser is driven through.
pub fn webview2_args(existing: Option<&str>, port: u16) -> String {
    let args = existing.map(str::trim).filter(|a| !a.is_empty()).unwrap_or("--disable-gpu");
    if args.contains("--remote-debugging-port") {
        return args.to_string();
    }
    format!("{args} --remote-debugging-port={port}")
}

/// Make sure a debuggable Edge or Chrome answers, launching it if needed.
pub fn ensure_running(cfg: &Config, kind: Kind, log: &dyn Fn(&str, &str)) -> bool {
    let (port, label) = (kind.port(cfg), kind.label());
    if is_debug_port_open(port) {
        return true;
    }
    let Some(exe) = kind.find_exe(cfg) else {
        log(&format!("{label} not found. Install it or set its path in Settings."), "fail");
        return false;
    };
    log(&format!("{label} not in debug mode — launching it…"), "info");
    let mut cmd = Command::new(exe);
    cmd.arg(format!("--remote-debugging-port={port}")).args(["--no-first-run", "--no-default-browser-check"])
        .arg(format!("--user-data-dir={}", kind.profile_dir(cfg).display()));
    let Ok(mut child) = util::detached(&mut cmd).spawn() else {
        log(&format!("Could not start {label} automatically."), "fail");
        return false;
    };
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(25) {
        if is_debug_port_open(port) {
            log(&format!("{label} is up with remote debugging."), "ok");
            return true;
        }
        // A launch that exits at once forwarded to a browser already running on
        // this profile; the port will not open.
        if start.elapsed() > Duration::from_secs(3) && matches!(child.try_wait(), Ok(Some(_))) {
            break;
        }
        std::thread::sleep(Duration::from_millis(600));
    }
    log(&format!("{label} launched but the debug port never opened. If it's pointed at your everyday profile, \
                  close ALL {label} windows and try again — the browser ignores the debug flag when it is already \
                  running."), "warn");
    false
}

/// Pre-answer the "This site is trying to open NXM Link Proxy" prompt, which,
/// unanswered, blocks every later Slow download. Written into the browser's
/// preferences before it starts. True when the file was changed.
pub fn allow_nxm_links(user_data: &Path) -> bool {
    let prefs = user_data.join("EBWebView").join("Default").join("Preferences");
    let mut data: Value = std::fs::read(&prefs).ok().and_then(|b| serde_json::from_slice(&b).ok())
        .filter(Value::is_object).unwrap_or_else(|| json!({}));
    let mut at = &mut data;
    for key in ["protocol_handler", "allowed_origin_protocol_pairs", "https://www.nexusmods.com"] {
        if !at[key].is_object() {
            at[key] = json!({});
        }
        at = &mut at[key];
    }
    if at["nxm"] == true {
        return false;
    }
    at["nxm"] = true.into();
    prefs.parent().is_some_and(|p| std::fs::create_dir_all(p).is_ok())
        && util::write_atomic(&prefs, data.to_string().as_bytes()).is_ok()
}

pub fn is_nexus_page(url: &str) -> bool {
    url.contains("nexusmods.com")
}

/// Which open page to drive: a Nexus tab, else a real web page, else the first.
/// Avoids new-tab and extension pages, which cannot be driven.
pub fn pick_page(urls: &[String]) -> Option<usize> {
    urls.iter().position(|u| is_nexus_page(u))
        .or_else(|| urls.iter().position(|u| u.starts_with("http")))
        .or(if urls.is_empty() { None } else { Some(0) })
}
