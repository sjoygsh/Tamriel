"""Turn raw (name, mod_id) pairs into a LightGBM-ready training set.

Pipeline
========

1. **Harvest candidates** — for each labelled pair we re-run our own
   browser search (``nd.search.search_candidates``) to retrieve the top-N
   mod IDs the production app would have considered. This is cached to
   ``candidates.jsonl`` so the (slow, browser-bound) step can be resumed.

2. **Featurize** — for every candidate we pull metadata via
   ``nd.nexus_api`` (24h SQLite cache) and compute the same feature vector
   the heuristic scorer uses. Each row is labelled 1 iff its mod_id matches
   the truth pair. Rows belonging to a single query share a *group* id so
   LightGBM can train with LambdaRank.

3. **Emit** — three files are written next to ``--out``:

       <out>.svm     LightGBM SVMlight format (label feat:val ... # comment)
       <out>.query   one integer per line, group sizes in order
       <out>.meta.json   feature names + dataset statistics

The split into a harvest stage and a featurize stage matters: harvest
needs a Playwright browser connected to Edge on port 9222, but featurize
only hits the cached Nexus API. You can run harvest opportunistically,
quit the browser, and run featurize repeatedly while tuning weights.

Usage::

    python -m nd.training.build_dataset harvest \
        --pairs data/wabbajack_pairs.jsonl \
        --candidates data/candidates.jsonl \
        --top-n 8

    python -m nd.training.build_dataset featurize \
        --candidates data/candidates.jsonl \
        --out data/ltr_train

The featurize stage is deterministic given the same metadata cache, so it
can be re-run cheaply to add features.
"""
from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path
from typing import Iterable, Iterator

from .. import nexus_api, scorer


# Feature order is fixed: changing this order invalidates trained models.
FEATURE_NAMES = (
    "title_sim",
    "author",
    "downloads",
    "endorsement",
    "recency",
    "status",
    "semantic",
)


# --------------------------------------------------------------------------- #
# Stage 1: harvest top-N candidates per labelled query                         #
# --------------------------------------------------------------------------- #


def _iter_pairs(path: Path) -> Iterator[dict]:
    with path.open(encoding="utf-8") as fh:
        for line in fh:
            line = line.strip()
            if not line:
                continue
            try:
                yield json.loads(line)
            except json.JSONDecodeError:
                continue


async def _harvest_async(
    pairs_path: Path,
    candidates_path: Path,
    top_n: int,
    sleep_s: float,
) -> int:
    import asyncio

    from playwright.async_api import async_playwright  # local import: optional dep

    from .. import search

    candidates_path.parent.mkdir(parents=True, exist_ok=True)
    done_queries: set[str] = set()
    if candidates_path.exists():
        for rec in _iter_pairs(candidates_path):
            done_queries.add(rec["query"].lower())

    written = 0
    async with async_playwright() as pw:
        browser = await pw.chromium.connect_over_cdp("http://127.0.0.1:9222")
        ctx = browser.contexts[0] if browser.contexts else await browser.new_context()
        page = ctx.pages[0] if ctx.pages else await ctx.new_page()
        await search.ensure_on_nexus(page)

        with candidates_path.open("a", encoding="utf-8") as out_fh:
            for pair in _iter_pairs(pairs_path):
                query = pair["name"]
                if query.lower() in done_queries:
                    continue
                try:
                    cands = await search.search_candidates(page, query, top_n=top_n)
                except Exception as exc:
                    print(f"  search failed [{query!r}]: {exc}", file=sys.stderr)
                    continue
                rec = {
                    "query": query,
                    "true_mod_id": int(pair["mod_id"]),
                    "candidates": [int(c) for c in cands],
                    "source": pair.get("source", ""),
                }
                out_fh.write(json.dumps(rec, ensure_ascii=False) + "\n")
                done_queries.add(query.lower())
                written += 1
                if written % 25 == 0:
                    print(f"  harvested {written}", file=sys.stderr)
                await asyncio.sleep(sleep_s)
    return written


def harvest_candidates(
    pairs_path: Path,
    candidates_path: Path,
    top_n: int = 8,
    sleep_s: float = 0.4,
) -> int:
    """Run search for every pair and append {query, true, candidates} rows.

    Requires Edge running with --remote-debugging-port=9222, exactly like
    the production app. Drives the same async search code so harvest-time
    and serve-time behaviour can't diverge.
    """
    import asyncio

    return asyncio.run(_harvest_async(pairs_path, candidates_path, top_n, sleep_s))


# --------------------------------------------------------------------------- #
# Stage 2: featurize candidates against the heuristic feature set              #
# --------------------------------------------------------------------------- #


def _features_for(meta: dict, query: str, author_hint: str | None) -> tuple[float, ...]:
    parts = scorer.features(query, meta, author_hint)
    return tuple(parts[k] for k in FEATURE_NAMES)


def featurize(
    candidates_path: Path,
    out_prefix: Path,
    skip_missing_truth: bool = True,
) -> dict:
    """Write LightGBM-format training files.

    Returns a stats dict with counts of queries / candidates / hits.
    """
    out_prefix.parent.mkdir(parents=True, exist_ok=True)
    svm_path = out_prefix.with_suffix(".svm")
    grp_path = out_prefix.with_suffix(".query")
    meta_path = out_prefix.with_suffix(".meta.json")

    n_queries = 0
    n_candidates = 0
    n_truth_in_topk = 0

    with svm_path.open("w", encoding="utf-8") as svm_fh, grp_path.open("w", encoding="utf-8") as grp_fh:
        for rec in _iter_pairs(candidates_path):
            query = rec["query"]
            truth = int(rec["true_mod_id"])
            cand_ids = [int(c) for c in rec.get("candidates", [])]
            if not cand_ids:
                continue
            # If the truth isn't in the candidate list we have nothing positive
            # to rank against. Skip unless the caller explicitly wants noisy data.
            if truth not in cand_ids:
                if skip_missing_truth:
                    continue
            else:
                n_truth_in_topk += 1

            rows: list[tuple[int, int, tuple[float, ...]]] = []  # (mod_id, label, feats)
            for cid in cand_ids:
                try:
                    meta = nexus_api.get_mod_meta(cid)
                except Exception as exc:
                    print(f"  meta fail mod={cid}: {exc}", file=sys.stderr)
                    continue
                if not meta:
                    continue
                feats = _features_for(meta, query, author_hint=rec.get("author"))
                label = 1 if cid == truth else 0
                rows.append((cid, label, feats))

            if not rows or not any(label for _, label, _ in rows):
                continue

            grp_fh.write(f"{len(rows)}\n")
            for cid, label, feats in rows:
                parts = [f"{i + 1}:{v:.6f}" for i, v in enumerate(feats)]
                # SVMlight row with a trailing comment for debugging; our
                # reader (train_ltr._read_svm) strips everything after " #".
                svm_fh.write(f"{label} {' '.join(parts)} # qid={n_queries} mod_id={cid}\n")
            n_queries += 1
            n_candidates += len(rows)

    stats = {
        "feature_names": list(FEATURE_NAMES),
        "queries": n_queries,
        "candidates": n_candidates,
        "queries_with_truth_in_topk": n_truth_in_topk,
    }
    meta_path.write_text(json.dumps(stats, indent=2), encoding="utf-8")
    return stats


# --------------------------------------------------------------------------- #
# Flywheel: convert the app's own usage log into ranking groups                 #
# --------------------------------------------------------------------------- #


def from_decision_log(
    log_path: Path,
    candidates_path: Path,
    kinds: tuple[str, ...] = ("confirmed", "gemini", "auto"),
) -> int:
    """Convert ``training_log.jsonl`` rows into the candidates.jsonl format.

    The app logs every resolution with its full candidate slate, so unlike
    ``harvest`` there's no browser step — the candidates are already known.
    ``kinds`` filters by label quality ("confirmed" = human gold;
    "gemini"/"auto" = weaker). Deduped on (query, chosen, candidate-set).
    """
    candidates_path.parent.mkdir(parents=True, exist_ok=True)
    seen: set[tuple] = set()
    written = 0
    with candidates_path.open("w", encoding="utf-8") as out_fh:
        for rec in _iter_pairs(log_path):
            if rec.get("kind", "confirmed") not in kinds:
                continue
            chosen = rec.get("chosen_mod_id")
            cands = [int(c) for c in rec.get("candidates", []) if c]
            if not chosen or len(cands) < 2 or int(chosen) not in cands:
                continue
            key = (rec["query"].lower().strip(), int(chosen), tuple(sorted(cands)))
            if key in seen:
                continue
            seen.add(key)
            out_fh.write(json.dumps({
                "query": rec["query"],
                "true_mod_id": int(chosen),
                "candidates": cands,
                "source": "log:" + rec.get("kind", "confirmed"),
                "author": rec.get("author"),
            }, ensure_ascii=False) + "\n")
            written += 1
    return written


# --------------------------------------------------------------------------- #
# CLI                                                                          #
# --------------------------------------------------------------------------- #


def main(argv: Iterable[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="cmd", required=True)

    h = sub.add_parser("harvest", help="Run our search engine over labelled pairs")
    h.add_argument("--pairs", type=Path, required=True)
    h.add_argument("--candidates", type=Path, required=True)
    h.add_argument("--top-n", type=int, default=8)
    h.add_argument("--sleep", type=float, default=0.4)

    g = sub.add_parser("from-log", help="Convert the app's usage log into ranking groups")
    g.add_argument("--log", type=Path, default=None,
                   help="Path to training_log.jsonl (default: app data dir)")
    g.add_argument("--candidates", type=Path, required=True)
    g.add_argument("--kinds", default="confirmed,gemini,auto",
                   help="Comma list of label kinds to include (confirmed=gold)")

    f = sub.add_parser("featurize", help="Compute features + emit LightGBM files")
    f.add_argument("--candidates", type=Path, required=True)
    f.add_argument("--out", type=Path, required=True,
                   help="Path prefix; .svm/.query/.meta.json suffixes added")
    f.add_argument("--keep-missing-truth", action="store_true",
                   help="Keep queries where the true mod isn't in the top-N (bad data)")

    args = parser.parse_args(argv)
    if args.cmd == "harvest":
        n = harvest_candidates(args.pairs, args.candidates, top_n=args.top_n, sleep_s=args.sleep)
        print(f"Harvested {n} new queries -> {args.candidates}")
    elif args.cmd == "from-log":
        from .. import config
        log_path = args.log or config.TRAINING_LOG
        n = from_decision_log(log_path, args.candidates,
                              kinds=tuple(k.strip() for k in args.kinds.split(",") if k.strip()))
        print(f"Converted {n} ranking groups from {log_path} -> {args.candidates}")
    else:
        stats = featurize(args.candidates, args.out, skip_missing_truth=not args.keep_missing_truth)
        print(json.dumps(stats, indent=2))
    return 0


if __name__ == "__main__":  # pragma: no cover
    raise SystemExit(main())
