#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""Behavioural test of preflight's run records (verdict_begin / verdict_end in
scripts/lib/preflight_verdict.sh, with scripts/lib/preflight_record.py).

Each case runs the real functions in a throwaway git repository, with a gate
log of the case's own in a LOG_DIR as preflight's would be:

  survives_quick   a default-tier run, then a quick-tier run on the same
                   verdict file (as the pre-push hook ran until 2026-12-03):
                   the latest file is the quick run's, and the default run's
                   record is intact, with its own tier, verdict and log
  concurrent       four runs at once on one verdict file: four records, each
                   intact and naming its own invocation and log
  unsealable       the run's logs gone before it ends: exit 4, no verdict
                   file, so nothing reads as a pass
  failing_run      a failing run's record says FAIL, with its exit status

Usage: scripts/ci/test_preflight_record.py   (exit 0 all pass, 1 a failure)
"""

from __future__ import annotations

import json
import subprocess
import sys
import tempfile
from pathlib import Path

LIB = Path(__file__).resolve().parents[2] / "scripts" / "lib"

DRIVER = r"""
set -Eeuo pipefail
REPO_ROOT=$1 TIER=$2 STATUS=$3 MARK=$4 DROP_LOGS=$5
LOG_DIR=$(mktemp -d)
printf 'gate log of %s\n' "$MARK" > "$LOG_DIR/gate-0.log"
RESULTS=("PASS|0|1s|cargo fmt --all --check")
. "$LIB/preflight_verdict.sh"
verdict_begin
echo "INVOCATION=$INVOCATION"
[ "$DROP_LOGS" = 1 ] && rm -rf "$LOG_DIR"
verdict_end "$STATUS"
"""


def git(repo: Path, *args: str) -> None:
    subprocess.run(["git", "-C", str(repo), *args], check=True, capture_output=True)


def make_repo(tmp: Path) -> Path:
    r = tmp / "repo"
    r.mkdir()
    git(r, "init", "-q")
    git(r, "config", "user.email", "t@example.invalid")
    git(r, "config", "user.name", "t")
    (r / ".gitignore").write_text("target/\n")
    (r / "a").write_text("1\n")
    git(r, "add", "-A")
    git(r, "commit", "-q", "-m", "one")
    return r


def start(repo: Path, tier: str, status: int, mark: str, drop_logs: bool = False) -> subprocess.Popen:
    return subprocess.Popen(
        ["bash", "-c", DRIVER, "driver", str(repo), tier, str(status), mark, "1" if drop_logs else "0"],
        env={"PATH": "/usr/bin:/bin:/usr/local/bin", "LIB": str(LIB), "HOME": str(repo)},
        stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)


def finish(p: subprocess.Popen) -> tuple[int, str, str]:
    out, err = p.communicate()
    inv = next((l.split("=", 1)[1] for l in out.splitlines() if l.startswith("INVOCATION=")), "")
    return p.returncode, inv, out + err


def record(repo: Path, inv: str) -> tuple[list[str], dict, str]:
    run = repo / "target" / "preflight" / "runs" / inv
    errors = subprocess.run([sys.executable, str(LIB / "preflight_record.py"), "check", str(run)],
                            capture_output=True, text=True).stdout.splitlines()
    try:
        doc = json.loads((run / "verdict.json").read_text())
        log = (run / "evidence" / "gate-0.log").read_text()
    except OSError as e:
        return [str(e)], {}, ""
    return errors, doc, log


def main() -> int:
    failures = []

    def expect(cond: bool, name: str, detail: str) -> None:
        print(f"{'ok  ' if cond else 'FAIL'} {name}{'' if cond else ': ' + detail}")
        if not cond:
            failures.append(name)

    with tempfile.TemporaryDirectory() as t:
        repo = make_repo(Path(t))
        latest = repo / "target" / "preflight" / "verdict.json"

        code, default_inv, out = finish(start(repo, "default", 0, "default-run"))
        code2, quick_inv, out2 = finish(start(repo, "quick", 0, "quick-run"))
        errors, doc, log = record(repo, default_inv)
        latest_inv = json.loads(latest.read_text()).get("invocation") if latest.exists() else None
        expect(code == 0 and code2 == 0 and latest_inv == quick_inv and errors == []
               and doc.get("tier") == "default" and doc.get("verdict") == "PASS"
               and log == "gate log of default-run\n",
               "survives_quick", f"exits {code},{code2} latest {latest_inv} errors {errors} doc {doc} log {log!r}\n{out}{out2}")

        procs = [start(repo, "default", 0, f"run-{i}") for i in range(4)]
        runs = [finish(p) for p in procs]
        good = len({inv for _, inv, _ in runs}) == 4
        for i, (c, inv, out) in enumerate(runs):
            errors, doc, log = record(repo, inv)
            good &= c == 0 and errors == [] and doc.get("invocation") == inv and log == f"gate log of run-{i}\n"
        expect(good, "concurrent", "; ".join(o for _, _, o in runs))

        code, inv, out = finish(start(repo, "default", 0, "dropped", drop_logs=True))
        expect(code == 4 and not latest.exists(), "unsealable", f"exit {code}, latest present {latest.exists()}\n{out}")

        code, inv, out = finish(start(repo, "default", 1, "failing"))
        errors, doc, _ = record(repo, inv)
        expect(code == 1 and errors == [] and doc.get("verdict") == "FAIL" and doc.get("exit") == 1,
               "failing_run", f"exit {code} errors {errors} doc {doc}\n{out}")

    total = 4
    print(f"test_preflight_record: {total - len(failures)} of {total} passed")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
