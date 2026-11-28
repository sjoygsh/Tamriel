"""Read Skyrim BSA archives (v104 Skyrim LE/SSE-era, v105 Skyrim SE).

Used to find scripts that a mod ships inside its archive while another mod
ships a loose copy: loose files always win over archives, whatever the mod
order, which is how Sacrosanct's vampire scripts were silently replaced.
``extract`` makes the archive's copies loose so mod order decides again.
"""
from __future__ import annotations

import struct
import zlib
from pathlib import Path

ARCHIVE_COMPRESSED = 0x4
EMBED_NAMES = 0x100
INCLUDE_DIR_NAMES, INCLUDE_FILE_NAMES = 0x1, 0x2
SIZE_COMPRESS_TOGGLE = 0x40000000


def _records(f) -> tuple[list, int, int]:
    head = f.read(36)
    magic, version, _off, flags, nfold, nfile, _dirlen, namelen, _, _ = struct.unpack("<4sIIIIIIIHH", head)
    if magic != b"BSA\0" or version not in (103, 104, 105):
        raise ValueError("not a Skyrim BSA")
    rec = 24 if version == 105 else 16
    counts = []
    for _ in range(nfold):
        r = f.read(rec)
        counts.append(struct.unpack_from("<QI", r)[1])
    files = []
    for count in counts:
        folder = ""
        if flags & INCLUDE_DIR_NAMES:
            n = f.read(1)[0]
            folder = f.read(n)[:-1].decode("cp1252")
        for _ in range(count):
            _h, size, off = struct.unpack("<QII", f.read(16))
            files.append([folder, size, off])
    if flags & INCLUDE_FILE_NAMES:
        names = f.read(namelen).split(b"\0")
        for rec_, name in zip(files, names):
            rec_.append(name.decode("cp1252"))
    return files, flags, version


def list_files(path: Path) -> list:
    """Archive-relative paths ("scripts\\foo.pex"), lower-cased as stored."""
    with open(path, "rb") as f:
        files, _flags, _v = _records(f)
    return [f"{folder}\\{name}" if folder else name for folder, _size, _off, name in files]


def extract(path: Path, wanted, dest: Path) -> list:
    """Extract archive files whose path satisfies ``wanted(path)`` into ``dest``."""
    out = []
    with open(path, "rb") as f:
        files, flags, version = _records(f)
        for folder, size, off, name in files:
            rel = f"{folder}\\{name}" if folder else name
            if not wanted(rel):
                continue
            compressed = bool(flags & ARCHIVE_COMPRESSED) ^ bool(size & SIZE_COMPRESS_TOGGLE)
            size &= 0x3FFFFFFF
            f.seek(off)
            if flags & EMBED_NAMES:
                n = f.read(1)[0]
                f.read(n)
                size -= n + 1
            if compressed:
                orig = struct.unpack("<I", f.read(4))[0]
                raw = f.read(size - 4)
                if version == 105:
                    import lz4.frame
                    data = lz4.frame.decompress(raw)
                else:
                    data = zlib.decompress(raw)
                if len(data) != orig:
                    raise ValueError(f"{rel}: size mismatch after decompression")
            else:
                data = f.read(size)
            target = dest.joinpath(*rel.split("\\"))
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(data)
            out.append(rel)
    return out
