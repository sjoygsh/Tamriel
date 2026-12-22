//! The ini dialect MO2 (Qt) and Skyrim files use: read only, keys lowercased,
//! repeated sections merged, the last value of a key winning.

use crate::util;
use std::path::Path;

#[derive(Default, Debug)]
pub struct Ini {
    sections: Vec<(String, Vec<(String, String)>)>,
}

impl Ini {
    pub fn parse(text: &str) -> Ini {
        let mut ini = Ini::default();
        let mut current: Option<usize> = None;
        for raw in util::lines(text) {
            let line = raw.trim();
            if line.is_empty() || line.starts_with(['#', ';']) {
                continue;
            }
            if let Some(name) = line.strip_prefix('[').and_then(|l| l.rfind(']').map(|end| &l[..end])) {
                current = Some(ini.sections.iter().position(|(n, _)| n == name).unwrap_or_else(|| {
                    ini.sections.push((name.to_string(), Vec::new()));
                    ini.sections.len() - 1
                }));
                continue;
            }
            let (Some(section), Some(at)) = (current, line.find(['=', ':'])) else { continue };
            let key = line[..at].trim().to_lowercase();
            let value = line[at + 1..].trim().to_string();
            let keys = &mut ini.sections[section].1;
            match keys.iter_mut().find(|(k, _)| *k == key) {
                Some(slot) => slot.1 = value,
                None => keys.push((key, value)),
            }
        }
        ini
    }

    /// Missing files read as empty; any other failure is the caller's to judge.
    pub fn read(path: &Path) -> std::io::Result<Ini> {
        match util::read_text(path) {
            Ok(text) => Ok(Ini::parse(&text)),
            Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => {
                Ok(Ini::default())
            }
            Err(e) => Err(e),
        }
    }

    pub fn section(&self, name: &str) -> &[(String, String)] {
        self.sections.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_slice()).unwrap_or(&[])
    }

    pub fn get(&self, section: &str, key: &str) -> Option<&str> {
        let key = key.to_lowercase();
        self.section(section).iter().find(|(k, _)| *k == key).map(|(_, v)| v.as_str())
    }

    pub fn int(&self, section: &str, key: &str) -> i64 {
        self.get(section, key).and_then(|v| v.parse().ok()).unwrap_or(0)
    }
}
