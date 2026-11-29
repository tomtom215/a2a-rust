#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""Behavioural test of .githooks/pre-commit: it checks the tree committed.

Each case runs the real hook in a throwaway repository whose
scripts/preflight.sh is a stub that fails when it sees a change the commit
does not hold:

  staged_only     only staged changes: the gates run on them, exit 0
  unstaged        an unstaged change to a tracked file: set aside while the
                  gates run, put back after
  untracked       an untracked file: set aside while the gates run, put back
                  after (until 2026-11-29 it stayed, and the gates judged a
                  tree no commit would hold)
  gates_fail      the stub fails on the staged change: exit 1, all put back

Usage: scripts/ci/test_pre_commit.py          (exit 0 all pass, 1 a failure)
"""

from __future__ import annotations

import subprocess
import sys
import tempfile
from pathlib import Path

HOOK = Path(__file__).resolve().parents[2] / ".githooks" / "pre-commit"

# Fails when the tree holds anything the commit would not: the unstaged
# marker in `a`, or the untracked file `new`; or when the staged `a` says so.
STUB = """#!/usr/bin/env bash
grep -q unstaged a && { echo "saw an unstaged change"; exit 1; }
[ -e new ] && { echo "saw an untracked file"; exit 1; }
grep -q fail a && exit 1
exit 0
"""


def git(repo: Path, *args: str) -> str:
    return subprocess.run(["git", "-C", str(repo), *args], check=True,
                          capture_output=True, text=True).stdout.strip()


def repo(tmp: Path) -> Path:
    r = tmp / "repo"
    r.mkdir()
    git(r, "init", "-q")
    git(r, "config", "user.email", "t@example.invalid")
    git(r, "config", "user.name", "t")
    (r / "scripts").mkdir()
    (r / ".github").mkdir()
    (r / ".github" / "ci-stable.txt").write_text("stable\n")
    stub = r / "scripts" / "preflight.sh"
    stub.write_text(STUB)
    stub.chmod(0o755)
    (r / "a").write_text("1\n")
    git(r, "add", "-A")
    git(r, "commit", "-q", "-m", "one")
    return r


def hook(r: Path) -> int:
    return subprocess.run(["bash", str(HOOK)], cwd=r, capture_output=True, text=True).returncode


def case_staged_only(r: Path) -> str | None:
    (r / "a").write_text("2\n")
    git(r, "add", "a")
    return None if hook(r) == 0 else "refused a clean staged change"


def case_unstaged(r: Path) -> str | None:
    (r / "a").write_text("2\n")
    git(r, "add", "a")
    (r / "a").write_text("2 unstaged\n")
    if hook(r) != 0:
        return "the gates saw the unstaged change"
    return None if (r / "a").read_text() == "2 unstaged\n" else "the unstaged change was not put back"


def case_untracked(r: Path) -> str | None:
    (r / "a").write_text("2\n")
    git(r, "add", "a")
    (r / "sub").mkdir()
    (r / "new").write_text("x\n")
    (r / "sub" / "deep").write_text("y\n")
    if hook(r) != 0:
        return "the gates saw the untracked file"
    if not ((r / "new").read_text() == "x\n" and (r / "sub" / "deep").read_text() == "y\n"):
        return "the untracked files were not put back"
    return None


def case_gates_fail(r: Path) -> str | None:
    (r / "a").write_text("fail\n")
    git(r, "add", "a")
    (r / "new").write_text("x\n")
    if hook(r) != 1:
        return "a failing gate did not refuse"
    return None if (r / "new").exists() else "the untracked file was not put back after a refusal"


CASES = {"staged_only": case_staged_only, "unstaged": case_unstaged,
         "untracked": case_untracked, "gates_fail": case_gates_fail}


def main() -> int:
    failed = []
    for name, case in CASES.items():
        with tempfile.TemporaryDirectory() as d:
            why = case(repo(Path(d)))
        print(f"  {'ok  ' if why is None else 'FAIL'} {name}{'' if why is None else ': ' + why}")
        if why is not None:
            failed.append(name)
    print(f"test_pre_commit: {len(CASES) - len(failed)} of {len(CASES)} passed")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
