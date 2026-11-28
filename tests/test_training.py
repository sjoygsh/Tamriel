"""Tests for the training pipeline: scrapers' parsers, dataset featurizer,
and an end-to-end (synthetic) train -> load -> predict round-trip.

No network and no browser: the only external surface, ``get_mod_meta``, is
monkeypatched with a deterministic fake.
"""
import json
import time

import pytest

from nd import nexus_api
from nd.training import build_dataset, collections_scraper, wabbajack_scraper


# --------------------------------------------------------------------------- #
# Wabbajack modlist parsing                                                     #
# --------------------------------------------------------------------------- #
def test_wabbajack_iter_nexus_pairs():
    modlist = {
        "Archives": [
            {
                "Name": "SkyUI_5_2_SE.7z",
                "State": {"$type": "NexusDownloader, Wabbajack.Lib",
                          "ModID": 12604, "FileID": 35407},
            },
            {  # non-Nexus archive should be ignored
                "Name": "something.7z",
                "State": {"$type": "GoogleDriveDownloader", "Id": "abc"},
            },
            {  # missing file id -> skipped
                "Name": "broken.7z",
                "State": {"$type": "NexusDownloader", "ModID": 1},
            },
        ]
    }
    pairs = list(wabbajack_scraper.iter_nexus_pairs(modlist, "wabbajack:test"))
    assert len(pairs) == 1
    assert pairs[0]["mod_id"] == 12604
    assert pairs[0]["file_id"] == 35407
    assert pairs[0]["source"] == "wabbajack:test"


def test_wabbajack_filter_gallery():
    gallery = [
        {"Game": "SkyrimSpecialEdition", "Title": "A"},
        {"Game": "Fallout4", "Title": "B"},
        {"game": "skyrimspecialedition", "Title": "C"},
    ]
    out = wabbajack_scraper.filter_gallery(gallery, "skyrimspecialedition")
    titles = {g["Title"] for g in out}
    assert titles == {"A", "C"}


# --------------------------------------------------------------------------- #
# Collections revision parsing                                                  #
# --------------------------------------------------------------------------- #
def test_collections_iter_revision_pairs():
    revision = {
        "modFiles": [
            {"modId": 266, "fileId": 1000, "name": "Unofficial Patch"},
            {"mod": {"modId": 1840, "name": "SkyUI"}, "file": {"fileId": 50}},
            {"modId": 5, "name": "no file id"},  # skipped
        ]
    }
    pairs = list(collections_scraper.iter_revision_pairs(revision, "collection:x@1"))
    ids = {(p["mod_id"], p["file_id"]) for p in pairs}
    assert (266, 1000) in ids
    assert (1840, 50) in ids
    assert len(pairs) == 2


# --------------------------------------------------------------------------- #
# Dataset featurizer                                                            #
# --------------------------------------------------------------------------- #
def _fake_meta_factory(truth_id):
    def _get(mod_id, force=False):
        # The true mod gets a great name match + huge downloads; others are weak.
        if mod_id == truth_id:
            return {"mod_id": mod_id, "name": "Immersive Citizens AI Overhaul",
                    "author": "Arthmoor", "mod_downloads": 5_000_000,
                    "endorsement_count": 200_000,
                    "updated_timestamp": time.time(), "status": "published"}
        return {"mod_id": mod_id, "name": f"Random Mod {mod_id}",
                "author": "someone", "mod_downloads": 100,
                "endorsement_count": 1,
                "updated_timestamp": time.time() - 6 * 365 * 86400,
                "status": "published"}
    return _get


def test_featurize_writes_svm_and_query(tmp_path, monkeypatch):
    monkeypatch.setattr(nexus_api, "get_mod_meta", _fake_meta_factory(8261))

    candidates = tmp_path / "candidates.jsonl"
    candidates.write_text(
        json.dumps({
            "query": "Immersive Citizens",
            "true_mod_id": 8261,
            "candidates": [111, 8261, 222],
            "source": "wabbajack:t",
        }) + "\n",
        encoding="utf-8",
    )

    out = tmp_path / "ds"
    stats = build_dataset.featurize(candidates, out)

    assert stats["queries"] == 1
    assert stats["candidates"] == 3
    svm = out.with_suffix(".svm").read_text(encoding="utf-8").splitlines()
    assert len(svm) == 3
    # Exactly one positive row.
    labels = [int(line.split()[0]) for line in svm]
    assert labels.count(1) == 1
    # Group file has one group of size 3.
    groups = out.with_suffix(".query").read_text(encoding="utf-8").split()
    assert groups == ["3"]


def test_featurize_skips_query_without_truth(tmp_path, monkeypatch):
    monkeypatch.setattr(nexus_api, "get_mod_meta", _fake_meta_factory(8261))
    candidates = tmp_path / "candidates.jsonl"
    # truth id 8261 not in candidate list -> whole query dropped.
    candidates.write_text(
        json.dumps({"query": "x", "true_mod_id": 8261,
                    "candidates": [1, 2, 3], "source": ""}) + "\n",
        encoding="utf-8",
    )
    out = tmp_path / "ds"
    stats = build_dataset.featurize(candidates, out)
    assert stats["queries"] == 0


# --------------------------------------------------------------------------- #
# End-to-end: featurize -> train -> load -> predict                             #
# --------------------------------------------------------------------------- #
def test_train_and_load_roundtrip(tmp_path, monkeypatch):
    pytest.importorskip("lightgbm")
    pytest.importorskip("numpy")
    from nd.training import train_ltr
    from nd import scorer

    monkeypatch.setattr(nexus_api, "get_mod_meta", _fake_meta_factory(8261))

    # Build a handful of queries so LambdaRank has groups to learn from.
    candidates = tmp_path / "candidates.jsonl"
    with candidates.open("w", encoding="utf-8") as fh:
        for i in range(12):
            fh.write(json.dumps({
                "query": f"Immersive Citizens {i}",
                "true_mod_id": 8261,
                "candidates": [100 + i, 8261, 200 + i, 300 + i],
                "source": "t",
            }) + "\n")

    ds = tmp_path / "ds"
    build_dataset.featurize(candidates, ds)

    model = tmp_path / "ltr.txt"
    info = train_ltr.train(ds, model, rounds=20, val_frac=0.25)
    assert model.exists()
    assert (model.parent / "ltr.txt.json").exists()

    # Now load it through the scorer and confirm it produces a [0,1] score.
    monkeypatch.setattr(scorer, "_ltr_loaded", False)
    monkeypatch.setattr(scorer, "_ltr_booster", None)
    booster = scorer.load_ltr_model(model)
    assert booster is not None
    parts = {k: 0.5 for k in scorer._FEATURE_ORDER}
    conf = scorer._ltr_confidence(parts)
    assert conf is not None and 0.0 <= conf <= 1.0


def test_from_decision_log_conversion(tmp_path):
    log = tmp_path / "training_log.jsonl"
    rows = [
        # gold, valid
        {"query": "Immersive Citizens", "chosen_mod_id": 8261,
         "candidates": [111, 8261, 222], "kind": "confirmed"},
        # auto, valid
        {"query": "SkyUI", "chosen_mod_id": 12604,
         "candidates": [12604, 5], "kind": "auto"},
        # invalid: chosen not in candidates -> dropped
        {"query": "Bad", "chosen_mod_id": 99, "candidates": [1, 2], "kind": "confirmed"},
        # invalid: only one candidate -> dropped
        {"query": "Solo", "chosen_mod_id": 7, "candidates": [7], "kind": "confirmed"},
    ]
    log.write_text("\n".join(json.dumps(r) for r in rows), encoding="utf-8")

    out = tmp_path / "candidates.jsonl"
    # confirmed only
    n = build_dataset.from_decision_log(log, out, kinds=("confirmed",))
    assert n == 1
    rec = json.loads(out.read_text(encoding="utf-8").splitlines()[0])
    assert rec["true_mod_id"] == 8261
    assert rec["source"] == "log:confirmed"

    # confirmed + auto
    n2 = build_dataset.from_decision_log(log, out, kinds=("confirmed", "auto"))
    assert n2 == 2


def test_from_decision_log_dedups(tmp_path):
    log = tmp_path / "log.jsonl"
    dup = {"query": "A", "chosen_mod_id": 1, "candidates": [1, 2], "kind": "confirmed"}
    log.write_text("\n".join(json.dumps(dup) for _ in range(3)), encoding="utf-8")
    out = tmp_path / "c.jsonl"
    assert build_dataset.from_decision_log(log, out) == 1


def test_flywheel_end_to_end(tmp_path, monkeypatch):
    """log -> from_decision_log -> featurize -> train, with no browser/network."""
    pytest.importorskip("lightgbm")
    pytest.importorskip("numpy")
    from nd.training import train_ltr
    from nd import scorer

    monkeypatch.setattr(nexus_api, "get_mod_meta", _fake_meta_factory(8261))

    log = tmp_path / "training_log.jsonl"
    with log.open("w", encoding="utf-8") as fh:
        for i in range(12):
            fh.write(json.dumps({
                "query": f"Immersive Citizens {i}",
                "chosen_mod_id": 8261,
                "candidates": [100 + i, 8261, 200 + i, 300 + i],
                "kind": "confirmed",
            }) + "\n")

    cands = tmp_path / "candidates.jsonl"
    assert build_dataset.from_decision_log(log, cands) == 12

    ds = tmp_path / "ds"
    stats = build_dataset.featurize(cands, ds)
    assert stats["queries"] == 12

    model = tmp_path / "ltr.txt"
    train_ltr.train(ds, model, rounds=15, val_frac=0.25)
    assert model.exists()


def test_read_svm_roundtrip(tmp_path):
    pytest.importorskip("numpy")
    from nd.training import train_ltr

    svm = tmp_path / "x.svm"
    svm.write_text(
        "1 1:0.900000 2:0.100000 3:0.500000 4:0.200000 5:0.300000 6:0.000000 # qid=0 mod_id=8261\n"
        "0 1:0.100000 2:0.000000 3:0.100000 4:0.000000 5:0.100000 6:0.000000 # qid=0 mod_id=111\n",
        encoding="utf-8",
    )
    X, y = train_ltr._read_svm(svm)
    assert X.shape == (2, 6)
    assert list(y) == [1, 0]
    assert abs(X[0][0] - 0.9) < 1e-6
