"""Shared pytest fixtures.

Puts the package root on sys.path (so ``import nd`` works without an
install) and isolates every test's filesystem state into a tmp dir so the
real ``data/`` directory is never touched.
"""
import sys
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parent.parent
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from nd import config  # noqa: E402


@pytest.fixture(autouse=True)
def offline_semantic(monkeypatch):
    """Unit tests never depend on a user's installed embedding weights."""
    monkeypatch.setenv("ND_DISABLE_SEMANTIC", "1")


@pytest.fixture
def isolated_data(tmp_path, monkeypatch):
    """Redirect all config file paths + dirs into a fresh tmp dir.

    persistence.py and nexus_api.py read ``config.<ATTR>`` at call time, so
    monkeypatching the module attributes is enough — no re-import needed.
    """
    data = tmp_path / "data"
    data.mkdir()
    mods = tmp_path / "mods"
    mods.mkdir()
    downloads = tmp_path / "downloads"
    downloads.mkdir()

    monkeypatch.setattr(config, "DATA_DIR", data)
    monkeypatch.setattr(config, "STATE_FILE", data / "state.json")
    monkeypatch.setattr(config, "FAILED_LOG", data / "failures.txt")
    monkeypatch.setattr(config, "NAME_CACHE", data / "name_cache.json")
    monkeypatch.setattr(config, "META_CACHE", data / "meta.sqlite")
    monkeypatch.setattr(config, "DECISIONS", data / "decisions.json")
    monkeypatch.setattr(config, "SETTINGS_FILE", data / "settings.json")
    monkeypatch.setattr(config, "TRAINING_LOG", data / "training_log.jsonl")
    monkeypatch.setattr(config, "PLACEMENTS", data / "placements.json")
    monkeypatch.setattr(config, "FOMOD_CHOICES", data / "fomod_choices.json")

    # Point the install-path accessors at the tmp dirs.
    new_settings = dict(config.settings)
    new_settings.update(
        {
            "downloads_dir": str(downloads),
            "mods_dir": str(mods),
            "nxm_log": str(data / "nxm.log"),
            "nexus_api_key": "TEST_KEY",
            "gemini_api_key": "",
            "fomod_prefer": "",          # the developer's own preferences must not steer tests
            "rate_limit_wait": 0.0,
            "delay_between": 0.0,
            "delay_nxm_wait": 0.0,
        }
    )
    monkeypatch.setattr(config, "settings", new_settings)

    return {
        "data": data,
        "mods": mods,
        "downloads": downloads,
    }
