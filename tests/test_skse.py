"""SKSE plugin DLLs vs the game version (the AddItemMenu freeze)."""
import struct

import pytest

from nd import config, skse


def make_dll(exports: dict) -> bytes:
    """A minimal PE32+ whose export table names ``exports`` ({name: payload bytes})."""
    sec_rva, sec_raw = 0x1000, 0x200
    names = sorted(exports)
    body = bytearray(b"\0" * 40)                      # export directory
    funcs_off = len(body)
    body += b"\0" * (4 * len(names))
    names_off = len(body)
    body += b"\0" * (4 * len(names))
    ords_off = len(body)
    body += b"\0" * (2 * len(names))
    name_rvas, data_rvas = [], []
    for n in names:
        name_rvas.append(sec_rva + len(body))
        body += n.encode() + b"\0"
    for n in names:
        while len(body) % 8:
            body += b"\0"
        data_rvas.append(sec_rva + len(body))
        body += exports[n]
    struct.pack_into("<IIIII", body, 20, len(names), len(names), sec_rva + funcs_off,
                     sec_rva + names_off, sec_rva + ords_off)
    for i in range(len(names)):
        struct.pack_into("<I", body, funcs_off + 4 * i, data_rvas[i])
        struct.pack_into("<I", body, names_off + 4 * i, name_rvas[i])
        struct.pack_into("<H", body, ords_off + 2 * i, i)
    pe = 0x40
    head = bytearray(sec_raw)
    head[:2] = b"MZ"
    struct.pack_into("<I", head, 0x3C, pe)
    head[pe:pe + 4] = b"PE\0\0"
    opt_size = 240
    struct.pack_into("<HHIIIHH", head, pe + 4, 0x8664, 1, 0, 0, 0, opt_size, 0x2022)
    opt = pe + 24
    struct.pack_into("<H", head, opt, 0x20B)
    struct.pack_into("<II", head, opt + 112, sec_rva, len(body))     # export data directory
    sec = opt + opt_size
    head[sec:sec + 8] = b".edata\0\0"
    struct.pack_into("<IIII", head, sec + 8, len(body), sec_rva, len(body), sec_raw)
    return bytes(head) + bytes(body)


def version_data(name="MyPlugin", independent=0, versions=()):
    block = bytearray(848)
    struct.pack_into("<II", block, 0, 1, 1)
    block[8:8 + len(name)] = name.encode()
    struct.pack_into("<II", block, 772, 0, independent)
    for i, v in enumerate(versions):
        struct.pack_into("<I", block, 780 + 4 * i, skse.encode(v))
    return bytes(block)


@pytest.fixture
def game():
    return skse.parse_version("1.6.1170.0")


def test_version_encoding_round_trip():
    assert skse.encode((1, 6, 1170, 0)) == 0x01064920
    assert skse.decode(skse.encode((1, 5, 97, 0))) == "1.5.97.0"


def test_address_library_plugin_loads_on_any_ae(tmp_path, game):
    p = tmp_path / "po3.dll"
    p.write_bytes(make_dll({"SKSEPlugin_Version": version_data("po3", independent=skse.ADDRESS_LIBRARY),
                            "SKSEPlugin_Load": b"\xc3"}))
    info = skse.plugin_info(p)
    assert info["style"] == "new" and info["name"] == "po3" and info["independent"]
    assert skse.verdict(info, game) == ""


def test_exact_version_plugin(tmp_path, game):
    p = tmp_path / "x.dll"
    p.write_bytes(make_dll({"SKSEPlugin_Version": version_data(versions=[(1, 6, 640, 0)])}))
    info = skse.plugin_info(p)
    assert skse.verdict(info, game) == "built for game 1.6.640.0"
    assert skse.verdict(info, (1, 6, 640, 0)) == ""


def test_old_style_se_plugin_does_not_load_on_ae(tmp_path, game):
    p = tmp_path / "AddItemMenuSE.dll"
    p.write_bytes(make_dll({"SKSEPlugin_Query": b"\xc3", "SKSEPlugin_Load": b"\xc3"}))
    info = skse.plugin_info(p)
    assert info["style"] == "old"
    assert "old SKSE plugin format" in skse.verdict(info, game)
    assert skse.verdict(info, (1, 5, 97, 0)) == ""


def test_non_plugin_dlls_and_junk_are_ignored(tmp_path):
    (tmp_path / "helper.dll").write_bytes(make_dll({"DoThing": b"\xc3"}))
    (tmp_path / "junk.dll").write_bytes(b"not a dll")
    assert skse.plugin_info(tmp_path / "helper.dll") is None
    assert skse.plugin_info(tmp_path / "junk.dll") is None


def test_check_reports_the_winning_copy_per_mod(isolated_data, monkeypatch, tmp_path, game):
    mods = tmp_path / "mods"
    for mod, payload in (("AddItemMenu", {"SKSEPlugin_Query": b"\xc3"}),
                         ("Modex", {"SKSEPlugin_Version": version_data("Modex", independent=skse.ADDRESS_LIBRARY)})):
        d = mods / mod / "SKSE" / "Plugins"
        d.mkdir(parents=True)
        (d / f"{mod}.dll").write_bytes(make_dll(payload))
    monkeypatch.setitem(config.settings, "mods_dir", str(mods))
    monkeypatch.setattr(skse.skyrim, "_enabled_mods", lambda: [mods / "Modex", mods / "AddItemMenu"])
    monkeypatch.setattr(skse.installer, "_game_data", lambda: None)
    problems = skse.check("1.6.1170.0")
    assert [(p["mod"], p["dll"]) for p in problems] == [("AddItemMenu", "AddItemMenu.dll")]
