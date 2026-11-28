"""Tests for the heuristic scorer + LTR plumbing."""
import time

import pytest

from nd import scorer


# ----- normalize -----------------------------------------------------------
def test_normalize_strips_edition_tags():
    assert scorer.normalize("Skyland AIO SSE") == "skyland aio"


def test_normalize_strips_version_numbers():
    # The classic regression: version dots must survive long enough for the
    # NOISE regex to eat "v2.5" wholesale rather than PUNCT splitting it first.
    out = scorer.normalize("Cool Mod v2.5")
    assert "2" not in out and "5" not in out
    assert "cool mod" in out


def test_normalize_collapses_punct_and_space():
    assert scorer.normalize("A_B-C:D") == "a b c d"


# ----- features ------------------------------------------------------------
def test_string_sim_identical():
    assert scorer._string_sim("immersive citizens", "immersive citizens") == 1.0


def test_string_sim_disjoint_low():
    assert scorer._string_sim("apples", "zzzzz") < 0.5


def test_author_match_exact():
    assert scorer._author_match("SkyrimGuy", {"author": "skyrimguy"}) == 1.0


def test_author_match_none_hint():
    assert scorer._author_match(None, {"author": "x"}) == 0.0


def test_downloads_score_monotonic():
    assert scorer._downloads_score(10) < scorer._downloads_score(100000)
    assert scorer._downloads_score(0) == 0.0
    assert scorer._downloads_score(10**9) <= 1.0


def test_recency_recent_beats_old():
    now = time.time()
    assert scorer._recency_score(now) > scorer._recency_score(now - 7 * 365 * 86400)
    assert scorer._recency_score(0) == 0.0


def test_status_penalty():
    assert scorer._status_penalty({"status": "hidden"}) == -1.0
    assert scorer._status_penalty({"status": "published"}) == 0.0
    assert scorer._status_penalty({}) == 0.0


# ----- ranking -------------------------------------------------------------
def _meta(name, dl=1000, status="published", author="a", ts=None):
    return {
        "mod_id": abs(hash(name)) % 100000,
        "name": name,
        "author": author,
        "mod_downloads": dl,
        "endorsement_count": dl // 20,
        "updated_timestamp": ts or time.time(),
        "status": status,
    }


def test_rank_orders_best_title_first():
    cands = [
        _meta("Totally Unrelated Thing", dl=5),
        _meta("Immersive Citizens AI Overhaul", dl=900000),
        _meta("Some Other Mod", dl=50),
    ]
    scored = scorer.rank("Immersive Citizens", cands)
    assert scored[0].meta["name"] == "Immersive Citizens AI Overhaul"


def test_is_confident_high_top_score():
    cands = [_meta("Immersive Citizens AI Overhaul", dl=900000)]
    scored = scorer.rank("Immersive Citizens AI Overhaul", cands)
    assert scorer.is_confident(scored, auto_thresh=0.5, ratio_thresh=1.3)


def test_is_confident_empty_is_false():
    assert scorer.is_confident([]) is False


def test_is_confident_ratio_gap():
    # Construct two scored candidates with a clear ratio gap.
    a = scorer.ScoredCandidate(1, {}, 0.80, {})
    b = scorer.ScoredCandidate(2, {}, 0.40, {})
    assert scorer.is_confident([a, b], auto_thresh=0.99, ratio_thresh=1.3)


def test_is_confident_close_scores_not_confident():
    a = scorer.ScoredCandidate(1, {}, 0.50, {})
    b = scorer.ScoredCandidate(2, {}, 0.48, {})
    assert not scorer.is_confident([a, b], auto_thresh=0.99, ratio_thresh=1.3)


# ----- LTR plumbing --------------------------------------------------------
def test_ltr_disabled_when_no_model(monkeypatch):
    # No model file present -> _ltr_confidence returns None -> heuristic used.
    monkeypatch.setattr(scorer, "_ltr_loaded", False)
    monkeypatch.setattr(scorer, "_ltr_booster", None)
    monkeypatch.setattr(scorer, "MODEL_PATH", scorer.MODEL_PATH.parent / "does_not_exist.txt")
    assert scorer.load_ltr_model() is None
    parts = {k: 0.5 for k in scorer._FEATURE_ORDER}
    assert scorer._ltr_confidence(parts) is None


def test_score_candidate_components_present():
    sc = scorer.score_candidate("Test Mod", _meta("Test Mod"))
    for key in scorer._FEATURE_ORDER:
        assert key in sc.components
    assert 0.0 <= sc.score <= 1.0


def test_hidden_mod_never_auto_picked():
    scored = scorer.rank('Test Mod', [_meta('Test Mod', dl=10**7, status='hidden')])
    assert not scorer.is_confident(scored)


def test_single_unrelated_mod_requires_review():
    scored = scorer.rank('Snow Textures', [_meta('Dragon Combat', dl=10**7)])
    assert not scorer.is_confident(scored)


def test_exact_popular_match_can_reach_default_auto_threshold(monkeypatch):
    monkeypatch.setattr(scorer, 'load_ltr_model', lambda: None)
    scored = scorer.rank('SkyUI', [_meta('SkyUI', dl=10**7)])
    assert scorer.is_confident(scored)


def _live(mod_id, name, downloads, updated_days_ago=30):
    return {"mod_id": mod_id, "name": name, "mod_downloads": downloads,
            "mod_unique_downloads": downloads, "endorsement_count": downloads // 10,
            "updated_timestamp": time.time() - updated_days_ago * 86400, "status": "published"}


def test_exact_title_beats_newer_variant_and_translations():
    """Seen live: 'Rich Skyrim Merchants' picked the newer '- SkyPatched' variant."""
    scored = scorer.rank("Rich Skyrim Merchants", [
        _live(117119, "Rich Skyrim Merchants - SkyPatched", 23818, 30),
        _live(1772, "Rich Skyrim Merchants", 2792924, 3000),
        _live(127668, "Rich Skyrim Merchants - Traducao PTBR", 3163, 300),
    ])
    assert scored[0].mod_id == 1772
    assert scorer.is_confident(scored)


def test_near_tie_above_threshold_goes_to_review():
    a = scorer.ScoredCandidate(1, {}, 0.91, {"title_sim": 1.0, "status": 0.0})
    b = scorer.ScoredCandidate(2, {}, 0.90, {"title_sim": 1.0, "status": 0.0})
    assert not scorer.is_confident([a, b])
    assert scorer.is_confident([a])
    b.score = 0.80
    assert scorer.is_confident([a, b])


def _f(file_id, name, category, chain=None):
    return {"file_id": file_id, "name": name, "category_name": category, "chain": chain or file_id}


def test_rank_files_finds_a_file_by_its_own_or_an_earlier_name():
    files = [_f(1, "SMIM - Complex Parallax Addon FOMOD", "MAIN"),
             _f(2, "Patch - SMIM Improvement Mod", "OPTIONAL"),
             _f(3, "Patch - SMIM Quality Addon", "OPTIONAL")]
    main, extras, _ = scorer.rank_files("Patch SMIM Improvement Mod",
                                     "Static Mesh Improvement Mod - SMIM - Complex Parallax Addon", files)
    assert extras[0][1]["file_id"] == 2 and extras[0][0] == 1.0 and main < 0.7 > extras[1][0]

    files = [_f(1, "Assorted Mesh Fixes", "MAIN"),
             _f(2, "Assorted Mesh Fixes parallax meshes", "OLD_VERSION", chain=3),
             _f(3, "Assorted Mesh Fixes - parallax stuff (unsupported)", "OPTIONAL")]
    main, extras, _ = scorer.rank_files("Assorted Mesh Fixes parallax meshes", "Assorted mesh fixes", files)
    assert extras[0][0] == 1.0 and main < 0.8
    main, extras, _ = scorer.rank_files("Assorted mesh fixes", "Assorted mesh fixes", files)
    assert main == 1.0 > extras[0][0]

    # A file named as an addition to its mod.
    files = [_f(1, "Dlizzio's Mesh Fixes", "MAIN"), _f(2, "Parallax Mesh Patch", "OPTIONAL")]
    _, extras, _ = scorer.rank_files("Dlizzio's Mesh Fixes Parallax Mesh Patch", "Dlizzio's Mesh Fixes", files)
    assert extras[0][0] == 1.0


def test_rank_files_credits_the_mod_with_names_of_discontinued_files():
    """ "Particle Patch for ENB" must not be read as the optional "Glow Maps for ENB"."""
    files = [_f(1, "Particle Patch for ENB", "ARCHIVED"), _f(2, "Particle Patch", "MAIN"),
             _f(3, "Glow Maps for ENB", "OPTIONAL")]
    main, extras, _ = scorer.rank_files("Particle Patch for ENB", "Particle Patch", files)
    assert main == 1.0 > extras[0][0]
