"""Optional, offline ONNX sentence embeddings for candidate relevance.

Install the semantic extra and run ``python -m nd.semantic prepare`` once.
Runtime never downloads weights or sends queries to a remote service.
"""
from __future__ import annotations

import argparse
import functools
import json
import os
import threading
import urllib.request
from pathlib import Path

from . import config

MODEL_REPO = "sentence-transformers/all-MiniLM-L6-v2"
MODEL_REVISION = "1110a243fdf4706b3f48f1d95db1a4f5529b4d41"
_lock = threading.RLock()
_runtime = None
_runtime_path = None
_error = ""


def model_dir() -> Path:
    return Path(config.settings.get("semantic_model_dir") or config.DATA_DIR / "semantic-model")


def _load():
    global _runtime, _runtime_path, _error
    if os.environ.get("ND_DISABLE_SEMANTIC") == "1":
        return None
    folder = model_dir()
    with _lock:
        if _runtime is not None and _runtime_path == folder:
            return _runtime
        if not (folder / "model.onnx").is_file() or not (folder / "tokenizer.json").is_file():
            return None
        try:
            import numpy as np
            import onnxruntime as ort
            from tokenizers import Tokenizer
            options = ort.SessionOptions()
            options.intra_op_num_threads = 2
            options.inter_op_num_threads = 1
            session = ort.InferenceSession(str(folder / "model.onnx"), options,
                                           providers=["CPUExecutionProvider"])
            tokenizer = Tokenizer.from_file(str(folder / "tokenizer.json"))
            tokenizer.enable_truncation(max_length=256)
            tokenizer.enable_padding()
            _runtime = (session, tokenizer, np)
            _runtime_path = folder
            _embed.cache_clear()
            _error = ""
            return _runtime
        except Exception as exc:
            _error = str(exc)
            return None


@functools.lru_cache(maxsize=1024)
def _embed(text: str, folder: str):
    session, tokenizer, np = _runtime
    tokens = tokenizer.encode(text)
    feeds = {
        "input_ids": np.asarray([tokens.ids], dtype=np.int64),
        "attention_mask": np.asarray([tokens.attention_mask], dtype=np.int64),
        "token_type_ids": np.asarray([tokens.type_ids], dtype=np.int64),
    }
    feeds = {v.name: feeds[v.name] for v in session.get_inputs()}
    output = session.run(None, feeds)[0]
    if output.ndim == 3:
        mask = np.asarray(tokens.attention_mask, dtype=np.float32)[None, :, None]
        vector = (output * mask).sum(axis=1) / np.maximum(mask.sum(axis=1), 1e-9)
    else:
        vector = output
    vector = vector[0]
    return vector / max(float(np.linalg.norm(vector)), 1e-9)


def similarity(query: str, title: str, summary: str = "") -> float:
    if not query.strip() or not title.strip() or _load() is None:
        return 0.0
    try:
        with _lock:
            folder = str(_runtime_path)
            a = _embed(query[:2000], folder)
            b = _embed((title + ". " + summary)[:4000], folder)
            return max(0.0, min(1.0, float(a @ b)))
    except Exception:
        return 0.0


def status() -> dict:
    loaded = _load() is not None
    return {"available": loaded, "folder": str(model_dir()), "error": _error}


def prepare(folder: Path | None = None):
    folder = folder or model_dir()
    folder.mkdir(parents=True, exist_ok=True)
    for remote, local in (("onnx/model.onnx", "model.onnx"),
                          ("tokenizer.json", "tokenizer.json"), ("README.md", "MODEL_CARD.md")):
        target = folder / local
        temp = folder / (local + ".part")
        url = f"https://huggingface.co/{MODEL_REPO}/resolve/{MODEL_REVISION}/{remote}"
        try:
            with urllib.request.urlopen(url, timeout=120) as src, temp.open("wb") as out:
                import shutil
                shutil.copyfileobj(src, out)
            os.replace(temp, target)
        finally:
            temp.unlink(missing_ok=True)
    (folder / "source.json").write_text(json.dumps({"repo": MODEL_REPO,
        "revision": MODEL_REVISION, "license": "Apache-2.0"}, indent=2), encoding="utf-8")
    print(f"Prepared local ONNX model in {folder}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=["prepare", "status"])
    args = parser.parse_args()
    if args.command == "prepare":
        prepare()
    else:
        print(json.dumps(status(), indent=2))
