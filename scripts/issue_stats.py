"""Where Tamriel fails most, counted from GitHub issues.

Reads every bug issue (open and closed) through the gh CLI, takes each
one's "Failed at" answer and pasted Tamriel report, and prints counts by
stage, by failure reason, by mod, and by setup (MO2 / game / browser /
Tamriel version). Run from the repo root:

    python scripts/issue_stats.py                 # sjoygsh/Tamriel
    python scripts/issue_stats.py --repo you/Fork --json
"""
import argparse
import collections
import json
import re
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from nd import report  # noqa: E402

_STAGE = re.compile(r"^###\s*Failed at\s*\n+\s*(\w+)", re.M | re.I)


def issues(repo: str) -> list:
    out = subprocess.run(["gh", "issue", "list", "--repo", repo, "--label", "bug", "--state", "all",
                          "--limit", "1000", "--json", "number,title,body,state"],
                         capture_output=True, text=True, check=True).stdout
    return json.loads(out)


def tally(items: list) -> dict:
    counts = {k: collections.Counter() for k in ("stage", "failure_stage", "reason", "mod",
                                                 "mo2", "game", "browser", "version")}
    for issue in items:
        body = issue.get("body") or ""
        m = _STAGE.search(body)
        if m:
            counts["stage"][m.group(1).lower()] += 1
        fields = report.parse(body)
        for key in ("mo2", "game", "browser", "version"):
            if fields.get(key) and fields[key] != "?":
                counts[key][fields[key]] += 1
        for f in fields["failures"]:
            counts["failure_stage"][f["stage"]] += 1
            counts["reason"][f"{f['stage']}: {f['reason']}"] += 1
            counts["mod"][f["name"]] += 1
    return counts


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--repo", default="sjoygsh/Tamriel")
    ap.add_argument("--top", type=int, default=15)
    ap.add_argument("--json", action="store_true", help="print the raw counts as JSON")
    args = ap.parse_args(argv)
    items = issues(args.repo)
    counts = tally(items)
    if args.json:
        print(json.dumps({k: dict(v) for k, v in counts.items()}, indent=2))
        return 0
    print(f"{len(items)} bug issue(s) in {args.repo}")
    titles = {"stage": "Issues by 'Failed at'", "failure_stage": "Failed mods by stage (from reports)",
              "reason": "Top failure reasons", "mod": "Mods failing most", "mo2": "MO2 versions",
              "game": "Game versions", "browser": "Browser setting", "version": "Tamriel versions"}
    for key, title in titles.items():
        if counts[key]:
            print(f"\n{title}:")
            for value, n in counts[key].most_common(args.top):
                print(f"  {n:4}  {value}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
