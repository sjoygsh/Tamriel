"""Central config — paths, constants, runtime settings."""
import json
import math
import os
import re
import sys
import tempfile
from pathlib import Path

# Project layout ------------------------------------------------------------
PKG_DIR   = Path(__file__).resolve().parent              # .../Nexus Auto-dl/nd
APP_DIR   = Path(getattr(sys, "_MEIPASS", PKG_DIR.parent))
def _frozen_data() -> Path:
    # The app was called "Nexus Auto-dl" until 2026-11-28: keep using that
    # folder (settings, API key, signed-in browser profiles) if it exists.
    base = Path(os.environ.get("LOCALAPPDATA", Path.home()))
    old, new = base / "Nexus Auto-dl", base / "Tamriel"
    return old if old.is_dir() and not new.exists() else new


_default_data = _frozen_data() if getattr(sys, "frozen", False) else APP_DIR / "data"
DATA_DIR  = Path(os.environ.get("ND_DATA_DIR", _default_data))
WEBUI_DIR = APP_DIR / "webui"
if not WEBUI_DIR.exists():
    WEBUI_DIR = Path(sys.prefix) / "webui"

DATA_DIR.mkdir(parents=True, exist_ok=True)

# User-writable artifacts ---------------------------------------------------
STATE_FILE    = DATA_DIR / "downloader_state.json"
FAILED_LOG    = DATA_DIR / "download_failures.txt"
NAME_CACHE    = DATA_DIR / "name_id_cache.json"
META_CACHE    = DATA_DIR / "nexus_meta.sqlite"
DECISIONS     = DATA_DIR / "user_decisions.json"
SETTINGS_FILE = DATA_DIR / "settings.json"
# Append-only ranking groups harvested from real usage (the LTR flywheel):
# one JSON object per confirmed/auto-picked resolution, with the full
# candidate slate that was shown. Feeds nd.training.build_dataset directly.
TRAINING_LOG  = DATA_DIR / "training_log.jsonl"
# Where each resolved list line belongs in MO2 (section header, list position).
PLACEMENTS    = DATA_DIR / "placements.json"
# FOMOD options saved per archive ("=CBBE, =Lydia replacer"), used before fomod_prefer.
FOMOD_CHOICES = DATA_DIR / "fomod_choices.json"
WEBUI_INDEX   = WEBUI_DIR / "index.html"

# Skyrim install paths (user-editable via settings.json) --------------------
_DEFAULTS = {
    # Examples only: set your own MO2 folders in Settings.
    "downloads_dir":  r"C:\Modding\MO2\downloads",
    "mods_dir":       r"C:\Modding\MO2\mods",
    "modlist_path":   r"C:\Modding\MO2\profiles\Default\modlist.txt",
    "sevenzip_path":  "",
    "nxm_log":        r"C:\Modding\MO2\nxmhandler.log",
    "nexus_api_key":  "",                # user enters their own
    "gemini_api_key": "",                # optional, enables LLM tiebreaker
    "game_domain":    "skyrimspecialedition",
    "nexus_game_id":  1704,              # numeric Nexus game id (Skyrim SE);
                                         # kept for older settings files
    "delay_between":  4.0,
    "download_timeout": 300,             # seconds a download may make no progress
    "delay_nxm_wait": 30.0,
    "rate_limit_wait":60.0,
    "candidate_count":5,                 # top-N from search
    "auto_pick_threshold": 0.85,         # LTR confidence to auto-pick
    "ratio_threshold": 1.30,             # top-1/top-2 ratio for auto-pick
    # Mod pages that collect many small patches as separate files. Search never
    # returns them for a patch's own name, so their files are always checked.
    # Ids or URLs, separated by anything. Defaults are for Skyrim SE.
    "group_pages":    "69150, 45597",
    # FOMOD options to favour when installing, e.g. "NAT 3, !Vivid Weathers".
    "fomod_prefer":   "",
    "edge_debug_port": 9222,             # CDP port for the driven Edge session
    "edge_path": "",                     # optional msedge.exe override
    "auto_launch_edge": True,            # start Edge automatically if needed
    # Dedicated Edge profile for the driven session. Using a separate profile
    # (not the user's main one) means auto-launch ALWAYS opens the debug port,
    # even when the user already has Edge open — Edge ignores the debug flag if
    # an instance is already running on the same profile. One-time Nexus login
    # needed in this profile; the nxm:// download handler is OS-level (MO2) and
    # profile-independent.
    "edge_debug_profile": str(DATA_DIR / "edge-debug-profile"),
    # Browser the downloader drives: "builtin" (a Nexus window inside Tamriel,
    # driven over WebView2's debug port builtin_debug_port), "edge" or
    # "chrome" (attached over CDP on edge_debug_port, dedicated profiles).
    "browser": "builtin",
    "builtin_debug_port": 9223,
    "chrome_path": "",                   # optional chrome.exe override
    "chrome_debug_profile": str(DATA_DIR / "chrome-debug-profile"),
    # Mods a page lists as required: "add" queues missing ones before the mod
    # that needs them, "warn" only reports them, "off" skips the check.
    "requirements_mode": "add",
    # Collection links in a list expand to their files; include optional ones?
    "collection_optional": False,
}

def _load_settings():
    if SETTINGS_FILE.exists():
        try:
            user = json.loads(SETTINGS_FILE.read_text("utf-8"))
            return {**_DEFAULTS, **user}
        except Exception:
            pass
    return dict(_DEFAULTS)

def save_settings(updates: dict):
    numeric = {"candidate_count": (1, 20), "edge_debug_port": (1024, 65535), "builtin_debug_port": (1024, 65535),
               "nexus_game_id": (1, 1000000), "delay_between": (0, 60),
               "download_timeout": (30, 86400), "auto_pick_threshold": (0, 1),
               "ratio_threshold": (1, 10)}
    integers = {"candidate_count", "edge_debug_port", "builtin_debug_port", "nexus_game_id", "download_timeout"}
    for key, value in updates.items():
        if key in numeric:
            low, high = numeric[key]
            if (isinstance(value, bool) or not isinstance(value, (int, float))
                    or not math.isfinite(value) or not low <= value <= high
                    or (key in integers and int(value) != value)):
                raise ValueError(f"{key} must be {'an integer' if key in integers else 'a number'} between {low} and {high}")
        elif key == "requirements_mode" and value not in ("add", "warn", "off"):
            raise ValueError("requirements_mode must be add, warn or off")
        elif key == "browser" and value not in ("builtin", "edge", "chrome"):
            raise ValueError("browser must be builtin, edge or chrome")
        elif key in ("auto_launch_edge", "collection_optional") and not isinstance(value, bool):
            raise ValueError(f"{key} must be a checkbox value")
        elif key in _DEFAULTS and isinstance(_DEFAULTS[key], str) and not isinstance(value, str):
            raise ValueError(f"{key} must be text")
        if key in {"downloads_dir", "mods_dir", "modlist_path", "edge_debug_profile",
                   "chrome_debug_profile"} and not str(value).strip():
            raise ValueError(f"{key} cannot be empty")
    cur = _load_settings()
    cur.update(updates)
    temp = None
    try:
        with tempfile.NamedTemporaryFile(mode="w", encoding="utf-8", dir=SETTINGS_FILE.parent,
                prefix=".settings-", delete=False) as f:
            temp = Path(f.name)
            json.dump(cur, f, indent=2, allow_nan=False)
        os.replace(temp, SETTINGS_FILE)
    finally:
        if temp and temp.exists():
            temp.unlink()
    settings.update(cur)

settings = _load_settings()

# Convenience accessors
def downloads_dir(): return Path(settings["downloads_dir"])
def mods_dir():      return Path(settings["mods_dir"])
def nxm_log():       return Path(settings["nxm_log"])
def api_key():       return settings.get("nexus_api_key", "") or os.environ.get("NEXUS_API_KEY", "")
def game_domain():   return settings["game_domain"]

def group_pages() -> list:
    """Mod ids of the saved group pages, from a free-form list of ids or URLs."""
    found = re.findall(r"mods/(\d+)|(?<![\w=/])(\d+)(?![\w.])", str(settings.get("group_pages") or ""))
    return list(dict.fromkeys(int(a or b) for a, b in found))
