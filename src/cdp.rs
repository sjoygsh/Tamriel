//! A small Chrome DevTools Protocol client: enough to drive one page of a real
//! browser (WebView2, Edge or Chrome) with trusted clicks.

use crate::{util, Res};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tungstenite::{Message, WebSocket};

/// What a click aims at. Text is compared the way it is rendered: whitespace
/// collapsed; `exact` text must match whole and in case.
#[derive(Clone, Copy, Debug)]
pub struct Target {
    pub css: &'static str,
    pub text: &'static str,
    pub exact: bool,
}

pub const fn by_css(css: &'static str) -> Target { Target { css, text: "", exact: false } }
pub const fn by_text(css: &'static str, text: &'static str) -> Target { Target { css, text, exact: false } }
pub const fn exactly(css: &'static str, text: &'static str) -> Target { Target { css, text, exact: true } }

/// The page the app drives. Tests drive a scripted stand-in.
pub trait Page: Send + Sync {
    fn url(&self) -> String;
    /// Call a JS function expression with one argument and return its JSON result.
    fn call(&self, function: &str, arg: Value) -> Res<Value>;
    /// Navigate and wait until the new document is parsed.
    fn goto(&self, url: &str, timeout: f64) -> Res<()>;
    /// Is any of the targets on screen?
    fn visible(&self, targets: &[Target]) -> bool;
    /// Click the first target that shows within `timeout` and is not covered.
    fn click(&self, target: Target, timeout: f64) -> bool;
    /// Type into the focused element.
    fn type_text(&self, text: &str) -> Res<()>;
    fn press_escape(&self);
    /// URLs the page asks to navigate to, nxm:// links included.
    fn navigations(&self) -> Res<Receiver<String>>;
}

struct Shared {
    outgoing: Sender<String>,
    waiting: Mutex<HashMap<u64, Sender<Res<Value>>>>,
    watchers: Mutex<Vec<(String, String, Sender<Value>)>>,
    next: AtomicU64,
    closed: AtomicBool,
}

#[derive(Clone)]
pub struct Browser(Arc<Shared>);

impl Browser {
    /// Attach over 127.0.0.1, not "localhost", which may resolve to IPv6 only.
    pub fn connect(port: u16) -> Res<Browser> {
        let info = version(port, 5.0).ok_or("its debug port does not answer")?;
        let url = info["webSocketDebuggerUrl"].as_str().ok_or("no DevTools address")?;
        let stream = TcpStream::connect(("127.0.0.1", port)).map_err(|e| e.to_string())?;
        let (socket, _) = tungstenite::client(url, stream).map_err(|e| e.to_string())?;
        socket.get_ref().set_read_timeout(Some(Duration::from_millis(10))).map_err(|e| e.to_string())?;
        let (outgoing, queue) = channel();
        let shared = Arc::new(Shared {
            outgoing, waiting: Mutex::default(), watchers: Mutex::default(),
            next: AtomicU64::new(1), closed: AtomicBool::new(false),
        });
        let weak = Arc::downgrade(&shared);
        std::thread::spawn(move || pump(socket, queue, weak));
        Ok(Browser(shared))
    }

    pub fn send(&self, session: Option<&str>, method: &str, params: Value, timeout: f64) -> Res<Value> {
        let id = self.0.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = channel();
        self.0.waiting.lock().unwrap().insert(id, tx);
        let mut message = json!({"id": id, "method": method, "params": params});
        if let Some(s) = session {
            message["sessionId"] = s.into();
        }
        if self.0.closed.load(Ordering::Acquire) || self.0.outgoing.send(message.to_string()).is_err() {
            self.0.waiting.lock().unwrap().remove(&id);
            return Err("the browser was closed".into());
        }
        let answer = rx.recv_timeout(Duration::from_secs_f64(timeout));
        self.0.waiting.lock().unwrap().remove(&id);
        answer.map_err(|_| format!("the browser did not answer {method}"))?
    }

    /// Open pages as (target id, url).
    pub fn pages(&self) -> Res<Vec<(String, String)>> {
        let found = self.send(None, "Target.getTargets", json!({}), 10.0)?;
        Ok(found["targetInfos"].as_array().into_iter().flatten().filter(|t| t["type"] == "page")
            .map(|t| (t["targetId"].as_str().unwrap_or("").into(), t["url"].as_str().unwrap_or("").into())).collect())
    }

    pub fn new_page(&self) -> Res<String> {
        let made = self.send(None, "Target.createTarget", json!({"url": "about:blank"}), 10.0)?;
        made["targetId"].as_str().map(String::from).ok_or_else(|| "the browser opened no page".into())
    }

    pub fn attach(&self, target: &str) -> Res<Tab> {
        let made = self.send(None, "Target.attachToTarget", json!({"targetId": target, "flatten": true}), 10.0)?;
        let session = made["sessionId"].as_str().ok_or("could not attach to the page")?.to_string();
        let tab = Tab { browser: self.clone(), session };
        tab.send("Page.enable", json!({}))?;
        Ok(tab)
    }
}

/// `/json/version` of a DevTools port: the readiness probe, so that an unrelated
/// listener is not mistaken for a browser.
pub fn version(port: u16, timeout: f64) -> Option<Value> {
    ureq::get(&format!("http://127.0.0.1:{port}/json/version"))
        .timeout(Duration::from_secs_f64(timeout)).call().ok()
        .filter(|r| r.status() == 200)?.into_json().ok()
}

/// Owns the socket: sends what is queued, hands out what arrives.
fn pump(mut socket: WebSocket<TcpStream>, queue: Receiver<String>, shared: std::sync::Weak<Shared>) {
    loop {
        let Some(live) = shared.upgrade() else { break };
        let mut broken = false;
        while let Ok(text) = queue.try_recv() {
            broken |= socket.send(Message::Text(text)).is_err();
        }
        match socket.read() {
            Ok(Message::Text(text)) => {
                if let Ok(value) = serde_json::from_str(&text) {
                    deliver(&live, value);
                }
            }
            Ok(Message::Close(_)) => broken = true,
            Ok(_) => {}
            Err(tungstenite::Error::Io(e))
                if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
            Err(_) => broken = true,
        }
        if broken {
            live.closed.store(true, Ordering::Release);
            // Dropping the senders wakes everyone still waiting.
            live.waiting.lock().unwrap().clear();
            live.watchers.lock().unwrap().clear();
            break;
        }
    }
}

fn deliver(shared: &Shared, mut message: Value) {
    if let Some(id) = message["id"].as_u64() {
        if let Some(tx) = shared.waiting.lock().unwrap().remove(&id) {
            let answer = match message["error"]["message"].as_str() {
                Some(error) => Err(error.to_string()),
                None => Ok(message["result"].take()),
            };
            let _ = tx.send(answer);
        }
        return;
    }
    let method = message["method"].as_str().unwrap_or("").to_string();
    let session = message["sessionId"].as_str().unwrap_or("").to_string();
    let params = message["params"].take();
    shared.watchers.lock().unwrap()
        .retain(|(m, s, tx)| *m != method || *s != session || tx.send(params.clone()).is_ok());
}

/// One page, attached.
pub struct Tab {
    browser: Browser,
    session: String,
}

impl Drop for Tab {
    fn drop(&mut self) {
        let _ = self.browser.send(None, "Target.detachFromTarget", json!({"sessionId": self.session}), 2.0);
    }
}

/// Finds a target, looking inside open shadow roots too (Nexus builds its
/// download buttons as web components). With `scroll` it also brings the element
/// into view and reports where to click, or that something covers it.
const FIND_JS: &str = r#"({targets, scroll}) => {
  const tidy = s => (s || '').replace(/\s+/g, ' ').trim();
  const text = node => {
    let out = '';
    const visit = n => {
      if (n.nodeType === 3) { out += n.nodeValue; return; }
      if (n.nodeType === 1 && /^(SCRIPT|STYLE|NOSCRIPT)$/.test(n.tagName)) return;
      if (n.tagName === 'INPUT' && /^(button|submit)$/.test(n.type)) out += n.value;
      if (n.shadowRoot) visit(n.shadowRoot);
      for (const c of n.childNodes) visit(c);
    };
    visit(node);
    return tidy(out);
  };
  const shown = el => {
    const r = el.getBoundingClientRect();
    return r.width > 0 && r.height > 0 && getComputedStyle(el).visibility === 'visible';
  };
  const all = (root, css, out) => {
    out.push(...root.querySelectorAll(css));
    for (const el of root.querySelectorAll('*')) if (el.shadowRoot) all(el.shadowRoot, css, out);
    return out;
  };
  for (const t of targets) {
    const el = all(document, t.css, []).find(el => {
      if (!shown(el)) return false;
      if (!t.text) return true;
      if (t.exact) return text(el) === t.text || tidy(el.getAttribute('aria-label')) === t.text;
      return text(el).toLowerCase().includes(t.text.toLowerCase());
    });
    if (!el) continue;
    if (!scroll) return {found: true};
    el.scrollIntoView({block: 'center', inline: 'center', behavior: 'instant'});
    const r = el.getBoundingClientRect(), x = r.left + r.width / 2, y = r.top + r.height / 2;
    let hit = document.elementFromPoint(x, y);
    while (hit && hit.shadowRoot) {
      const inner = hit.shadowRoot.elementFromPoint(x, y);
      if (!inner || inner === hit) break;
      hit = inner;
    }
    let up = hit;
    while (up && up !== el) up = up.assignedSlot || up.parentNode || up.host;
    const disabled = el.disabled || el.getAttribute('aria-disabled') === 'true';
    return {found: true, x, y, clear: up === el && !disabled};
  }
  return {found: false};
}"#;

impl Tab {
    fn send(&self, method: &str, params: Value) -> Res<Value> {
        self.browser.send(Some(&self.session), method, params, 30.0)
    }

    fn find(&self, targets: &[Target], scroll: bool) -> Value {
        let targets: Vec<Value> = targets.iter()
            .map(|t| json!({"css": t.css, "text": t.text, "exact": t.exact})).collect();
        self.call(FIND_JS, json!({"targets": targets, "scroll": scroll})).unwrap_or(Value::Null)
    }
}

impl Page for Tab {
    fn url(&self) -> String {
        self.call("() => location.href", Value::Null).ok().and_then(|v| v.as_str().map(String::from)).unwrap_or_default()
    }

    fn call(&self, function: &str, arg: Value) -> Res<Value> {
        let mut answer = self.send("Runtime.evaluate", json!({
            "expression": format!("({function})({arg})"), "awaitPromise": true, "returnByValue": true}))?;
        if let Some(problem) = answer.get("exceptionDetails") {
            let text = problem["exception"]["description"].as_str().or(problem["text"].as_str());
            return Err(text.unwrap_or("script error").to_string());
        }
        Ok(answer["result"]["value"].take())
    }

    fn goto(&self, url: &str, timeout: f64) -> Res<()> {
        let end = Instant::now() + Duration::from_secs_f64(timeout);
        // A mark on the old document tells it from the new one.
        let _ = self.call("() => { window.__tamrielOld = true; }", Value::Null);
        let answer = self.browser.send(Some(&self.session), "Page.navigate", json!({"url": url}), timeout)?;
        if let Some(problem) = answer["errorText"].as_str().filter(|t| !t.is_empty()) {
            return Err(problem.to_string());
        }
        // Without a loaderId only the #fragment changed: same document.
        let same = answer["loaderId"].is_null();
        while Instant::now() < end {
            let ready = self.call("() => [!!window.__tamrielOld, document.readyState]", Value::Null);
            if ready.is_ok_and(|v| (same || v[0] == false) && v[1] != "loading" && v[1].is_string()) {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Err("the page did not load in time".into())
    }

    fn visible(&self, targets: &[Target]) -> bool {
        self.find(targets, false)["found"] == true
    }

    fn click(&self, target: Target, timeout: f64) -> bool {
        let start = Instant::now();
        let mut last = None;
        loop {
            let at = self.find(&[target], true);
            let spot = (at["x"].as_f64(), at["y"].as_f64());
            // Clickable once it has stopped moving and nothing lies over it.
            if at["clear"] == true && last == Some(spot) {
                if let (Some(x), Some(y)) = spot {
                    return ["mouseMoved", "mousePressed", "mouseReleased"].iter().all(|kind| {
                        let pressed = *kind != "mouseMoved";
                        self.send("Input.dispatchMouseEvent", json!({
                            "type": kind, "x": x, "y": y, "button": if pressed { "left" } else { "none" },
                            "buttons": i32::from(*kind == "mousePressed"), "clickCount": i32::from(pressed)})).is_ok()
                    });
                }
            }
            last = Some(spot);
            // One that is there but covered or still moving gets longer.
            let limit = if at["found"] == true { timeout + 5.0 } else { timeout };
            if start.elapsed().as_secs_f64() > limit {
                return false;
            }
            std::thread::sleep(Duration::from_millis(80));
        }
    }

    fn type_text(&self, text: &str) -> Res<()> {
        self.send("Input.insertText", json!({"text": text})).map(|_| ())
    }

    fn press_escape(&self) {
        for kind in ["keyDown", "keyUp"] {
            let _ = self.send("Input.dispatchKeyEvent", json!({
                "type": kind, "key": "Escape", "code": "Escape", "windowsVirtualKeyCode": 27}));
        }
    }

    fn navigations(&self) -> Res<Receiver<String>> {
        let (events, seen) = channel::<Value>();
        let (tx, rx) = channel();
        self.browser.0.watchers.lock().unwrap()
            .push(("Page.frameRequestedNavigation".into(), self.session.clone(), events));
        self.send("Page.enable", json!({}))?;
        std::thread::spawn(move || {
            for event in seen {
                if tx.send(event["url"].as_str().unwrap_or("").to_string()).is_err() {
                    break;
                }
            }
        });
        Ok(rx)
    }
}

/// Search text is cut to what Nexus accepts.
pub fn query_text(query: &str) -> String {
    util::first_chars(query, 160)
}
