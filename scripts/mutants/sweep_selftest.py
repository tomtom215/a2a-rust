#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""sweep.py's self-test, and the shard fixture it and the workflow gate probe
(scripts/prove_workflow_gates_fail.py) both build: one description of what a
completed shard's artifact holds, so the two cannot drift apart.

    python3 scripts/mutants/sweep.py --self-test
"""

from __future__ import annotations

import hashlib
import json
import re
import tempfile
from collections import Counter
from pathlib import Path

import sweep

VERSION = "27.1.0"


def mutant(n: int, package: str = "p") -> dict:
    return {"package": package, "file": "src/lib.rs", "function": {"function_name": "f"}, "genre": "FnValue",
            "replacement": "()", "name": f"src/lib.rs:{n}:1: replace f", "span": {"start": {"line": n, "column": 1}}}


def write_shard(d: Path, *, crate: str, k: int, n: int, listing: list[dict], head: str = "abc",
                summaries: dict[int, str] | None = None, graded: list[int] | None = None,
                marker: str | None = "auto", baselines: tuple = ("Success",), ident: dict | None = None,
                header: dict | None = None, sidecars: dict[str, str | None] | None = None) -> None:
    """A shard artifact as mutants.yml uploads it: shard k of n of `listing`,
    round-robin, each mutant CaughtMutant unless `summaries` (by listing
    index) says otherwise. Every keyword plants one defect."""
    d.mkdir(parents=True)
    mine = [i for i in range(len(listing)) if i % n == k]
    summaries = summaries or {}
    listing_bytes = json.dumps(listing).encode()
    (d / "LISTING.json").write_bytes(listing_bytes)
    (d / "mutants.json").write_text(json.dumps([listing[i] for i in mine]))
    ran = mine if graded is None else graded
    outs = [{"scenario": "Baseline", "summary": b} for b in baselines] + [
        {"scenario": {"Mutant": listing[i]}, "summary": summaries.get(i, "CaughtMutant"),
         "phase_results": [{"phase": "Build", "duration": 30.0}, {"phase": "Test", "duration": 30.0}]}
        for i in ran]
    counts = Counter(summaries.get(i, "CaughtMutant") for i in ran)
    doc = {"outcomes": outs, "total_mutants": len(mine), "cargo_mutants_version": VERSION,
           **{sweep.HEADER[s]: counts.get(s, 0) for s in sweep.SIDECARS}}
    doc.update(header or {})
    (d / "outcomes.json").write_text(json.dumps(doc))
    for s, f in sweep.SIDECARS.items():
        text = "".join(listing[i]["name"] + "\n" for i in ran if summaries.get(i, "CaughtMutant") == s)
        override = (sidecars or {}).get(f, "keep")
        if override is None:
            continue
        (d / f).write_text(text if override == "keep" else override)
    if marker == "auto":  # cargo-mutants' exit: 2 for a survivor, else 3 for a timeout, else 0
        marker = "2" if counts["MissedMutant"] else "3" if counts["Timeout"] else "0"
    if marker is not None:
        (d / "COMPLETED").write_text(marker + "\n")
    identity = {"head": head, "crate": crate, "shard": f"{k}/{n}", "sharding": "round-robin",
                "selection": "-p CRATE --no-config --all-features", "test_args": "--profile mutation --run-ignored all",
                "cargo_mutants": f"cargo-mutants {VERSION} stamp s", "rustc": "rustc 1.100.0", "nextest": "0.9",
                "runner": "Linux X64", "listing_sha256": hashlib.sha256(listing_bytes).hexdigest()}
    identity.update(ident or {})
    (d / "IDENTITY.json").write_text(json.dumps({k2: v for k2, v in identity.items() if v is not None}))


def run() -> int:
    failures = []
    shards = [("mutation-report-a-0-2", "p", 0, 2), ("mutation-report-a-1-2", "p", 1, 2)]
    listing = [mutant(i) for i in range(1, 5)]  # shard 0: 1, 3; shard 1: 2, 4

    def both(r: Path, first: dict | None = None, second: dict | None = None) -> None:
        sweep_shard(r, 0, **(first or {}))
        sweep_shard(r, 1, **(second or {}))

    def sweep_shard(r: Path, k: int, **kw) -> None:
        write_shard(r / shards[k][0], crate="p", k=k, n=2, listing=kw.pop("listing", listing), **kw)

    def removed(name: str):
        return lambda r: (both(r), (r / shards[1][0] / name).unlink())

    cases = [
        ("all completed", lambda r: both(r), 0, "PASS"),
        ("a survivor", lambda r: both(r, second={"summaries": {1: "MissedMutant"}}), 1, "survived"),
        # The verdict is the outcomes', not missed.txt's: an emptied or missing
        # sidecar beside a survivor in the outcomes is not a pass.
        ("a survivor missed.txt does not list",
         lambda r: both(r, second={"summaries": {1: "MissedMutant"}, "sidecars": {"missed.txt": ""}}), 3,
         "missed.txt does not list"),
        ("a survivor with no missed.txt",
         lambda r: both(r, second={"summaries": {1: "MissedMutant"}, "sidecars": {"missed.txt": None}}), 3,
         "missed.txt missing"),
        ("missed.txt naming a mutant the outcomes caught",
         lambda r: both(r, second={"sidecars": {"missed.txt": listing[1]["name"] + "\n"}}), 3,
         "missed.txt does not list"),
        ("no timeout.txt", lambda r: both(r, second={"sidecars": {"timeout.txt": None}}), 3, "timeout.txt missing"),
        ("a header count that disagrees", lambda r: both(r, second={"header": {"caught": 7}}), 3, "header caught 7"),
        ("exit 0 with a survivor in the outcomes",
         lambda r: both(r, second={"summaries": {1: "MissedMutant"}, "marker": "0"}), 3, "exited 0"),
        ("exit 2 with nothing missed", lambda r: both(r, second={"marker": "2"}), 3, "exited 2"),
        ("an unknown outcome", lambda r: both(r, second={"summaries": {1: "Mystery"}}), 3, "unknown summary"),
        ("two baselines", lambda r: both(r, second={"baselines": ("Success", "Success")}), 3, "baseline"),
        ("no baseline", lambda r: both(r, second={"baselines": ()}), 3, "baseline"),
        ("a shard cancelled by the runner", lambda r: both(r, second={"marker": None, "graded": [1]}), 3,
         "cancelled"),
        ("a shard killed after its marker (exit 143)", lambda r: both(r, second={"marker": "143"}), 3, "aborted"),
        ("a shard that graded part of its list", lambda r: both(r, first={"graded": [0]}), 3, "incomplete"),
        ("a missing artifact", lambda r: sweep_shard(r, 0), 3, "missing"),
        ("another commit's shard", lambda r: both(r, second={"head": "old"}), 3, "stale"),
        ("no IDENTITY.json", removed("IDENTITY.json"), 3, "unidentified"),
        ("an identity missing a field", lambda r: both(r, second={"ident": {"rustc": None}}), 3, "unidentified"),
        ("an identity of another shard", lambda r: both(r, second={"ident": {"shard": "0/2"}}), 3, "mismatched"),
        ("a listing other than the one identified",
         lambda r: both(r, second={"ident": {"listing_sha256": "0" * 64}}), 3, "mismatched"),
        ("a shard of another plan's listing",
         lambda r: both(r, second={"listing": listing + [mutant(9)]}), 1, "mismatched plans"),
        ("a shard of other flags", lambda r: both(r, second={"ident": {"test_args": "--profile default"}}), 1,
         "mismatched plans"),
        ("another cargo-mutants than the outcomes say",
         lambda r: both(r, second={"ident": {"cargo_mutants": "cargo-mutants 26.0.0"}}), 3, "mismatched"),
        ("an unexpected artifact", lambda r: (both(r), (r / "mutation-report-a-2-2").mkdir()), 1, "unexpected"),
        ("an unexpected file", lambda r: (both(r), (r / "stray.txt").write_text("x")), 1, "unexpected"),
        ("a survivor beside a cancelled shard is still INCOMPLETE",
         lambda r: both(r, first={"summaries": {0: "MissedMutant"}}, second={"marker": None}), 3, "INCOMPLETE"),
        ("a timeout is listed and does not fail", lambda r: both(r, second={"summaries": {1: "Timeout"}}), 0,
         "timed out"),
    ]
    with tempfile.TemporaryDirectory() as t:
        for i, (what, setup, want_code, want_text) in enumerate(cases):
            r = Path(t) / f"c{i}"
            r.mkdir()
            setup(r)
            code, lines, _ = sweep.account(r, shards, head="abc")
            if code != want_code or not any(want_text in ln for ln in lines):
                failures.append(f"{what}: exit {code}, wanted {want_code} with {want_text!r}: {lines}")

        def fresh(name: str, **first) -> Path:
            d = Path(t) / name
            d.mkdir()
            sweep_shard(d, 0, **first)
            return d

        prior = fresh("prior")
        sweep_shard(prior, 1)
        cur = Path(t) / "cur"
        cur.mkdir()
        sweep_shard(cur, 1)
        log = sweep.merge(prior, cur, "abc", shards)
        if sweep.account(cur, shards, head="abc")[0] != 0 or log != [f"reused {shards[0][0]} from {prior}"]:
            failures.append(f"resume of the missing shard only: {log}")
        # The same commit, another toolchain: not reused.
        other = Path(t) / "other"
        other.mkdir()
        sweep_shard(other, 1, ident={"rustc": "rustc 1.99.0"})
        log = sweep.merge(prior, other, "abc", shards)
        if (other / shards[0][0]).exists() or not any("not this sweep's" in ln for ln in log):
            failures.append(f"a shard of another toolchain was reused: {log}")
        # Nothing current to bind an identity to: not reused.
        empty = Path(t) / "empty"
        empty.mkdir()
        log = sweep.merge(prior, empty, "abc", shards)
        if any(p.exists() for p in empty.iterdir()) or not any("no one identity" in ln for ln in log):
            failures.append(f"a shard was reused with nothing to bind it to: {log}")
        old = fresh("old", head="old")
        cur2 = Path(t) / "cur2"
        cur2.mkdir()
        sweep_shard(cur2, 1)
        if sweep.merge(old, cur2, "abc", shards) or (cur2 / shards[0][0]).exists():
            failures.append("a prior shard of another commit was reused")

        secs = sweep.mutant_seconds([prior / shards[0][0] / "outcomes.json"])
        lines, code = sweep.budget(secs, {"p": 240}, shard_minutes=60, fixed_minutes=10, jobs=4, concurrency=20)
        if code != 0 or "p: 240 mutants x 60.0 s" not in lines[0] or "2 shard(s)" not in lines[0]:
            failures.append(f"budget: {lines}")
        if sweep.budget(secs, {"q": 5}, 60, 10, 4, None)[1] != 1:
            failures.append("budget sized a crate with no recorded timings")
    real = sweep.expected_shards(sweep.WORKFLOW)
    literal = re.search(r"EXPECTED_SHARDS: (\d+)", sweep.WORKFLOW.read_text()).group(1)
    if len(real) != int(literal) or len(set(real)) != len(real):
        failures.append(f"the workflow's matrix gives {len(real)} shard names, EXPECTED_SHARDS is {literal}")
    for f in failures:
        print(f"sweep self-test FAIL: {f}")
    total = len(cases) + 7
    print(f"sweep self-test: {total - len(failures)} of {total} passed")
    return 1 if failures else 0
