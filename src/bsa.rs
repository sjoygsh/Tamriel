//! Reads Skyrim BSA archives (v103/v104 with zlib, v105 with LZ4).
//!
//! Used to find scripts a mod ships inside its archive while another mod ships a
//! loose copy: loose files always win, whatever the mod order. `extract` makes
//! the archive's copies loose, so mod order decides again.

use crate::{installer, util, Res};
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

const DIR_NAMES: u32 = 0x1;
const FILE_NAMES: u32 = 0x2;
const COMPRESSED: u32 = 0x4;
const EMBED_NAMES: u32 = 0x100;
/// In a file's size: compressed the other way round from the archive's default.
const TOGGLE: u32 = 0x4000_0000;

struct Record { path: String, size: u32, offset: u32 }
struct Archive { file: BufReader<File>, len: u64, version: u32, flags: u32, records: Vec<Record> }

impl Archive {
    fn bytes(&mut self, n: u64) -> Res<Vec<u8>> {
        let mut out = Vec::new();
        // A size from a damaged file must not become an allocation.
        if n > self.len || self.file.by_ref().take(n).read_to_end(&mut out).map_err(util::err)? as u64 != n {
            return Err("the BSA is damaged".into());
        }
        Ok(out)
    }

    fn u32(&mut self) -> Res<u32> {
        Ok(u32::from_le_bytes(self.bytes(4)?.try_into().unwrap()))
    }

    fn short_text(&mut self) -> Res<String> {
        let n = self.bytes(1)?[0];
        let raw = self.bytes(n.into())?;
        Ok(cp1252(raw.strip_suffix(b"\0").unwrap_or(&raw)))
    }

    fn open(path: &Path) -> Res<Archive> {
        let file = File::open(path).map_err(util::err)?;
        let len = file.metadata().map_err(util::err)?.len();
        let mut a = Archive { file: BufReader::new(file), len, version: 0, flags: 0, records: vec![] };
        let magic = a.bytes(4)?;
        a.version = a.u32()?;
        if magic != b"BSA\0" || !(103..=105).contains(&a.version) {
            return Err("not a Skyrim BSA".into());
        }
        a.u32()?; // offset of the folder records
        a.flags = a.u32()?;
        let (folders, _files, _dir_len, names_len) = (a.u32()?, a.u32()?, a.u32()?, a.u32()?);
        a.u32()?; // content flags
        let record = if a.version == 105 { 24 } else { 16 };
        let mut counts = Vec::new();
        for _ in 0..folders {
            let r = a.bytes(record)?;
            counts.push(u32::from_le_bytes(r[8..12].try_into().unwrap()));
        }
        for count in counts {
            let folder = if a.flags & DIR_NAMES != 0 { a.short_text()? } else { String::new() };
            for _ in 0..count {
                a.bytes(8)?; // name hash
                let (size, offset) = (a.u32()?, a.u32()?);
                a.records.push(Record { path: folder.clone(), size, offset });
            }
        }
        if a.flags & FILE_NAMES != 0 {
            let names = a.bytes(names_len.into())?;
            for (record, name) in a.records.iter_mut().zip(names.split(|b| *b == 0)) {
                if !record.path.is_empty() {
                    record.path.push('\\');
                }
                record.path += &cp1252(name);
            }
        }
        Ok(a)
    }

    fn read(&mut self, record: usize) -> Res<Vec<u8>> {
        let Record { size, offset, .. } = self.records[record];
        let compressed = (self.flags & COMPRESSED != 0) != (size & TOGGLE != 0);
        let mut size = u64::from(size & 0x3FFF_FFFF);
        self.file.seek(SeekFrom::Start(offset.into())).map_err(util::err)?;
        if self.flags & EMBED_NAMES != 0 {
            let n = u64::from(self.bytes(1)?[0]);
            self.bytes(n)?;
            size = size.saturating_sub(n + 1);
        }
        if !compressed {
            return self.bytes(size);
        }
        let full = u64::from(self.u32()?);
        let packed = self.bytes(size.saturating_sub(4))?;
        let mut data = Vec::new();
        let limit = full + 1;
        let done = if self.version == 105 {
            lz4_flex::frame::FrameDecoder::new(&packed[..]).take(limit).read_to_end(&mut data)
        } else {
            flate2::read::ZlibDecoder::new(&packed[..]).take(limit).read_to_end(&mut data)
        };
        done.map_err(util::err)?;
        if data.len() as u64 != full {
            return Err(format!("{}: size mismatch after decompression", self.records[record].path));
        }
        Ok(data)
    }
}

fn cp1252(bytes: &[u8]) -> String {
    encoding_rs::WINDOWS_1252.decode(bytes).0.into_owned()
}

/// Archive-relative paths ("scripts\foo.pex").
pub fn list_files(path: &Path) -> Res<Vec<String>> {
    Ok(Archive::open(path)?.records.into_iter().map(|r| r.path).collect())
}

/// Extract the files `wanted` accepts into `dest`; returns their paths.
pub fn extract(path: &Path, wanted: &dyn Fn(&str) -> bool, dest: &Path) -> Res<Vec<String>> {
    let mut archive = Archive::open(path)?;
    let mut out = Vec::new();
    for i in 0..archive.records.len() {
        let name = archive.records[i].path.clone();
        if !wanted(&name) {
            continue;
        }
        let data = archive.read(i)?;
        let target = installer::safe_parts(&name)?.iter().fold(dest.to_path_buf(), |at, part| at.join(part));
        std::fs::create_dir_all(target.parent().unwrap_or(dest)).and_then(|_| std::fs::write(&target, data))
            .map_err(util::err)?;
        out.push(name);
    }
    Ok(out)
}
