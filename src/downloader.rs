//! The download itself: file page, Slow download, nxm:// link, MO2, archive.

use crate::cdp::{by_css, by_text, exactly, Page, Target};
use crate::config::Config;
use crate::util::Clock;
use crate::{persistence, util, Res};
use std::collections::{BTreeMap, HashSet};
use std::io::{Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::Duration;

/// What a download needs from its surroundings.
pub struct Job<'a> {
    pub cfg: &'a Config,
    pub clock: &'a dyn Clock,
    pub stop: &'a (dyn Fn() -> bool + Sync),
    pub log: &'a (dyn Fn(&str, &str) + Sync),
    /// Opens an nxm:// link with its registered program; None where links have
    /// no such thing (the browser's own prompt is all there is).
    pub open_link: Option<&'a (dyn Fn(&str) -> Res<()> + Sync)>,
}

/// {name: size} of the downloads MO2 has not finished; with `fresh`, only those
/// written to in the last `fresh` seconds.
pub fn partials(cfg: &Config, fresh: Option<f64>) -> BTreeMap<String, u64> {
    util::dir(&cfg.downloads_dir()).into_iter()
        .filter(|p| util::ext(p) == ".unfinished")
        .filter(|p| fresh.is_none_or(|limit| util::unix_time() - util::mtime(p) < limit))
        .filter_map(|p| Some((util::file_name(&p), std::fs::metadata(&p).ok()?.len()))).collect()
}

/// Let downloads that are already running finish first. A free account is served
/// one file at a time: a second one sits at zero bytes and never starts. Partial
/// files that are not growing are leftovers and are ignored.
pub fn wait_until_idle(job: &Job) {
    let mut sizes = partials(job.cfg, Some(60.0));
    let mut still = job.clock.now();
    let mut told = false;
    while !sizes.is_empty() && !(job.stop)() {
        job.clock.sleep(2.0);
        let now = partials(job.cfg, Some(60.0));
        if now != sizes {
            sizes = now;
            still = job.clock.now();
            if !told {
                (job.log)("Waiting for a download already running in MO2 to finish first.", "info");
                told = true;
            }
        } else if job.clock.now() - still > 20.0 {
            return;
        }
    }
}

/// The new archive for this mod, or None once nothing has moved for `timeout`
/// seconds: no archive, and no partial file that is new since `partial` and still
/// growing. A large file may take as long as it needs.
pub fn wait_for_file(job: &Job, mod_id: i64, initial: &[String], partial: &HashSet<String>, timeout: f64) -> Option<String> {
    let mut progress = job.clock.now();
    let mut seen = None;
    while job.clock.now() - progress <= timeout {
        if (job.stop)() {
            return None;
        }
        job.clock.sleep(1.0);
        let done = persistence::existing_downloads(job.cfg).into_iter()
            .find(|f| !initial.contains(f) && persistence::archive_is_mod(job.cfg, f, mod_id));
        if done.is_some() {
            return done;
        }
        let mut sizes = partials(job.cfg, None);
        sizes.retain(|name, _| !partial.contains(name));
        if seen.as_ref() != Some(&sizes) {
            seen = Some(sizes);
            progress = job.clock.now();
        }
    }
    None
}

fn write_meta(cfg: &Config, archive: &str, mod_id: i64, file_id: i64, name: &str) {
    let meta = cfg.downloads_dir().join(format!("{archive}.meta"));
    if !meta.exists() {
        let _ = std::fs::write(meta, format!(
            "[General]\ngameName=SkyrimSE\nmodID={mod_id}\nfileID={file_id}\nrepository=Nexus\n\
             installed=false\nuninstalled=false\nmodName={name}\n"));
    }
}

// ----- the page -----------------------------------------------------------------------
const MANAGER: [Target; 4] = [
    exactly("button", "Vortex"),
    by_text("a.btn", "Vortex"),
    by_text("a", "Mod Manager Download"),
    by_text("button", "Mod Manager"),
];

const SLOW: [Target; 5] = [
    by_css("a#slowDownloadButton"),
    by_text("a", "Slow download"),
    by_text("button", "Slow download"),
    by_text("a", "Download (free)"),
    by_text("button", "Download (free)"),
];

/// Answer the notification and cookie-consent dialogs a fresh browser profile
/// shows. Left open, the consent dialog covers the download button.
fn dismiss_overlays(page: &dyn Page) {
    for name in ["Deny", "Reject all"] {
        let button = exactly("button, [role=button]", name);
        if page.visible(&[button]) {
            page.click(button, 2.0);
        }
    }
}

fn click_slow_download(page: &dyn Page) -> bool {
    // Whichever is on screen first; only then the slower search one by one.
    SLOW.iter().any(|t| page.visible(&[*t]) && page.click(*t, 2.0)) || SLOW.iter().any(|t| page.click(*t, 1.0))
}

fn wait_visible(job: &Job, page: &dyn Page, targets: &[Target], timeout: f64) -> bool {
    let start = job.clock.now();
    loop {
        if page.visible(targets) {
            return true;
        }
        if job.clock.now() - start >= timeout || (job.stop)() {
            return false;
        }
        job.clock.sleep(0.25);
    }
}

// ----- handing the link to MO2 -----------------------------------------------------------
/// Is this the link of exactly the file that was asked for?
pub fn matching_nxm(uri: &str, game: &str, mod_id: i64, file_id: i64) -> bool {
    let path = uri.split(['?', '#']).next().unwrap_or("");
    path == format!("nxm://{game}/mods/{mod_id}/files/{file_id}")
}

/// Has the registered handler logged this file past byte `since`?
fn handler_called(cfg: &Config, mod_id: i64, file_id: i64, since: u64) -> bool {
    let read = || -> std::io::Result<Vec<u8>> {
        let mut file = std::fs::File::open(cfg.nxm_log())?;
        file.seek(SeekFrom::Start(since))?;
        let mut new = Vec::new();
        file.read_to_end(&mut new)?;
        Ok(new)
    };
    read().is_ok_and(|new| String::from_utf8_lossy(&new).contains(&format!("/mods/{mod_id}/files/{file_id}?")))
}

/// Makes sure the link the browser generates reaches MO2, once.
///
/// A browser told to always open such links starts the handler itself; until
/// then it shows a prompt nobody is there to answer. So the navigation is
/// observed, and the link forwarded only if the handler has not started within a
/// few seconds: a second request makes MO2 raise an "Already Queued" dialog.
/// The signed link itself is never logged or stored.
fn hand_off(job: &Job, links: Receiver<String>, mod_id: i64, file_id: i64, came: &AtomicBool, over: &AtomicBool) {
    let since = std::fs::metadata(job.cfg.nxm_log()).map(|m| m.len()).unwrap_or(0);
    let before: HashSet<String> = partials(job.cfg, None).into_keys().collect();
    let link = loop {
        match links.recv_timeout(Duration::from_millis(50)) {
            Ok(uri) if matching_nxm(&uri, &job.cfg.game_domain(), mod_id, file_id) => break uri,
            Ok(_) => {}
            Err(RecvTimeoutError::Timeout) if !over.load(Ordering::Acquire) => {}
            Err(_) => return,
        }
    };
    came.store(true, Ordering::Release);
    for _ in 0..15 {
        job.clock.sleep(0.2);
        let started = partials(job.cfg, None).into_keys().any(|name| !before.contains(&name));
        if started || handler_called(job.cfg, mod_id, file_id, since) {
            return;
        }
    }
    let Some(open) = job.open_link else { return };
    match open(&link) {
        Ok(()) => (job.log)("Sent download to the registered NXM handler.", "info"),
        Err(e) => (job.log)(&format!("Windows could not open the NXM handler ({e}). Allow the browser's Open prompt \
                                      to continue."), "warn"),
    }
}

/// Download one file through the browser and MO2. True only once the finished
/// archive is there: a link handed over just means MO2 received a request.
pub fn download_file(job: &Job, page: &dyn Page, mod_id: i64, file_id: i64, name: &str) -> bool {
    let links = match job.open_link {
        Some(_) => page.navigations().ok(),
        None => None,
    };
    if job.open_link.is_some() && links.is_none() {
        (job.log)("Allow the browser's Open prompt to send the download to MO2.", "warn");
    }
    let watching = links.is_some();
    let (came, over) = (AtomicBool::new(false), AtomicBool::new(false));
    std::thread::scope(|scope| {
        if let Some(links) = links {
            let (came, over) = (&came, &over);
            scope.spawn(move || hand_off(job, links, mod_id, file_id, came, over));
        }
        let done = drive(job, page, mod_id, file_id, name, watching, &came);
        over.store(true, Ordering::Release);
        done
    })
}

fn drive(job: &Job, page: &dyn Page, mod_id: i64, file_id: i64, name: &str, watching: bool, came: &AtomicBool) -> bool {
    wait_until_idle(job);
    let initial = persistence::existing_downloads(job.cfg);
    let partial: HashSet<String> = partials(job.cfg, None).into_keys().collect();
    let _ = page.goto(&format!("https://www.nexusmods.com/{}/mods/{mod_id}?tab=files&file_id={file_id}&nmm=1",
                               job.cfg.game_domain()), 45.0);
    dismiss_overlays(page);
    let either: Vec<Target> = SLOW.iter().chain(&MANAGER).copied().collect();
    wait_visible(job, page, &either, 20.0);
    job.clock.sleep(2.0);
    dismiss_overlays(page); // the consent dialog can arrive late

    if !click_slow_download(page) {
        let opened = MANAGER.iter().any(|t| page.click(*t, 2.0));
        if !opened || !wait_visible(job, page, &SLOW, 20.0) || !click_slow_download(page) {
            return false;
        }
    }
    // A click that lands before the page's script is ready does nothing. Click
    // again only while no link has come, so MO2 never gets a second request.
    if watching {
        'tries: for _ in 0..2 {
            for _ in 0..15 {
                job.clock.sleep(1.0);
                if came.load(Ordering::Acquire) || (job.stop)() {
                    break 'tries;
                }
            }
            (job.log)("The Slow download click did not start the download; clicking again.", "info");
            dismiss_overlays(page);
            click_slow_download(page);
        }
    }
    (job.log)("Waiting for MO2 to finish the archive; sign into Nexus in MO2 if it asks.", "info");
    match wait_for_file(job, mod_id, &initial, &partial, job.cfg.num("download_timeout")) {
        Some(archive) => {
            write_meta(job.cfg, &archive, mod_id, file_id, name);
            true
        }
        None => false,
    }
}

/// Opens a link with the program Windows has registered for it.
#[cfg(windows)]
pub fn open_with_system(uri: &str) -> Res<()> {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (verb, uri) = (wide("open"), wide(uri));
    // SAFETY: both strings are NUL-terminated and outlive the call.
    let code = unsafe {
        ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), uri.as_ptr(), std::ptr::null(), std::ptr::null(), 1)
    } as isize;
    if code > 32 { Ok(()) } else { Err(format!("error {code}")) }
}

#[cfg(not(windows))]
pub fn open_with_system(uri: &str) -> Res<()> {
    let tool = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    std::process::Command::new(tool).arg(uri).spawn().map(|_| ()).map_err(|e| e.to_string())
}
