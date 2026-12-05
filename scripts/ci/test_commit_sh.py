#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""Behavioural test of scripts/commit.sh: it commits exactly the paths named.

Each case runs the real script in a throwaway repository whose
.githooks/pre-commit and scripts/check_dco.sh are stubs that succeed:

  named_only      the named path is committed, nothing else
  prestaged       another change is already staged: refused, nothing is
                  committed, and that change is still staged as it was
  prestaged_named a change already staged under a named path is committed
  nothing         nothing to commit under the named paths: refused

Until 2026-11-29 the script staged the named paths and committed the whole
index, so a change another agent had staged went into the commit.

Usage: scripts/ci/test_commit_sh.py          (exit 0 all pass, 1 a failure)
"""

from __future__ import annotations

import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[2] / "scripts" / "commit.sh"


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
    shutil.copy(SCRIPT, r / "scripts" / "commit.sh")
    for stub in ("scripts/check_dco.sh", ".githooks/pre-commit"):
        p = r / stub
        p.parent.mkdir(exist_ok=True)
        p.write_text("#!/usr/bin/env bash\nexit 0\n")
        p.chmod(0o755)
    for name in ("a", "b"):
        (r / name).write_text("1\n")
    git(r, "add", "-A")
    git(r, "commit", "-q", "-m", "one")
    git(r, "branch", "-q", "origin/main")
    (r / "msg").write_text("a change\n")
    return r


def commit(r: Path, *paths: str) -> int:
    return subprocess.run(["bash", "scripts/commit.sh", "-F", "msg", *paths], cwd=r,
                          capture_output=True, text=True).returncode


def committed(r: Path) -> list[str]:
    return git(r, "show", "--name-only", "--format=", "HEAD").split()


def staged(r: Path) -> list[str]:
    return git(r, "diff", "--cached", "--name-only").split()


def case_named_only(r: Path) -> str | None:
    (r / "a").write_text("2\n")
    (r / "b").write_text("2\n")
    if commit(r, "a") != 0:
        return "refused"
    return None if committed(r) == ["a"] else f"committed {committed(r)}"


def case_prestaged(r: Path) -> str | None:
    head = git(r, "rev-parse", "HEAD")
    (r / "b").write_text("2\n")
    git(r, "add", "b")
    (r / "a").write_text("2\n")
    if commit(r, "a") == 0:
        return f"committed {committed(r)} with b staged by someone else"
    if git(r, "rev-parse", "HEAD") != head:
        return "a commit was made"
    return None if staged(r) == ["b"] else f"the index changed: {staged(r)}"


def case_prestaged_named(r: Path) -> str | None:
    (r / "a").write_text("2\n")
    git(r, "add", "a")
    if commit(r, "a") != 0:
        return "refused"
    return None if committed(r) == ["a"] else f"committed {committed(r)}"


def case_nothing(r: Path) -> str | None:
    head = git(r, "rev-parse", "HEAD")
    (r / "b").write_text("2\n")
    if commit(r, "a") == 0 or git(r, "rev-parse", "HEAD") != head:
        return "committed with nothing to commit under the named path"
    return None


CASES = {"named_only": case_named_only, "prestaged": case_prestaged,
         "prestaged_named": case_prestaged_named, "nothing": case_nothing}


def main() -> int:
    failed = []
    for name, case in CASES.items():
        with tempfile.TemporaryDirectory() as d:
            why = case(repo(Path(d)))
        print(f"  {'ok  ' if why is None else 'FAIL'} {name}{'' if why is None else ': ' + why}")
        if why is not None:
            failed.append(name)
    print(f"test_commit_sh: {len(CASES) - len(failed)} of {len(CASES)} passed")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
