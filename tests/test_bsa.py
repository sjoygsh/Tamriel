"""BSA reading and the archived-script-shadowing check (Sacrosanct)."""
import struct
import zlib

import lz4.frame
import pytest

from nd import bsa, config, installer, mo2tools, skyrim


def make_bsa(files: dict, version=105, compress=False) -> bytes:
    """files: {"scripts\\\\a.pex": bytes}. Builds a valid Skyrim BSA."""
    folders: dict = {}
    for path, data in files.items():
        folder, name = path.rsplit("\\", 1)
        folders.setdefault(folder, []).append((name, data))
    flags = 0x1 | 0x2 | (0x4 if compress else 0)
    rec = 24 if version == 105 else 16
    names_blob = b"".join(n.encode() + b"\0" for f in folders.values() for n, _ in f)
    dirnames = sum(len(k) + 1 for k in folders)
    header_len = 36 + rec * len(folders)
    file_block = sum(1 + len(k) + 1 + 16 * len(v) for k, v in folders.items())
    data_start = header_len + file_block + len(names_blob)
    out = bytearray(struct.pack("<4sIIIIIIIHH", b"BSA\0", version, 36, flags, len(folders),
                                len(files), dirnames, len(names_blob), 0, 0))
    payloads, cursor = [], data_start
    file_recs = bytearray()
    for folder, items in folders.items():
        file_recs += bytes([len(folder) + 1]) + folder.encode() + b"\0"
        for name, data in items:
            if compress:
                packed = lz4.frame.compress(data) if version == 105 else zlib.compress(data)
                blob = struct.pack("<I", len(data)) + packed
            else:
                blob = data
            file_recs += struct.pack("<QII", 0, len(blob), cursor)
            payloads.append(blob)
            cursor += len(blob)
    offset = header_len
    for folder, items in folders.items():
        if version == 105:
            out += struct.pack("<QIIQ", 0, len(items), 0, offset)
        else:
            out += struct.pack("<QII", 0, len(items), offset)
        offset += 1 + len(folder) + 1 + 16 * len(items)
    out += file_recs + names_blob + b"".join(payloads)
    return bytes(out)


@pytest.mark.parametrize("version,compress", [(105, False), (105, True), (104, True)])
def test_list_and_extract(tmp_path, version, compress):
    f = tmp_path / "Mod.bsa"
    f.write_bytes(make_bsa({"scripts\\a.pex": b"AAAA" * 50, "meshes\\x\\b.nif": b"nif"}, version, compress))
    assert bsa.list_files(f) == ["scripts\\a.pex", "meshes\\x\\b.nif"]
    out = bsa.extract(f, lambda rel: rel.startswith("scripts\\"), tmp_path / "out")
    assert out == ["scripts\\a.pex"]
    assert (tmp_path / "out" / "scripts" / "a.pex").read_bytes() == b"AAAA" * 50
    assert not (tmp_path / "out" / "meshes").exists()


def test_rejects_non_bsa(tmp_path):
    (tmp_path / "x.bsa").write_bytes(b"BTDX" + b"\0" * 40)
    with pytest.raises(ValueError):
        bsa.list_files(tmp_path / "x.bsa")


@pytest.fixture
def inst(isolated_data, monkeypatch, tmp_path):
    root = tmp_path / "inst"
    prof = root / "profiles" / "P"
    prof.mkdir(parents=True)
    mods = root / "mods"
    sac = mods / "Sacrosanct"
    sac.mkdir(parents=True)
    (sac / "Sacrosanct.esp").write_bytes(b"TES4" + b"\0" * 20)
    (sac / "Sacrosanct.bsa").write_bytes(make_bsa({"scripts\\playervampirequestscript.pex": b"sac",
                                                   "scripts\\other.pex": b"o"}, 105, True))
    (sac / "Unloaded.bsa").write_bytes(make_bsa({"scripts\\x.pex": b"x"}))
    rc = mods / "RaceCompatibility" / "scripts"
    rc.mkdir(parents=True)
    (rc / "PlayerVampireQuestScript.pex").write_bytes(b"rc")
    top = mods / "Top Mod" / "scripts"
    top.mkdir(parents=True)
    (top / "other.pex").write_bytes(b"top")                 # higher priority: an intended override
    (prof / "modlist.txt").write_bytes(b"# MO2\r\n+Top Mod\r\n+Sacrosanct\r\n+RaceCompatibility\r\n")
    (prof / "plugins.txt").write_bytes(b"*Sacrosanct.esp\r\n")
    (prof / "loadorder.txt").write_bytes(b"Sacrosanct.esp\r\n")
    monkeypatch.setitem(config.settings, "modlist_path", str(prof / "modlist.txt"))
    monkeypatch.setitem(config.settings, "mods_dir", str(mods))
    monkeypatch.setattr(installer, "_mo2_running", lambda: False)
    return {"mods": mods, "prof": prof}


def test_shadowing_reports_only_loose_copies_from_lower_mods(inst):
    assert mo2tools.script_shadowing() == [{"mod": "Sacrosanct", "archive": "Sacrosanct.bsa",
                                            "scripts": ["playervampirequestscript.pex"],
                                            "by": ["RaceCompatibility"]}]


def test_unshadow_makes_the_archive_scripts_loose_just_above_the_mod(inst):
    res = mo2tools.unshadow("Sacrosanct")
    assert res == {"mod": "Sacrosanct - Loose Scripts", "scripts": 2}
    new = inst["mods"] / "Sacrosanct - Loose Scripts" / "scripts"
    assert (new / "playervampirequestscript.pex").read_bytes() == b"sac"
    order = (inst["prof"] / "modlist.txt").read_bytes().decode().split("\r\n")
    assert order[1:4] == ["+Top Mod", "+Sacrosanct - Loose Scripts", "+Sacrosanct"]
    assert mo2tools.script_shadowing() == []
