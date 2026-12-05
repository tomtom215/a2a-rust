#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""Behavioural test of how preflight runs and accounts for a ci.yml test leg
(`run_gate` in scripts/preflight.sh, R-025).

Each case runs preflight's own `run_gate`, taken from the script, under
preflight's shell options, in a throwaway git tree holding the real
`scripts/ci/leg.sh` (as `leg_real.sh`), `scripts/ci/check_leg_reports.py`
and the libraries they use, with a fake `cargo` and `rustc` first on PATH.
The fake `cargo` records every `cargo nextest` call; its `run` writes a JUnit
report and its `list` a listing for the tests the case names. The tree's
`leg.sh` runs the real one and then plants the case's defect in the evidence
it left, as a bug, a tamper or an earlier run would.

A leg passes only on its own evidence, of this invocation: a `meta` naming
this leg, this commit, exit 0 and the command run, and a report recording
every test the listing selects, once, none failed (check_leg_reports.py
`--leg`, the check the test job runs on every leg). Anything else is
INCOMPLETE (exit 3), never PASS:

  leg_once            a passing leg: nextest runs once and lists once (until
                      R-025 preflight listed again after leg.sh had), PASS
  plain, plain_wrong  a nextest gate without leg.sh: listed by preflight
  run_fails           the run exits 1: FAIL with the run's status
  missing_*           meta, report, listing or the whole directory gone
  malformed_*         a report or listing that does not parse, or a listing
                      that is not a JSON object
  meta_*              a meta of another leg, commit or command, of a run that
                      exited non-zero, or from another toolchain
  list_fails, empty, wrong_ids, failed_test, recorded_twice
                      the listing or the report says the run is not complete
  stale_report        no report from this run; one an earlier run left is in
                      place where nextest writes it
  stale_plain         the same for a gate without leg.sh
  stale_evidence      the same for a leg, and complete passing evidence an earlier
                      invocation left where leg.sh writes it by default and
                      under the caller's RUNNER_TEMP: never read
  darwin_meta         leg.sh records macOS as the OS on Darwin, the name the
                      checker expects (it recorded `Darwin`)

Usage: scripts/ci/test_preflight_legs.py [--preflight FILE]
       (exit 0 all pass, 1 a failure; FILE defaults to scripts/preflight.sh)
"""

from __future__ import annotations

import os
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
COPIED = ("scripts/ci/check_leg_reports.py", "scripts/lib/nextest_counts.py",
          "scripts/lib/required_coverage.py", "scripts/lib/test_identity.py",
          "scripts/lib/target_cfg.py", "scripts/lib/preflight_nextest.sh")

CARGO = r"""#!/usr/bin/env python3
import json, os, sys
args = sys.argv[1:]
with open(os.environ["FAKE_LOG"], "a") as log:
    log.write(" ".join(args) + "\n")
if args[:1] != ["nextest"]:
    sys.exit("fake cargo: only nextest")
def ids(var):
    return [i for i in os.environ.get(var, "").split(",") if i]
if args[1] == "run":
    if os.environ.get("FAKE_NO_REPORT") != "1":
        out = os.path.join(os.environ.get("CARGO_TARGET_DIR", "target"), "nextest", "ci")
        os.makedirs(out, exist_ok=True)
        fail = set(ids("FAKE_FAIL"))
        cases = "".join(f'<testcase name="{i}"><failure/></testcase>' if i in fail
                        else f'<testcase name="{i}"/>' for i in ids("FAKE_RAN"))
        with open(os.path.join(out, "junit.xml"), "w") as f:
            f.write(f'<testsuites><testsuite name="bin">{cases}</testsuite></testsuites>')
    sys.exit(int(os.environ.get("FAKE_RUN_EXIT", "0")))
if args[1] == "list":
    if os.environ.get("FAKE_LIST_FAILS") == "1":
        sys.exit("fake cargo: cannot list")
    cases = {i: {"filter-match": {"status": "matches"}} for i in ids("FAKE_SELECTED")}
    print(json.dumps({"rust-suites": {"bin": {"testcases": cases}}}))
    sys.exit(0)
sys.exit("fake cargo: unexpected " + " ".join(args))
"""
RUSTC = """#!/usr/bin/env bash
case "$1" in
    -V) echo "rustc 1.0.0 (fake 2026-01-01)" ;;
    -vV) printf 'rustc 1.0.0 (fake 2026-01-01)\\nhost: x86_64-fake-linux\\n' ;;
    *) echo "fake rustc: unexpected $*" >&2; exit 1 ;;
esac
"""
LEG = """#!/usr/bin/env bash
# The real leg.sh, then the case's defect planted in what it left.
"$(dirname "$0")/leg_real.sh" "$@"
status=$?
d="${RUNNER_TEMP:-$(git rev-parse --show-toplevel)/target}/a2a-legs/$1"
eval "${FAKE_DEFECT:-}"
exit "$status"
"""
HARNESS = """set -Eeuo pipefail
REPO_ROOT=$1; LOG_DIR=$2; RESULTS=(); FAILED=0; FAIL_FAST=0
reclaim_before_gate() { :; }
summarise() { :; }
source "$3"
gate=$4
[ -n "$gate" ] && run_gate "$gate"
printf '%s\\n' "${RESULTS[@]}"
"""

GATE = "scripts/ci/leg.sh unit cargo nextest run --profile ci --workspace"
PLAIN = "cargo nextest run --profile ci --workspace"
OK = {"FAKE_RAN": "a,b", "FAKE_SELECTED": "a,b"}


def sed(expr: str, file: str = "meta") -> str:
    return f"sed -i '{expr}' \"$d/{file}\""


# name: (gate, environment, defect, exit status, reason in the output,
#        nextest calls or None)
CASES = {
    "leg_once": (GATE, OK, "", 0, "2 of 2 selected tests ran", ["run", "list"]),
    "plain": (PLAIN, OK, "", 0, "2 of 2 selected tests ran", ["run", "list"]),
    "plain_wrong": (PLAIN, {**OK, "FAKE_RAN": "a,c"}, "", 3, "did not run: bin::b", None),
    "run_fails": (GATE, {**OK, "FAKE_RUN_EXIT": "1"}, "", 1, "FAIL", None),
    "missing_meta": (GATE, OK, 'rm "$d/meta"', 3, "no meta file", None),
    "missing_report": (GATE, OK, 'rm "$d/junit.xml"', 3, "no readable JUnit report", None),
    "missing_listing": (GATE, OK, 'rm "$d/list.json"', 3, "no readable listing", None),
    "missing_dir": (GATE, OK, 'rm -r "$d"', 3, "left no evidence", None),
    "malformed_report": (GATE, OK, "echo '<testsuites' >\"$d/junit.xml\"", 3,
                         "no readable JUnit report (ParseError)", None),
    "malformed_listing": (GATE, OK, "echo '{\"rust-suites\":' >\"$d/list.json\"", 3,
                          "no readable listing of what it selects (JSONDecodeError)", None),
    "listing_not_object": (GATE, OK, "echo '[]' >\"$d/list.json\"", 3,
                           "no readable listing of what it selects (ValueError)", None),
    "meta_other_leg": (GATE, OK, sed("s/^leg=.*/leg=other/"), 3, "its meta names leg 'other'", None),
    "meta_other_commit": (GATE, OK, sed("s/^sha=.*/sha=" + "0" * 40 + "/"), 3,
                          "a report of commit '" + "0" * 40 + "'", None),
    "meta_other_command": (GATE, OK, sed("s/^command=.*/& --all-features/"), 3, "--all-features'", None),
    "meta_no_command": (GATE, OK, sed("/^command=/d"), 3, "run with None", None),
    "meta_nonzero_exit": (GATE, OK, sed("s/^exit=.*/exit=101/"), 3, "the run exited '101'", None),
    "meta_other_toolchain": (GATE, OK, sed("s/^toolchain=.*/toolchain=rustc 9.9.9/"), 3,
                             "records toolchain 'rustc 9.9.9'", None),
    "list_fails": (GATE, {**OK, "FAKE_LIST_FAILS": "1"}, "", 3, "no readable listing", None),
    "empty": (GATE, {"FAKE_RAN": "", "FAKE_SELECTED": ""}, "", 3, "selects no tests", None),
    "wrong_ids": (GATE, {**OK, "FAKE_RAN": "a,c"}, "", 3, "did not run: bin::b", None),
    "failed_test": (GATE, {**OK, "FAKE_FAIL": "b"}, "", 3, "1 test(s) failed", None),
    "recorded_twice": (GATE, {**OK, "FAKE_RAN": "a,b,b"}, "", 3, "recorded 2 times: bin::b", None),
    "stale_report": (GATE, {**OK, "FAKE_NO_REPORT": "1"}, "", 3, "no readable JUnit report", None),
    "stale_evidence": (GATE, {**OK, "FAKE_NO_REPORT": "1"}, "", 3, "no readable JUnit report", None),
    "stale_plain": (PLAIN, {**OK, "FAKE_NO_REPORT": "1"}, "", 3, "cannot read the listing or the report", None),
}


def run_gate_source(preflight: Path) -> str:
    """`run_gate` as the script defines it, after the preflight libraries
    that hold its nextest helpers (those with checks needing a toolchain are
    left out: the cases stub what run_gate calls from them)."""
    text = preflight.read_text(encoding="utf-8")
    m = re.search(r"^run_gate\(\) \{\n.*?^\}\n", text, re.M | re.S)
    if not m:
        raise SystemExit(f"no run_gate in {preflight}")
    libs = re.findall(r'^\. "\$REPO_ROOT/(scripts/lib/preflight_[a-z_]+\.sh)"', text, re.M)
    keep = [lib for lib in libs if lib.endswith("preflight_nextest.sh")]
    return "".join(f'. "$REPO_ROOT/{lib}"\n' for lib in keep) + m.group(0)


def environ(tree: Path, bin_dir: Path, **extra: str) -> dict[str, str]:
    env = dict(os.environ, PATH=f"{bin_dir}:{os.environ['PATH']}", FAKE_LOG=str(tree / "fake.log"),
               CARGO_TARGET_DIR=str(tree / "target"))
    # A runner's own values would decide the commit, OS and evidence directory.
    for var in ("RUNNER_TEMP", "RUNNER_OS", "GITHUB_SHA", "PREFLIGHT_RESULTS", "FAKE_DEFECT"):
        env.pop(var, None)
    env.update(extra)
    return env


def plant_stale(tree: Path, outer: Path) -> None:
    """Complete passing evidence from an earlier run of the same leg, at this
    commit: where leg.sh writes by default, under the caller's RUNNER_TEMP,
    and the report where nextest writes it."""
    leg = [str(tree / "scripts/ci/leg_real.sh"), *GATE.split()[1:]]
    for extra in ({}, {"RUNNER_TEMP": str(outer)}):
        subprocess.run(leg, cwd=tree, env=environ(tree, tree / "bin", **OK, **extra),
                       capture_output=True, check=True)
    for d in (tree / "target/a2a-legs/unit", outer / "a2a-legs/unit"):
        assert (d / "junit.xml").is_file() and (d / "meta").is_file(), d
    assert (tree / "target/nextest/ci/junit.xml").is_file()


def case(tree: Path, source: Path, name: str) -> list[str]:
    gate, env, defect, want_status, reason, want_calls = CASES[name]
    shutil.rmtree(tree / "target", ignore_errors=True)
    extra = dict(env, FAKE_DEFECT=defect)
    if name.startswith("stale_"):
        outer = Path(tempfile.mkdtemp(dir=tree))
        plant_stale(tree, outer)
        if name in ("stale_report", "stale_plain"):
            shutil.rmtree(tree / "target/a2a-legs")
            shutil.rmtree(outer / "a2a-legs")
        else:
            extra["RUNNER_TEMP"] = str(outer)
    (tree / "fake.log").write_text("")
    logs = Path(tempfile.mkdtemp(dir=tree))
    out = subprocess.run(["bash", "-c", HARNESS, "harness", str(tree), str(logs), str(source), gate],
                         cwd=tree, env=environ(tree, tree / "bin", **extra), capture_output=True, text=True)
    # The gate's own log too: run_gate prints it only when the gate fails.
    text = out.stdout + out.stderr + "".join(p.read_text() for p in sorted(logs.glob("gate-*.log")))
    rows = [r for r in out.stdout.splitlines() if r.startswith(("PASS|", "FAIL|"))]
    status = int(rows[-1].split("|")[1]) if rows else None
    calls = [line.split()[1] for line in (tree / "fake.log").read_text().splitlines()]
    problems = []
    if status != want_status:
        problems.append(f"exit {status}, wanted {want_status}")
    if reason not in text:
        problems.append(f"no {reason!r} in the output")
    if want_calls is not None and calls != want_calls:
        problems.append(f"nextest calls {calls}, wanted {want_calls}")
    if problems:
        problems.append("output:\n" + text[-2500:])
    return problems


def darwin_meta(tree: Path) -> list[str]:
    """leg.sh's meta names the OS as the checker does on a Mac."""
    bin_dir = tree / "bin-darwin"
    bin_dir.mkdir(exist_ok=True)
    uname = bin_dir / "uname"
    uname.write_text('#!/usr/bin/env bash\n[ "$1" = -s ] && { echo Darwin; exit 0; }\n'
                     'echo "fake uname: unexpected $*" >&2; exit 1\n')
    uname.chmod(0o755)
    shutil.copy2(tree / "bin" / "cargo", bin_dir / "cargo")
    shutil.copy2(tree / "bin" / "rustc", bin_dir / "rustc")
    shutil.rmtree(tree / "target", ignore_errors=True)
    subprocess.run([str(tree / "scripts/ci/leg_real.sh"), *GATE.split()[1:]], cwd=tree,
                   env=environ(tree, bin_dir, **OK), capture_output=True)
    meta = tree / "target/a2a-legs/unit/meta"
    text = meta.read_text() if meta.is_file() else ""
    return [] if "\nos=macOS\n" in text else [f"meta records {text!r}, wanted os=macOS"]


def build_tree(tree: Path, preflight: Path) -> Path:
    git = ["git", "-C", str(tree), "-c", "user.name=t", "-c", "user.email=t@example.invalid",
           "-c", "commit.gpgsign=false", "-c", "core.hooksPath=/dev/null"]
    subprocess.run(["git", "init", "-q", str(tree)], check=True)
    subprocess.run([*git, "commit", "-q", "--allow-empty", "-m", "fixture"], check=True)
    for rel in COPIED:
        if (ROOT / rel).is_file():
            (tree / rel).parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(ROOT / rel, tree / rel)
    shutil.copy2(ROOT / "scripts/ci/leg.sh", tree / "scripts/ci/leg_real.sh")
    (tree / "bin").mkdir()
    for path, text in ((tree / "bin/cargo", CARGO), (tree / "bin/rustc", RUSTC),
                       (tree / "scripts/ci/leg.sh", LEG)):
        path.write_text(text)
        path.chmod(0o755)
    source = tree / "run_gate.sh"
    source.write_text(run_gate_source(preflight))
    return source


def main() -> int:
    preflight = ROOT / "scripts" / "preflight.sh"
    if "--preflight" in sys.argv:
        preflight = Path(sys.argv[sys.argv.index("--preflight") + 1]).resolve()
    failures = 0
    with tempfile.TemporaryDirectory() as tmp:
        tree = Path(tmp)
        source = build_tree(tree, preflight)
        results = [(name, case(tree, source, name)) for name in CASES]
        results.append(("darwin_meta", darwin_meta(tree)))
    for name, problems in results:
        print(f"{'ok  ' if not problems else 'FAIL'} {name}")
        for p in problems:
            print("     " + p.replace("\n", "\n     "), file=sys.stderr)
        failures += bool(problems)
    print(f"test_preflight_legs: {len(results) - failures} of {len(results)} passed")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
