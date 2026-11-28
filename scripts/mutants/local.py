#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""A targeted mutation run on this machine that says what it did not finish.

Broad local runs here kept ending in the same ways: the disk filled and the
mutants still building were reported unviable; two workers shared a target
directory and their mutants were reported as timeouts; a run stopped part
way and the part read as the whole (docs/handoff.md, environment facts).
This runs the pull request gate's own command on one crate and one diff, in
shards it can resume, and accounts for every mutant the diff selects:

    local.py --diff FILE --crate CRATE [--shards N] [--jobs J] [--out DIR]
             [--min-free-gb G]

1. lists the diff's mutants with the CI flags and plans them
   (scripts/mutants/incremental.py);
2. runs `cargo mutants --shard K/N --sharding round-robin` into
   DIR/shard-K, one shard at a time, after checking G GB are free (default
   12: a server mutant's build copy and target); a shard whose
   `outcomes.json` grades all it selected is kept, so a second invocation
   resumes where the first stopped;
3. accounts for every listed mutant (incremental.py account), which also
   refuses an outcome a full disk or a shared lock decided.

Refuses to start with CARGO_TARGET_DIR set and more than one job: the
workers would share a target directory. Exit 0 every mutant graded once,
none survived; 1 a mutant survived, timed out or is unaccounted for; 3 a
shard was not run (not enough disk), the run is incomplete; 2 usage.

    local.py --self-test
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import incremental  # noqa: E402

CI_FLAGS = ["--no-config", "--all-features"]
TEST_FLAGS = ["--test-tool=nextest", "--profile=mutants", "--", "--profile", "mutation", "--run-ignored", "all"]


def shard_done(d: Path) -> bool:
    """Whether shard directory `d` holds a run that graded all it selected."""
    out = d / "mutants.out"
    try:
        outcomes = json.loads((out / "outcomes.json").read_text(encoding="utf-8"))["outcomes"]
        selected = len(json.loads((out / "mutants.json").read_text(encoding="utf-8")))
    except (OSError, ValueError, KeyError):
        return False
    graded = sum(1 for o in outcomes if isinstance(o.get("scenario"), dict))
    machine = sum(1 for o in outcomes if incremental.infrastructure(out, o))
    return graded == selected and machine == 0


def run(diff: Path, crate: str, shards: int, jobs: int, out: Path, min_free: float,
        runner=subprocess.run, free=lambda p: shutil.disk_usage(p).free) -> int:
    if jobs > 1 and os.environ.get("CARGO_TARGET_DIR"):
        print("local: refused: CARGO_TARGET_DIR is set and --jobs > 1; the workers would share one "
              "target directory and block on its lock", file=sys.stderr)
        return 2
    out.mkdir(parents=True, exist_ok=True)
    listed = runner(["cargo", "mutants", "--in-diff", str(diff), "-p", crate, *CI_FLAGS, "--list", "--json"],
                    capture_output=True, text=True)
    if listed.returncode != 0:
        print(f"local: listing failed: {listed.stderr.strip()[-400:]}", file=sys.stderr)
        return 2
    mutants = json.loads(listed.stdout) if listed.stdout.strip() else []
    _, expected = incremental.plan({crate: mutants})
    (out / "expected.json").write_text(json.dumps(expected, indent=1, sort_keys=True), encoding="utf-8")
    print(f"local: {len(mutants)} mutant(s) in the diff of {crate}, {shards} shard(s)")
    if not mutants:
        return 0
    skipped = []
    for k in range(shards):
        d = out / f"shard-{k}"
        if shard_done(d):
            print(f"local: shard {k}/{shards}: kept, already graded")
            continue
        if free(out) < min_free * 2**30:
            print(f"local: shard {k}/{shards}: NOT RUN, less than {min_free} GB free")
            skipped.append(k)
            continue
        shutil.rmtree(d, ignore_errors=True)
        d.mkdir(parents=True)
        cmd = ["cargo", "mutants", "--in-diff", str(diff), "-p", crate, *CI_FLAGS, "--output", str(d),
               "--shard", f"{k}/{shards}", "--sharding", "round-robin", "--jobs", str(jobs), *TEST_FLAGS]
        with open(d / "run.log", "w", encoding="utf-8") as log:
            runner(cmd, stdout=log, stderr=subprocess.STDOUT)
        print(f"local: shard {k}/{shards}: run, {'complete' if shard_done(d) else 'INCOMPLETE'}")
    problems, tally = incremental.account(expected, out)
    for p in problems:
        print(f"local: {p}")
    print(f"local: {len(expected)} listed; graded {dict(sorted(tally.items()))}; {len(problems)} problem(s)")
    if skipped:
        print(f"local: INCOMPLETE: shard(s) {skipped} not run; run again with more disk to resume")
        return 3
    return 1 if problems else 0


def self_test() -> int:
    failures = []
    mutant = {"package": "p", "file": "f.rs", "function": {"function_name": "g"}, "genre": "FnValue",
              "replacement": "()", "name": "f.rs:1:1: replace g with ()", "span": {"start": {"line": 1, "column": 1}}}
    calls: list[list[str]] = []

    def fake(cmd, **kw):
        calls.append(cmd)
        if "--list" in cmd:
            return subprocess.CompletedProcess(cmd, 0, json.dumps([mutant]), "")
        d = Path(cmd[cmd.index("--output") + 1]) / "mutants.out"
        d.mkdir(parents=True)
        (d / "mutants.json").write_text(json.dumps([mutant]))
        (d / "outcomes.json").write_text(json.dumps({"outcomes": [
            {"scenario": "Baseline", "summary": "Success"},
            {"scenario": {"Mutant": mutant}, "summary": "CaughtMutant"}]}))
        return subprocess.CompletedProcess(cmd, 0)

    with tempfile.TemporaryDirectory() as tmp:
        out = Path(tmp) / "o"
        if run(Path("d.diff"), "p", 1, 1, out, 0, runner=fake) != 0:
            failures.append("a clean run did not pass")
        n = len(calls)
        if run(Path("d.diff"), "p", 1, 1, out, 0, runner=fake) != 0 or len(calls) != n + 1:
            failures.append("a second run did not resume (it ran the shard again)")
        out2 = Path(tmp) / "o2"
        if run(Path("d.diff"), "p", 2, 1, out2, 99, runner=fake, free=lambda p: 0) != 3:
            failures.append("a run with no disk was not INCOMPLETE")
        run_cmd = next(c for c in calls if "--shard" in c)
        for flag in ("--no-config", "--all-features", "--profile=mutants", "mutation"):
            if flag not in run_cmd:
                failures.append(f"the shard command lacks {flag}: {run_cmd}")
        os.environ["CARGO_TARGET_DIR"] = tmp
        try:
            if run(Path("d.diff"), "p", 1, 2, Path(tmp) / "o3", 0, runner=fake) != 2:
                failures.append("a shared target directory with two jobs was not refused")
        finally:
            del os.environ["CARGO_TARGET_DIR"]
    for f in failures:
        print(f"local self-test FAIL: {f}")
    print(f"local self-test: {5 - min(5, len(failures))} of 5 passed")
    return 1 if failures else 0


def main(argv: list[str]) -> int:
    if argv == ["--self-test"]:
        return self_test()
    opts = {"--shards": "1", "--jobs": "2", "--out": "target/mutants-local", "--min-free-gb": "12"}
    it, diff, crate = iter(argv), None, None
    try:
        for a in it:
            if a == "--diff":
                diff = Path(next(it))
            elif a == "--crate":
                crate = next(it)
            elif a in opts:
                opts[a] = next(it)
            else:
                raise ValueError(a)
        if diff is None or crate is None:
            raise ValueError("--diff and --crate are required")
        return run(diff, crate, int(opts["--shards"]), int(opts["--jobs"]), Path(opts["--out"]),
                   float(opts["--min-free-gb"]))
    except (ValueError, StopIteration) as e:
        print(f"local: usage: {e}\n{__doc__}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
