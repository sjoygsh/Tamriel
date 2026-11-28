# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## What this is

**Tamriel** — a bulk Skyrim SE/AE mod downloader and all-in-one MO2 helper
(pywebview desktop app, MIT).
You paste freeform mod *names*; it resolves them to Nexus mod IDs via the Nexus
search API, ranks candidates, asks for confirmation on ambiguous ones, and
downloads through a real browser session (free-account friendly). Renamed from
"Nexus Auto-dl" in 2026-11 (earlier still "NexusDownloader"). On-disk markers
the app already wrote into MO2 setups (`.nexus-auto-dl-*` backups/staging, the
"Nexus Auto-dl BodySlide" tool and helper mod) keep the old name on purpose;
the packaged app's data folder `%LOCALAPPDATA%\Nexus Auto-dl` is still used
when it exists (`config._frozen_data`).

## Commands

```bash
# All dev happens in a venv
.venv/bin/python -m pytest -q            # full suite: 295 passed, no network/browser
.venv/bin/python -m pytest tests/test_scorer.py -q      # one file
.venv/bin/python -m pytest -k "tiebreaker" -q           # by keyword

# Setup from scratch
python3 -m venv .venv
.venv/bin/pip install -r requirements.txt pytest
.venv/bin/pip install lightgbm numpy     # optional: without these the 3 LTR training tests skip

# Run the app (Windows only — see Platform below)
python tamriel_app.py
```

Training pipeline commands (LTR model) are documented in README.md under
"Training the ranking model".

## Platform caveat

The app itself targets **Windows** (Edge + WebView2 + pywebview). The test
suite runs on any OS (CI runs it on Windows); the app launches only on Windows.
Real-app checks need a Windows PC with Skyrim SE and MO2
(`scripts/windows_remote.py` runs a PowerShell script there over SSH; set
`TAMRIEL_WINDOWS_HOST` to your SSH host alias). An SSH session lands in
session 0, so anything that needs the desktop (the app window, the nxm://
handoff) must be started through a scheduled task with an Interactive
principal. Never install into, or edit, a real MO2 instance during
verification: downloads only, and use a throwaway mods folder + modlist for
installer checks.

## Architecture

The real app is the **`nd/` package + `tamriel_app.py`** (entry point).
`mo2_installer.py` is the CLI front end for `nd/installer.py`, which also backs
the app's Install tab.

Resolution pipeline (orchestrated by `nd/api.py`, the pywebview JS bridge —
see `Api._download_all`):

```
parser.py      freeform list → (id entries, names needing search)
   ↓              handles "Name | ID", URLs, bare IDs, "Name by Author", "# --- Section ---",
   ↓              a trailing " T" (allow translations); normalises curly quotes/dashes
search.py      name → candidates {id, name, tags}, via fetch() to api.nexusmods.com/v2/graphql
   ↓              executed INSIDE the Edge page over CDP (overlay only if the API fails);
   ↓              relaxed_queries drops trailing words; is_translation filters translations
nexus_api.py   REST metadata (api.nexusmods.com/v1) + 24h SQLite cache; file lists with
   ↓              version chains; file selection
scorer.py      0..1 confidence per candidate — heuristic (7 features), or
   ↓              LightGBM LTR if nd/models/ltr.txt exists (ND_DISABLE_LTR=1 forces heuristic);
   ↓              rank_files matches a line to one file of a mod (optional/misc, any main
   ↓              file of a multi-file "group page", archived ones for Review only)
tiebreaker.py  optional Gemini Flash pick for low-confidence (constrained to candidates)
   ↓
downloader.py  browser click-through: Vortex button → Slow download → nxm://
   ↓              success = a new completed archive for that mod in MO2's downloads
installer.py   optional, user-triggered: archives → MO2 mods folder, under the separator
                  the list header named, in list order (never overwrites; FOMODs are
                  answered by fomod.py; scripted/root-game layouts are left to MO2;
                  refuses while MO2 runs)
```

- `nd/edge.py` finds/launches Edge with `--remote-debugging-port` on a
  **dedicated profile** (`data/edge-debug-profile`), driven via Playwright CDP.
- `nd/config.py` — all paths/settings; user state lives in `data/` (gitignored:
  API key in `data/settings.json`, Edge profile, caches, training log).
- `nd/training/` — the LTR flywheel: every resolution appends a labelled
  candidate slate to `data/training_log.jsonl`; `build_dataset` + `train_ltr`
  turn that into `nd/models/ltr.txt`. Scrapers exist for Wabbajack/Collections
  bootstrapping.
- `nd/semantic.py` — optional offline ONNX sentence-embedding feature (7th
  scorer feature); tests force it off via `ND_DISABLE_SEMANTIC=1`.
- `webui/index.html` — the entire UI (six tabs: Download / Review / Install / Tools /
  Skyrim / Settings), Tailwind, talks to Python via `window.pywebview.api`.

All-in-one modding modules (added 2026-11-27, from building a 1,600-mod list):

- `browser.py` — setting `browser`: **built-in** (default, Wabbajack-style: a
  "Sign in to Nexus Mods" window inside Tamriel, WebView2 started with
  `--remote-debugging-port` = `builtin_debug_port`, sign-in kept in
  `data/webview`; `Api.open_nexus_window`), or Edge / Chrome over CDP
  (dedicated profiles).
- `requirements.py` — each mod page's Requirements (GraphQL) checked after
  resolution: missing required Nexus mods are queued before the mod that needs
  them, optional ones reported, off-site ones reported with their link.
- `nexus_collections.py` — collection links expand to their exact pinned files.
- `tabs.py` — "Add open Nexus tabs": Firefox session store, Edge/Chrome sessions.
- `mo2tools.py` (Tools tab) — masters check with Nexus lookup by master name,
  place plugins before generated patches, profile backups, delete installed
  archives, prune disabled mods (never a folder an MO2 tool runs from, never LOD
  resources), archived scripts overridden by lower loose files + fix.
- `skse.py` — SKSE plugin DLLs vs the game version (PE export parsing; reads
  the game version from SkyrimSE.exe).
- `bsa.py` — read/extract Skyrim BSAs (v104 zlib, v105 LZ4).
- `diagnose.py` — VRAM vs texture load (VRAMr last), crash-log reader.
- `skyrim.py` (Skyrim tab) — display presets (profile skyrimprefs.ini + Display
  Tweaks _Custom ini), ENB/ReShade switches (mod root + Root Builder's game-folder
  copy), MO2 executables via `moshortcut://`, game launch.
- `bodyslide.py` — BodySlide batch build through an MO2 executable it registers.
- `report.py` — the Activity panel's "copy report" text (setup, failures by
  stage, recent log), scrubbed of user names/folders/keys/nxm links; the bug
  form takes it and `scripts/issue_stats.py` counts failures across issues.

## Hard-won fixes — do not regress

1. **`Api._window` must stay underscore-prefixed.** pywebview's js_api binding
   recurses into public non-callable attributes; a public `window` walks
   WebView2/.NET COM internals on the GUI thread and freezes startup. A
   regression test guards this.
2. **WebView2 GPU stays off** — `tamriel_app.py` sets
   `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--disable-gpu` (some drivers hang).
3. **Dedicated Edge profile, never the user's main one** — debug-launching the
   main profile silently fails when Edge is already running (forwards + exits,
   port never opens).
4. **CDP connects to `127.0.0.1`, not `localhost`** (IPv6/IPv4 mismatch).
5. **Name search uses the JSON search API, not keyboard-driven UI** — the "/"
   overlay typing was flaky; in-page `fetch` to the GraphQL API is robust.
   (`search.nexusmods.com` no longer resolves — do not go back to it.)
6. **Downloaded archives are matched to a mod by MO2's `.meta` sidecar first,
   filename second** (`persistence.archive_is_mod`). Nexus now names uploads
   `Name 18967 1.9.5 2026-09-21T02-41Z hash.zip`; matching only the classic
   `-<id>-` form made every such download wait out the full timeout.
7. **A score above the auto-pick threshold is not enough on its own** —
   `scorer.is_confident` also needs a margin over the runner-up or an exact
   title only the leader has. Without it "Rich Skyrim Merchants" silently
   picked the "- SkyPatched" variant.
8. **Python→JS calls are built with `json.dumps`** (`Api._esc`); hand-rolled
   quoting dropped any log line containing `\r`.
9. **Nexus search matches only titles containing every query word.** Zero
   results is normal, not an error: relax the query (`search.relaxed_queries`)
   and do not fall back to the overlay for it. A match found by dropping words
   is auto-picked only when the mod accounts for those words (`Api._settle`).
10. **Every child process gets `installer._NO_WINDOW`.** The packaged app is
    windowed; without it each 7-Zip call flashes a console.
11. **Skip checks are per file.** An optional file is not "downloaded" or
    "installed" because its mod is, and vice versa (`Api._skip_reason`).

12. **Archived files never download on their own.** They are offered in Review
    only (`Api._queue_review`), and `_download_one` takes one only by file id.
13. **A mod with several main files is never resolved by "newest".** The line's
    words or the mod's name pick the file, else Review does (`Api._main_file`).
14. **One download at a time, judged by progress.** A free account gets one
    file at once; `downloader.wait_until_idle` waits for MO2's running download
    and `wait_for_file` times out on no progress, not on total time.
15. **modlist.txt runs from highest priority to lowest.** A section's mods are
    the lines *above* its `_separator` line (`installer._block_start`).
16. **Never stage installs with `tempfile` on Windows.** Its 0o700 folder
    stamps an admins-only ACL on everything extracted, and moving keeps it.
17. **Plugins go after their masters** (`installer._masters_first`), read from
    each plugin's TES4 header, not from names or install order.
18. **Write files as bytes on Windows when you chose the line endings.** `write_text`
    turns each `\n` into `\r\n`, so text already joined with `\r\n` becomes
    `\r\r\n` (it would have corrupted ModOrganizer.ini). Keep a file's own
    endings and BOM (`skyrim.ini_set`, `mo2tools._write`).
19. **Installer staging lives beside `mods`, not in it** (`installer._staging_root`):
    MO2 lists every folder in `mods`, so a leftover staging folder became a "mod".
    A lone wrapper folder ("patch\") around the data is unwrapped, also when a
    screenshot or info `.json` sits beside it.
20. **BodySlide's batch build builds nothing silently** unless the preset lists the
    group, and never builds slider sets with `[ ]` in their names (wildcard
    matching). `bodyslide.prepare` adds the group to the preset and builds
    bracket-free copies; `build` re-runs sets whose mesh did not appear.
21. **Loose files beat BSAs whatever the mod order** — check archived scripts
    (`mo2tools.script_shadowing`) before blaming load order.
22. **Never delete a folder an MO2 executable points into** (VRAMr/Nemesis lived
    in such folders; `mo2tools.executable_folders`).
23. **"Signed in" is what the page shows, never a cookie or hidden text**
    (`search.is_logged_in` waits for the header). Nexus gives logged-out
    visitors a `nexusmods_session` cookie too, and the header keeps a hidden
    "Sign out" item; both made logged-out runs "connect" and land on the login
    page. A visible "Log in" means logged out. A narrow window gets a mobile
    header with neither the profile menu nor "Log in": its notifications button
    and forum-messages link mark a signed-in user.
24. **A fresh browser profile shows Nexus's cookie-consent dialog over the
    download button** (`downloader.dismiss_overlays` answers "Reject all").
25. **Never drive Playwright's own Firefox build for Nexus**: Cloudflare's check
    refuses it (verification fails, the page keeps reloading), so nobody can
    sign in. WebView2 is the real Edge engine (`navigator.webdriver` false) and
    passed sign-in, Slow download and the MO2 hand-off (2026-11-28). The app's
    `webview.start` must keep `private_mode=False` + `storage_path`, or the
    sign-in is lost at every start. Built-in runs drive only a nexusmods.com
    page (`Api._nexus_page`): Tamriel's own UI page shares the same browser.
26. **The built-in window must be allowed to open nxm:// without asking**
    (`browser.allow_nxm_links`, Chromium pref `protocol_handler.
    allowed_origin_protocol_pairs`, written before WebView2 starts). Its
    "This site is trying to open NXM Link Proxy" prompt, unanswered, blocked
    every Slow download after the first until the app restarted. The dedicated
    Edge profile has the same pair from its user's "Always allow".
27. **Re-click Slow download only while no nxm link has come**
    (`downloader._confirm_started`): a second request makes MO2 raise an
    "Already queued" dialog.

## Naming gotcha

`$type: "NexusDownloader"` strings in `nd/training/wabbajack_scraper.py` and
`tests/test_training.py` are **Wabbajack's own modlist format identifier**,
not this project's old name — never rename them.
