#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""Which tests a test leg ran that an earlier leg of the same job had already
run, from the legs' own evidence (R-015).

ci.yml's `test` job runs its legs one after another through
`scripts/ci/leg.sh`, and uploads each leg's `cargo nextest list`, JUnit
report and `meta` as the artifact `test-legs-<os>-<rust>`. A leg is only
redundant where it runs the same test of the same compiled binary: a test
name another leg also selects, built with other features, exercises other
code, and the review's rule is that an overlap of names is no evidence of
waste (R-015; `REVIEW_OF_PACKET.md`). So a test is classified by the binary
the listing names it in (`binary-path`), whose file name carries cargo's
metadata hash of the unit's package, features, profile, compiler and target:

  repeat        the same test of the same binary an earlier leg of this job
                ran: the same code under the same compiler, platform and
                environment, run again (its JUnit seconds are summed)
  other build   the same `binary-id::test` as an earlier leg's, from another
                binary: the same test compiled with other features; distinct
                evidence, kept
  first         no earlier leg ran it

and each leg's binaries are counted as built by an earlier leg or new to it
(a new one is a compile the leg pays for). The legs are taken in the order
the workflow runs them. The evidence must be one job's, complete and
passing: every leg's meta the same commit, OS, toolchain and host, exit 0,
and its report recording exactly the tests its listing selects
(`nextest_counts.verify`, the check the job runs); otherwise it is refused,
not measured. What a repeat does not show: a test that executes another
package's binary, or reads state an earlier leg left, can behave
differently in a later leg; read those before removing anything.

    leg_overlap.py DIR [DIR...] [--json FILE]   each DIR one job's a2a-legs/
    leg_overlap.py --self-test

    gh run download RUN_ID -R OWNER/REPO -n test-legs-ubuntu-latest-stable -D legs
    leg_overlap.py legs

Exit 0 when measured, 2 when the evidence cannot be measured.
"""

from __future__ import annotations

import json
import sys
import tempfile
import xml.etree.ElementTree as ET
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "lib"))
import check_leg_reports  # noqa: E402
import nextest_counts  # noqa: E402

JOB_KEYS = ("sha", "os", "toolchain", "host")


class Unmeasurable(Exception):
    pass


def workflow_order() -> list[str]:
    try:
        return list(check_leg_reports.expected_legs(check_leg_reports.WORKFLOW.read_text(encoding="utf-8")))
    except (OSError, ValueError):
        return []


def read_leg(d: Path) -> dict:
    """One leg's meta, the binaries and tests its listing selects, and the
    seconds its report records per test; Unmeasurable when incomplete."""
    try:
        meta = check_leg_reports.read_meta(d / "meta")
        listing = json.loads((d / "list.json").read_text(encoding="utf-8"))
        report = (d / "junit.xml").read_text(encoding="utf-8")
        if not isinstance(listing, dict):
            raise ValueError("the listing is not a JSON object")
        problems = nextest_counts.verify(listing, report)
        suites = listing.get("rust-suites") or {}
        # Without its path a binary's build is unknown: never assumed shared.
        problems += [f"its listing names no binary-path for {b}" for b, st in suites.items()
                     if not st.get("binary-path")]
        binaries = {suite.get("binary-path"): binary for binary, suite in suites.items()}
        tests = [(binary, name, suite.get("binary-path"))
                 for binary, suite in suites.items()
                 for name, case in (suite.get("testcases") or {}).items()
                 if (case.get("filter-match") or {}).get("status") == "matches"]
        seconds = {f"{s.get('name')}::{c.get('name')}": float(c.get("time") or 0)
                   for s in ET.fromstring(report).iter("testsuite") for c in s.iter("testcase")}
    except (OSError, ValueError, AttributeError, TypeError, ET.ParseError) as e:
        raise Unmeasurable(f"{d.name}: unreadable evidence ({e.__class__.__name__}: {e})") from e
    if meta.get("leg") != d.name:
        problems.append(f"its meta names leg {meta.get('leg')!r}")
    if meta.get("exit") != "0":
        problems.append(f"the run exited {meta.get('exit')!r}")
    if problems:
        raise Unmeasurable(f"{d.name}: not a complete passing run: " + "; ".join(problems))
    return {"meta": meta, "binaries": binaries, "tests": tests, "seconds": seconds}


def measure(directory: Path, order: list[str]) -> dict:
    """The overlap of the legs in `directory` (one job's), in `order` and
    then by name for legs the order does not name."""
    names = sorted(p.name for p in directory.iterdir() if p.is_dir()) if directory.is_dir() else []
    if not names:
        raise Unmeasurable(f"{directory}: no leg directories")
    names = [n for n in order if n in names] + [n for n in names if n not in order]
    legs = {n: read_leg(directory / n) for n in names}
    job = {k: legs[names[0]]["meta"].get(k) for k in JOB_KEYS}
    for n in names:
        other = {k: legs[n]["meta"].get(k) for k in JOB_KEYS if legs[n]["meta"].get(k) != job[k]}
        if other:
            raise Unmeasurable(f"{n}: not the same job as {names[0]}: {other} vs {job}")
    ran: dict[tuple[str, str], str] = {}      # (binary path, test) -> first leg
    named: dict[str, str] = {}                 # binary-id::test -> first leg
    built: dict[str, str] = {}                 # binary path -> first leg
    rows = []
    for n in names:
        leg = legs[n]
        row = {"leg": n, "command": leg["meta"].get("command"), "selected": len(leg["tests"]),
               "repeat": 0, "repeat_seconds": 0.0, "repeat_of": {}, "other_build": 0, "first": 0,
               "seconds": round(sum(leg["seconds"].values()), 3),
               "binaries": len(leg["binaries"]),
               "binaries_new": sum(1 for b in leg["binaries"] if b not in built)}
        for binary, test, path in leg["tests"]:
            ident = f"{binary}::{test}"
            if (path, test) in ran:
                first = ran[(path, test)]
                row["repeat"] += 1
                row["repeat_seconds"] += leg["seconds"].get(ident, 0.0)
                row["repeat_of"][first] = row["repeat_of"].get(first, 0) + 1
            elif ident in named:
                row["other_build"] += 1
            else:
                row["first"] += 1
        row["repeat_seconds"] = round(row["repeat_seconds"], 3)
        for binary, test, path in leg["tests"]:
            ran.setdefault((path, test), n)
            named.setdefault(f"{binary}::{test}", n)
        for path in leg["binaries"]:
            built.setdefault(path, n)
        rows.append(row)
    return {"directory": str(directory), "job": job, "order": names, "legs": rows,
            "executions": sum(r["selected"] for r in rows), "distinct": len(ran),
            "repeats": sum(r["repeat"] for r in rows),
            "repeat_seconds": round(sum(r["repeat_seconds"] for r in rows), 3)}


def table(result: dict) -> str:
    job = result["job"]
    out = [f"{result['directory']}: {job['os']}, {job['toolchain']}, {job['host']}, commit {str(job['sha'])[:12]}",
           f"  {'leg':<24}{'selected':>9}{'repeat':>8}{'(s)':>9}{'other':>7}{'first':>7}{'bins':>6}{'new':>5}"
           "  repeats of"]
    for r in result["legs"]:
        of = ", ".join(f"{leg} {n}" for leg, n in sorted(r["repeat_of"].items(), key=lambda kv: -kv[1]))
        out.append(f"  {r['leg']:<24}{r['selected']:>9}{r['repeat']:>8}{r['repeat_seconds']:>9.1f}"
                   f"{r['other_build']:>7}{r['first']:>7}{r['binaries']:>6}{r['binaries_new']:>5}  {of or '-'}")
    out.append(f"  {result['executions']} test executions, {result['distinct']} distinct (binary, test); "
               f"{result['repeats']} repeats of a test of the same binary, {result['repeat_seconds']:.1f} s "
               "of test time (JUnit; build and listing time not included)")
    return "\n".join(out)


def self_test() -> int:
    sha = "a" * 40

    def leg(root: Path, name: str, suites: dict, times: dict | None = None, **meta) -> None:
        d = root / name
        d.mkdir(parents=True)
        m = {"leg": name, "sha": sha, "os": "Linux", "toolchain": "rustc 1", "host": "h", "exit": "0",
             "command": f"cargo nextest run {name}", **meta}
        (d / "meta").write_text("".join(f"{k}={v}\n" for k, v in m.items()), encoding="utf-8")
        match = {"filter-match": {"status": "matches"}}
        (d / "list.json").write_text(json.dumps({"rust-suites": {
            b: {"binary-path": path, "testcases": {t: match for t in tests}}
            for b, (path, tests) in suites.items()}}), encoding="utf-8")
        (d / "junit.xml").write_text("<testsuites>" + "".join(
            f'<testsuite name="{b}">' + "".join(
                f'<testcase name="{t}" time="{(times or {}).get(f"{b}::{t}", 1.0)}"/>' for t in tests)
            + "</testsuite>" for b, (_, tests) in suites.items()) + "</testsuites>", encoding="utf-8")

    def healthy(root: Path) -> None:
        # `b` builds the client with other features (another path) and the
        # server as `a` did (the same path), and adds one test.
        leg(root, "a", {"c": ("/t/c-111", ["x", "y"]), "s": ("/t/s-222", ["p"])})
        leg(root, "b", {"c": ("/t/c-333", ["x", "y", "z"]), "s": ("/t/s-222", ["p"])}, {"s::p": 2.5})
        leg(root, "c", {"s": ("/t/s-222", ["p", "q"])})

    def run(build, order=("b", "a", "c")):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            build(root)
            try:
                return measure(root, list(order))
            except Unmeasurable as e:
                return str(e)

    failures = []
    got = run(lambda r: healthy(r), order=("a", "b", "c"))
    rows = {r["leg"]: r for r in got["legs"]} if isinstance(got, dict) else {}
    want = {"a": (3, 0, 0, 3, 2), "b": (4, 1, 2, 1, 1), "c": (2, 1, 0, 1, 0)}
    for name, (sel, rep, other, first, new) in want.items():
        r = rows.get(name, {})
        if (r.get("selected"), r.get("repeat"), r.get("other_build"), r.get("first"),
                r.get("binaries_new")) != (sel, rep, other, first, new):
            failures.append(f"leg {name}: wanted {(sel, rep, other, first, new)}, got {r}")
    if rows and (rows["b"]["repeat_seconds"] != 2.5 or rows["b"]["repeat_of"] != {"a": 1}
                 or got["repeats"] != 2 or got["distinct"] != 7 or got["executions"] != 9):
        failures.append(f"totals or seconds: {got}")
    # The workflow's order decides which leg ran a test first.
    flipped = run(lambda r: healthy(r))
    if not isinstance(flipped, dict) or flipped["order"] != ["b", "a", "c"] or \
            {r["leg"]: r["repeat"] for r in flipped["legs"]} != {"b": 0, "a": 1, "c": 1}:
        failures.append(f"order: {flipped}")
    refused = [
        ("another commit", lambda r: (healthy(r), (r / "c" / "meta").write_text(
            (r / "c" / "meta").read_text().replace(sha, "b" * 40))), "not the same job"),
        ("another toolchain", lambda r: (healthy(r), (r / "c" / "meta").write_text(
            (r / "c" / "meta").read_text().replace("rustc 1", "rustc 2"))), "not the same job"),
        ("a failed run", lambda r: (healthy(r), (r / "a" / "meta").write_text(
            (r / "a" / "meta").read_text().replace("exit=0", "exit=1"))), "exited '1'"),
        ("a partial report", lambda r: (healthy(r), (r / "a" / "junit.xml").write_text(
            (r / "a" / "junit.xml").read_text().replace('<testcase name="y" time="1.0"/>', ""))),
         "records 2 test(s) run of 3"),
        ("no listing", lambda r: (healthy(r), (r / "b" / "list.json").unlink()), "unreadable evidence"),
        ("a malformed report", lambda r: (healthy(r), (r / "b" / "junit.xml").write_text("<t")),
         "unreadable evidence"),
        ("a meta of another leg", lambda r: (healthy(r), (r / "b" / "meta").write_text(
            (r / "b" / "meta").read_text().replace("leg=b", "leg=a"))), "names leg 'a'"),
        ("no legs", lambda r: None, "no leg directories"),
        ("a binary without its path", lambda r: (healthy(r), (r / "c" / "list.json").write_text(
            (r / "c" / "list.json").read_text().replace('"binary-path": "/t/s-222", ', ""))),
         "names no binary-path for s"),
    ]
    for what, build, want_text in refused:
        got = run(build)
        if not isinstance(got, str) or want_text not in got:
            failures.append(f"{what}: wanted refusal {want_text!r}, got {got if isinstance(got, str) else 'a result'}")
    for f in failures:
        print(f"leg_overlap self-test FAIL: {f}")
    total = len(want) + 2 + len(refused)
    print(f"leg_overlap self-test: {total - len(failures)} of {total} passed")
    return 1 if failures else 0


def main(argv: list[str]) -> int:
    if argv == ["--self-test"]:
        return self_test()
    out = None
    if "--json" in argv:
        i = argv.index("--json")
        out, argv = (argv[i + 1] if i + 1 < len(argv) else None), argv[:i] + argv[i + 2:]
        if not out:
            print(__doc__, file=sys.stderr)
            return 2
    if not argv or any(a.startswith("-") for a in argv):
        print(__doc__, file=sys.stderr)
        return 2
    order, results = workflow_order(), []
    try:
        for d in argv:
            results.append(measure(Path(d), order))
    except Unmeasurable as e:
        print(f"leg_overlap: not measured: {e}", file=sys.stderr)
        return 2
    print("\n\n".join(table(r) for r in results))
    if out:
        Path(out).write_text(json.dumps(results, indent=1) + "\n", encoding="utf-8")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
