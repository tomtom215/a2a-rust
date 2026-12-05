#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""Behavioural test of .githooks/pre-push: it certifies the commit pushed.

Each case runs the real hook in a throwaway repository whose
scripts/preflight.sh is a stub that records that it ran, with the ref lines
git writes on the hook's stdin:

  clean_head     HEAD pushed, tree clean: the gates run, exit 0
  dirty_tree     a tracked file modified: refused, the gates do not run
  untracked      an untracked file: refused, the gates do not run
  other_ref      a commit other than HEAD pushed: refused
  multi_ref      two refs, both HEAD: the gates run once, exit 0
  multi_mixed    two refs, one not HEAD: refused
  deletion       only a ref deleted: nothing to check, exit 0
  gates_fail     the stub fails: the push is blocked, exit 1
  own_verdict    the gates write a verdict file of their own, not the latest
                 verdict a longer run left (target/preflight/verdict.json)

Usage: scripts/ci/test_pre_push.py          (exit 0 all pass, 1 a failure)
"""

from __future__ import annotations

import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

HOOK = Path(__file__).resolve().parents[2] / ".githooks" / "pre-push"
ZERO = "0" * 40


def git(repo: Path, *args: str) -> str:
    return subprocess.run(["git", "-C", str(repo), *args], check=True,
                          capture_output=True, text=True).stdout.strip()


def repo(tmp: Path, gates_exit: int) -> Path:
    r = tmp / "repo"
    r.mkdir()
    git(r, "init", "-q")
    git(r, "config", "user.email", "t@example.invalid")
    git(r, "config", "user.name", "t")
    (r / "scripts").mkdir()
    stub = r / "scripts" / "preflight.sh"
    stub.write_text(f"#!/usr/bin/env bash\necho ran >> \"$(dirname \"$0\")/../.ran\"\necho \"${{PREFLIGHT_VERDICT:-}}\" >> \"$(dirname \"$0\")/../.verdicts\"\nexit {gates_exit}\n")
    stub.chmod(0o755)
    (r / ".gitignore").write_text(".ran\n.verdicts\n")
    (r / "a").write_text("1\n")
    git(r, "add", "-A")
    git(r, "commit", "-q", "-m", "one")
    (r / "a").write_text("2\n")
    git(r, "commit", "-q", "-am", "two")
    return r


def run(r: Path, stdin: str) -> tuple[int, int]:
    """The hook's exit status, and how many times the gates ran."""
    env = {k: v for k, v in os.environ.items() if k not in ("SKIP_PREFLIGHT", "PREFLIGHT_TIER")}
    done = subprocess.run(["bash", str(HOOK)], cwd=r, input=stdin, text=True,
                          capture_output=True, env=env)
    ran = r / ".ran"
    count = len(ran.read_text().splitlines()) if ran.exists() else 0
    return done.returncode, count


def case(name: str, want_exit: int, want_runs: int, setup, gates_exit: int = 0) -> bool:
    with tempfile.TemporaryDirectory() as t:
        r = repo(Path(t), gates_exit)
        head = git(r, "rev-parse", "HEAD")
        parent = git(r, "rev-parse", "HEAD~1")
        stdin = setup(r, head, parent)
        got = run(r, stdin)
        ok = got == (want_exit, want_runs)
        print(f"{'ok  ' if ok else 'FAIL'} {name}: exit {got[0]}, gates ran {got[1]}"
              + ("" if ok else f" (wanted exit {want_exit}, ran {want_runs})"))
        return ok


def own_verdict() -> bool:
    """The hook names a verdict file for the push's run: preflight's default,
    target/preflight/verdict.json, is the latest run's, and a push once
    deleted a default-tier PASS from it (2026-12-03)."""
    with tempfile.TemporaryDirectory() as t:
        r = repo(Path(t), 0)
        env = {k: v for k, v in os.environ.items()
               if k not in ("SKIP_PREFLIGHT", "PREFLIGHT_TIER", "PREFLIGHT_VERDICT")}
        subprocess.run(["bash", str(HOOK)], cwd=r, input=line(git(r, "rev-parse", "HEAD")),
                       text=True, capture_output=True, env=env)
        seen = (r / ".verdicts").read_text().splitlines() if (r / ".verdicts").exists() else []
        ok = (len(seen) == 1 and seen[0] != "" and "/target/preflight/pre-push-" in seen[0]
              and not seen[0].endswith("/verdict.json"))
        print(f"{'ok  ' if ok else 'FAIL'} own_verdict: PREFLIGHT_VERDICT {seen}")
        return ok


def line(sha: str, ref: str = "refs/heads/b") -> str:
    return f"{ref} {sha} {ref} {ZERO}\n"


def main() -> int:
    if shutil.which("git") is None:
        print("test_pre_push: NOT RUN: git is not on PATH")
        return 1

    def dirty(r: Path, head: str, _p: str) -> str:
        (r / "a").write_text("3\n")
        return line(head)

    def untracked(r: Path, head: str, _p: str) -> str:
        (r / "new").write_text("x\n")
        return line(head)

    results = [
        case("clean_head", 0, 1, lambda _r, h, _p: line(h)),
        case("dirty_tree", 1, 0, dirty),
        case("untracked", 1, 0, untracked),
        case("other_ref", 1, 0, lambda _r, _h, p: line(p)),
        case("multi_ref", 0, 1, lambda _r, h, _p: line(h) + line(h, "refs/heads/c")),
        case("multi_mixed", 1, 0, lambda _r, h, p: line(h) + line(p, "refs/heads/c")),
        case("deletion", 0, 0, lambda _r, _h, _p: f"(delete) {ZERO} refs/heads/old {'1' * 40}\n"),
        case("gates_fail", 1, 1, lambda _r, h, _p: line(h), gates_exit=1),
        own_verdict(),
    ]
    failed = results.count(False)
    print(f"test_pre_push: {len(results) - failed} of {len(results)} passed")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
