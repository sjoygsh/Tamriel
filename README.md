<p align="center"><img src="packaging/icon.png" alt="Tamriel logo" width="160"></p>

# Tamriel

<p align="center">
  <a href="https://github.com/sjoygsh/Tamriel/actions/workflows/windows.yml"><img src="https://github.com/sjoygsh/Tamriel/actions/workflows/windows.yml/badge.svg?branch=master" alt="Windows build"></a>
  <a href="https://github.com/sjoygsh/Tamriel/releases/latest"><img src="https://img.shields.io/github/v/release/sjoygsh/Tamriel" alt="Latest release"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue" alt="MIT license"></a>
</p>

*An all-in-one Skyrim mod dealer for Mod Organizer 2, for Special and Anniversary Edition on any game version — formerly "Nexus Auto-dl".*

Paste a list of mod **names** (no IDs needed). Tamriel resolves them through
Nexus search, ranks candidates, asks you to confirm the ambiguous ones, checks
each mod's requirements, then downloads through the free "Slow download" flow
in a Nexus window **inside the app** — sign in once, like Wabbajack, and it
works on free accounts. It then installs into MO2 under your sections and keeps
the load order healthy.

<p align="center">
  <a href="https://github.com/sjoygsh/Tamriel/releases/latest"><b>⬇ Download Tamriel.exe</b></a>
  · <a href="#quick-start">Quick start</a>
  · <a href="#troubleshooting">Troubleshooting</a>
  · <a href="https://github.com/sjoygsh/Tamriel/issues">Report a problem</a>
</p>

> **Status:** 1.0. Verified on Windows end to end: sign-in inside the app →
> Slow download → MO2 archive, installs, BodySlide batch builds and the Skyrim
> tools. See [verification](docs/VERIFICATION.md).

> [!WARNING]
> **Use at your own risk.** Tamriel presses Nexus's *Slow download* button for
> you, in a window you signed into yourself, one file at a time. Nexus Mods'
> [Terms of Service](https://help.nexusmods.com/article/18-terms-of-service)
> restrict automated downloading, and Nexus could restrict an account it
> considers to be breaking them. Tamriel is an unofficial tool, not approved by
> Nexus Mods. If that worries you, use it for search, Review and installing,
> and keep large lists modest.

![Tamriel running on Windows](docs/screenshots/windows-download.png)

## Quick start

**You need:** Windows 10 or 11 (64-bit), Skyrim Special or Anniversary
Edition (any game version, 1.5.97 to the latest 1.6),
[Mod Organizer 2](https://github.com/ModOrganizer2/modorganizer/releases) set
up for it and signed into Nexus (*Settings → Nexus → Connect to Nexus*), and a
free [Nexus Mods](https://www.nexusmods.com/) account. Premium is not needed.

1. Download **`Tamriel.exe`** from the
   [latest release](https://github.com/sjoygsh/Tamriel/releases/latest) and run
   it. Nothing to install. Windows SmartScreen may warn about an unknown
   publisher (the exe is not code-signed): *More info → Run anyway*. You can
   check the file against `SHA256SUMS.txt` on the release page.
2. Open **Settings**:
   - paste your Nexus **personal API key**
     ([get it here](https://www.nexusmods.com/users/myaccount?tab=api), "Personal API Key" at the bottom);
   - set your MO2 **downloads** folder, **mods** folder and the profile's
     **`modlist.txt`** (in `MO2\profiles\<profile name>\`);
   - optional: install [7-Zip](https://www.7-zip.org/) for `.7z` / `.rar` archives.
3. Paste a mod list on **Download** (one mod per line — names, links or IDs)
   and press **Start download**. The first time, a *Sign in to Nexus Mods*
   window opens inside Tamriel: sign in once and the downloads start. MO2
   receives each file like a normal "Mod Manager Download".
4. Confirm the matches it was unsure about on **Review**, then install from
   **Install** (close MO2 first).

Settings, sign-in and caches are kept in `%LOCALAPPDATA%\Tamriel`. Your Nexus
password never passes through Tamriel: you type it into Nexus's own page.

## What it does

| Tab | What you get |
| --- | --- |
| **Download** | Free-form list → Nexus mods. Names, URLs, IDs, `Name by Author`, `# --- Section ---` headers, Nexus **collection** links (expanded to their pinned files) and **Add open Nexus tabs** (reads the mod pages open in Firefox, Edge or Chrome). Missing **requirements** are queued before the mod that needs them; off-site ones are reported. One download at a time, as a free account needs. |
| **Review** | The matches it was not sure about, with the candidates side by side. Confirmed picks download straight away. |
| **Install** | Archives → MO2 mods under the section's separator, in list order. FOMODs answered from your preferences (per archive if you like), wrapper folders unwrapped, plugins placed after their masters. *Install all ready* or hold single rows. |
| **Tools** | Missing-masters check (with a Nexus search per master), place plugins before generated patches, profile backups, delete installed archives, prune disabled mods safely, archived scripts overridden by loose files (+ fix), SKSE plugins vs your game version, performance check (VRAM vs textures), crash-log reader. |
| **Skyrim** | Launch the game or any MO2 tool, display presets (borderless / fullscreen / resolution), ENB and ReShade switches, BodySlide batch build that handles the cases BodySlide silently skips. |
| **Settings** | API keys, MO2 paths, browser, requirements mode, FOMOD preferences, local ranking model. |

## Why

Existing bulk tools (Wabbajack, Nexus Collections) need a curated manifest. There's nothing that takes a freeform list of mod **names** and figures out the right Nexus IDs. This does.

## How it works

```
mod_list.txt
   │
   ├─► parser              # splits names / URLs / IDs / sections
   │
   ├─► Nexus search API    # top-5 candidate IDs per name via in-page fetch
   │
   ├─► Nexus API           # metadata for each candidate (downloads,
   │                       #   endorsements, author, recency, status)
   │
   ├─► scorer              # 0..1 confidence per candidate
   │                       #   (heuristic, or trained LTR model if present)
   │
   ├─► confident?  ── yes ──► auto-pick → download queue
   │      │
   │      └── no ──► Gemini Flash tiebreaker (optional)
   │                     │
   │                     ├── picks one ──► download queue
   │                     └── declines ──► Review screen (you confirm;
   │                                       confirmed mods download live)
   │
   └─► browser download    # Vortex button → Slow download → NXM handler
```

Downloads use the normal free-account Slow download flow. The signed NXM request
is forwarded to the registered Windows handler (MO2); success requires a
completed archive in the configured Downloads folder. Keep MO2 signed into
Nexus.

## Run from source

```powershell
# 1. Install deps
py -3 -m venv .venv
.venv\Scripts\python -m pip install -r requirements.txt

# 2. Get a Nexus API key (free): https://www.nexusmods.com/users/myaccount?tab=api
#    Paste it into the app's Settings panel, OR set:
$env:NEXUS_API_KEY = "..."

# 3. Launch the app
.\launch_app.bat
```

### Signing in to Nexus

By default Tamriel downloads in its **own Nexus window** (Settings → Browser →
*Built-in*). The first download opens a "Sign in to Nexus Mods" window inside
the app — or press **Open the Nexus window to sign in** in Settings. Sign in
there once; Tamriel remembers it. The window runs on WebView2, the Edge engine
that ships with Windows, so nothing else needs installing.

Prefer a separate browser? Choose **Microsoft Edge** or **Google Chrome**. Each
gets a dedicated profile (`data/edge-debug-profile`, `data/chrome-debug-profile`)
that the app opens with remote debugging, separate from your everyday browser.
Sign into Nexus once in that window. Firefox is not offered for downloads:
Nexus's bot check refuses the Firefox build automation tools can drive.

Drop a `.txt` file or paste mod names. Click **Start download**. Confident
matches download immediately; ambiguous ones surface in the **Review** tab and
download the moment you confirm them — no re-run needed.

### Optional: Gemini Flash tiebreaker

Add a free [Google AI Studio key](https://aistudio.google.com/app/apikey) in
Settings. When the scorer isn't confident, Gemini Flash-Lite picks among the
top candidates (constrained to the list — it can't go off-menu) before
anything reaches the Review tab. Leave it blank to disable.

## Input formats

All of these work, mix freely:

```
# --- Lighting ---             ← section header, becomes MO2 separator
ELFX Shadows | 2424            ← name + ID (fastest)
12345                          ← bare ID
https://www.nexusmods.com/skyrimspecialedition/mods/12345
Skyland by SkyrimGuy           ← author hint helps disambiguation
USSEP                          ← bare name (goes through search + scoring)
```

## Install into Mod Organizer 2

In Settings, configure your MO2 downloads folder, mods folder, and the exact
profile `modlist.txt` path. Install 7-Zip for `.7z` and `.rar` archives (ZIP works
without it). Open **Install → Scan downloads**, then install each ready archive.
Close MO2 first so it does not overwrite profile changes when exiting.

New mods are disabled by default. Check **Enable newly installed mods** if you
want them enabled in the selected profile. Each profile update has a timestamped
backup beside `modlist.txt`; existing mod folders are never overwritten.

A list with `# --- Section ---` headers installs each mod under the MO2
separator of that name (created if missing), in list order. FOMOD installers are
answered automatically: required options, then your **Preferred FOMOD options**
(words such as `NAT 3`, `=Exact option name`, or `!option to avoid`), then
whatever the installer recommends for the mods you have enabled. Scripted
installers, root-game files and ambiguous layouts are marked for manual
installation through MO2. Plugins of an enabled mod are activated after those
of the mods it overrides; this is not a load-order sort, so review conflicts in
MO2 (or run LOOT) before playing.

The command line uses the same implementation:

```powershell
.venv\Scripts\python mo2_installer.py --dry-run
.venv\Scripts\python mo2_installer.py --archive "MyMod-123-1.zip"
```

## Local semantic ranking (optional)

The seventh ranking feature compares the query with candidate titles and summaries
using [all-MiniLM-L6-v2](https://huggingface.co/sentence-transformers/all-MiniLM-L6-v2),
with local CPU ONNX inference, masked mean pooling, and normalized vectors.
No queries are sent to a model service. The pinned model revision is recorded in
`nd/semantic.py` and in the downloaded model's `source.json`.

From source, install dependencies once:

```powershell
.venv\Scripts\python -m pip install -e ".[semantic]"
```

Then choose **Settings → Prepare local model**, or run:

```powershell
.venv\Scripts\python -m nd.semantic prepare
.venv\Scripts\python -m nd.semantic status
```

Preparing downloads about 90 MB once. Runtime uses only local files. Without the
optional dependencies or model, ordinary heuristic ranking remains available.
`ND_DISABLE_SEMANTIC=1` disables the feature. Prepare the model before generating
a serious LTR dataset; runtime and training share the same seven-feature function.
Existing six-feature models remain readable.

## Build the Windows executable

```powershell
.venv\Scripts\python -m pip install -e ".[dev,semantic]" lightgbm numpy
.\build_windows.bat
.\dist\Tamriel.exe
```

Build on Windows x64. The single executable bundles the UI, Python dependencies,
and Playwright's driver; it uses the WebView2 runtime that ships with Windows. Model weights are
prepared separately in Settings. Packaged user state lives in
`%LOCALAPPDATA%\Tamriel` (an existing `%LOCALAPPDATA%\Nexus Auto-dl` from before
the rename keeps being used), while source runs use the project's `data` folder.
`ND_DATA_DIR` overrides the state location for isolated verification.

`Tamriel.exe --smoke-test` opens and closes its own verification window and
writes `native-smoke.json` in its data directory. The check verifies the actual
WebView2 UI and Python/JavaScript bridge. It does not claim a real download.
GitHub Actions builds an executable artifact after Windows tests pass.

## Training the ranking model (optional)

Out of the box the scorer uses hand-tuned weights. You can train a LightGBM
LambdaRank model for better accuracy and drop it at `nd/models/ltr.txt` — the
app then picks it up automatically (set `ND_DISABLE_LTR=1` to force the
heuristic). The pipeline lives in `nd/training/`.

### Recommended: train on your own usage (the flywheel)

Every time the app resolves a name — auto-pick, Gemini pick, or a manual
confirmation in the Review tab — it logs the query, the chosen mod, and the
**full candidate slate** to `data/training_log.jsonl`. That's a labelled
ranking group produced by the exact search pipeline you'd train on, with no
scraping and no downloads. Human confirmations are gold labels; auto/Gemini
picks are weaker. Once you've accumulated a few hundred groups:

```powershell
pip install lightgbm numpy

# 1. Convert the usage log into training groups (no browser needed —
#    candidates were captured at resolution time).
python -m nd.training.build_dataset from-log --candidates data/candidates.jsonl
#    Gold only:  add  --kinds confirmed

# 2. Featurize (CPU-only; needs your Nexus API key for metadata).
python -m nd.training.build_dataset featurize \
    --candidates data/candidates.jsonl --out data/ltr_train

# 3. Train -> nd/models/ltr.txt (+ a sidecar .json with metrics).
python -m nd.training.train_ltr --data data/ltr_train --out nd/models/ltr.txt
```

The log is append-only, so the dataset grows as you use the app and you can
retrain whenever you like. This sidesteps the brittleness of scraping external
modlists entirely.

### Alternative: bootstrap from external modlists

`nd.training.wabbajack_scraper` and `collections_scraper` can seed pairs from
public Wabbajack lists / Nexus Collections, followed by a browser `harvest`
step to fetch candidates. Heads-up: Wabbajack download URLs rot over time and
the `.wabbajack` files are multi-GB each, so the flywheel above is the more
reliable path.

## Development / tests

```powershell
pip install .[dev]        # pytest
pip install lightgbm numpy   # for the end-to-end training test
.venv/bin/python -m pytest -q  # no network or browser required
```

The suite (295 tests) covers the parser, scorer (incl. LTR fallback),
persistence, Nexus file selection + cache, the Gemini tiebreaker (mocked HTTP),
browser launch and the built-in window, requirements, collections, the MO2
installer and tools, BSA reading, SKSE plugin parsing, BodySlide, the Skyrim
settings tools, and a synthetic featurize → train → load → predict round-trip.

## Known limitations and plans

Tamriel is improved from the problems people report, so
[open an issue](https://github.com/sjoygsh/Tamriel/issues/new/choose) when
something goes wrong. Known gaps:

- Windows only; tested on one large MO2 setup (about 1,600 mods) so far.
- Skyrim Special and Anniversary Edition, any game version (1.5.97, 1.6.x).
  Legendary Edition (Oldrim) and Skyrim VR are not supported yet.
- Scripted FOMOD installers and files for the game's root folder are left to
  MO2's own installer.
- No load-order sorting: run LOOT after installing.
- The exe is not code-signed, so Windows SmartScreen warns on first start.

Being considered: a mode where you click each download yourself.

## Troubleshooting

- **The Nexus window keeps asking me to sign in / "verification failed".**
  Close Tamriel, open it again and sign in through *Settings → Open the Nexus
  window to sign in*. If Nexus's bot check still refuses, switch *Settings →
  Browser* to Microsoft Edge or Google Chrome.
- **Downloads start but nothing appears in MO2.** MO2 must be the handler for
  Nexus links (*MO2 → Settings → Nexus → Associate with "Download with manager"
  links*) and signed into Nexus. Check that Tamriel's downloads folder is MO2's.
- **A mod resolved to the wrong page.** Add the ID: `Mod name | 12345`, or the
  author: `Mod name by Author`. Unsure matches always go to Review first.
- **Install refuses to run.** Close MO2: it overwrites profile changes when it
  exits, so Tamriel will not edit a profile while it is open.
- **Free accounts download one file at a time.** That is Nexus's rule;
  Tamriel waits for each file before starting the next.

Still stuck? Click **copy report** above the Download tab's **Activity** panel
and paste it into [a new issue](https://github.com/sjoygsh/Tamriel/issues/new/choose).
The report holds your Tamriel, Windows, MO2 and game versions, the run's failed
mods and where each failed, and the recent Activity. Your user name, folders,
API key and nxm:// links are removed first, and nothing is sent unless you paste it.

## Contributing

Bug reports, ideas and pull requests are welcome. See
[CONTRIBUTING.md](CONTRIBUTING.md); [`CLAUDE.md`](CLAUDE.md) documents the
architecture and the hard-won fixes that must not regress.

## License

MIT. See `LICENSE`.

## Acknowledgements

Built on [pywebview](https://pywebview.flowrl.com/), [Playwright](https://playwright.dev/python/), [rapidfuzz](https://github.com/maxbachmann/RapidFuzz), [lz4](https://github.com/python-lz4/python-lz4) and Tailwind CSS. The logo's
letters are [Cinzel](https://github.com/NDISCOVER/Cinzel) (SIL Open Font
License 1.1), drawn as outlines by `packaging/make_icon.py`.

Tamriel is a fan-made tool. It is not affiliated with or endorsed by Bethesda
Softworks, ZeniMax Media or Nexus Mods; *The Elder Scrolls* and *Skyrim* are
their owners' trademarks.

## Current service interfaces

Name search uses the [Nexus GraphQL API](https://graphql.nexusmods.com/) with a
game-domain filter and relevance sorting. The retired `search.nexusmods.com`
endpoint is no longer used. Mod metadata and file selection use the personal-key
REST API. Gemini disambiguation defaults to Flash-Lite; leave its key empty to
keep disambiguation local/manual. Google's [model lifecycle documentation](https://ai.google.dev/gemini-api/docs/deprecations/)
records the retirement of the original Gemini 2.0 endpoint.
