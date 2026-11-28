"""
JS bridge — every method here is callable from the page as
`window.pywebview.api.<name>(...)`.

Orchestrates: parse → resolve names → score → (queue ambiguous for user) →
download via browser.
"""
import asyncio
import collections
import json
import threading
from dataclasses import replace
from pathlib import Path
from typing import List, Optional

import webview

from . import config, persistence, parser, search, scorer, nexus_api, downloader, tiebreaker, edge, browser, installer, semantic, mo2tools, requirements, skyrim, bodyslide, skse, tabs, diagnose, nexus_collections, report
from .parser import ParsedEntry

# A line names one of a mod's extra files when that file explains it at least
# this well and better than the mod itself does; above _FILE_AUTO it is taken
# without asking.
_FILE_MIN, _FILE_AUTO, _FILE_MARGIN = 0.7, 0.9, 0.03
# The looser match used when the user rejected everything Review first offered.
_FILE_LOOSE = 0.5
# Of two mods with the same name, the one downloaded this many times more is meant.
_FAR_MORE_USED = 50
# Words too common in mod titles to suggest that two lines are related.
_COMMON_WORDS = {"a", "an", "and", "the", "of", "for", "to", "in", "on", "with", "mod", "mods",
                 "patch", "patches", "fix", "fixes", "addon", "se", "sse", "ae", "skyrim"}


def _key(name: str, translations: bool = False) -> str:
    """Cache / decision key for a list line."""
    return name.lower().strip() + (" [t]" if translations else "")


def _picked(entry: ParsedEntry, pick) -> Optional[ParsedEntry]:
    """A remembered pick — a mod id, or {mod_id, file_id, file_name} — as an entry."""
    try:
        if isinstance(pick, dict):
            return replace(entry, mod_id=int(pick["mod_id"]), file_id=int(pick["file_id"]),
                           file_name=str(pick.get("file_name", "")))
        return replace(entry, mod_id=int(pick), file_id=None, file_name="")
    except (KeyError, TypeError, ValueError):
        return None


class Api:
    def __init__(self):
        # MUST stay underscore-prefixed. pywebview's js_api binding recurses
        # into every PUBLIC, non-callable attribute of this object to expose
        # it to JS; a public `window` would make it walk the pywebview Window
        # and its WebView2/.NET COM internals on the GUI thread and deadlock
        # the app at startup ("Not Responding"). The leading underscore makes
        # pywebview skip it.
        self._window = None
        self._stop = False
        self._thread = None
        # Ambiguous picks pending user confirmation, keyed by lowercased query.
        # value: {"query": str, "author": str|None, "section": str,
        #         "candidates": [ {mod_id, name, author, downloads, endorsements,
        #                          updated, score, picture_url}, ... ]}
        self._review_queue: dict = {}
        # Entries the user confirmed in the Review tab, awaiting download by
        # the live worker. Guarded by _confirm_lock because the JS bridge
        # thread appends while the worker thread drains.
        self._confirmed: list = []
        self._confirm_lock = threading.Lock()
        # True while a download worker holds a live browser session and can
        # therefore pick up confirmed reviews. Lets confirm_pick decide
        # whether to enqueue for this session or just pin for next run.
        self._worker_active = False
        self._bodyslide = None
        self._bulk = None
        # The built-in "Sign in to Nexus Mods" window (pywebview Window, so it
        # stays underscore-prefixed like _window).
        self._nexus_window = None
        self._install_lock = threading.Lock()
        # What happened to each mod this run; the Done / Failed / Skipped
        # counters open these lists.
        self._results = {"done": [], "failed": [], "skipped": []}
        self._files_cache: dict = {}        # mod_id -> files, for the current run
        self._listed: list = []             # entries the current run's list resolved to
        # (tag, message) of recent Activity lines, for the "Copy report" text.
        self._history: collections.deque = collections.deque(maxlen=400)

    # ----- Frontend helpers ------------------------------------------------
    def _js(self, code: str):
        try:
            self._window.evaluate_js(code)
        except Exception:
            pass

    def _esc(self, s):
        # A JSON string is a valid JS literal once the two line separators JS
        # treats as newlines are escaped. Error text often carries \r\n.
        return json.dumps(str(s)).replace("\u2028", "\\u2028").replace("\u2029", "\\u2029")

    def log(self, msg, tag="info"):
        self._history.append((str(tag), str(msg)))
        self._js(f"window.frontend.log({self._esc(msg)}, {self._esc(tag)})")

    def set_now(self, name, meta=""):
        self._js(f"window.frontend.setNow({self._esc(name)}, {self._esc(meta)})")

    def set_progress(self, done, total):
        self._js(f"window.frontend.setProgress({done}, {total})")

    def set_stats(self, ok, fail, skip):
        self._js(f"window.frontend.setStats({ok}, {fail}, {skip})")

    def set_edge(self, ok: bool):
        self._js(f"window.frontend.setEdge({'true' if ok else 'false'})")

    def finished(self):
        self._js("window.frontend.finished()")

    def _record(self, kind: str, name: str, detail: str = "", stage: str = ""):
        """`stage` (a report.STAGES name) says where a failure happened."""
        self._results[kind].append({"name": name, "detail": detail, **({"stage": stage} if stage else {})})
        self.set_stats(*(len(self._results[k]) for k in ("done", "failed", "skipped")))

    def review_ready(self, count: int):
        """Tell the UI there are `count` mods awaiting human review."""
        self._js(f"window.frontend.reviewReady({count})")

    # ----- Public API (called from JS) -------------------------------------
    def preview(self, text: str):
        with_id, needs = parser.parse(text or "")
        return {"total": len(with_id) + len(needs), "need_search": len(needs)}

    def open_file(self):
        paths = self._window.create_file_dialog(
            webview.OPEN_DIALOG,
            file_types=("Text files (*.txt)", "All files (*.*)"),
        )
        if not paths:
            return None
        try:
            from pathlib import Path
            return Path(paths[0]).read_text("utf-8", errors="ignore")
        except Exception as e:
            self.log(f"Could not open file: {e}", "fail")
            return None

    def reset_progress(self):
        for f in [config.STATE_FILE, config.NAME_CACHE,
                  config.FAILED_LOG, config.META_CACHE]:
            try: f.unlink()
            except Exception: pass
        return True

    def stop_download(self):
        self._stop = True
        return True

    def get_settings(self):
        return dict(config.settings)

    def save_settings(self, updates: dict):
        # whitelist editable keys
        ALLOWED = {"nexus_api_key", "gemini_api_key",
                   "downloads_dir", "mods_dir", "nxm_log", "modlist_path", "sevenzip_path",
                   "delay_between", "download_timeout", "candidate_count",
                   "auto_pick_threshold", "ratio_threshold", "group_pages", "fomod_prefer",
                   "edge_debug_port", "edge_path", "auto_launch_edge",
                   "edge_debug_profile", "game_domain", "nexus_game_id",
                   "browser", "chrome_path", "chrome_debug_profile", "builtin_debug_port",
                   "requirements_mode", "collection_optional"}
        clean = {k: v for k, v in updates.items() if k in ALLOWED}
        config.save_settings(clean)
        return True

    def preview_installs(self):
        return installer.preview()

    def semantic_status(self):
        return semantic.status()

    def prepare_semantic(self):
        try:
            semantic.prepare()
            return semantic.status()
        except Exception as exc:
            return {"available": False, "error": str(exc)}

    def fomod_plan(self, filename: str, prefer: str = ""):
        """The options a FOMOD archive would be installed with."""
        try:
            return installer.fomod_plan(filename, prefer)
        except Exception as exc:
            return {"archive": filename, "status": f"error: {exc}", "steps": [], "chosen": []}

    def install_archive(self, filename: str, enabled: bool = False, prefer: str = "", remove: bool = False):
        if not self._install_lock.acquire(blocking=False):
            return {"status": "error: another installation is running"}
        try:
            if self._thread and self._thread.is_alive():
                return {"status": "error: wait for downloads to finish before installing"}
            return installer.install(filename, bool(enabled), prefer, bool(remove))
        except Exception as exc:
            return {"archive": filename, "status": f"error: {exc}"}
        finally:
            self._install_lock.release()

    # ----- Tools tab: MO2 profile maintenance ------------------------------
    def _tool(self, fn, *args):
        try:
            return {"ok": True, "result": fn(*args)}
        except Exception as exc:
            return {"ok": False, "error": str(exc)}

    def tools_check_masters(self):
        """Master problems, each missing master with Nexus mods that may provide it."""
        def run():
            rows = mo2tools.check_masters()
            looked = {}
            for row in rows:
                if row["problem"] == "missing":
                    terms = mo2tools.master_search_terms(row["master"])
                    if terms not in looked:
                        looked[terms] = nexus_api.search_mods(terms, 5) if terms else []
                    row["search"] = terms
                    row["candidates"] = looked[terms]
            return rows
        return self._tool(run)

    def tools_place_before(self, plugins, anchor: str):
        names = [p.strip() for p in (plugins.splitlines() if isinstance(plugins, str) else plugins) if p.strip()]
        return self._tool(mo2tools.place_before, names, anchor.strip())

    def tools_backup_profile(self, tag: str):
        return self._tool(mo2tools.backup_profile, tag)

    def tools_clean_downloads(self, dry_run: bool = True):
        return self._tool(mo2tools.clean_downloads, bool(dry_run))

    def tools_prunable(self):
        return self._tool(mo2tools.prunable_mods)

    def tools_prune(self, names: list):
        return self._tool(mo2tools.prune, list(names))

    def tools_check_skse(self):
        """SKSE plugin DLLs that will not load on the installed game version."""
        def run():
            version = skse.game_version()
            return {"game": version, "problems": skse.check(version) if version else []}
        return self._tool(run)

    def tools_script_shadowing(self):
        return self._tool(mo2tools.script_shadowing)

    def tools_unshadow(self, mod: str):
        return self._tool(mo2tools.unshadow, mod)

    def open_tabs(self):
        """Nexus mod pages open in Firefox / Edge / Chrome, as list lines."""
        return self._tool(tabs.open_tabs)

    def tools_performance(self):
        return self._tool(diagnose.performance)

    def tools_crash_logs(self):
        def run():
            logs = diagnose.crash_logs()
            return {"count": len(logs), "latest": diagnose.read_crash(logs[0]) if logs else None}
        return self._tool(run)

    def expand_collections(self, text: str, optional: bool = False):
        """The list with collection links replaced by their files (for the editor)."""
        return self._tool(lambda: nexus_collections.expand_text(text, bool(optional)))

    def tools_repair_order(self):
        return self._tool(installer.repair_plugin_order)

    # ----- Skyrim tab: game tools, BodySlide ------------------------------
    def skyrim_status(self):
        def run():
            return {"display": skyrim.display_status(), "injectors": skyrim.injector_status(),
                    "tools": [e["title"] for e in skyrim.mo2_executables()],
                    "presets": sorted(bodyslide.presets()), "groups": sorted(bodyslide.groups()),
                    "bodyslide": bool(bodyslide.exe())}
        return self._tool(run)

    def skyrim_set_display(self, mode: str, width: int, height: int):
        return self._tool(skyrim.set_display, mode, int(width), int(height))

    def skyrim_set_injector(self, name: str, on: bool):
        return self._tool(skyrim.set_injector, name, bool(on))

    def skyrim_launch(self):
        return self._tool(skyrim.launch_game)

    def skyrim_run_tool(self, title: str):
        return self._tool(skyrim.run_mo2_tool, title)

    def bodyslide_build(self, groups: list, preset: str):
        """Build every set of the chosen groups with the preset, in the background."""
        if self._bodyslide and self._bodyslide.is_alive():
            return {"ok": False, "error": "A BodySlide build is already running"}
        try:
            known = bodyslide.groups()
            sets = [m for g in groups for m in known.get(g, [])]
            if not sets:
                return {"ok": False, "error": "Pick at least one group with slider sets"}
        except Exception as exc:
            return {"ok": False, "error": str(exc)}

        def work():
            try:
                res = bodyslide.build(sets, preset, log=self.log)
                tag = "ok" if not res["missing"] else "warn"
                self.log(f"BodySlide: built {len(res['built'])} set(s)"
                         + (f"; no mesh for: {', '.join(res['missing'][:8])}" if res["missing"] else "."), tag)
            except Exception as exc:
                self.log(f"BodySlide build failed: {exc}", "fail")
        self._bodyslide = threading.Thread(target=work, daemon=True)
        self._bodyslide.start()
        return {"ok": True, "result": len(sets)}

    def set_fomod_choice(self, filename: str, prefer: str):
        return self._tool(installer.set_fomod_choice, filename, str(prefer or ""))

    def install_all(self, enabled: bool = True, prefer: str = "", remove: bool = False, skip: list = ()):
        """Install every ready archive in list order, in the background."""
        if self._thread and self._thread.is_alive():
            return {"ok": False, "error": "Wait for downloads to finish before installing"}
        if self._bulk and self._bulk.is_alive():
            return {"ok": False, "error": "An installation run is already going"}
        skip = set(skip or ())

        def work():
            if not self._install_lock.acquire(blocking=False):
                self.log("Another installation is running.", "fail")
                return
            try:
                rows = [r for r in installer.preview()
                        if str(r.get("status", "")).startswith("ready") and r["archive"] not in skip]
                rows.sort(key=lambda r: r["order"] if isinstance(r.get("order"), int) else 10 ** 9)
                done = 0
                for r in rows:
                    try:
                        res = installer.install(r["archive"], bool(enabled), prefer, bool(remove))
                    except Exception as exc:
                        self.log(f"{r['name']}: {exc}", "fail")
                        if "Close MO2" in str(exc):
                            break
                        continue
                    if res.get("status") == "installed":
                        done += 1
                        extra = f" (chose {'; '.join(res['chosen'])})" if res.get("chosen") else ""
                        self.log(f"Installed {r['name']} under {res.get('section') or 'its section'}{extra}", "ok")
                    else:
                        self.log(f"{r['name']}: {res.get('status')}", "warn")
                self.log(f"Installed {done} of {len(rows)} ready archive(s).", "ok" if done == len(rows) else "warn")
            finally:
                self._install_lock.release()
        self._bulk = threading.Thread(target=work, daemon=True)
        self._bulk.start()
        return {"ok": True, "result": True}

    def get_review_queue(self):
        return list(self._review_queue.values())

    def copy_report(self):
        """Text for a bug report: setup, this run's failures, recent Activity.

        Scrubbed of user names, folders, keys and links; the UI copies it.
        Nothing is sent anywhere."""
        try:
            return {"ok": True, "result": report.build(self._results, list(self._history), len(self._listed))}
        except Exception as e:
            return {"ok": False, "error": str(e)}

    def get_results(self):
        """{done, failed, skipped}: lists of {name, detail} for the current run."""
        return {kind: list(items) for kind, items in self._results.items()}

    def confirm_pick(self, query: str, mod_id: int, file_id: Optional[int] = None):
        """User chose a specific candidate — a mod, or one file of a mod.

        Pin it for future runs, drop it from the review queue, and — if a
        worker is live this session — enqueue it for immediate download so
        the user doesn't have to re-run.
        """
        q = query.lower().strip()
        item = self._review_queue.pop(q, None) or {}
        key = item.get("key", q)
        pick = int(mod_id)
        if file_id:
            chosen = next((c for c in item.get("candidates", [])
                           if c.get("mod_id") == mod_id and c.get("file_id") == file_id), {})
            pick = {"mod_id": int(mod_id), "file_id": int(file_id), "file_name": chosen.get("name", "")}
        persistence.remember_decision(key, pick)
        cache = persistence.load_name_cache()
        cache[key] = pick
        persistence.save_name_cache(cache)

        # Flywheel: a human-confirmed pick is gold training data. The review
        # item carries the full candidate slate that was shown.
        if item and not file_id:
            persistence.log_training_example(
                query, mod_id,
                [c.get("mod_id") for c in item.get("candidates", []) if not c.get("file_id")],
                author=item.get("author"), kind="confirmed",
            )

        if self._worker_active:
            entry = _picked(ParsedEntry(None, query, f"{item.get('section', 'Unsorted')}_separator",
                                        item.get("author"), bool(item.get("translations")),
                                        order=item.get("order", 0)), pick)
            persistence.remember_placements(self._listed + [entry])
            with self._confirm_lock:
                self._confirmed.append(entry)
        return True

    def skip_review(self, query: str):
        q = query.lower().strip()
        if q in self._review_queue:
            item = self._review_queue.pop(q)
            self._record("skipped", item["query"], "skipped in Review")
        return True

    def reject_review(self, query: str):
        """None of the candidates is right. The first time, look again more
        widely: every mod in the list and every group page, with a looser
        match. Whatever that finds comes back for review once; after that, or
        if it finds nothing, the line is failed. Returns "review" or "failed".
        """
        item = self._review_queue.pop(query.lower().strip(), None)
        if not item:
            return "failed"
        entry = ParsedEntry(None, item["query"], f"{item['section']}_separator",
                            item.get("author"), bool(item.get("translations")), order=item.get("order", 0))
        if item.get("attempt", 1) < 2:
            shown = {(c["mod_id"], c.get("file_id")) for c in item["candidates"]}
            metas = self._related(entry, [], self._listed, wide=True)
            _, live, retired, _ = self._file_hits(entry, metas, [], _FILE_LOOSE, loose=True)
            files = sorted((hit for hit in live + retired
                            if (hit[1]["mod_id"], hit[2]["file_id"]) not in shown), key=lambda hit: -hit[0])
            if files:
                self._queue_review(entry, files, [], attempt=2)
                self.log(f"Looked again for: {entry.name} — {len(files[:6])} more possible file(s) in Review", "warn")
                return "review"
        self.log(f"Failed: {entry.name} (nothing in Review was right)", "fail")
        self._record("failed", entry.name, "no candidate was right", "match")
        return "failed"

    def start_download(self, text, skip_installed=True, skip_downloaded=True):
        if self._thread and self._thread.is_alive():
            self.log("Already running.", "warn")
            return False
        self._stop = False
        if nexus_collections.parse_link(text or ""):
            text, notes = nexus_collections.expand_text(text, bool(config.settings.get("collection_optional")))
            for tag, msg in notes:
                self.log(msg, tag)
        with_id, needs = parser.parse(text)
        self._thread = threading.Thread(
            target=self._run_thread,
            args=(with_id, needs, skip_installed, skip_downloaded),
            daemon=True,
        )
        self._thread.start()
        return True

    # ----- Worker ----------------------------------------------------------
    def _run_thread(self, with_id, needs, skip_installed, skip_downloaded):
        try:
            asyncio.run(self._download_all(with_id, needs, skip_installed, skip_downloaded))
        except Exception as e:
            self.log(f"Fatal: {e}", "fail")
        finally:
            self._worker_active = False
            with self._confirm_lock:
                self._confirmed.clear()
            self.finished()

    async def _download_all(self, with_id, needs, skip_installed, skip_downloaded):
        from playwright.async_api import async_playwright

        state = persistence.load_state()
        existing = persistence.existing_mods()
        # What MO2 already has installed: folder names, mod ids, (mod, file) ids.
        installed = ((existing, persistence.installed_mod_ids(), persistence.installed_file_ids())
                     if skip_installed else None)
        self._results = {"done": [], "failed": [], "skipped": []}
        self._files_cache = {}
        self.set_stats(0, 0, 0)
        self.log(f"{len(existing)} mods already installed", "info")
        self.log(f"Queue: {len(with_id)} with IDs, {len(needs)} need name search", "info")

        if not config.api_key():
            self.log("Add your Nexus Personal API key in Settings before downloading; it is required for metadata and file selection.", "fail")
            return

        kind = browser.kind()
        port = browser.port(kind)
        label = browser.name(kind)
        profile = browser.profile_dir(kind)
        first_run = not profile.exists()

        if kind == "builtin":
            if not browser.is_debug_port_open(port):
                self.set_edge(False)
                self.log("The built-in Nexus window is not available: restart Tamriel "
                         "(its browser engine starts with the app).", "fail")
                return
            self.open_nexus_window()
        # Edge/Chrome: make sure a debuggable browser is reachable, launching it
        # if allowed. Each uses a DEDICATED profile (not the user's everyday
        # one), so the launch always opens the debug port even if the user's
        # own browser is open.
        elif not browser.is_debug_port_open(port):
            if not config.settings.get("auto_launch_edge", True):
                self.set_edge(False)
                self.log(f"{label} isn't running in debug mode. Enable auto-launch in Settings.", "fail")
                return
            ok = await asyncio.to_thread(
                browser.ensure_cdp, kind, port,
                user_data_dir=profile,
                exe_override=(config.settings.get(browser._PATH_KEY[kind]) or None),
                log=self.log,
            )
            if not ok:
                self.set_edge(False)
                return
            if first_run:
                # Fresh dedicated profile → not signed in yet. Downloads need a
                # Nexus login, so stop here and let the user sign in once.
                self.set_edge(True)
                self.log(f"A clean {label} window just opened. Log into Nexus Mods in it, "
                         "then click Start download again.", "warn")
                return

        async with async_playwright() as p:
            self.log(f"Connecting to {label}…", "info")
            try:
                ctx, close_browser = await browser.open_context(p, kind, port, self.log)
            except Exception as e:
                self.set_edge(False)
                self.log(f"Cannot connect to {label}: {e}", "fail")
                return
            self.set_edge(True)
            self._worker_active = True
            if kind == "builtin":
                # Drive the Nexus window only, never Tamriel's own page; the
                # user signs in there once and the run carries on by itself.
                page = await self._nexus_page(ctx)
                if page is None:
                    self.set_edge(False)
                    self.log("The Nexus window did not open.", "fail")
                    return
                if not await self._wait_for_login(page, label):
                    return
            else:
                page = await self._pick_page(ctx)
            self.log("Connected.", "ok")

            # Resolve names → may queue items for human review
            resolved_with_id = list(with_id)
            if needs:
                self.log(f"Resolving {len(needs)} names…", "info")
                if not await search.ensure_on_nexus(page):
                    self.set_edge(False)
                    self.log(f"Couldn't open Nexus Mods in {label}. Check your internet "
                             "connection and that you're signed in.", "fail")
                    return
                if not await search.is_logged_in(page):
                    # Don't hard-stop: search/resolution works logged out — only
                    # the download click-through needs the session. Warn loudly
                    # so the user knows why downloads may fail.
                    self.log(f"Not signed into Nexus Mods in this {label} window — "
                             "downloads will fail until you sign in there.", "warn")
                resolved = await self._resolve_with_scoring(page, needs, with_id)
                resolved_with_id.extend(resolved)
            resolved_with_id.sort(key=lambda entry: entry.order)   # download in the list's own order
            mode = str(config.settings.get("requirements_mode", "add"))
            if mode != "off" and resolved_with_id:
                self.log("Checking each mod's requirements…", "info")
                have = installed[1] if installed is not None else persistence.installed_mod_ids()
                resolved_with_id, notes = await asyncio.to_thread(
                    requirements.with_requirements, resolved_with_id, nexus_api.requirements, have, mode)
                for tag, msg in notes:
                    self.log(msg, tag)

            if self._review_queue:
                self.review_ready(len(self._review_queue))
                self.log(f"{len(self._review_queue)} ambiguous match(es) need review. "
                         "Confident matches download now; open the Review tab to "
                         "approve the rest — they download as you confirm.", "warn")

            def skip(entry) -> bool:
                reason = self._skip_reason(entry, installed, skip_downloaded)
                if not reason:
                    return False
                self.log(f"Skip ({reason}): {entry.name}", "dim")
                self._record("skipped", entry.name, f"already {reason}")
                if reason == "downloaded":
                    state["completed"] = list(dict.fromkeys(
                        state.get("completed", []) + [str(entry.mod_id)]))
                    persistence.save_state(state)
                return True

            pending, placed = [], []
            for entry in resolved_with_id:
                if not entry.mod_id:
                    continue
                if not skip(entry):
                    # Which of the mod's files, when it offers several main ones.
                    entry = self._main_file(entry)
                    if entry is None:
                        continue                     # queued for review
                    if not entry.file_id or not skip(entry):
                        pending.append(entry)
                placed.append(entry)
            # Remember where each line belongs so the Install tab can put it
            # under its header.
            persistence.remember_placements(placed)
            if self._review_queue:
                self.review_ready(len(self._review_queue))

            had_reviews = bool(self._review_queue)
            total = len(pending)
            done = 0
            self.log(f"{total} mods to download", "info")
            self.set_progress(0, total)

            for entry in pending:
                if self._stop:
                    self.log("Stopped.", "warn"); break
                self.set_now(entry.name,
                             f"[{done+1}/{total}] · {entry.separator.replace('_separator','')}")
                # A download left running in MO2 may be this very file.
                await asyncio.to_thread(downloader.wait_until_idle, lambda: self._stop, self.log)
                if skip(entry):
                    done += 1
                    self.set_progress(done, total)
                    continue
                success = await self._download_one(page, entry, state)
                if success is None:
                    break
                done += 1
                self.set_progress(done, total)
                await asyncio.sleep(config.settings["delay_between"])

            # Drain reviews the user confirms in the Review tab this session.
            # Stay alive while there are unresolved review items OR queued
            # confirmations, so confirmed mods download without a re-run.
            if had_reviews and not self._stop:
                self.log("Confirmed Review-tab picks will download as you approve them.", "info")
            while had_reviews and not self._stop and (self._review_queue or self._confirmed):
                entry = self._pop_confirmed()
                if entry is None:
                    await asyncio.sleep(0.5)
                    continue
                # A confirmed pick gets the same checks as everything else: it
                # may well be a mod that is already installed or downloaded.
                if skip(entry):
                    continue
                entry = self._main_file(entry, ask=False)
                total += 1
                self.set_now(entry.name,
                             f"[review {done+1}/{total}] · {entry.separator.replace('_separator','')}")
                success = await self._download_one(page, entry, state)
                if success is None:
                    break
                done += 1
                self.set_progress(done, total)
                await asyncio.sleep(config.settings["delay_between"])

            ok, fail, skipped = (len(self._results[k]) for k in ("done", "failed", "skipped"))
            self.set_now("Idle", f"Session complete · {ok} ok / {fail} failed")
            self.log(f"Session complete · ok={ok} fail={fail} skip={skipped}", "ok")
            await close_browser()

    def _skip_reason(self, entry, installed, skip_downloaded: bool) -> str:
        """Why this entry needs no download: "installed", "downloaded" or "".

        `installed` is (folder names, mod ids, (mod, file) ids), or None when
        installed mods are not to be skipped. An extra file is judged on its
        own: its mod being installed or downloaded says nothing about it.
        """
        mid = entry.mod_id
        if installed:
            folders, mod_ids, file_ids = installed
            if entry.file_id:
                if ((mid, entry.file_id) in file_ids
                        or persistence.is_duplicate(entry.file_name or entry.name, folders)):
                    return "installed"
            elif mid in mod_ids or persistence.is_duplicate(entry.name, folders):
                return "installed"
        if skip_downloaded:
            archive = ""
            if entry.file_id:
                archive = next((f.get("file_name") or "" for f in self._files(mid)
                                if f.get("file_id") == entry.file_id), "")
            if persistence.already_downloaded(mid, entry.file_id, archive):
                return "downloaded"
        return ""

    def _main_file(self, entry, ask: bool = True):
        """Settle which main file a line means when its mod has several (texture
        sizes, variants): the one carrying the line's own extra words ("2K"),
        else the one named like the mod. Otherwise the choice is the user's:
        the line goes to Review and None is returned (unless `ask` is off)."""
        if entry.file_id:
            if not entry.file_name:
                # A link or "Name | id | file" line names the file by id only.
                # Its folder in MO2 is named after the file, so a second file of
                # a mod already installed does not collide with the first.
                match = next((f for f in self._files(entry.mod_id)
                              if f.get("file_id") == entry.file_id), None)
                if match and match.get("name"):
                    entry = replace(entry, file_name=str(match["name"]))
            return entry
        mains = [f for f in nexus_api.live_files(self._files(entry.mod_id)) if f.get("category_name") == "MAIN"]
        if len(mains) < 2:
            return entry
        meta = nexus_api.get_mod_meta(entry.mod_id) or {"mod_id": entry.mod_id, "name": entry.name}
        meta.setdefault("mod_id", entry.mod_id)
        title = meta.get("name", "")
        extra = [w for w in scorer.words(entry.name) if w not in scorer.words(title)]
        carried = lambda f: sum(w in scorer.words(f.get("name") or "") for w in extra)
        best = max(map(carried, mains))
        chosen = [f for f in mains if carried(f) == best] if best else []
        if len(chosen) != 1:
            chosen = [f for f in mains if scorer.same_words(f.get("name") or "", title)
                      or scorer.same_words(f.get("name") or "", entry.name)]
        if len(chosen) == 1:
            pick = {"mod_id": entry.mod_id, "file_id": chosen[0]["file_id"], "file_name": chosen[0].get("name", "")}
            self.log(f"Of {len(mains)} main files, taking '{pick['file_name']}' for: {entry.name}", "info")
            return _picked(entry, pick)
        if not ask:
            return entry
        hits = sorted(((scorer.plain_similarity(entry.name, f.get("name") or ""), meta, f) for f in mains),
                      key=lambda hit: (-hit[0], hit[2].get("size_kb") or 0))
        self._queue_review(entry, hits, [])
        self.log(f"Needs review: {entry.name} ('{title}' has {len(mains)} main files to choose from)", "warn")
        return None

    def _files(self, mod_id: int) -> list:
        """A mod's file list, fetched once per run."""
        if mod_id not in self._files_cache:
            self._files_cache[mod_id] = nexus_api.get_mod_files(mod_id)
        return self._files_cache[mod_id]

    async def _download_one(self, page, entry, state) -> bool:
        """Download a single resolved entry; log + persist state. Returns success."""
        mid, name = entry.mod_id, entry.name

        def failed(reason: str, message: str):
            self.log(f"{message}: {name}", "fail")
            self._record("failed", name, reason, "download")
            state.setdefault("failed", []).append({"id": str(mid), "name": name})
            persistence.save_state(state)
            return False

        files = self._files(mid)
        if not files:
            return failed("the mod has no files", "No files")
        if entry.file_id:
            # A file asked for by id may be an archived one, confirmed in Review.
            best = next((f for f in files if f.get("file_id") == entry.file_id
                         and f.get("category_name") in nexus_api.LIVE_CATEGORIES + nexus_api.RETIRED_CATEGORIES),
                        None)
            if not best:
                return failed(f"'{entry.file_name}' is no longer offered by the mod", "File withdrawn")
        else:
            best = nexus_api.select_best_file(files)
            if not best:
                return failed("the mod has no current file", "No suitable file")
        if best.get("file_name") and (config.downloads_dir() / f"{best['file_name']}.unfinished").exists():
            # Asking again only makes MO2 answer "Already Queued".
            return failed("MO2 has an unfinished download of this file; resume or remove it in MO2's Downloads tab",
                          "Stuck in MO2")
        success = await downloader.download_file(page, mid, best["file_id"], name,
            stop=lambda: self._stop, log=self.log)
        if not success and self._stop:
            self.log(f"Cancelled: {name}", "warn")
            return None
        if not success:
            with open(config.FAILED_LOG, "a", encoding="utf-8") as f:
                f.write(f"{name} (ID:{mid})\n")
            return failed("the download did not complete", "Failed")
        state.setdefault("completed", []).append(str(mid))
        self.log(f"Downloaded: {name}", "ok")
        self._record("done", name, f"{best.get('name') or name} · mod {mid}")
        persistence.save_state(state)
        return True

    async def _wait_for_login(self, page, label: str, limit: float = 900, step: float = 5) -> bool:
        """Wait (up to ``limit`` seconds) for the user to sign into Nexus."""
        if await search.is_logged_in(page):
            return True
        self.log(f"Sign into Nexus Mods in the {label} window that opened; "
                 "the run continues by itself once you are signed in.", "warn")
        waited = 0.0
        while waited < limit and not self._stop:
            await asyncio.sleep(step)
            waited += step
            if await search.is_logged_in(page):
                self.log("Signed in.", "ok")
                return True
        self.log("Not signed in — run stopped.", "fail")
        return False

    def _pop_confirmed(self):
        with self._confirm_lock:
            return self._confirmed.pop(0) if self._confirmed else None

    # ----- Built-in browser ------------------------------------------------
    def open_nexus_window(self):
        """Open (or bring back) the window the built-in browser downloads in."""
        win = self._nexus_window
        if win is not None:
            try:
                win.restore()
                win.show()
                return True
            except Exception:
                self._nexus_window = None
        try:
            win = webview.create_window(
                browser.BUILTIN_TITLE, f"https://www.nexusmods.com/{config.game_domain()}",
                width=1400, height=900, min_size=(800, 600))
        except Exception as e:
            self.log(f"Could not open the Nexus window: {e}", "fail")
            return False

        def closed():
            self._nexus_window = None
        try:
            win.events.closed += closed
        except Exception:
            pass
        self._nexus_window = win
        return True

    async def _nexus_page(self, ctx, wait: float = 30.0):
        """The Nexus window's page; Tamriel's own UI page shares the browser."""
        waited = 0.0
        while waited <= wait:
            for pg in ctx.pages:
                if browser.is_nexus_page(pg.url):
                    return pg
            await asyncio.sleep(1)
            waited += 1
        return None

    async def _pick_page(self, ctx):
        """Choose a page to drive: prefer an existing Nexus tab, else a real
        http(s) tab, else the first tab, else a fresh one. Avoids grabbing an
        edge://newtab / extension page that the search overlay can't drive."""
        pages = list(ctx.pages)
        for pg in pages:
            if "nexusmods.com" in (pg.url or ""):
                return pg
        for pg in pages:
            if (pg.url or "").startswith("http"):
                return pg
        if pages:
            return pages[0]
        return await ctx.new_page()

    # ----- Name resolution with multi-candidate scoring --------------------
    async def _resolve_with_scoring(self, page, needs: list, known: list = ()):
        """For each name: pinned-decision → cache → search (relaxing the query
        if needed) → API metadata → score → auto-pick if confident. What is
        left is then tried as an extra file of a related mod, and finally
        queued for review."""
        cache     = persistence.load_name_cache()
        decisions = persistence.load_decisions()
        resolved, unsettled = [], []
        top_n = int(config.settings.get("candidate_count", 5))
        auto  = float(config.settings.get("auto_pick_threshold", 0.85))
        ratio = float(config.settings.get("ratio_threshold", 1.3))

        for i, entry in enumerate(needs):
            if self._stop: break
            key = _key(entry.name, entry.translations)
            self.set_now(f"Resolving: {entry.name}", f"[{i+1}/{len(needs)}]")

            # 1) pinned user decision, 2) cache hit
            remembered = _picked(entry, decisions.get(key) or cache.get(key))
            if remembered:
                resolved.append(remembered)
                continue

            # 3) search → metadata → score
            scored, direct, fallback = await self._candidates(page, entry, top_n, auto, ratio)
            if fallback:
                # No metadata to rank with → top search result (legacy behaviour)
                cache[key] = fallback
                persistence.save_name_cache(cache)
                resolved.append(_picked(entry, fallback))
                continue
            if direct:
                top = scored[0]
                cache[key] = top.mod_id
                persistence.save_name_cache(cache)
                resolved.append(_picked(entry, top.mod_id))
                self.log(f"Auto-picked '{top.meta.get('name')}' for: {entry.name} ({top.score:.2f})", "ok")
                # Weak (unverified) training signal — only useful when there
                # were genuinely multiple candidates to rank against.
                if len(scored) > 1:
                    persistence.log_training_example(
                        entry.name, top.mod_id, [s.mod_id for s in scored],
                        author=entry.author, kind="auto",
                    )
                continue
            unsettled.append((entry, scored))

        # 4) Everything the list's own words did not settle. Done last so that
        # every mod the list resolved to can serve as the parent of a file.
        for i, (entry, scored) in enumerate(unsettled):
            if self._stop: break
            self.set_now(f"Resolving: {entry.name}", f"[files {i+1}/{len(unsettled)}]")
            self._settle(entry, scored, resolved, list(known) + resolved, cache, auto, ratio)

        self._listed = [e for e in list(known) + resolved if e.mod_id]
        return resolved

    async def _candidates(self, page, entry, top_n: int, auto: float, ratio: float):
        """Search for `entry`, dropping trailing words until something is a
        confident match. Returns (scored, direct, fallback): `direct` is True
        when the full name alone was confident; `fallback` is a mod id to take
        blindly when no metadata could be fetched at all."""
        pool, scored, first_hit = {}, [], None
        queries = [entry.name] + search.relaxed_queries(entry.name)
        for step, query in enumerate(queries):
            if self._stop: break
            hits = [h for h in await search.find_mods(page, query)
                    if h["mod_id"] not in pool
                    and (entry.translations or not search.is_translation(h["name"], h["tags"], entry.name))]
            if step == 0 and hits:
                first_hit = hits[0]["mod_id"]
            # Search relevance favours long titles that merely contain the
            # words; spend the metadata calls on the titles closest to the line.
            hits.sort(key=lambda h: -scorer.title_similarity(entry.name, h["name"]))
            added = False
            for hit in hits[:top_n if step == 0 else 3]:
                meta = nexus_api.get_mod_meta(hit["mod_id"])
                if meta and (entry.translations
                             or not search.is_translation(meta.get("name", ""), (), entry.name)):
                    pool[hit["mod_id"]] = meta
                    added = True
            if not added:
                continue
            scored = scorer.rank(entry.name, list(pool.values()), entry.author)
            if scorer.is_confident(scored, auto, ratio):
                return scored, step == 0, None
            # Near-ties are settled by the one mod the line names outright; if
            # several carry that exact name, by one being vastly more used.
            named = [c for c in scored if scorer.named_exactly(entry.name, c.meta)
                     and c.components.get("status", 0) >= 0] if step == 0 else []
            if named:
                used = lambda c: int(c.meta.get("mod_downloads") or 0)
                lead = max(named, key=used)
                if all(c is lead or used(lead) >= _FAR_MORE_USED * max(used(c), 1) for c in named):
                    scored.remove(lead)
                    return [lead] + scored, True, None
            # The shortened name is itself a mod's whole title: that is the mod
            # this line grew out of, and shorter queries would only add noise.
            if step and any(scorer.same_words(query, m.get("name", "")) for m in pool.values()):
                break
        return scored, False, (None if pool else first_hit)

    def _related(self, entry, scored: list, listed: list, wide: bool = False) -> list:
        """Mods whose files `entry` might name: the best candidates found for
        it, mods elsewhere in the list that share its words (all of them when
        `wide`), and the saved group pages — pages that collect many small
        patches, which no search for a patch's own name ever returns."""
        metas = {s.mod_id: s.meta for s in scored[:2]}
        words = set(scorer.words(entry.name)) - _COMMON_WORDS
        shared = []
        for mod_id in dict.fromkeys(other.mod_id for other in listed):
            if mod_id in metas:
                continue
            meta = nexus_api.get_mod_meta(mod_id)
            common = len(words & set(scorer.words((meta or {}).get("name", ""))))
            if meta and (common or wide):
                shared.append((common, meta))
        shared.sort(key=lambda pair: -pair[0])
        for _, meta in shared if wide else shared[:8]:
            metas.setdefault(meta.get("mod_id"), meta)
        for mod_id in config.group_pages():
            if mod_id not in metas:
                meta = nexus_api.get_mod_meta(mod_id)
                if meta:
                    metas[mod_id] = meta
        return list(metas.values())

    def _file_hits(self, entry, metas: list, scored: list, floor: float, loose: bool = False):
        """Files of `metas` that `entry` may name, as (score, mod meta, file).

        Returns (explains, live, retired, near). `live` holds current files
        that explain the line better than any mod does; `retired` archived
        ones; `near` the current files that came close on a page with a
        retired hit — what replaced it, if anything did. `loose` keeps every
        file above `floor`, however well some mod explains the line.
        """
        explains, live, retired, near = {}, [], [], []
        for meta in metas:
            mid = meta.get("mod_id")
            explains[mid], extras, old = scorer.rank_files(entry.name, meta.get("name", ""), self._files(mid))
            current = [(s, meta, f) for s, f in extras[:3] if s >= floor]
            old = [(s, meta, f) for s, f in old[:2] if s >= floor]
            live += current
            retired += old
            if old:
                near += current
        # A file has to beat every mod on offer, not only the one it belongs
        # to: "Static Mesh Improvement Mod" is a mod, however close one of
        # another mod's patches comes to those words.
        titles = [scorer.plain_similarity(entry.name, m.get("name", ""))
                  for m in metas + [s.meta for s in scored]]
        if loose:
            explains, titles = {}, []
        rival = max(list(explains.values()) + titles + [0])
        best = lambda hit: -hit[0]
        live = sorted((hit for hit in live if hit[0] > rival + _FILE_MARGIN), key=best)
        # A retired file's name already counts towards its own mod's score, so
        # it is measured against the titles alone.
        retired = sorted((hit for hit in retired if hit[0] > max(titles + [0]) + _FILE_MARGIN), key=best)
        near = sorted((hit for hit in near if hit not in live), key=best) if retired else []
        return explains, live, retired, near

    def _settle(self, entry, scored: list, resolved: list, listed: list, cache: dict, auto: float, ratio: float):
        """Resolve a line that no mod title matched outright: as one file of a
        related mod, as a renamed mod, through Gemini, or by review."""
        key = _key(entry.name, entry.translations)
        explains, found, retired, near = self._file_hits(
            entry, self._related(entry, scored, listed), scored, _FILE_MIN)

        if found and found[0][0] >= _FILE_AUTO and (len(found) == 1
                                                    or found[0][0] - found[1][0] >= _FILE_MARGIN):
            score, meta, f = found[0]
            pick = {"mod_id": meta["mod_id"], "file_id": f["file_id"], "file_name": f.get("name", "")}
            cache[key] = pick
            persistence.save_name_cache(cache)
            resolved.append(_picked(entry, pick))
            self.log(f"Auto-picked file '{f.get('name')}' of '{meta.get('name')}' "
                     f"for: {entry.name} ({score:.2f})", "ok")
            return

        if not scored and not found and not retired:
            cache[key] = None
            persistence.save_name_cache(cache)
            self.log(f"Not found: {entry.name}", "warn")
            self._record("failed", entry.name, "not found on Nexus", "search")
            return

        if scored and not found:
            top = scored[0]
            # Confident only after words were dropped. Take it when the mod
            # accounts for those words too (it used to be called that);
            # otherwise the line asked for something more and a person decides.
            if scorer.is_confident(scored, auto, ratio) and explains.get(top.mod_id, 0) >= _FILE_AUTO:
                cache[key] = top.mod_id
                persistence.save_name_cache(cache)
                resolved.append(_picked(entry, top.mod_id))
                self.log(f"Auto-picked '{top.meta.get('name')}' for: {entry.name} "
                         f"(its former name, {top.score:.2f})", "ok")
                return

            # Low confidence: try Gemini Flash as a tiebreaker before
            # bothering the user. Only runs if a key is configured. It knows
            # nothing of files, so an archived match goes straight to review.
            pick = None if retired else tiebreaker.disambiguate(entry.name, scored)
            chosen = pick and next((s for s in scored if s.mod_id == pick["mod_id"]), None)
            if chosen:
                cache[key] = chosen.mod_id
                persistence.save_name_cache(cache)
                resolved.append(_picked(entry, chosen.mod_id))
                self.log(f"Gemini picked '{chosen.meta.get('name')}' for: {entry.name} "
                         f"— {pick['reason']}", "ok")
                persistence.log_training_example(
                    entry.name, chosen.mod_id, [s.mod_id for s in scored],
                    author=entry.author, kind="gemini",
                )
                return

        # Still ambiguous: queue for human review
        files = sorted(found + retired + near, key=lambda hit: -hit[0])
        self._queue_review(entry, files, scored)
        if files:
            score, meta, f = files[0]
            kind = "archived file" if f.get("category_name") in nexus_api.RETIRED_CATEGORIES else "file"
            self.log(f"Needs review: {entry.name} (may be the {kind} '{f.get('name')}' "
                     f"of '{meta.get('name')}')", "warn")
        else:
            self.log(f"Needs review: {entry.name} (top score {scored[0].score:.2f})", "warn")

    def _queue_review(self, entry, files: list, scored: list, attempt: int = 1):
        """Put a line in the Review tab. `files` are (score, mod meta, file)
        candidates, listed ahead of the mods in `scored`."""
        def mod(meta, score=None, components=None):
            return {
                "mod_id":       meta["mod_id"],
                "name":         meta.get("name", ""),
                "author":       meta.get("author", ""),
                "summary":      (meta.get("summary") or "")[:240],
                "downloads":    meta.get("mod_downloads", 0),
                "endorsements": meta.get("endorsement_count", 0),
                "updated":      meta.get("updated_timestamp", 0),
                "picture_url":  meta.get("picture_url", ""),
                "score":        score,
                "components":   components,
            }

        # An archived patch has often been folded into its page's one current
        # download; offer that next to it.
        shown = {s.mod_id for s in scored[:6]}
        parents = {}
        for _, meta, f in files[:6]:
            if (f.get("category_name") in nexus_api.RETIRED_CATEGORIES and meta["mod_id"] not in shown
                    and len([x for x in nexus_api.live_files(self._files(meta["mod_id"]))
                             if x.get("category_name") == "MAIN"]) == 1):
                parents[meta["mod_id"]] = meta
        self._review_queue[entry.name.lower().strip()] = {
            "query": entry.name,
            "key": _key(entry.name, entry.translations),
            "author": entry.author,
            "translations": entry.translations,
            "section": entry.separator.replace("_separator", ""),
            "order": entry.order,
            "attempt": attempt,
            "candidates": [{
                "mod_id":      meta["mod_id"],
                "file_id":     f["file_id"],
                "name":        f.get("name", ""),
                "parent":      meta.get("name", ""),
                "category":    (f.get("category_name") or "").lower().replace("_", " "),
                "archived":    f.get("category_name") in nexus_api.RETIRED_CATEGORIES,
                "version":     f.get("version") or "",
                "size_mb":     round((f.get("size_kb") or 0) / 1024),
                "summary":     (f.get("description") or "")[:240],
                "picture_url": meta.get("picture_url", ""),
                "score":       round(score, 3),
            } for score, meta, f in files[:6]]
            + [dict(mod(meta), current=True) for meta in parents.values()]
            + [mod(s.meta, round(s.score, 3), s.components) for s in scored[:6]],
        }
