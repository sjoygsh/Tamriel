# Verification

What was checked on a real Windows 11 PC with Skyrim SE and a portable MO2
setup (about 1,600 mods), beyond the automated test suite.

**The app was rewritten in Rust after 1.0.1. Everything under "1.0" and
"Earlier releases" below was checked with the Python version.** The Rust version
has not yet downloaded from Nexus or installed into MO2 on a real PC.

## Rust version

- `cargo test` passes on Windows (GitHub Actions, every push) and macOS.
- The exe is started on Windows by GitHub Actions on every push: the WebView2
  page draws its six tabs and calls the app, and the browser client connects to
  the window's debug port and presses a button in it.
- Compared with the Python version before that was removed: the same results for
  real mod lists, file names, title matching, ranking, file matching, a LightGBM
  model's scores and the language model's similarities.

## 1.0 (Python) — downloads in the built-in Nexus window

- Signed into Nexus once in the app's own window (WebView2). The sign-in
  survived app restarts; `navigator.webdriver` is false there.
- Name resolution: "LamasTinyHUD - SkyUI Themed Reskin" was auto-picked (0.89);
  the requirements check queued LamasTinyHUD and reported SKSE64 as off-site.
- Three downloads back to back in one run (Nova Dark Theme, SSEEdit queued as a
  requirement, Material Dark Theme for SSEEdit): `ok=3 fail=0 skip=0`, each a
  completed archive written by MO2.
- The packaged `Tamriel.exe` passed its `--smoke-test` (all six tabs, the
  JavaScript ↔ Python bridge, LZ4).

## 1.0 (Python) — everything else, against the real MO2 setup

17/17 passed through the app's own API: masters check, SKSE plugins vs the game
version, archived-script shadowing, prunable mods (read only), clean downloads
(dry run), performance (VRAM vs textures), crash logs, open browser tabs
(Firefox + Edge sessions), a collection link, the requirements lookup, Skyrim
tab status (display, ENB/ReShade, MO2 tools, BodySlide presets), a display
preset, ENB off → on, BodySlide discovery, install preview, and an install into
a throwaway MO2 folder. The real `modlist.txt` had the same SHA-256 before and
after. A real BodySlide batch build through MO2 (604 slider sets) was verified
separately.

## Earlier releases

- A name-only download through the full pipeline (search → rank → file
  selection → Slow download → NXM → MO2) of a current-style Nexus filename
  (`Better Jumping NG 18967 1.9.5 2026-09-21T02-41Z ….zip`), with MO2's metadata
  sidecar present.
- Live name resolution of 8 names: 5 correct auto-picks, 1 sent to Review, 2
  correctly not found.
- Installer preview over 218 real archives: 0 errors. A real install was refused
  while MO2 was running, as designed.
- The local `all-MiniLM-L6-v2` ONNX model loaded on Windows and macOS; a
  dialogue query scored 0.523 against a relevant description and 0.104 against
  snow textures.

## Scope and limits

A handful of downloads establishes the end-to-end path; it does not prove every
Nexus page or mod variant. FOMOD and root-game installers that need scripts are
left to MO2's own installer. Tamriel does not sort load order (use LOOT) or
resolve mod conflicts. The Gemini tiebreaker is tested with mocks only.
API keys, browser cookies, signed NXM links and downloaded mods are never
committed or bundled into the executable.
