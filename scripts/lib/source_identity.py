#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""The identity of the source a check judged: one primitive for preflight's
verdict (scripts/lib/preflight_verdict.sh) and the local mutation runner's
shard fingerprint (scripts/mutants/local.py).

Until 2026-12-02 preflight hashed `git diff HEAD` and the *names* of untracked
files, so editing a new, untracked test kept the fingerprint and a run judged
one file and reported another (R-020); and a git command that failed read as
"nothing changed". Now the identity is HEAD's tree, the diff of everything
staged and unstaged against it, and, for each untracked file (`git ls-files
--others --exclude-standard`, NUL-separated), its path, its mode and its bytes
(a symlink's target, not what it points to), each part length-prefixed so no
two different sources concatenate alike. Any git command that fails raises
`Unavailable`: a source that cannot be read has no identity, and the callers
refuse rather than compare.

Ignored files (`target/`, caches, `.env`) are not part of it by design: they
are build output or secrets, not source. Environment and toolchain are the
caller's to add (local.py adds both).

    source_identity.py [ROOT]        prints `clean` when nothing is uncommitted
                                     or untracked, else the SHA-256; exit 2
                                     when the source cannot be read
    source_identity.py --self-test
"""

from __future__ import annotations

import hashlib
import os
import stat
import subprocess
import sys
import tempfile
from pathlib import Path


class Unavailable(Exception):
    """The source cannot be read, so it has no identity."""


def _git(root: Path, *args: str) -> bytes:
    env = {k: v for k, v in os.environ.items() if k not in ("GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE")}
    try:
        r = subprocess.run(["git", "-C", str(root), *args], capture_output=True, env=env, timeout=120)
    except (OSError, subprocess.SubprocessError) as e:
        raise Unavailable(f"git {args[0]}: {e}") from e
    if r.returncode != 0:
        raise Unavailable(f"git {' '.join(args)} exited {r.returncode}: "
                          f"{r.stderr.decode(errors='replace').strip()[:200]}")
    return r.stdout


def parts(root: Path) -> tuple[bytes, list[bytes]]:
    """(HEAD's tree id, the uncommitted parts): what `identity` hashes."""
    tree = _git(root, "rev-parse", "--verify", "HEAD^{tree}").strip()
    out = []
    diff = _git(root, "diff", "HEAD", "--binary", "--no-ext-diff", "--no-textconv")
    if diff:
        out += [b"diff", diff]
    for name in sorted(n for n in _git(root, "ls-files", "-z", "--others", "--exclude-standard").split(b"\0") if n):
        path = root / os.fsdecode(name)
        try:
            st = path.lstat()
            data = os.fsencode(os.readlink(path)) if stat.S_ISLNK(st.st_mode) else path.read_bytes()
        except OSError as e:
            raise Unavailable(f"untracked {os.fsdecode(name)!r}: {e}") from e
        out += [b"untracked", name, oct(stat.S_IFMT(st.st_mode) | (st.st_mode & 0o111)).encode(), data]
    return tree, out


def identity(root: Path) -> tuple[str, str]:
    """(HEAD's tree id, `clean` or the SHA-256 of the uncommitted parts)."""
    tree, rest = parts(root)
    if not rest:
        return tree.decode(), "clean"
    h = hashlib.sha256()
    for p in [tree, *rest]:
        h.update(len(p).to_bytes(8, "big") + p)
    return tree.decode(), h.hexdigest()


def verdict_cases(repo: Path, env: dict[str, str]) -> list[str]:
    """preflight's verdict (preflight_verdict.sh), begun and ended on `repo`
    with an edit between them or not: the exit status it ends with."""
    lib = Path(__file__).resolve().parent / "preflight_verdict.sh"
    out = []

    def run(between: str) -> int:
        # LOG_DIR is the run's own log directory, as preflight.sh makes one.
        # Unset, the record sealed the working directory: from the checkout,
        # the whole tree and its target/, which failed when the disk could
        # not hold a copy (static-checks invocation 073114da, 2026-12-05).
        script = ('REPO_ROOT="$1"; TIER=test; RESULTS=(); PREFLIGHT_VERDICT="$2"; LOG_DIR="$5"; source "$3"; '
                  'verdict_begin >/dev/null; eval "$4"; verdict_end 0 >/dev/null 2>&1')
        with tempfile.TemporaryDirectory() as t:
            (Path(t) / "logs").mkdir()
            return subprocess.run(["bash", "-c", script, "bash", str(repo), str(Path(t) / "v.json"), str(lib),
                                   between, str(Path(t) / "logs")], env=env, capture_output=True).returncode

    (repo / "new.rs").write_text("first\n")
    if run(":") != 0:
        out.append("an unchanged source did not pass the verdict")
    if run('printf "second\\n" > "$1/new.rs"') != 3:
        out.append("an untracked file edited during the run was not INVALID (R-020)")
    (repo / "new.rs").unlink()
    return out


def self_test() -> int:
    failures = []
    env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}

    def git(d: Path, *a: str) -> None:
        subprocess.run(["git", "-C", str(d), "-c", "user.name=F", "-c", "user.email=f@example.invalid",
                        "-c", "commit.gpgsign=false", "-c", "core.hooksPath=/dev/null", *a],
                       check=True, capture_output=True, env=env)

    with tempfile.TemporaryDirectory() as t:
        d = Path(t)
        git(d, "init", "-q")
        try:
            identity(d)
            failures.append("a repository with no commit has an identity")
        except Unavailable:
            pass
        (d / "tracked.rs").write_text("base\n")
        git(d, "add", "tracked.rs")
        git(d, "commit", "-qm", "base")
        seen = {}

        def at(label: str) -> str:
            seen[label] = identity(d)[1]
            return seen[label]

        if at("clean") != "clean":
            failures.append(f"a clean tree is {seen['clean']}")
        (d / "new.rs").write_text("first\n")
        at("untracked")
        (d / "new.rs").write_text("second, changed content\n")
        if at("untracked, edited") == seen["untracked"]:
            failures.append("an untracked file's new content kept the identity (R-020)")
        os.rename(d / "new.rs", d / "renamed.rs")
        if at("renamed") == seen["untracked, edited"]:
            failures.append("a renamed untracked file kept the identity")
        (d / "renamed.rs").chmod(0o755)
        if at("executable") == seen["renamed"]:
            failures.append("an untracked file made executable kept the identity")
        (d / "renamed.rs").unlink()
        (d / "tracked.rs").write_text("unstaged\n")
        at("unstaged")
        git(d, "add", "tracked.rs")
        if at("staged") != seen["unstaged"]:
            failures.append("the same change staged and unstaged differ")
        (d / "tracked.rs").write_text("staged, then changed\n")
        if at("staged and unstaged") == seen["staged"]:
            failures.append("an unstaged change over a staged one kept the identity")
        git(d, "checkout", "-q", "HEAD", "--", "tracked.rs")
        (d / "link").symlink_to("a")
        at("link to a")
        (d / "link").unlink()
        (d / "link").symlink_to("b")
        if at("link to b") == seen["link to a"]:
            failures.append("a symlink's new target kept the identity")
        (d / "link").unlink()
        (d / "bin").write_bytes(b"\0\1\2")
        at("binary")
        (d / "bin").write_bytes(b"\0\1\3")
        if at("binary, edited") == seen["binary"]:
            failures.append("a binary file's new bytes kept the identity")
        (d / "bin").unlink()
        (d / "a\nb").write_text("x")
        (d / "a").write_text("\nbx")
        at("newline in a name")
        (d / "a\nb").unlink()
        (d / "a").unlink()
        (d / "ab").write_text("x")
        if at("no newline") == seen["newline in a name"]:
            failures.append("two different untracked sets hash alike")
        (d / "ab").unlink()
        if at("clean again") != "clean":
            failures.append("restoring the tree did not restore `clean`")
        failures += verdict_cases(d, env)
        (d / ".git" / "HEAD").write_text("ref: refs/heads/does-not-exist\n")
        try:
            identity(d)
            failures.append("a broken HEAD has an identity")
        except Unavailable:
            pass
    for f in failures:
        print(f"source_identity self-test FAIL: {f}")
    total = 14
    print(f"source_identity self-test: {total - len(failures)} of {total} passed")
    return 1 if failures else 0


def main(argv: list[str]) -> int:
    if argv == ["--self-test"]:
        return self_test()
    if len(argv) > 1 or (argv and argv[0].startswith("-")):
        print(__doc__, file=sys.stderr)
        return 2
    try:
        print(identity(Path(argv[0]) if argv else Path.cwd())[1])
    except Unavailable as e:
        print(f"source_identity: {e}", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
