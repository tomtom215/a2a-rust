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
  gates_fail      the stub fails on the staged change: exit 1
  undisturbed     while the gates run, the working tree keeps its unstaged
                  change and its untracked file where they are: the gates
                  run on a snapshot of the index, so another agent's files
                  are never moved (until 2026-11-29 they were set aside and
                  put back, and a hook killed in between left them aside)
  no_snapshot     no snapshot worktree is left, after a pass or a refusal
  killed          a hook killed while the gates run leaves the working tree
                  as it was, and the next run clears the stale snapshot
  git_commit      run by `git commit` itself, which exports GIT_INDEX_FILE to
                  the hook: the commit is made and the unstaged change kept
                  (the cases above run the hook alone, and on 2026-11-29 the
                  first commit through it failed, "index file open failed")
  commit_paths    `git commit PATH` hands the hook a temporary index holding
                  the working copy of PATH: the gates judge that, refusing a
                  failing copy over a passing index and passing a passing
                  copy over a failing one
  staged_pin      the toolchain pin staged differs from HEAD's and from the
                  working tree's: the gates see the staged pin, and the hook
                  sets no RUSTUP_TOOLCHAIN (preflight selects from the pin it
                  checks; until 2026-12-02 the hook set the working tree's,
                  R-029); the working tree's pin is untouched
  explicit_toolchain  a RUSTUP_TOOLCHAIN the caller set reaches preflight
                  unchanged, for preflight to refuse if it is not the pin
  git_env         none of git's repository-local variables (`git rev-parse
                  --local-env-vars`, `-c` options included) reaches the gates
  own_verdict     each run writes its own verdict file under target/preflight/,
                  so two hooks never overwrite each other's evidence
  linked_worktree a commit made in a linked worktree is checked on its own
                  index and leaves no snapshot behind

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
if [ -n "${A2A_TEST_LOG:-}" ]; then
    { echo "pin=$(cat .github/ci-stable.txt)"; echo "rustup=${RUSTUP_TOOLCHAIN-<unset>}"
      echo "verdict=$PREFLIGHT_VERDICT"; env | grep -E '^GIT_' | sed 's/^/env:/'; } >>"$A2A_TEST_LOG"
fi
if [ -n "${A2A_TEST_ORIGINAL:-}" ]; then
    grep -q unstaged "$A2A_TEST_ORIGINAL/a" && [ -e "$A2A_TEST_ORIGINAL/new" ] \
        || { echo "the working tree was disturbed"; exit 3; }
fi
[ -n "${A2A_TEST_SLEEP:-}" ] && sleep "$A2A_TEST_SLEEP"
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


def clean_env(**env: str) -> dict[str, str]:
    import os
    base = {k: v for k, v in os.environ.items() if not k.startswith("GIT_") and k != "RUSTUP_TOOLCHAIN"}
    return {**base, **env}


def hook(r: Path, **env: str) -> int:
    return subprocess.run(["bash", str(HOOK)], cwd=r, capture_output=True, text=True,
                          env=clean_env(**env)).returncode


def worktrees(r: Path) -> int:
    return git(r, "worktree", "list", "--porcelain").count("worktree ")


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


def dirty(r: Path) -> None:
    (r / "a").write_text("2\n")
    git(r, "add", "a")
    (r / "a").write_text("2 unstaged\n")
    (r / "new").write_text("x\n")


def case_undisturbed(r: Path) -> str | None:
    dirty(r)
    code = hook(r, A2A_TEST_ORIGINAL=str(r))
    return None if code == 0 else f"the working tree was disturbed while the gates ran (exit {code})"


def case_no_snapshot(r: Path) -> str | None:
    dirty(r)
    if hook(r) != 0:
        return "refused"
    (r / "a").write_text("fail\n")
    git(r, "add", "a")
    if hook(r) != 1:
        return "a failing gate did not refuse"
    n = worktrees(r)
    return None if n == 1 else f"{n - 1} snapshot worktree(s) left"


def case_killed(r: Path) -> str | None:
    import os
    import signal
    import time
    dirty(r)
    p = subprocess.Popen(["bash", str(HOOK)], cwd=r, stdout=subprocess.DEVNULL,
                         stderr=subprocess.DEVNULL, start_new_session=True,
                         env={**os.environ, "A2A_TEST_SLEEP": "30"})
    time.sleep(3)
    os.killpg(p.pid, signal.SIGKILL)
    p.wait()
    if (r / "a").read_text() != "2 unstaged\n" or not (r / "new").exists():
        return "a killed hook left the working tree changed"
    if hook(r) != 0:
        return "the next run refused"
    n = worktrees(r)
    return None if n == 1 else f"the next run left {n - 1} stale snapshot(s)"


def commit(r: Path, *args: str, env: dict[str, str] | None = None) -> int:
    hooks = r.parent / "hooks"
    hooks.mkdir(exist_ok=True)
    (hooks / "pre-commit").write_text(HOOK.read_text())
    (hooks / "pre-commit").chmod(0o755)
    return subprocess.run(["git", "-C", str(r), "-c", f"core.hooksPath={hooks}", "commit",
                           "-q", "-m", "two", *args], capture_output=True, text=True,
                          env=clean_env(**(env or {}))).returncode


def logged(log: Path, key: str) -> list[str]:
    return [line.split("=", 1)[1] for line in log.read_text().splitlines() if line.startswith(key + "=")]


def case_git_commit(r: Path) -> str | None:
    dirty(r)
    if commit(r) != 0:
        return "the commit was refused"
    if git(r, "show", "HEAD:a") != "2":
        return "the commit does not hold the staged change"
    return None if (r / "a").read_text() == "2 unstaged\n" else "the unstaged change was lost"


def case_commit_paths(r: Path) -> str | None:
    (r / "a").write_text("2\n")
    git(r, "add", "a")
    (r / "a").write_text("fail\n")
    if commit(r, "a") == 0:
        return "the gates judged the main index, not the one the commit takes"
    if git(r, "log", "--oneline").count("\n") != 0:
        return "a commit was made"
    # And the other way, so that a hook failing for any reason cannot pass:
    # the main index fails the gates, the path committed does not.
    git(r, "add", "a")
    (r / "a").write_text("3\n")
    if commit(r, "a") != 0:
        return "a path that passes was refused for what the main index holds"
    return None if git(r, "show", "HEAD:a") == "3" else "the commit does not hold the path's working copy"


def case_staged_pin(r: Path) -> str | None:
    pin = r / ".github" / "ci-stable.txt"
    pin.write_text("1.200.0\n")
    git(r, "add", ".github/ci-stable.txt")
    pin.write_text("1.300.0\n")
    log = r.parent / "log"
    if commit(r, env={"A2A_TEST_LOG": str(log)}) != 0:
        return "the commit was refused"
    if logged(log, "pin") != ["1.200.0"]:
        return f"the gates saw the pin {logged(log, 'pin')}, not the staged 1.200.0"
    if logged(log, "rustup") != ["<unset>"]:
        return f"the hook set RUSTUP_TOOLCHAIN={logged(log, 'rustup')}"
    if git(r, "show", "HEAD:.github/ci-stable.txt") != "1.200.0":
        return "the commit does not hold the staged pin"
    return None if pin.read_text() == "1.300.0\n" else "the working tree's pin was changed"


def case_explicit_toolchain(r: Path) -> str | None:
    log = r.parent / "log"
    (r / "a").write_text("2\n")
    git(r, "add", "a")
    if hook(r, A2A_TEST_LOG=str(log), RUSTUP_TOOLCHAIN="1.88.0") != 0:
        return "refused"
    got = logged(log, "rustup")
    return None if got == ["1.88.0"] else f"preflight saw RUSTUP_TOOLCHAIN={got}, not the caller's 1.88.0"


def case_git_env(r: Path) -> str | None:
    log = r.parent / "log"
    dirty(r)
    if commit(r, env={"A2A_TEST_LOG": str(log), "GIT_CONFIG_COUNT": "1",
                      "GIT_CONFIG_KEY_0": "a2a.test", "GIT_CONFIG_VALUE_0": "1"}) != 0:
        return "the commit was refused"
    local = set(git(r, "rev-parse", "--local-env-vars").split()) | {"GIT_CONFIG_KEY_0", "GIT_CONFIG_VALUE_0"}
    leaked = sorted({line[4:].split("=", 1)[0] for line in log.read_text().splitlines()
                     if line.startswith("env:")} & local)
    return None if not leaked else f"reached the gates: {', '.join(leaked)}"


def case_own_verdict(r: Path) -> str | None:
    log = r.parent / "log"
    for n in ("2", "3"):
        (r / "a").write_text(n + "\n")
        git(r, "add", "a")
        if hook(r, A2A_TEST_LOG=str(log)) != 0:
            return "refused"
    paths = logged(log, "verdict")
    if len(set(paths)) != 2:
        return f"two runs shared a verdict file: {paths}"
    where = str(r / "target" / "preflight") + "/"
    return None if all(p.startswith(where) for p in paths) else f"a verdict outside {where}: {paths}"


def case_linked_worktree(r: Path) -> str | None:
    wt = r.parent / "wt"
    git(r, "worktree", "add", "-q", "-b", "side", str(wt))
    (wt / "a").write_text("2\n")
    git(wt, "add", "a")
    (wt / "a").write_text("2 unstaged\n")
    if commit(wt) != 0:
        return "the commit was refused"
    if git(wt, "show", "HEAD:a") != "2":
        return "the commit does not hold the staged change"
    n = worktrees(r)
    return None if n == 2 else f"{n - 2} snapshot worktree(s) left"


CASES = {"staged_only": case_staged_only, "unstaged": case_unstaged,
         "untracked": case_untracked, "gates_fail": case_gates_fail,
         "undisturbed": case_undisturbed, "no_snapshot": case_no_snapshot,
         "killed": case_killed, "git_commit": case_git_commit,
         "commit_paths": case_commit_paths, "staged_pin": case_staged_pin,
         "explicit_toolchain": case_explicit_toolchain, "git_env": case_git_env,
         "own_verdict": case_own_verdict, "linked_worktree": case_linked_worktree}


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
