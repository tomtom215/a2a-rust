#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""Puts together one incremental mutation plan's shard reports from the runs
that ran its parts (X4-14, X4-35; owner, 2026-12-04: a plan over the hosted
allowance runs as separately authorized subsets and resumes without weakening
the final accounting).

Each shard job stamps its report with IDENTITY.json: the plan's manifest
digest, the crate, shard and shard count, the head and base, and the run that
ran it. Then:

    resume.py gather --manifest-sha256 HEX --out DIR SOURCE...

where each SOURCE is a directory of downloaded shard reports, optionally
followed by `@RUN_ID`, the run its reports were downloaded from as GitHub's
API reports it, and then by `=crate:k,crate:k` to take only those shards from
it (the shards of an earlier run whose result is to be kept, when another of
its shards is run again). A report's identity is written by the shard that
made it; with `@RUN_ID`, one naming another run is refused. It links every report into DIR, one per shard, and refuses, by
name: a report with no readable IDENTITY.json; one of another plan (another
manifest digest, so another head, base, diff or selection); a shard supplied
twice; a shard named for a source that holds no report of it; and an output
directory that holds anything already. Nothing is chosen between two reports
of one shard: the dispatcher names which run's to keep.

What it gathers is accounted by `incremental.py account` exactly as one run's
reports are: every mutant the plan lists graded once, none survived or timed
out. While a part has not run its mutants are listed, graded by no shard, and
the gate stays INCOMPLETE.

    resume.py --self-test
"""

from __future__ import annotations

import json
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent


def identity(report: Path) -> dict:
    for d in (report, report / "mutants.out"):
        if (d / "IDENTITY.json").is_file():
            return json.loads((d / "IDENTITY.json").read_text(encoding="utf-8"))
    raise ValueError("no IDENTITY.json")


def reports_in(root: Path) -> list[Path]:
    """The shard reports a download left in `root`. actions/download-artifact
    puts each artifact a pattern matches in a directory of its own when it
    matches several, and unpacks the artifact into `root` itself when it
    matches one: a dispatch that runs one shard leaves its report there, with
    its IDENTITY.json at the top (pilot run 47418501886, 2026-12-04, whose
    aggregate read the report's `diff/` and `log/` as two reports without an
    identity and gathered none). None matched leaves no directory, or an
    empty one."""
    if not root.is_dir():
        return []
    if (root / "IDENTITY.json").is_file():
        return [root]
    return sorted(p for p in root.iterdir() if p.is_dir())


def gather(manifest_sha256: str, out: Path, sources: list[str]) -> list[str]:
    """Links each source's reports into `out`; the problems, by name."""
    problems, seen = [], {}
    if out.exists() and any(out.iterdir()):
        return [f"{out} is not empty: reports gathered before would be counted again"]
    out.mkdir(parents=True, exist_ok=True)
    for spec in sources:
        located, _, only = spec.partition("=")
        root, _, run_id = located.partition("@")
        wanted = {tuple(e.rsplit(":", 1)) for e in only.split(",") if e} if only else None
        taken = set()
        for report in reports_in(Path(root)):
            try:
                ident = identity(report)
                shard = (str(ident["crate"]), str(int(ident["shard"])))
                plan = ident["manifest_sha256"]
            except (OSError, ValueError, KeyError, TypeError) as e:
                problems.append(f"{root}/{report.name}: no readable identity ({e})")
                continue
            if wanted is not None and shard not in wanted:
                continue
            if run_id and str(ident.get("run_id", "")) != run_id:
                problems.append(f"{root}/{report.name}: names run {ident.get('run_id')!r}, but was downloaded "
                                f"from run {run_id}")
                continue
            if plan != manifest_sha256:
                problems.append(f"{root}/{report.name}: of plan {plan}, not {manifest_sha256}")
                continue
            if shard in seen:
                problems.append(f"{shard[0]} shard {shard[1]} supplied twice: {seen[shard]} and "
                                f"{root}/{report.name}; name the one to keep")
                continue
            seen[shard] = f"{root}/{report.name}"
            taken.add(shard)
            (out / f"{shard[0]}-{shard[1]}").symlink_to(report.resolve(), target_is_directory=True)
        if wanted is not None:
            problems += [f"{root}: has no report of {c} shard {k}" for c, k in sorted(wanted - taken)]
    return problems


def self_test() -> int:
    failures = []
    inc = HERE / "incremental.py"

    def mutant(i: int) -> dict:
        return {"package": "p", "file": "src/a.rs", "function": {"function_name": "f"}, "genre": "FnValue",
                "replacement": f"r{i}", "span": {"start": {"line": i, "column": 1}, "end": {"line": i, "column": 2}},
                "name": f"m{i}"}

    def report(root: Path, run: str, shard: int, plan: str, ids: list[int]) -> None:
        d = root / run / f"mutation-report-incremental-shard-p-{shard}"
        d.mkdir(parents=True)
        outcomes = [{"scenario": "Baseline", "summary": "Success"}] + [
            {"scenario": {"Mutant": mutant(i)}, "summary": "CaughtMutant"} for i in ids]
        (d / "outcomes.json").write_text(json.dumps({"outcomes": outcomes}))
        (d / "IDENTITY.json").write_text(json.dumps({"manifest_sha256": plan, "crate": "p", "shard": shard,
                                                     "of": 3, "head": "h", "base": "b", "run_id": run}))

    def account(root: Path, sources: list[str], plan: str = "P") -> tuple[list[str], int]:
        out = Path(tempfile.mkdtemp(dir=root))
        problems = gather(plan, out, [str(root / s) for s in sources])
        sys.path.insert(0, str(HERE))
        import incremental  # noqa: PLC0415 (the accountant the gate runs)
        expected = {i: "p" for i in incremental.identities([mutant(i) for i in range(6)])}
        exp = root / "expected.json"
        exp.write_text(json.dumps(expected))
        r = subprocess.run([sys.executable, "-I", str(inc), "account", "--expected", str(exp), str(out)],
                           capture_output=True, text=True, check=False)
        return problems, r.returncode

    with tempfile.TemporaryDirectory() as t:
        # Two authorized parts, two runs: together, every mutant graded once.
        root = Path(t) / "two"
        report(root, "r1", 0, "P", [0, 1])
        report(root, "r1", 1, "P", [2, 3])
        report(root, "r2", 2, "P", [4, 5])
        if account(root, ["r1", "r2"]) != ([], 0):
            failures.append(f"two parts did not account as one plan: {account(Path(t) / 'x', [])}")
        # One part only: INCOMPLETE, the other part's mutants ungraded.
        root = Path(t) / "one"
        report(root, "r1", 0, "P", [0, 1])
        if account(root, ["r1"])[1] == 0:
            failures.append("a plan with a part not run passed")
        # A report of another plan is refused, and its mutants are not counted.
        root = Path(t) / "other"
        report(root, "r1", 0, "P", [0, 1])
        report(root, "r1", 1, "P", [2, 3])
        report(root, "r2", 2, "Q", [4, 5])
        problems, code = account(root, ["r1", "r2"])
        if code == 0 or not any("of plan Q" in p for p in problems):
            failures.append(f"another plan's report was taken: {problems}")
        # A shard twice is refused; naming the run to keep it from resolves it.
        root = Path(t) / "twice"
        report(root, "r1", 0, "P", [0, 1])
        report(root, "r1", 1, "P", [2, 3])
        report(root, "r2", 1, "P", [2, 3])
        report(root, "r2", 2, "P", [4, 5])
        if not any("supplied twice" in p for p in account(root, ["r1", "r2"])[0]):
            failures.append("a shard supplied twice was taken")
        if account(root, ["r1=p:0", "r2"]) != ([], 0):
            failures.append("naming the shards to keep from an earlier run did not resume the plan")
        # A named shard the run does not hold is a problem, not a skip.
        root = Path(t) / "named"
        report(root, "r1", 0, "P", [0, 1])
        if not any("has no report of p shard 1" in p for p in account(root, ["r1=p:0,p:1"])[0]):
            failures.append("a named shard the run lacked was not reported")
        # A report naming a run other than the one it was downloaded from is
        # refused; the right run is taken.
        root = Path(t) / "runid"
        report(root, "r1", 0, "P", [0, 1])
        report(root, "r1", 1, "P", [2, 3])
        report(root, "r2", 2, "P", [4, 5])
        if not any("downloaded from run r9" in p for p in account(root, ["r1@r1", "r2@r9"])[0]):
            failures.append("a report naming another run than its source was taken")
        if account(root, ["r1@r1", "r2@r2"]) != ([], 0):
            failures.append("reports bound to the runs they came from were refused")
        # A report with no identity is refused.
        root = Path(t) / "bare"
        report(root, "r1", 0, "P", [0, 1])
        (root / "r1" / "mutation-report-incremental-shard-p-0" / "IDENTITY.json").unlink()
        if not any("no readable identity" in p for p in account(root, ["r1"])[0]):
            failures.append("a report with no identity was taken")
        # The layouts a download leaves: none matched (no directory, or an
        # empty one), one matched (its report unpacked into the directory
        # itself), several matched (a directory each). Each is gathered whole,
        # and only what was run counts.
        root = Path(t) / "layouts"
        report(root, "many", 0, "P", [0, 1])
        report(root, "many", 1, "P", [2, 3])
        report(root, "flat", 2, "P", [4, 5])
        nested = root / "flat" / "mutation-report-incremental-shard-p-2"
        (nested / "diff").mkdir()
        (nested / "log").mkdir()
        for f in nested.iterdir():
            f.rename(root / "flat" / f.name)
        nested.rmdir()
        (root / "empty").mkdir()
        if account(root, ["absent", "empty", "many", "flat"]) != ([], 0):
            failures.append("zero, one and several downloaded reports did not account as one plan")
        if account(root, ["flat"])[0] != [] or account(root, ["flat"])[1] == 0:
            failures.append("one report unpacked into its directory was not gathered alone, as INCOMPLETE")
        if account(root, ["absent", "empty"]) != ([], 1):
            failures.append("no report downloaded was not INCOMPLETE without a problem")
        # Gathering into a directory that holds reports already is refused.
        full = root / "full"
        (full / "x").mkdir(parents=True)
        if not gather("P", full, [str(root / "r1")]):
            failures.append("reports were gathered into a non-empty directory")
    for f in failures:
        print(f"resume self-test FAIL: {f}")
    total = 13
    print(f"resume self-test: {total - len(failures)} of {total} passed")
    return 1 if failures else 0


def main(argv: list[str]) -> int:
    if argv == ["--self-test"]:
        return self_test()
    if argv[:1] == ["gather"]:
        opts, sources, it = {}, [], iter(argv[1:])
        for a in it:
            if a.startswith("--"):
                opts[a[2:]] = next(it, "")
            else:
                sources.append(a)
        if not {"manifest-sha256", "out"} <= opts.keys() or not sources:
            print("usage: resume.py gather --manifest-sha256 HEX --out DIR SOURCE...", file=sys.stderr)
            return 2
        problems = gather(opts["manifest-sha256"], Path(opts["out"]), sources)
        for p in problems:
            print(f"resume: {p}")
        print(f"resume: {len(list(Path(opts['out']).iterdir()))} shard report(s) gathered; "
              f"{len(problems)} problem(s)")
        return 1 if problems else 0
    print(__doc__, file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
