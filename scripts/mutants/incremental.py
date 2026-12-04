#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""Plans the incremental mutation gate's shards, and accounts for every mutant.

The gate ran a fixed matrix (40 server shards and 6 others) whatever the pull
request changed, and its aggregate summed the shards' outcome files without
knowing what they should have held (FND-13 item 4). Now:

    incremental.py plan --listing CRATE=LIST.json... --out DIR

reads each crate's `cargo mutants --list --json` of the pull request's diff
(the same pinned tool, diff, features and no config the shards use), sizes
each crate's shards from its count, and writes DIR/matrix.json (the shard
job's `include:` list), DIR/expected.json (every mutant's identity) and, for
GITHUB_OUTPUT, `matrix=` and `total=` lines on stdout.

    incremental.py account --expected DIR/expected.json SHARDS_DIR

reads every shard's `outcomes.json` under SHARDS_DIR (in each directory, or in
its `mutants.out/`) and fails, listing each, on a listed mutant no shard
graded, one graded twice, one graded that was not listed, a survivor, a
timeout, a failed baseline, a shard directory with no `outcomes.json`, and an
outcome the machine made rather than the code: an unviable mutant whose build
log says the disk was full, or a timeout whose log says it waited on the build
directory's lock (two workers sharing one target directory). Those were each
counted as results on this repository's runs (2026-11-26, 2026-11-28); they
are infrastructure failures, and the mutant is ungraded. An unviable mutant is
counted only when its build log is readable and shows a compile error; with
no log, an unreadable one, or one without a compile error it is absent
evidence, ungraded, and a problem. A shard that grades mutants without a
baseline run graded them against nothing, and is a problem (2026-11-29
review).

A mutant's identity is its package, file, function, genre, replacement and
the start of its span: not its name's text, and not the line alone. The plan
and every shard read the same commit, so the span is the same in each; an
ordinal among mutants sharing the rest was tried and refused by the
self-test, since each shard would count its own (two mutants dealt to two
shards both "the first"), and one mutant graded twice could then stand in for
one graded never.

    incremental.py --self-test
"""

from __future__ import annotations

import json
import math
import re
import sys
import tempfile
from collections import Counter
from pathlib import Path

# Mutants a shard of each crate is given, from measured cost: a server mutant
# runs the server and Postgres suites, ~194 s of test time each, ~49 s of a
# shard at --jobs 4 (run 39288567688's slowest shard, see mutants.yml), so
# 100 is ~80 minutes inside the shard job's 180; the other crates' suites run
# in seconds. MAX_SHARDS bounds the fan-out; past it a shard takes more.
PER_SHARD = {"a2a-protocol-server": 100}
PER_SHARD_DEFAULT = 300
MAX_SHARDS = {"a2a-protocol-server": 60}
MAX_SHARDS_DEFAULT = 4


def _key(m: dict) -> tuple:
    fn = m.get("function") or {}
    return (m.get("package"), m.get("file"), fn.get("function_name") if isinstance(fn, dict) else None,
            m.get("genre"), m.get("replacement"))


def _point(m: dict, end: str) -> tuple[int, int]:
    s = (m.get("span") or {}).get(end) or {}
    return (int(s.get("line", 0)), int(s.get("column", 0)))


def identities(mutants: list[dict]) -> list[str]:
    """One identity per mutant, in the order given: package, file, function,
    genre, replacement, and where its span starts and ends."""
    return ["|".join("" if p is None else str(p) for p in _key(m))
            + "@{}:{}".format(*_point(m, "start")) + "-{}:{}".format(*_point(m, "end"))
            for m in mutants]


def plan(listings: dict[str, list[dict]]) -> tuple[list[dict], dict[str, str]]:
    """Raises ValueError when a listing names one identity twice: the two
    would be one expected mutant, and one grade would stand for both
    (R-023, 2026-12-02; until then the second overwrote the first)."""
    include, expected = [], {}
    for crate in sorted(listings):
        mutants = listings[crate]
        for ident in identities(mutants):
            if ident in expected:
                raise ValueError(f"the listing of {crate} names one mutant identity twice: {ident}")
            expected[ident] = crate
        if not mutants:
            continue
        per = PER_SHARD.get(crate, PER_SHARD_DEFAULT)
        of = min(math.ceil(len(mutants) / per), MAX_SHARDS.get(crate, MAX_SHARDS_DEFAULT))
        include += [{"crate": crate, "shard": k, "of": of} for k in range(of)]
    return include, expected


# What a mutant's own log says when the machine, not the code, decided it.
INFRASTRUCTURE = {
    "Unviable": [("No space left on device", "the disk was full while it built"),
                 # The linker killed by a signal: SIGBUS on a memory-mapped
                 # file when the disk filled (2026-11-29, `ld terminated with
                 # signal 7 [Bus error]`), or the OOM killer.
                 ("terminated with signal", "the linker was killed by a signal")],
    "Timeout": [("Blocking waiting for file lock", "it waited on another build's lock")],
}


def infrastructure(base: Path, outcome: dict) -> str | None:
    """Why `outcome` is the machine's, from its log, or None."""
    signatures = INFRASTRUCTURE.get(outcome.get("summary"))
    if signatures is None or not outcome.get("log_path"):
        return None
    try:
        log = _log(base, outcome)
    except OSError:
        return None
    return next((why for text, why in signatures if text in log), None)


# A terminal control sequence (CSI: ESC [ parameters, intermediates, final
# byte). The hosted workflow sets CARGO_TERM_COLOR=always, so rustc colours
# `error[E0277]` and `-->` in a mutant's log; read raw, no diagnostic
# matched and every hosted unviable mutant was refused (pilot run
# 47420234598, 71 of 71 from run 47418501886).
CONTROL = re.compile(r"\x1b\[[0-?]*[ -/]*[@-~]")


def _log(base: Path, outcome: dict) -> str:
    """`outcome`'s log as text, without terminal control sequences or
    carriage returns."""
    text = (base / outcome["log_path"]).read_text(encoding="utf-8", errors="replace")
    return CONTROL.sub("", text).replace("\r", "")


# What a build log shows when the mutant itself did not compile: an
# error-level rustc diagnostic, coded or not (a denied lint has no code),
# located (` --> PATH:LINE:COL`) in the mutated package's own source. The
# unmutated baseline built that source, so an error there is the mutation's.
# An error with no location in that source is the build's for another reason
# (a failed download, a build script, a linker, a dependency) and grades
# nothing (R-023, 2026-12-02: `^error: ` alone took `error: failed to
# download ...` as a compile error).
DIAGNOSTIC = re.compile(r"^error(?:\[E\d{4}\])?: (?!linking with|could not compile|command `)"
                        r"[^\n]*\n(?:(?!error|warning)[^\n]*\n){0,3}?\s*--> ([^\n]+?):\d+:\d+$", re.MULTILINE)


def _source_root(file: str) -> str:
    """The directory of the package that `file` (a mutant's, workspace
    relative) belongs to: everything before its `src/`, or "" at the root."""
    file = file.replace("\\", "/")
    k = file.rfind("src/")
    return file[:k] if k >= 0 else file.rsplit("/", 1)[0] + "/" if "/" in file else ""


def _in_package(path: str, root: str) -> bool:
    path = path.replace("\\", "/").removeprefix("./")
    if path.startswith("/") or ":" in path[:3]:
        return bool(root) and ("/" + root) in path and "/.cargo/" not in path
    return path.startswith(root) and path.endswith(".rs")


def unviable_evidence(base: Path, outcome: dict) -> str | None:
    """Why `outcome`, graded Unviable, is not shown to be: None when its
    build log is readable and holds an error-level diagnostic located in the
    mutated package's source. A log that is missing or unreadable is absent
    evidence, and one with no such error says the build stopped for another
    reason (2026-11-29 review; R-023, 2026-12-02)."""
    mutant = (outcome.get("scenario") or {}).get("Mutant") if isinstance(outcome.get("scenario"), dict) else None
    if not isinstance(mutant, dict) or not mutant.get("file"):
        return "no mutant to attribute its build log's errors to"
    if not outcome.get("log_path"):
        return "no build log"
    try:
        log = _log(base, outcome)
    except OSError as e:
        return f"its build log cannot be read ({e.__class__.__name__})"
    root = _source_root(mutant["file"])
    if any(_in_package(m.group(1), root) for m in DIAGNOSTIC.finditer(log)):
        return None
    return "its build log shows no compile error in the mutated package's source"


def account(expected: dict[str, str], shards: Path) -> tuple[list[str], Counter]:
    problems, tally, graded = [], Counter(), Counter()
    for d in sorted(p for p in shards.iterdir() if p.is_dir()) if shards.is_dir() else []:
        if not (d / "outcomes.json").is_file() and (d / "mutants.out" / "outcomes.json").is_file():
            d = d / "mutants.out"
        try:
            outcomes = json.loads((d / "outcomes.json").read_text(encoding="utf-8"))["outcomes"]
        except (OSError, ValueError, KeyError) as e:
            problems.append(f"{d.name}: no readable outcomes.json ({e.__class__.__name__})")
            continue
        mutants, summaries = [], []
        machine, absent = {}, {}
        baseline = False
        for o in outcomes:
            scenario = o.get("scenario")
            if scenario == "Baseline":
                baseline = True
                if o.get("summary") != "Success":
                    problems.append(f"{d.name}: the unmutated baseline did not pass ({o.get('summary')})")
                continue
            if isinstance(scenario, dict) and "Mutant" in scenario:
                why = infrastructure(d, o)
                if why:
                    machine[len(mutants)] = why
                elif o.get("summary") == "Unviable":
                    missing = unviable_evidence(d, o)
                    if missing:
                        absent[len(mutants)] = missing
                mutants.append(scenario["Mutant"])
                summaries.append(o.get("summary"))
        # A grade means something only against a baseline that passed.
        if mutants and not baseline:
            problems.append(f"{d.name}: {len(mutants)} mutant(s) graded with no baseline run")
        for k, (ident, summary, m) in enumerate(zip(identities(mutants), summaries, mutants)):
            if k in machine:
                tally["Infrastructure"] += 1
                problems.append(f"infrastructure, not graded ({summary}: {machine[k]}): {m.get('name')}")
                continue
            if k in absent:
                tally["AbsentEvidence"] += 1
                problems.append(f"no evidence it was unviable ({absent[k]}), not graded: {m.get('name')}")
                continue
            graded[ident] += 1
            tally[summary] += 1
            if summary == "MissedMutant":
                problems.append(f"survived: {m.get('name')}")
            elif summary == "Timeout":
                problems.append(f"timed out, not killed: {m.get('name')}")
            elif summary not in ("CaughtMutant", "Unviable"):
                problems.append(f"{summary}: {m.get('name')}")
    problems += [f"listed, graded by no shard: {i}" for i in sorted(set(expected) - set(graded))]
    problems += [f"graded but not listed: {i}" for i in sorted(set(graded) - set(expected))]
    problems += [f"graded {n} times: {i}" for i, n in sorted(graded.items()) if n > 1]
    return problems, tally


def _mutant(file: str, line: int, fn: str = "f", rep: str = "()", pkg: str = "a2a-protocol-server") -> dict:
    return {"package": pkg, "file": file, "function": {"function_name": fn}, "genre": "FnValue",
            "replacement": rep, "name": f"{file}:{line}:5: replace {fn} with {rep}",
            "span": {"start": {"line": line, "column": 5}}}


def self_test() -> int:
    failures = []
    server = [_mutant("s.rs", n) for n in range(250)]
    client = [_mutant("c.rs", 3, pkg="a2a-protocol-client")]
    include, expected = plan({"a2a-protocol-server": server, "a2a-protocol-client": client,
                              "a2a-protocol-types": []})
    shards = Counter(i["crate"] for i in include)
    if shards != {"a2a-protocol-server": 3, "a2a-protocol-client": 1} or len(expected) != 251:
        failures.append(f"plan: {shards}, {len(expected)} expected")
    if plan({"a2a-protocol-types": []}) != ([], {}):
        failures.append("an empty diff plans shards")
    big, _ = plan({"a2a-protocol-server": [_mutant("s.rs", n) for n in range(100 * 60 + 1)]})
    if len(big) != 60:
        failures.append(f"the server fan-out is not bounded: {len(big)}")
    if len(set(identities([_mutant("s.rs", 1), _mutant("s.rs", 9)]))) != 2:
        failures.append("two mutants of one function share an identity")
    if identities([_mutant("s.rs", 1)]) == identities([_mutant("s.rs", 1, fn="g")]):
        failures.append("an identity ignores the function")

    def run(outcomes_by_shard: dict[str, list], exp: dict[str, str], logs: dict[str, str] | None = None,
            nested: bool = False) -> list[str]:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for name, outs in outcomes_by_shard.items():
                base = root / name / ("mutants.out" if nested else "")
                base.mkdir(parents=True)
                for log, text in (logs or {}).items():
                    (base / "log").mkdir(exist_ok=True)
                    (base / "log" / log).write_text(text)
                if outs is not None:
                    (base / "outcomes.json").write_text(json.dumps({"outcomes": outs}))
            return account(exp, root)[0]

    def logged(ms: list[dict], summary: str, log: str) -> list[dict]:
        return [dict(o, log_path=f"log/{log}") if "Mutant" in str(o["scenario"]) else o
                for o in graded(ms, summary)]

    def graded(ms: list[dict], summary: str = "CaughtMutant") -> list[dict]:
        return [{"scenario": "Baseline", "summary": "Success"}] + [
            {"scenario": {"Mutant": m}, "summary": summary} for m in ms]

    two = [_mutant("s.rs", 1), _mutant("s.rs", 2)]
    _, exp2 = plan({"a2a-protocol-server": two})
    pkg2 = [_mutant("crates/a2a-protocol-server/src/x.rs", n) for n in (1, 2)]
    _, exp_pkg2 = plan({"a2a-protocol-server": pkg2})
    # R-023: one identity listed twice is refused, not folded into one.
    try:
        plan({"a2a-protocol-server": [_mutant("s.rs", 1), _mutant("s.rs", 1)]})
        failures.append("a listing with one identity twice was planned")
    except ValueError:
        pass
    ends = [_mutant("s.rs", 1), dict(_mutant("s.rs", 1), span={"start": {"line": 1, "column": 5},
                                                              "end": {"line": 1, "column": 9}})]
    if len(set(identities(ends))) != 2:
        failures.append("two mutants differing only in where their span ends share an identity")
    cases = [
        ("all graded once", run({"a": graded(two[:1]), "b": graded(two[1:])}, exp2), None),
        ("an empty diff, no shards", run({}, {}), None),
        # 2026-11-29 review: an unviable mutant needs its build log to show a
        # compile error; without the log it is absent evidence, not a grade.
        ("unviable with no log is not evidence", run({"a": graded(two, "Unviable")}, exp2),
         "no evidence it was unviable"),
        ("unviable with an unreadable log", run({"a": logged(two, "Unviable", "gone.log")}, exp2),
         "no evidence it was unviable"),
        ("unviable whose log shows no compile error", run({"a": logged(two, "Unviable", "m.log")}, exp2,
                                                          {"m.log": "warning: unused import"}),
         "no evidence it was unviable"),
        ("a populated shard with no baseline", run({"a": graded(two)[1:]}, exp2), "no baseline"),
        # The log of 2026-11-29's mutant `replace < with >` in check_settings.
        ("unviable because the linker was killed", run({"a": logged(two, "Unviable", "m.log")}, exp2, {
            "m.log": "error: linking with `cc` failed: exit status: 1\n  = note: collect2: fatal error: "
                     "ld terminated with signal 7 [Bus error]\nerror: could not compile `a2a`\n"}),
         "the linker was killed"),
        ("a failed link alone is no compile error", run({"a": logged(two, "Unviable", "m.log")}, exp2, {
            "m.log": "error: linking with `cc` failed: exit status: 1\nerror: could not compile `a2a`\n"}),
         "no evidence it was unviable"),
        ("a denied lint is a compile error", run({"a": logged(two, "Unviable", "m.log")}, exp2,
                                                 {"m.log": "error: unused variable: `x`\n --> s.rs:1:9\n"}), None),
        # R-023 (external review, 2026-12-02): an error the build prints for
        # another reason is not the mutant's: a failed download, a build
        # script, a diagnostic in another package.
        ("a failed download is no compile error", run({"a": logged(two, "Unviable", "m.log")}, exp2, {
            "m.log": "error: failed to download fixture-crate\nCaused by: network unavailable\n"}),
         "no evidence it was unviable"),
        ("a build script's failure is no compile error", run({"a": logged(two, "Unviable", "m.log")}, exp2, {
            "m.log": "error: failed to run custom build command for `ring v0.17.8`\n"}),
         "no evidence it was unviable"),
        ("a diagnostic in another package is not the mutant's", run({"a": logged(two, "Unviable", "m.log")}, exp2, {
            "m.log": "error[E0308]: mismatched types\n  --> /root/.cargo/registry/src/x/lib.rs:3:1\n"}),
         "no evidence it was unviable"),
        ("a warning located in the mutant's file is not an error", run({"a": logged(two, "Unviable", "m.log")},
                                                                         exp2, {"m.log": "warning: unused\n --> s.rs:1:9\n"}),
         "no evidence it was unviable"),
        ("a shard lost", run({"a": graded(two[:1])}, exp2), "graded by no shard"),
        ("graded twice", run({"a": graded(two), "b": graded(two[1:])}, exp2), "graded 2 times"),
        ("one twice, one never", run({"a": graded(two[:1]), "b": graded(two[:1])}, exp2),
         "graded by no shard"),
        ("not listed", run({"a": graded(two + [_mutant("x.rs", 1)])}, exp2), "graded but not listed"),
        ("a survivor", run({"a": graded(two[:1]), "b": graded(two[1:], "MissedMutant")}, exp2), "survived"),
        ("a timeout", run({"a": graded(two, "Timeout")}, exp2), "timed out"),
        ("a failed baseline", run({"a": [{"scenario": "Baseline", "summary": "Failure"}]}, exp2),
         "baseline did not pass"),
        ("no outcomes.json", run({"a": graded(two), "b": None}, exp2), "no readable outcomes.json"),
        ("a local run's layout", run({"a": graded(two)}, exp2, nested=True), None),
        ("unviable for want of disk", run({"a": logged(two, "Unviable", "m.log")}, exp2,
                                          {"m.log": "error: No space left on device (os error 28)"}),
         "the disk was full"),
        ("a timeout on another build's lock", run({"a": logged(two, "Timeout", "m.log")}, exp2,
                                                  {"m.log": "Blocking waiting for file lock on build directory"}),
         "waited on another build's lock"),
        ("a genuinely unviable mutant", run({"a": logged(two, "Unviable", "m.log")}, exp2,
                                            {"m.log": "error[E0308]: mismatched types\n   --> s.rs:2:5\n"}), None),
        # A hosted shard's log, coloured (CARGO_TERM_COLOR=always): the line
        # of pilot run 47418501886's connector.rs:63 mutant, as it was written.
        ("a coloured genuinely unviable mutant", run({"a": logged(pkg2, "Unviable", "m.log")}, exp_pkg2, {
            "m.log": "\x1b[1m\x1b[91merror[E0277]\x1b[0m\x1b[1m: the trait bound `Connected: Default` is not "
                     "satisfied\x1b[0m\n  \x1b[1m\x1b[94m--> \x1b[0mcrates/a2a-protocol-server/src/x.rs:63:9\n"}),
         None),
        ("a coloured diagnostic in another package is not the mutant's", run(
            {"a": logged(pkg2, "Unviable", "m.log")}, exp_pkg2,
            {"m.log": "\x1b[1m\x1b[91merror[E0308]\x1b[0m\x1b[1m: mismatched types\x1b[0m\n"
                      "  \x1b[1m\x1b[94m--> \x1b[0m/root/.cargo/registry/src/x/lib.rs:3:1\n"}),
         "no evidence it was unviable"),
        ("a coloured warning is not an error", run({"a": logged(pkg2, "Unviable", "m.log")}, exp_pkg2, {
            "m.log": "\x1b[1m\x1b[33mwarning\x1b[0m\x1b[1m: unused\x1b[0m\n"
                     "  \x1b[1m\x1b[94m--> \x1b[0mcrates/a2a-protocol-server/src/x.rs:1:9\n"}),
         "no evidence it was unviable"),
        ("a mutant in a package's source, diagnosed in the same package", run(
            {"a": logged(pkg2, "Unviable", "m.log")}, exp_pkg2,
            {"m.log": "error[E0277]: the trait bound is not satisfied\n"
                      "  --> crates/a2a-protocol-server/src/other.rs:7:3\n"}), None),
    ]
    for what, got, want in cases:
        ok = not got if want is None else any(want in p for p in got)
        if not ok:
            failures.append(f"{what}: wanted {'nothing' if want is None else want!r}, got {got}")
    for f in failures:
        print(f"incremental self-test FAIL: {f}")
    total = len(cases) + 7
    print(f"incremental self-test: {total - len(failures)} of {total} passed")
    return 1 if failures else 0


def main(argv: list[str]) -> int:
    if argv == ["--self-test"]:
        return self_test()
    if argv[:1] == ["plan"]:
        listings, out, it = {}, None, iter(argv[1:])
        for a in it:
            if a == "--listing":
                crate, _, path = next(it).partition("=")
                text = Path(path).read_text(encoding="utf-8").strip() if Path(path).exists() else ""
                listings[crate] = json.loads(text) if text else []
            elif a == "--out":
                out = Path(next(it))
        if out is None or not listings:
            print("usage: incremental.py plan --listing CRATE=LIST.json... --out DIR", file=sys.stderr)
            return 2
        try:
            include, expected = plan(listings)
        except ValueError as e:
            print(f"incremental plan: {e}", file=sys.stderr)
            return 2
        out.mkdir(parents=True, exist_ok=True)
        (out / "matrix.json").write_text(json.dumps({"include": include}), encoding="utf-8")
        (out / "expected.json").write_text(json.dumps(expected, indent=1, sort_keys=True), encoding="utf-8")
        print(f"matrix={json.dumps({'include': include}, separators=(',', ':'))}")
        print(f"total={len(expected)}")
        for crate in sorted(listings):
            n = len(listings[crate])
            print(f"incremental plan: {crate}: {n} mutant(s), "
                  f"{sum(1 for i in include if i['crate'] == crate)} shard(s)", file=sys.stderr)
        return 0
    if argv[:2] == ["account", "--expected"] and len(argv) == 4:
        expected = json.loads(Path(argv[2]).read_text(encoding="utf-8"))
        problems, tally = account(expected, Path(argv[3]))
        for p in problems:
            print(f"incremental account: {p}")
        print(f"incremental account: {len(expected)} listed; graded {dict(sorted(tally.items()))}; "
              f"{len(problems)} problem(s)")
        return 1 if problems else 0
    print(__doc__, file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
