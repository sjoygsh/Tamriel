//! Why does it stutter, why did it crash? Two checks for a big load order.
//!
//! Sudden, steep frame drops come from a card asked to hold far more texture data
//! than fits. The fix is VRAMr, run once as the very last step when the list is
//! final, because any later texture change means running it again.

use crate::config::Config;
use crate::{config, installer, re, skse, skyrim, util, Res};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

const SYSTEM_DLLS: [&str; 11] = [
    "skyrimse.exe", "kernelbase.dll", "ntdll.dll", "kernel32.dll", "ucrtbase.dll", "vcruntime140.dll",
    "msvcp140.dll", "d3d11.dll", "dxgi.dll", "user32.dll", "skse64_1_6_1170.dll",
];

fn gigabytes(bytes: u64) -> f64 {
    (bytes as f64 / (1u64 << 30) as f64 * 10.0).round() / 10.0
}

/// Dedicated memory of the biggest GPU, from the driver's registry values as
/// JSON (one number, or a list with gaps).
pub fn parse_vram(raw: &str) -> f64 {
    let value: Value = serde_json::from_str(raw.trim()).unwrap_or(Value::Null);
    let all = if let Value::Array(list) = value { list } else { vec![value] };
    gigabytes(all.iter().filter_map(Value::as_u64).max().unwrap_or(0))
}

fn vram_gb() -> f64 {
    // Win32_VideoController caps AdapterRAM at 4 GB; the registry value is 64-bit.
    let script = r"Get-ItemProperty 'HKLM:\SYSTEM\ControlSet001\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}\0*' -EA 0 | % { $_.'HardwareInformation.qwMemorySize' } | ConvertTo-Json -Compress";
    parse_vram(&util::powershell(script, 30).unwrap_or_default())
}

/// Loose textures and texture archives of the enabled mods, in GB.
pub fn texture_gb(cfg: &Config) -> (f64, f64) {
    let size = |p: &PathBuf| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
    let (mut loose, mut archives) = (0, 0);
    for folder in skyrim::enabled_mods(cfg) {
        loose += util::walk(&folder.join("textures")).iter().map(size).sum::<u64>();
        archives += util::dir(&folder).iter()
            .filter(|p| util::ext(p) == ".bsa" && util::file_name(p).to_lowercase().contains("texture")).map(size).sum::<u64>();
    }
    (gigabytes(loose), gigabytes(archives))
}

pub fn performance(cfg: &Config) -> Value {
    let vramr = skyrim::mo2_executables(cfg).iter()
        .any(|e| e.title.to_lowercase().contains("vramr") || e.binary.to_lowercase().contains("vramr"));
    advise(vram_gb(), texture_gb(cfg), vramr)
}

pub fn advise(vram: f64, (loose, archives): (f64, f64), vramr: bool) -> Value {
    let total = loose + archives;
    let mut advice = Vec::new();
    if vram > 0.0 && total > vram * 8.0 {
        advice.push(format!("About {total:.0} GB of textures for a {vram} GB card: expect sudden frame drops as \
                             textures stream in. Run VRAMr (Optimum preset) as the LAST step once your mod list is \
                             final — every later texture change means running it again."));
    }
    if vram > 0.0 && vram <= 8.0 && total > 60.0 {
        advice.push("On 8 GB or less, prefer 2K texture options when a mod offers sizes.".into());
    }
    json!({"vram_gb": vram, "textures": {"loose": loose, "archives": archives}, "vramr": vramr, "advice": advice})
}

/// Newest first: crash logs in My Games and MO2's overwrite.
pub fn crash_logs(cfg: &Config) -> Vec<PathBuf> {
    let overwrite = cfg.mods_dir().parent().map(|p| p.join("overwrite/SKSE")).unwrap_or_default();
    let mut found: Vec<PathBuf> = [config::home().join("Documents/My Games/Skyrim Special Edition/SKSE"), overwrite].iter()
        .flat_map(|d| util::dir(d))
        .filter(|p| util::ext(p) == ".log" && re!("(?i)^(crash|trainwreck)").is_match(&util::file_name(p))).collect();
    found.sort_by(|a, b| util::mtime(b).total_cmp(&util::mtime(a)));
    found
}

/// The exception, the DLLs in the probable call stack and the plugins named in
/// the relevant objects, each mapped to the mod providing it.
pub fn read_crash(cfg: &Config, path: &Path) -> Res<Value> {
    let text = util::read_text(path).map_err(util::err)?;
    let exception = re!(r"(?i)Unhandled (?:exception|native exception)[^\r\n]*").find(&text).map(|m| m.as_str().trim());
    let stack = re!(r"(?i)PROBABLE CALL STACK:|\[Callstack\]|CALL STACK:").find(&text).map(|m| &text[m.end()..]).unwrap_or("");
    let stack = re!(r"\n\s*\n|REGISTERS:|STACK:").split(stack).next().unwrap_or("");
    let unique = |found: Vec<String>, limit: usize| {
        let mut out: Vec<String> = Vec::new();
        for name in found {
            if !out.contains(&name) {
                out.push(name);
            }
        }
        out.truncate(limit);
        out
    };
    let dlls = unique(re!(r"(?i)(?:^|[^\w.])([\w\-.]+\.dll)\+").captures_iter(stack).map(|m| m[1].to_string())
        .filter(|n| !SYSTEM_DLLS.contains(&n.to_lowercase().as_str())).collect(), 10);
    let plugins = unique(re!(r#"(?i)(?:File|Modified by)[:\s]+["`']?([^"`'\n,)]+?\.(?:esp|esm|esl))"#)
        .captures_iter(&text).map(|m| m[1].trim().to_string()).collect(), 15);
    let rows = |names: Vec<String>, files: &HashMap<String, PathBuf>| -> Vec<Value> {
        names.into_iter().map(|n| {
            let from = files.get(&n.to_lowercase()).map(|p| skse::owner(cfg, p).unwrap_or_else(|| "game".into()));
            json!({"name": n, "mod": from.unwrap_or_default()})
        }).collect()
    };
    Ok(json!({"file": util::file_name(path), "exception": exception.unwrap_or(""),
              "dlls": rows(dlls, &skse::winning_plugins(cfg).into_iter().collect()),
              "plugins": rows(plugins, &installer::plugin_files(cfg))}))
}
