"""Tests for the Gemini Flash tiebreaker — all HTTP is mocked."""
import json

import pytest

from nd import scorer, tiebreaker


def _scored(mod_id, name):
    return scorer.ScoredCandidate(mod_id, {"name": name, "summary": "s"}, 0.5, {})


class _FakeResp:
    def __init__(self, status, payload):
        self.status_code = status
        self._payload = payload

    def json(self):
        return self._payload


def _gemini_payload(text):
    return {"candidates": [{"content": {"parts": [{"text": text}]}}]}


def test_no_key_returns_none(monkeypatch):
    monkeypatch.setattr(tiebreaker, "_api_key", lambda: None)
    assert tiebreaker.disambiguate("q", [_scored(1, "a")]) is None


def test_empty_candidates_returns_none(monkeypatch):
    monkeypatch.setattr(tiebreaker, "_api_key", lambda: "KEY")
    assert tiebreaker.disambiguate("q", []) is None


def test_picks_valid_candidate(monkeypatch):
    monkeypatch.setattr(tiebreaker, "_api_key", lambda: "KEY")
    payload = _gemini_payload(json.dumps({"mod_id": 42, "reason": "best match"}))
    monkeypatch.setattr(
        tiebreaker.requests, "post",
        lambda *a, **k: _FakeResp(200, payload),
    )
    out = tiebreaker.disambiguate("q", [_scored(42, "Right"), _scored(7, "Wrong")])
    assert out["mod_id"] == 42
    assert "best match" in out["reason"]


def test_rejects_offlist_id(monkeypatch):
    # The model hallucinates an id not in our candidate set -> reject.
    monkeypatch.setattr(tiebreaker, "_api_key", lambda: "KEY")
    payload = _gemini_payload(json.dumps({"mod_id": 999, "reason": "x"}))
    monkeypatch.setattr(
        tiebreaker.requests, "post",
        lambda *a, **k: _FakeResp(200, payload),
    )
    assert tiebreaker.disambiguate("q", [_scored(42, "a"), _scored(7, "b")]) is None


def test_null_modid_returns_none(monkeypatch):
    monkeypatch.setattr(tiebreaker, "_api_key", lambda: "KEY")
    payload = _gemini_payload(json.dumps({"mod_id": None, "reason": "no match"}))
    monkeypatch.setattr(
        tiebreaker.requests, "post",
        lambda *a, **k: _FakeResp(200, payload),
    )
    assert tiebreaker.disambiguate("q", [_scored(42, "a")]) is None


def test_non_200_returns_none(monkeypatch):
    monkeypatch.setattr(tiebreaker, "_api_key", lambda: "KEY")
    monkeypatch.setattr(
        tiebreaker.requests, "post",
        lambda *a, **k: _FakeResp(429, {}),
    )
    assert tiebreaker.disambiguate("q", [_scored(42, "a")]) is None


def test_malformed_json_returns_none(monkeypatch):
    monkeypatch.setattr(tiebreaker, "_api_key", lambda: "KEY")
    payload = _gemini_payload("this is not json{{{")
    monkeypatch.setattr(
        tiebreaker.requests, "post",
        lambda *a, **k: _FakeResp(200, payload),
    )
    assert tiebreaker.disambiguate("q", [_scored(42, "a")]) is None


def test_network_exception_returns_none(monkeypatch):
    monkeypatch.setattr(tiebreaker, "_api_key", lambda: "KEY")

    def _raise(*a, **k):
        raise RuntimeError("connection reset")

    monkeypatch.setattr(tiebreaker.requests, "post", _raise)
    assert tiebreaker.disambiguate("q", [_scored(42, "a")]) is None
