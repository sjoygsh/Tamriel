"""
Scorer — ranks candidate Nexus mods for a given query.

Returns a confidence in [0, 1] per candidate. The runtime has two modes:

  * **Heuristic** (default): hand-tuned weighted sum over seven features.
  * **LTR**: if a LightGBM model file exists at ``MODEL_PATH`` it is loaded
    lazily and used to score the same feature vector. Output is squashed
    into [0, 1] with a sigmoid so the existing confidence thresholds
    (``is_confident``) still apply unchanged.

A candidate is a dict with keys produced by `nexus_api.get_mod_meta`:
    name, summary, author, mod_downloads, endorsement_count,
    updated_timestamp, category_id, version, status
"""
import math
import os
import re
import time
from dataclasses import dataclass
from pathlib import Path
from typing import Optional

from . import nexus_api, semantic

try:
    from rapidfuzz import fuzz
    _HAS_RAPIDFUZZ = True
except ImportError:
    _HAS_RAPIDFUZZ = False

# LightGBM is an optional runtime dependency — only loaded if a model
# exists. Heuristic mode never touches it.
try:
    import lightgbm as _lgb  # type: ignore
except (ImportError, OSError):
    _lgb = None  # type: ignore


# ---------------------------------------------------------------------------
# Normalisation
# ---------------------------------------------------------------------------
_NOISE = re.compile(
    r'\b(sse|se|ae|ng|le|legendary|special edition|anniversary|'
    r'patch|fix|addon|update|reinstall.*|v?\d+(\.\d+)+|\d{4,})\b',
    re.I,
)
_PUNCT = re.compile(r'[\-\_\:\.\,\(\)\[\]\|/]+')

def normalize(s: str) -> str:
    s = s.lower()
    s = _NOISE.sub(' ', s)        # strip version/edition tags first (need dots intact)
    s = _PUNCT.sub(' ', s)
    return ' '.join(s.split())


# ---------------------------------------------------------------------------
# Features
# ---------------------------------------------------------------------------
def _string_sim(q: str, t: str) -> float:
    if _HAS_RAPIDFUZZ:
        # token_set_ratio is 1.0 for every title that merely contains the
        # query ("SkyUI" vs "SkyUI - Spanish"); token_sort_ratio restores the
        # preference for the title that says nothing more than the query.
        return (0.7 * fuzz.token_set_ratio(q, t) + 0.3 * fuzz.token_sort_ratio(q, t)) / 100.0
    # Fallback: very rough Jaccard over tokens
    a = set(q.split()); b = set(t.split())
    if not a or not b: return 0.0
    return len(a & b) / max(len(a | b), 1)

def _author_match(hint: Optional[str], meta: dict) -> float:
    if not hint: return 0.0
    auth = (meta.get("author") or "").lower()
    h = hint.lower().strip()
    if not auth: return 0.0
    if h == auth: return 1.0
    return _string_sim(h, auth)

def _downloads_score(n: int) -> float:
    """log10(downloads) → 0..1, saturating around 10M."""
    if n <= 0: return 0.0
    return min(math.log10(n + 1) / 7.0, 1.0)

def _recency_score(ts: int) -> float:
    """Newer = higher; 0 if older than 8 years."""
    if not ts: return 0.0
    days_old = (time.time() - ts) / 86400
    return max(0.0, 1.0 - days_old / (8 * 365))

def _endorsement_ratio(meta: dict) -> float:
    dl = meta.get("mod_unique_downloads") or meta.get("mod_downloads") or 0
    en = meta.get("endorsement_count", 0) or 0
    if dl <= 0: return 0.0
    return min(en / dl * 50, 1.0)

def _status_penalty(meta: dict) -> float:
    """Hidden / under_review / removed = -1; live published = 0."""
    s = (meta.get("status") or "").lower()
    if s in ("hidden", "under_moderation", "removed", "wastebinned"):
        return -1.0
    return 0.0


# ---------------------------------------------------------------------------
# Scoring
# ---------------------------------------------------------------------------
@dataclass
class ScoredCandidate:
    mod_id:     int
    meta:       dict
    score:      float
    components: dict        # per-feature breakdown for transparency


_WEIGHTS = {
    "title_sim":   3.0,
    "author":      1.5,
    "downloads":   0.8,
    "endorsement": 0.4,
    "recency":     0.3,
    "status":      4.0,        # multiplier on the (-1..0) penalty
    "semantic":    1.0,
}

def _heuristic_confidence(parts: dict, author_hint: Optional[str] = None) -> float:
    raw = sum(parts[k] * _WEIGHTS[k] for k in parts)
    # A negative-only status penalty cannot increase the possible score.
    # Optional absent evidence must not depress every candidate's confidence.
    maximum = sum(w for k, w in _WEIGHTS.items() if k != "status"
                  and (k != "author" or author_hint)
                  and (k != "semantic" or parts.get("semantic", 0) > 0))
    return max(0.0, min(1.0, raw / maximum))


# Feature order must match nd.training.build_dataset.FEATURE_NAMES.
_FEATURE_ORDER = ("title_sim", "author", "downloads", "endorsement", "recency", "status", "semantic")

# Default location for the trained model; absent on a fresh install.
MODEL_PATH = Path(__file__).resolve().parent / "models" / "ltr.txt"
_ltr_booster = None
_ltr_loaded = False


def load_ltr_model(path: Optional[Path] = None):
    """Lazy-load the LightGBM booster, returning None if unavailable.

    The first call attempts to read ``MODEL_PATH`` (or an override). On
    failure (file missing, lightgbm not installed, env opt-out) the model
    stays None and subsequent calls are cheap no-ops.
    """
    global _ltr_booster, _ltr_loaded
    if _ltr_loaded and path is None:
        return _ltr_booster
    _ltr_loaded = True
    if os.environ.get("ND_DISABLE_LTR") == "1":
        return None
    p = path or MODEL_PATH
    if _lgb is None or not p.exists():
        return None
    try:
        _ltr_booster = _lgb.Booster(model_file=str(p))
    except Exception:
        _ltr_booster = None
    return _ltr_booster


def _ltr_confidence(parts: dict) -> Optional[float]:
    booster = load_ltr_model()
    if booster is None:
        return None
    try:
        # LightGBM expects a 2-D array shape (n_samples, n_features).
        # Old six-feature models remain readable; new training appends semantic.
        count = booster.num_feature()
        if count not in (6, len(_FEATURE_ORDER)):
            return None
        row = [[parts[k] for k in _FEATURE_ORDER[:count]]]
        raw = float(booster.predict(row)[0])
    except Exception:
        return None
    # LambdaRank outputs unbounded relevance; squash into [0,1].
    return 1.0 / (1.0 + math.exp(-raw))


def features(query: str, meta: dict, author_hint: Optional[str] = None) -> dict:
    q_norm = normalize(query)
    t_norm = normalize(meta.get("name", ""))

    return {
        "title_sim":   _string_sim(q_norm, t_norm),
        "author":      _author_match(author_hint, meta),
        "downloads":   _downloads_score(meta.get("mod_downloads", 0)),
        "endorsement": _endorsement_ratio(meta),
        "recency":     _recency_score(meta.get("updated_timestamp", 0)),
        "status":      _status_penalty(meta),
        "semantic":    semantic.similarity(query, meta.get("name", ""), meta.get("summary", "")),
    }


def score_candidate(query: str, meta: dict, author_hint: Optional[str] = None) -> ScoredCandidate:
    parts = features(query, meta, author_hint)
    confidence = _ltr_confidence(parts)
    if confidence is None:
        confidence = _heuristic_confidence(parts, author_hint)
    return ScoredCandidate(meta.get("mod_id", 0), meta, confidence, parts)

def rank(query: str, candidates: list, author_hint: Optional[str] = None):
    """candidates: list of meta dicts. Returns list of ScoredCandidate sorted desc."""
    scored = [score_candidate(query, c, author_hint) for c in candidates]
    scored.sort(key=lambda s: s.score, reverse=True)
    return scored

_MIN_MARGIN = 0.03


def is_confident(scored: list, auto_thresh: float = 0.85, ratio_thresh: float = 1.3) -> bool:
    """True if top-1 is clearly the right pick."""
    if not scored: return False
    if scored[0].components.get("status", 0) < 0:
        return False
    if scored[0].components.get("title_sim", 1) < 0.5 or scored[0].score < 0.55:
        return False
    if scored[0].score >= auto_thresh:
        # Two candidates that both clear the bar are a tie, not a decision —
        # unless only the leader's title is exactly what was asked for.
        if len(scored) == 1 or scored[0].score - scored[1].score >= _MIN_MARGIN:
            return True
        return (scored[0].components.get("title_sim", 0) >= 0.999
                > scored[1].components.get("title_sim", 0))
    if len(scored) >= 2 and scored[1].score > 0:
        return scored[0].score / scored[1].score >= ratio_thresh
    return len(scored) == 1


# ---------------------------------------------------------------------------
# Files within a mod
# ---------------------------------------------------------------------------
_FILE_PUNCT = re.compile(r"[^\w\s]+|_+")


def _plain(s: str) -> str:
    """Lowercased words only. Unlike `normalize`, keeps "patch", "fix" and
    "addon": between the files of one mod those are the words that differ."""
    return " ".join(_FILE_PUNCT.sub(" ", s.replace("'", "").lower()).split())


def words(s: str) -> list:
    """The plain words of a title or list line."""
    return _plain(s).split()


def same_words(a: str, b: str) -> bool:
    return _plain(a) == _plain(b) != ""


def named_exactly(query: str, meta: dict) -> bool:
    """The line is the mod's whole title, give or take what titles append to
    a name: its own acronym ("Static Mesh Improvement Mod - SMIM") or
    "by <author>"."""
    line, title = words(query), words(meta.get("name", ""))
    if not line or title[:len(line)] != line:
        return False
    rest = title[len(line):]
    if not rest or rest == ["".join(word[0] for word in line)]:
        return True
    return rest[0] == "by" and rest[1:] in (words(meta.get("author") or ""), words(meta.get("uploaded_by") or ""))


def title_similarity(query: str, title: str) -> float:
    """The title feature on its own: enough to order search hits before any
    metadata has been fetched for them."""
    return _string_sim(normalize(query), normalize(title))


def plain_similarity(a: str, b: str) -> float:
    """Word-for-word likeness, with no credit for one merely containing the other."""
    return _strict_sim(_plain(a), _plain(b))


def _strict_sim(a: str, b: str) -> float:
    if _HAS_RAPIDFUZZ:
        return fuzz.token_sort_ratio(a, b) / 100.0
    x = set(a.split()); y = set(b.split())
    return len(x & y) / max(len(x | y), 1)


def rank_files(line: str, mod_name: str, files: list):
    """How well each file of a mod explains a list line.

    Returns (main_score, extras, retired). `main_score` is how well the mod
    itself explains the line; a line means one particular file only when that
    file beats it. `extras` is [(score, file), ...] best first over the live
    files a line can single out: optional and miscellaneous ones, and the main
    files too when the mod has several (a page collecting many patches).
    `retired` is the same for archived files nothing replaced.

    A file may be named in full ("Patch - SMIM Improvement Mod") or as an
    addition to its mod ("Parallax Mesh Patch"), and by any name an earlier
    version of it had (`chain`, from nexus_api.get_mod_files). Names of
    discontinued files also count for the mod: "Particle Patch for ENB" is
    what "Particle Patch" used to ship.
    """
    q = _plain(line)
    title = _plain(mod_name)

    def chain(f):
        return f.get("chain", f.get("file_id"))

    def score(known):
        return max(max(_strict_sim(q, n), _strict_sim(q, f"{title} {n}")) for n in known)

    names: dict = {}
    for f in files:
        names.setdefault(chain(f), set()).add(_plain(f.get("name") or ""))
    live = nexus_api.live_files(files)
    continued = {chain(f) for f in live}
    main = _strict_sim(q, title)
    for key, known in names.items():
        if key not in continued:
            main = max([main] + [_strict_sim(q, n) for n in known if n])
    several = sum(f.get("category_name") == "MAIN" for f in live) > 1
    extras = []
    for f in live:
        known = [n for n in names[chain(f)] if n]
        if not known:
            continue
        if f.get("category_name") == "MAIN" and not several:
            main = max(main, max(_strict_sim(q, n) for n in known))
        else:
            extras.append((score(known), f))
    newest: dict = {}                    # one entry per retired name: its latest upload
    for f in files:
        name = _plain(f.get("name") or "")
        if (name and chain(f) not in continued
                and f.get("category_name") in nexus_api.RETIRED_CATEGORIES
                and f.get("file_id", 0) >= newest.get(name, f).get("file_id", 0)):
            newest[name] = f
    retired = [(score([name]), f) for name, f in newest.items()]
    order = lambda pair: (-pair[0], -pair[1].get("file_id", 0))
    return main, sorted(extras, key=order), sorted(retired, key=order)
