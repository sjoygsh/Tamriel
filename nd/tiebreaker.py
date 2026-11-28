"""Gemini Flash tiebreaker for low-confidence scorer outputs.

When the heuristic / LTR top candidate is not confident enough to
auto-pick *and* the gap to the runner-up is small, we ask Gemini Flash
(free tier) which of the top-K mods best matches the user's query. The
LLM only chooses among the candidates we already retrieved — it never
goes off-list and never sees personal data beyond the query string and
public Nexus metadata.

This module is intentionally lightweight: no SDK dependency, just a
``requests`` POST. It is invoked by ``nd.api`` *between* the scorer's
``is_confident`` check and the review-queue fallback, so disabling
Gemini (no key configured) leaves the existing flow unchanged.

Returned shape::

    {"mod_id": int, "reason": str, "raw": <provider response>}

or ``None`` if the model declined or the request failed.
"""
from __future__ import annotations

import json
import os
from typing import Optional, Sequence

try:
    import requests
except ImportError:  # pragma: no cover - optional dep
    requests = None  # type: ignore

from . import config


GEMINI_URL = (
    "https://generativelanguage.googleapis.com/v1beta/models/"
    "gemini-3.5-flash-lite:generateContent"
)

# Keep the prompt small to fit free-tier rate limits comfortably.
_SYSTEM = (
    "You disambiguate Nexus Mods search results. You receive a user query "
    "and 2-5 candidate mods (each with name, author, summary, downloads, "
    "category). Reply with ONLY a JSON object: "
    '{"mod_id": <int>, "reason": "<one short sentence>"}. '
    "Choose the candidate whose name+summary best matches the query. If "
    "none clearly match, return {\"mod_id\": null, \"reason\": \"...\"}."
)


def _api_key() -> Optional[str]:
    return (
        config.settings.get("gemini_api_key")
        or os.environ.get("GEMINI_API_KEY")
        or os.environ.get("GOOGLE_API_KEY")
    )


def _candidate_brief(scored) -> dict:
    m = scored.meta or {}
    summary = (m.get("summary") or "")[:240]
    return {
        "mod_id": scored.mod_id,
        "name": m.get("name"),
        "author": m.get("author"),
        "category_id": m.get("category_id"),
        "summary": summary,
        "downloads": m.get("mod_downloads"),
        "endorsements": m.get("endorsement_count"),
        "version": m.get("version"),
    }


def disambiguate(query: str, scored: Sequence, *, top_k: int = 4, timeout_s: float = 15.0) -> Optional[dict]:
    """Ask Gemini Flash to pick among the top-K scored candidates.

    Returns ``None`` if disabled, key missing, network failure, or the
    model refused to choose. The caller should fall back to the review
    queue in that case.
    """
    if requests is None:
        return None
    key = _api_key()
    if not key or not scored:
        return None

    candidates = [_candidate_brief(s) for s in scored[:top_k]]
    user_msg = json.dumps({"query": query, "candidates": candidates}, ensure_ascii=False)

    payload = {
        "contents": [{"role": "user", "parts": [{"text": user_msg}]}],
        "systemInstruction": {"parts": [{"text": _SYSTEM}]},
        "generationConfig": {
            "temperature": 0.0,
            "responseMimeType": "application/json",
            "maxOutputTokens": 128,
        },
    }
    try:
        r = requests.post(
            f"{GEMINI_URL}?key={key}",
            json=payload,
            timeout=timeout_s,
            headers={"Content-Type": "application/json"},
        )
        if r.status_code != 200:
            return None
        data = r.json()
    except Exception:
        return None

    try:
        text = data["candidates"][0]["content"]["parts"][0]["text"]
        parsed = json.loads(text)
    except Exception:
        return None

    mid = parsed.get("mod_id")
    if mid is None:
        return None
    try:
        mid = int(mid)
    except (TypeError, ValueError):
        return None
    # Defensively keep the LLM on the leash: only accept IDs from the
    # provided candidate list.
    valid_ids = {c["mod_id"] for c in candidates}
    if mid not in valid_ids:
        return None
    return {"mod_id": mid, "reason": str(parsed.get("reason", ""))[:200], "raw": data}
