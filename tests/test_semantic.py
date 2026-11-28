"""Semantic feature stays offline and matches the training feature schema."""
from nd import scorer, semantic
from nd.training import build_dataset


def test_missing_model_is_offline(isolated_data, monkeypatch):
    monkeypatch.setattr(semantic, '_runtime', None)
    assert semantic.similarity('query', 'title') == 0
    assert semantic.status()['available'] is False


def test_semantic_disabled_even_when_runtime_exists(monkeypatch):
    monkeypatch.setenv('ND_DISABLE_SEMANTIC', '1')
    assert semantic.similarity('query', 'title') == 0


def test_semantic_feature_shared_by_training_and_runtime(monkeypatch):
    monkeypatch.setattr(semantic, 'similarity', lambda q, t, s: 0.73)
    meta = {'name': 'Related Mod', 'mod_id': 1}
    runtime = scorer.features('query', meta)
    training = build_dataset._features_for(meta, 'query', None)
    assert training == tuple(runtime[k] for k in build_dataset.FEATURE_NAMES)
    assert training[-1] == 0.73


def test_legacy_ltr_uses_original_six_columns(monkeypatch):
    class Booster:
        def num_feature(self): return 6
        def predict(self, rows):
            assert len(rows[0]) == 6
            return [0.0]
    monkeypatch.setattr(scorer, 'load_ltr_model', lambda: Booster())
    assert scorer._ltr_confidence(dict.fromkeys(scorer._FEATURE_ORDER, 0.5)) == 0.5
