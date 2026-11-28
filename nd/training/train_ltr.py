"""Train a LightGBM LambdaRank model on the dataset built by `build_dataset`.

Inputs are the three files emitted by ``build_dataset featurize``:

    <prefix>.svm        SVMlight rows (label feat:val ...)
    <prefix>.query      group sizes (one per query)
    <prefix>.meta.json  feature names + counts

We do a deterministic time-style split: the last 10% of queries are held
out for early stopping and reported NDCG/MAP. The trained model is saved
as a plain LightGBM text booster (`ltr.txt`) so it can be loaded with no
custom code, and the feature list is recorded next to it.

Usage::

    python -m nd.training.train_ltr \
        --data data/ltr_train \
        --out  nd/models/ltr.txt \
        --rounds 600

The runtime app loads the model lazily via ``nd.scorer.load_ltr_model``.
If no model file is present the heuristic weights are used unchanged.
"""
from __future__ import annotations

import argparse
import json
from pathlib import Path
from typing import Iterable

try:
    import lightgbm as lgb  # type: ignore
    import numpy as np
except (ImportError, OSError):  # pragma: no cover
    lgb = None  # type: ignore
    np = None  # type: ignore


def _read_svm(svm_path: Path) -> tuple["np.ndarray", "np.ndarray"]:
    labels: list[int] = []
    rows: list[dict[int, float]] = []
    width = 6  # retain support for the original six-feature datasets
    for line in svm_path.read_text(encoding="utf-8").splitlines():
        if not line.strip() or line.startswith("#"):
            continue
        # Strip trailing "# ..." comment if any
        if " #" in line:
            line = line.split(" #", 1)[0]
        parts = line.split()
        labels.append(int(parts[0]))
        feats = {}
        for tok in parts[1:]:
            idx, val = tok.split(":")
            index = int(idx)
            if index < 1 or index > 100:
                raise ValueError("Invalid feature index in training dataset")
            feats[index - 1] = float(val)
            width = max(width, index)
        rows.append(feats)
    return np.asarray([[r.get(i, 0.0) for i in range(width)] for r in rows], dtype=np.float32), np.asarray(labels, dtype=np.int32)


def _read_groups(grp_path: Path) -> "np.ndarray":
    return np.asarray(
        [int(x) for x in grp_path.read_text(encoding="utf-8").splitlines() if x.strip()],
        dtype=np.int32,
    )


def _split(
    X: "np.ndarray", y: "np.ndarray", groups: "np.ndarray", val_frac: float
) -> tuple:
    n_groups = len(groups)
    n_val = max(1, int(n_groups * val_frac))
    train_groups = groups[: n_groups - n_val]
    val_groups = groups[n_groups - n_val :]
    train_n = int(train_groups.sum())
    return (
        X[:train_n], y[:train_n], train_groups,
        X[train_n:], y[train_n:], val_groups,
    )


def train(
    data_prefix: Path,
    out_path: Path,
    rounds: int = 600,
    learning_rate: float = 0.05,
    num_leaves: int = 31,
    val_frac: float = 0.1,
    seed: int = 7,
) -> dict:
    if lgb is None:
        raise RuntimeError(
            "lightgbm not installed. `pip install lightgbm numpy` or `pip install .[ml]`."
        )

    X, y = _read_svm(data_prefix.with_suffix(".svm"))
    groups = _read_groups(data_prefix.with_suffix(".query"))
    meta = json.loads(data_prefix.with_suffix(".meta.json").read_text(encoding="utf-8"))
    if len(groups) < 2 or not 0 < val_frac < 1:
        raise ValueError("Training requires at least two query groups and a validation fraction between 0 and 1")
    if int(groups.sum()) != len(y) or any(groups <= 0):
        raise ValueError("Query group sizes do not match the training rows")
    if X.shape[1] != len(meta["feature_names"]):
        raise ValueError("Dataset feature columns do not match its metadata; rebuild the dataset")

    Xtr, ytr, gtr, Xva, yva, gva = _split(X, y, groups, val_frac)

    train_set = lgb.Dataset(Xtr, label=ytr, group=gtr, feature_name=meta["feature_names"])
    val_set = lgb.Dataset(Xva, label=yva, group=gva, reference=train_set)

    params = {
        "objective": "lambdarank",
        "metric": ["ndcg", "map"],
        "ndcg_eval_at": [1, 3, 5],
        "learning_rate": learning_rate,
        "num_leaves": num_leaves,
        "min_data_in_leaf": 20,
        "feature_pre_filter": False,
        "verbose": -1,
        "seed": seed,
        "num_threads": 2,
    }
    evals_result: dict = {}
    booster = lgb.train(
        params,
        train_set,
        num_boost_round=rounds,
        valid_sets=[train_set, val_set],
        valid_names=["train", "val"],
        callbacks=[lgb.early_stopping(50), lgb.record_evaluation(evals_result)],
    )

    out_path.parent.mkdir(parents=True, exist_ok=True)
    booster.save_model(str(out_path))
    sidecar = out_path.with_suffix(out_path.suffix + ".json")
    sidecar.write_text(
        json.dumps(
            {
                "feature_names": meta["feature_names"],
                "trained_on": str(data_prefix),
                "rounds": booster.best_iteration or booster.current_iteration(),
                "best": {k: v[-1] for k, v in evals_result.get("val", {}).items()},
                "params": params,
            },
            indent=2,
        ),
        encoding="utf-8",
    )
    return {"booster": str(out_path), "sidecar": str(sidecar), "best_iteration": booster.best_iteration}


def main(argv: Iterable[str] | None = None) -> int:
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--data", type=Path, required=True,
                   help="Prefix of the build_dataset output (.svm/.query/.meta.json)")
    p.add_argument("--out", type=Path, required=True)
    p.add_argument("--rounds", type=int, default=600)
    p.add_argument("--learning-rate", type=float, default=0.05)
    p.add_argument("--num-leaves", type=int, default=31)
    p.add_argument("--val-frac", type=float, default=0.1)
    args = p.parse_args(argv)
    info = train(
        args.data,
        args.out,
        rounds=args.rounds,
        learning_rate=args.learning_rate,
        num_leaves=args.num_leaves,
        val_frac=args.val_frac,
    )
    print(json.dumps(info, indent=2))
    return 0


if __name__ == "__main__":  # pragma: no cover
    raise SystemExit(main())
