//! Small helpers shared by every module: text, files, child processes, time.

use crate::Res;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Compile a pattern once.
#[macro_export]
macro_rules! re {
    ($pattern:expr) => {{
        static CELL: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
        CELL.get_or_init(|| regex::Regex::new($pattern).expect("valid pattern"))
    }};
}

/// Lines of `text`, whichever line ending it uses.
pub fn lines(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        let breaks = matches!(c, '\n' | '\r' | '\x0b' | '\x0c' | '\x1c'..='\x1e' | '\u{85}' | '\u{2028}' | '\u{2029}');
        if !breaks {
            continue;
        }
        out.push(&text[start..i]);
        start = i + c.len_utf8();
        if c == '\r' && matches!(chars.peek(), Some((_, '\n'))) {
            chars.next();
            start += 1;
        }
    }
    if start < text.len() {
        out.push(&text[start..]);
    }
    out
}

/// Trimmed, non-empty lines.
pub fn filled_lines(text: &str) -> Vec<String> {
    lines(text).iter().map(|l| l.trim()).filter(|l| !l.is_empty()).map(String::from).collect()
}

/// UTF-8 text without its byte-order mark; undecodable bytes are replaced.
pub fn decode_utf8(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes)).into_owned()
}

/// Like `decode_utf8`, but an undecodable file is an error: for files that are
/// written back, where replacing bytes would corrupt them.
pub fn decode_strict(bytes: &[u8]) -> Res<String> {
    String::from_utf8(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes).to_vec())
        .map_err(|_| "The file is not valid UTF-8 text".to_string())
}

pub fn read_text(path: &Path) -> std::io::Result<String> {
    std::fs::read(path).map(|b| decode_utf8(&b))
}

/// The line ending a file uses (CRLF if it has any).
pub fn newline_of(bytes: &[u8]) -> &'static str {
    if bytes.windows(2).any(|w| w == b"\r\n") { "\r\n" } else { "\n" }
}

pub fn first_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// Lowercased extension with its dot (".zip"), or "".
pub fn ext(name: impl AsRef<Path>) -> String {
    name.as_ref().extension().map(|e| format!(".{}", e.to_string_lossy().to_lowercase())).unwrap_or_default()
}

pub fn file_name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

pub fn stem(path: impl AsRef<Path>) -> String {
    path.as_ref().file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// `path` with `suffix` added to its whole name ("a.zip" -> "a.zip.meta").
pub fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

/// Entries of a folder; empty when it cannot be read.
pub fn dir(path: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(path).map(|d| d.flatten().map(|e| e.path()).collect()).unwrap_or_default()
}

/// Every file below `path`, links not followed.
pub fn walk(path: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![path.to_path_buf()];
    while let Some(folder) = stack.pop() {
        for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
            match entry.file_type() {
                Ok(t) if t.is_dir() => stack.push(entry.path()),
                Ok(_) => out.push(entry.path()),
                Err(_) => {}
            }
        }
    }
    out
}

pub fn unix_time() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

/// Nanoseconds since 1970: a unique-enough stamp for backup and staging names.
pub fn stamp() -> u128 {
    static LAST: std::sync::Mutex<u128> = std::sync::Mutex::new(0);
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let mut last = LAST.lock().unwrap();
    *last = now.max(*last + 1);
    *last
}

pub fn mtime(path: &Path) -> f64 {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

/// Write through a temporary file beside `path`, so a crash never truncates it.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Res<()> {
    let parent = path.parent().unwrap_or(Path::new("."));
    let temp = parent.join(format!(".nexus-auto-dl-{}", stamp()));
    let done = std::fs::write(&temp, bytes).and_then(|_| std::fs::rename(&temp, path));
    if done.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    done.map_err(|e| e.to_string())
}

/// Search PATH for an executable.
pub fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .flat_map(|d| [d.join(name), d.join(format!("{name}.exe"))])
        .find(|p| p.is_file())
}

/// Children of a windowed app get a console window each unless told not to.
pub fn no_window(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    cmd
}

/// Detached from this app: no console, and it outlives us.
pub fn detached(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0000_0008 | 0x0000_0200);
    }
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
}

pub struct Output {
    pub ok: bool,
    pub stdout: Vec<u8>,
}

impl Output {
    pub fn text(&self) -> String {
        decode_utf8(&self.stdout)
    }
}

/// Run a program without a console window; it is killed after `timeout` seconds.
pub fn run(program: &str, args: &[String], timeout: u64) -> Res<Output> {
    let mut cmd = Command::new(program);
    cmd.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    let mut child = no_window(&mut cmd).spawn().map_err(|e| format!("{program}: {e}"))?;
    let mut pipe = child.stdout.take().expect("piped");
    let reader = std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = pipe.read_to_end(&mut out);
        out
    });
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            break status;
        }
        if start.elapsed() > Duration::from_secs(timeout) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("{program} did not finish within {timeout} seconds"));
        }
        std::thread::sleep(Duration::from_millis(15));
    };
    Ok(Output { ok: status.success(), stdout: reader.join().unwrap_or_default() })
}

pub fn powershell(script: &str, timeout: u64) -> Res<String> {
    if !cfg!(windows) {
        return Err("PowerShell needs Windows".into());
    }
    run("powershell", &["-NoProfile".into(), "-Command".into(), script.into()], timeout)
        .map(|o| o.text().trim().to_string())
}

/// Is a process with this image name running? Always false off Windows.
pub fn process_running(image: &str) -> Res<bool> {
    if !cfg!(windows) {
        return Ok(false);
    }
    let args = ["/FI", &format!("IMAGENAME eq {image}"), "/FO", "CSV", "/NH"].map(String::from);
    let out = run("tasklist", &args, 10)?;
    if !out.ok {
        return Err(format!("Could not check whether {image} is running"));
    }
    Ok(out.text().to_lowercase().contains(&format!("\"{}\"", image.to_lowercase())))
}

/// Time as the download logic sees it, so tests need not wait.
pub trait Clock: Send + Sync {
    /// Seconds on a clock that never goes back.
    fn now(&self) -> f64;
    fn sleep(&self, seconds: f64);
}

pub struct RealClock(Instant);

impl RealClock {
    pub fn new() -> Self {
        RealClock(Instant::now())
    }
}

impl Default for RealClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for RealClock {
    fn now(&self) -> f64 {
        self.0.elapsed().as_secs_f64()
    }
    fn sleep(&self, seconds: f64) {
        if seconds > 0.0 {
            std::thread::sleep(Duration::from_secs_f64(seconds));
        }
    }
}

/// For `map_err`: any error as the text shown to the user.
pub fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

/// `name` in `folder`, whatever its case.
pub fn find_child(folder: &Path, name: &str) -> Option<PathBuf> {
    let exact = folder.join(name);
    if exact.exists() {
        return Some(exact);
    }
    let name = name.to_lowercase();
    dir(folder).into_iter().find(|c| file_name(c).to_lowercase() == name)
}

/// Move a file or folder, across drives if need be.
pub fn move_path(from: &Path, to: &Path) -> std::io::Result<()> {
    if std::fs::rename(from, to).is_ok() {
        return Ok(());
    }
    if from.is_dir() {
        std::fs::create_dir_all(to)?;
        for child in dir(from) {
            move_path(&child, &to.join(child.file_name().unwrap_or_default()))?;
        }
        std::fs::remove_dir_all(from)
    } else {
        std::fs::copy(from, to)?;
        std::fs::remove_file(from)
    }
}

/// An XML file's text. The declared encoding is often wrong (UTF-16 files
/// declaring UTF-8), so the bytes themselves are asked first.
pub fn decode_xml(bytes: &[u8]) -> String {
    let utf16 = if bytes.starts_with(b"\xff\xfe") || bytes.starts_with(b"<\0") {
        Some(encoding_rs::UTF_16LE)
    } else if bytes.starts_with(b"\xfe\xff") || bytes.starts_with(b"\0<") {
        Some(encoding_rs::UTF_16BE)
    } else {
        None
    };
    let text = match utf16 {
        Some(encoding) => encoding.decode(bytes).0.into_owned(),
        None => decode_strict(bytes).unwrap_or_else(|_| encoding_rs::WINDOWS_1252.decode(bytes).0.into_owned()),
    };
    text.trim_start_matches('\u{feff}').trim_start().to_string()
}

pub fn with_xml<T>(text: &str, read: impl FnOnce(roxmltree::Node) -> T) -> Option<T> {
    let options = roxmltree::ParsingOptions { allow_dtd: true, ..Default::default() };
    roxmltree::Document::parse_with_options(text, options).ok().map(|doc| read(doc.root_element()))
}
