#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""What the repository's history says about where change costs (ENG-04b).

Reads `git log` over a stated window and writes one JSON document tied to
the commit it read from:

* per file: commits touching it, and how many of those are fix-linked;
* file pairs that change together: the count, and the rate at which one
  changes given the other (support and confidence), over commits that touch
  at most `--max-files` files, so mass formatting and dependency bumps do
  not count as coupling;
* the commits left out of the pairs, by why (merge, bot, mass change).

A commit is *fix-linked* when its subject or body names a finding id this
repository uses (X2-7, N26-01, E-F13, NEW-h-..., R5, COR-08 and the like)
or starts with "Fix"; an imperfect proxy for a defect, not a bug count.
Renames are followed (`-M`): a file's history continues under its new path.

    change_history.py [--since 2026-08-01] [--max-files 12] [--top 40] > out.json
    change_history.py --self-test
"""

from __future__ import annotations

import argparse
import collections
import itertools
import json
import re
import subprocess
import sys

FINDING = re.compile(
    r"\b(X\d-\d+|N\d+-\d+|E-F\d+|NEW-[a-z]-[\w-]+|R\d\b|COR-\d+|FND-\d+|ENG-\d+|D-\d+|audit [A-Z0-9-]+)"
)
BOT = re.compile(r"(dependabot|renovate|github-actions)\[?bot\]?", re.I)
SEP = "\x1e"


def commits(since: str) -> list[dict]:
    out = subprocess.run(
        ["git", "log", "--no-merges", "-M", "--name-status", f"--since={since}",
         f"--format={SEP}%H%x1f%an%x1f%s%x1f%b%x1f"],
        check=True, capture_output=True, text=True).stdout
    found = []
    for chunk in out.split(SEP)[1:]:
        head, _, files = chunk.rpartition("\x1f")
        sha, author, subject, body = (head.split("\x1f") + ["", "", "", ""])[:4]
        paths = []
        for line in files.strip().splitlines():
            parts = line.split("\t")
            if len(parts) >= 2:
                paths.append(parts[-1])
        found.append({"sha": sha, "author": author, "subject": subject,
                      "body": body, "files": paths})
    return found


def category(path: str) -> str:
    """Which kind of file `path` is, so a ranking compares like with like."""
    if path.endswith(".rs"):
        test = "/tests/" in path or path.endswith(("_tests.rs", "/tests.rs")) or "/benches/" in path
        return "rust_test" if test or not path.startswith(("crates/", "tools/")) else "rust_production"
    if path.endswith(".md"):
        return "docs"
    if path.startswith(".github/") or path.endswith((".toml", ".yml", ".yaml", ".lock")):
        return "ci_and_config"
    if path.startswith("scripts/"):
        return "scripts"
    return "other"


def fix_linked(c: dict) -> bool:
    return bool(FINDING.search(c["subject"] + "\n" + c["body"])) or c["subject"].startswith("Fix")


def analyse(cs: list[dict], max_files: int, top: int) -> dict:
    per_file = collections.Counter()
    fixes = collections.Counter()
    pairs = collections.Counter()
    excluded = collections.Counter()
    for c in cs:
        for f in c["files"]:
            per_file[f] += 1
            if fix_linked(c):
                fixes[f] += 1
        if BOT.search(c["author"]):
            excluded["bot"] += 1
            continue
        if len(c["files"]) > max_files:
            excluded["mass_change"] += 1
            continue
        for a, b in itertools.combinations(sorted(set(c["files"])), 2):
            pairs[(a, b)] += 1
    coupled = []
    for (a, b), n in pairs.most_common():
        if n < 3:
            break
        coupled.append({"a": a, "b": b, "together": n,
                        "b_given_a": round(n / per_file[a], 3),
                        "a_given_b": round(n / per_file[b], 3)})
    return {
        "commits": len(cs),
        "fix_linked_commits": sum(1 for c in cs if fix_linked(c)),
        "excluded_from_pairs": dict(excluded),
        "files": {
            kind: [{"path": f, "commits": n, "fix_linked": fixes[f]}
                   for f, n in per_file.most_common() if category(f) == kind][:top]
            for kind in ("rust_production", "rust_test", "docs", "ci_and_config", "scripts", "other")
        },
        "co_changes": coupled[:top],
    }


def self_test() -> int:
    cs = [
        {"sha": "1", "author": "a", "subject": "Fix x", "body": "", "files": ["a.rs", "b.rs"]},
        {"sha": "2", "author": "a", "subject": "X2-7: halts", "body": "", "files": ["a.rs", "b.rs"]},
        {"sha": "3", "author": "a", "subject": "docs", "body": "", "files": ["a.rs", "b.rs", "c.md"]},
        {"sha": "4", "author": "dependabot[bot]", "subject": "bump", "body": "", "files": ["a.rs", "b.rs"]},
        {"sha": "5", "author": "a", "subject": "fmt", "body": "", "files": [f"f{i}" for i in range(20)]},
    ]
    r = analyse(cs, max_files=12, top=10)
    checks = [
        (r["fix_linked_commits"] == 2, "a fix subject and a finding id are fix-linked"),
        (r["excluded_from_pairs"] == {"bot": 1, "mass_change": 1}, "bots and mass changes left out of pairs"),
        (r["co_changes"][0]["together"] == 3, "a.rs and b.rs change together in three counted commits"),
        (r["co_changes"][0]["b_given_a"] == round(3 / 4, 3), "the rate is over every commit of a.rs"),
        ({f["path"]: f["fix_linked"] for f in r["files"]["rust_test"]}["a.rs"] == 2, "fix-linked per file"),
        (category("crates/x/src/lib.rs") == "rust_production", "production Rust"),
        (category("crates/x/src/a_tests.rs") == "rust_test", "a test module"),
        (category("crates/x/tests/t.rs") == "rust_test", "an integration test"),
    ]
    failed = [w for ok, w in checks if not ok]
    for w in failed:
        print(f"change_history self-test FAIL: {w}")
    print(f"change_history self-test: {len(checks) - len(failed)} of {len(checks)} passed")
    return 1 if failed else 0


def main() -> int:
    p = argparse.ArgumentParser()
    p.add_argument("--since", default="2026-01-01")
    p.add_argument("--max-files", type=int, default=12)
    p.add_argument("--top", type=int, default=40)
    p.add_argument("--self-test", action="store_true")
    a = p.parse_args()
    if a.self_test:
        return self_test()
    head = subprocess.run(["git", "rev-parse", "HEAD"], check=True,
                          capture_output=True, text=True).stdout.strip()
    report = analyse(commits(a.since), a.max_files, a.top)
    report = {"sha": head, "since": a.since, "max_files_for_pairs": a.max_files, **report}
    json.dump(report, sys.stdout, indent=1)
    print()
    return 0


if __name__ == "__main__":
    sys.exit(main())
