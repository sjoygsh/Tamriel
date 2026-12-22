# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## What this is

**Tamriel** — a bulk Skyrim SE/AE mod downloader and all-in-one MO2 helper
(Rust desktop app on WebView2, MIT).
You paste freeform mod *names*; it resolves them to Nexus mod IDs via the Nexus
search API, ranks candidates, asks for confirmation on ambiguous ones, and
downloads through a real browser session (free-account friendly). Renamed from
"Nexus Auto-dl" in 2026-11 (earlier still "NexusDownloader"). On-disk markers
the app already wrote into MO2 setups (`.nexus-auto-dl-*` backups/staging, the
"Nexus Auto-dl BodySlide" tool and helper mod) keep the old name on purpose;
the packaged app's data folder `%LOCALAPPDATA%\Nexus Auto-dl` is still used
when it exists (`config::default_data_dir`). Rewritten from Python to Rust in
2026-12; file names and formats in the data folder stayed the same.

## Commands

```bash
cargo test                          # whole suite, seconds; no network, browser or MO2
cargo test resolve::                # one area (tests/app/<area>.rs); any part of a name works
cargo clippy --all-targets          # keep free of warnings (CI fails on them)
cargo run                           # the app; a debug build uses ./data
cargo run -- --smoke-test           # opens the window, checks page and bridge, exits
cargo run --bin tamriel-cli         # installer and developer commands
```

Training the ranking model is documented in README.md.

## Platform caveat

The app targets **Windows** (WebView2). Its window also opens on macOS, which is
enough to check the page; the debug port, MO2 and nxm:// exist only on Windows.
CI tests, builds and smoke-tests on Windows. `cargo check --target
x86_64-pc-windows-gnullvm` type-checks the Windows-only code elsewhere (`tract`
needs some `x86_64-w64-mingw32-clang`, e.g. a wrapper calling
`clang --target=x86_64-w64-mingw32`).
Real-app checks need a Windows PC with Skyrim SE and MO2. An SSH session lands
in session 0, so anything that needs the desktop (the app window, the nxm://
handoff) must be started through a scheduled task with an Interactive
principal. Never install into, or edit, a real MO2 instance during
verification: downloads only, and use a throwaway mods folder + modlist for
installer checks.

## Architecture

One crate: a library with everything, `src/main.rs` (the windows) and
`src/bin/tamriel-cli.rs`. Errors are plain `String`s meant for the user
(`Res<T>`). What tests must replace is a trait or a parameter: `cdp::Page` (the
browser page), `nexus_api::Catalog` (metadata), `util::Clock` (time), `api::Ui`
(the windows); `Config::at(folder)` gives an isolated configuration.

- `main.rs` — the app's window and the built-in Nexus window (tao + wry). The
  page (`webui/index.html`, embedded) calls `window.tamriel.<method>()`, which
  arrives as IPC, runs on its own thread in `Api::call`, and resolves a promise.
- `api.rs` — every call the page can make (`METHODS`) and the run itself:

```
parser.rs      freeform list → (entries with ids, names needing search)
   ↓              "Name | ID", URLs, bare IDs, "Name by Author", "# --- Section ---",
   ↓              a trailing " T" (allow translations); plain quotes and dashes
search.rs      name → candidates, via fetch() to api.nexusmods.com/v2/graphql run
   ↓              INSIDE the page over CDP (overlay only if the API fails);
   ↓              relaxed_queries drops trailing words; is_translation filters
nexus_api.rs   REST metadata + 24 h cache; file lists with version chains; GraphQL
   ↓
scorer.rs      0..1 confidence per candidate — heuristic (7 features), or a
   ↓              LightGBM model (ltr.rs reads <data>/ltr.txt); rank_files matches a
   ↓              line to one file of a mod (optional/misc, any main file of a
   ↓              multi-file "group page", archived ones for Review only)
tiebreaker.rs  optional Gemini Flash pick for low confidence (candidates only)
   ↓
requirements.rs  missing required mods queued before the mod that needs them
   ↓
downloader.rs  Vortex button → Slow download → nxm:// → MO2; success = a new
   ↓              completed archive for that mod in MO2's downloads
installer.rs   user-triggered: archives → MO2 mods folder under the separator the
                  list header named, in list order (never overwrites; fomod.rs
                  answers FOMODs; scripted/root-game layouts are left to MO2;
                  refuses while MO2 runs)
```

- `browser.rs` — which browser: **built-in** (default: a WebView2 window with a
  debug port, sign-in kept in `data/webview`), or Edge / Chrome on dedicated
  profiles. `cdp.rs` — the DevTools client that drives it.
- `config.rs` — paths and settings; user state is in `data/` (git-ignored).
- `semantic.rs` — optional local sentence embeddings (tract), 7th feature.
- `collections.rs`, `tabs.rs` — collection links and open browser tabs to lines.
- `mo2tools.rs` (Tools tab) — masters check with Nexus lookup, place plugins,
  profile backups, delete installed archives, prune disabled mods (never a folder
  an MO2 tool runs from, never LOD resources), archived scripts overridden by
  lower loose files + fix. `skse.rs` — plugin DLLs vs the game version (PE
  exports). `bsa.rs` — Skyrim BSAs (v104 zlib, v105 LZ4). `diagnose.rs` — VRAM vs
  textures, crash logs.
- `skyrim.rs` (Skyrim tab) — display presets, ENB/ReShade switches (mod root +
  Root Builder's game-folder copy), MO2 executables via `moshortcut://`.
  `bodyslide.rs` — batch builds through an MO2 executable it registers.
- `report.rs` — "copy report": setup, failures by stage, recent log, scrubbed of
  user names, folders, keys and nxm links; `tamriel-cli issue-stats` counts them.
- `training.rs` — the usage log, or Wabbajack lists and collections, as LightGBM
  training files.

## Hard-won fixes — do not regress

1. **The window thread never waits.** Every page call runs on its own thread and
   answers through the event loop; blocking the thread that owns WebView2 freezes
   the app (the Python version froze at startup that way).
2. **WebView2 GPU stays off** — `browser::webview2_args` (some drivers hang).
   Both windows must pass identical flags, or the second fails to open.
3. **Dedicated Edge profile, never the user's main one** — debug-launching the
   main profile silently fails when Edge is already running (forwards + exits,
   port never opens).
4. **CDP connects to `127.0.0.1`, not `localhost`** (IPv6/IPv4 mismatch).
5. **Name search uses the JSON search API, not keyboard-driven UI** — the "/"
   overlay typing was flaky; in-page `fetch` to the GraphQL API is robust.
   (`search.nexusmods.com` no longer resolves — do not go back to it.)
6. **Downloaded archives are matched to a mod by MO2's `.meta` sidecar first,
   filename second** (`persistence::archive_is_mod`). Nexus now names uploads
   `Name 18967 1.9.5 2026-09-21T02-41Z hash.zip`; matching only the classic
   `-<id>-` form made every such download wait out the full timeout.
7. **A score above the auto-pick threshold is not enough on its own** —
   `scorer::is_confident` also needs a margin over the runner-up or an exact
   title only the leader has. Without it "Rich Skyrim Merchants" silently
   picked the "- SkyPatched" variant.
8. **Calls into the page are built from JSON** (`Api::front`), U+2028/2029
   escaped; hand-rolled quoting dropped any log line containing `\r`.
9. **Nexus search matches only titles containing every query word.** Zero
   results is normal, not an error: relax the query (`search::relaxed_queries`)
   and do not fall back to the overlay for it. A match found by dropping words
   is auto-picked only when the mod accounts for those words (`Api::settle`).
10. **Every child process goes through `util::no_window` or `detached`.** The app
    is windowed; without it each 7-Zip call flashes a console.
11. **Skip checks are per file.** An optional file is not "downloaded" or
    "installed" because its mod is, and vice versa (`Api::skip_reason`).

12. **Archived files never download on their own.** They are offered in Review
    only (`Api::queue_review`), and `Api::download_one` takes one only by file id.
13. **A mod with several main files is never resolved by "newest".** The line's
    words or the mod's name pick the file, else Review does (`Api::main_file`).
14. **One download at a time, judged by progress.** A free account gets one
    file at once; `downloader::wait_until_idle` waits for MO2's running download
    and `wait_for_file` times out on no progress, not on total time.
15. **modlist.txt runs from highest priority to lowest.** A section's mods are
    the lines *above* its `_separator` line (`installer::block_start`).
16. **Stage installs in a plain folder beside `mods`**, never one with narrowed
    permissions (Python's `tempfile` stamped an admins-only ACL on everything
    extracted, and moving keeps it).
17. **Plugins go after their masters** (`installer::masters_first`), read from
    each plugin's TES4 header, not from names or install order.
18. **Keep a file's own line endings and BOM** (`skyrim::ini_set`,
    `installer::write_lines`, `bodyslide::register_tool`); a mix would corrupt
    ModOrganizer.ini.
19. **Installer staging lives beside `mods`, not in it** (`installer::staging_root`):
    MO2 lists every folder in `mods`, so a leftover staging folder became a "mod".
    A lone wrapper folder ("patch\") around the data is unwrapped, also when a
    screenshot or info `.json` sits beside it.
20. **BodySlide's batch build builds nothing silently** unless the preset lists the
    group, and never builds slider sets with `[ ]` in their names (wildcard
    matching). `bodyslide::prepare` adds the group to the preset and builds
    bracket-free copies; `build` re-runs sets whose mesh did not appear.
21. **Loose files beat BSAs whatever the mod order** — check archived scripts
    (`mo2tools::script_shadowing`) before blaming load order.
22. **Never delete a folder an MO2 executable points into** (VRAMr/Nemesis lived
    in such folders; `mo2tools::executable_folders`).
23. **"Signed in" is what the page shows, never a cookie or hidden text**
    (`search::is_logged_in` waits for the header). Nexus gives logged-out
    visitors a `nexusmods_session` cookie too, and the header keeps a hidden
    "Sign out" item; both made logged-out runs "connect" and land on the login
    page. A visible "Log in" means logged out. A narrow window gets a mobile
    header with neither the profile menu nor "Log in": its notifications button
    and forum-messages link mark a signed-in user.
24. **A fresh browser profile shows Nexus's cookie-consent dialog over the
    download button** (`downloader::dismiss_overlays` answers "Reject all").
25. **Never drive Playwright's own Firefox build for Nexus**: Cloudflare's check
    refuses it (verification fails, the page keeps reloading), so nobody can
    sign in. WebView2 is the real Edge engine (`navigator.webdriver` false) and
    passed sign-in, Slow download and the MO2 hand-off (2026-11-28). Its
    `WebContext` must keep a data folder, or the sign-in is lost at every start.
    Built-in runs drive only a nexusmods.com page (`Api::nexus_page`): Tamriel's
    own UI page shares the same browser.
26. **The built-in window must be allowed to open nxm:// without asking**
    (`browser::allow_nxm_links`, Chromium pref `protocol_handler.
    allowed_origin_protocol_pairs`, written before WebView2 starts). Its
    "This site is trying to open NXM Link Proxy" prompt, unanswered, blocked
    every Slow download after the first until the app restarted. The dedicated
    Edge profile has the same pair from its user's "Always allow".
27. **Re-click Slow download only while no nxm link has come**
    (`downloader::drive`): a second request makes MO2 raise an
    "Already queued" dialog.

## Naming gotcha

`"NexusDownloader"` in `src/training.rs` and `tests/app/misc.rs` is
**Wabbajack's own modlist format identifier**, not this project's old name —
never rename it.
