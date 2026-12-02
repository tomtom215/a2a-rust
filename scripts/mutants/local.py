#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""A targeted mutation run on this machine that says what it did not finish.

Broad local runs here kept ending in the same ways: the disk filled and the
mutants still building were reported unviable; two workers shared a target
directory and their mutants were reported as timeouts; a run stopped part
way and the part read as the whole (docs/handoff.md, environment facts).
This runs the pull request gate's own command on one crate and one diff, in
shards it can resume, and accounts for every mutant the diff selects:

    local.py --diff FILE --crate CRATE [--shards N] [--jobs J] [--out DIR]
             [--min-free-gb G]

1. lists the diff's mutants with the CI flags and plans them
   (scripts/mutants/incremental.py);
2. runs `cargo mutants --shard K/N --sharding round-robin` into
   DIR/shard-K, one shard at a time. A shard starts only with the disk its
   crate's workers need free where they write it: TMPDIR, where cargo-mutants
   puts each worker's build copy, needs per worker PER_WORKER_GB (~17 GB a
   server worker) or what a run here measured (DIR/measured.json, the
   larger), times --jobs, plus a margin, and at least G; DIR needs OUTPUT_GB;
   one filesystem holding both needs the sum (scripts/mutants/supervise.py,
   R-024). A refusal names the build copies a killed run left behind. A
   shard runs in its own session with its own TMPDIR; while it runs it is
   stopped, with every process it started, once either filesystem has less
   than FLOOR_GB free, and nothing it graded is kept: the full disk
   would decide the rest (until 2026-11-29 two server workers started with
   12 GB, and the disk filled again). A shard is kept, so a second
   invocation resumes, only when its `outcomes.json` grades all it selected
   and its fingerprint (the tree, untracked files, the diff, the lockfile,
   the toolchain and tools, the flags, the tests' environment) is today's: a
   changed test leaves every mutant's identity as it was;
3. accounts for every listed mutant (incremental.py account), which also
   refuses an outcome a full disk or a shared lock decided.

Refuses to start with CARGO_TARGET_DIR set and more than one job: the
workers would share a target directory; and anywhere but POSIX. The source is fingerprinted before
the listing and checked after it, after every shard and at the end; a change
at any point is INVALID and nothing is accounted. Exit 0 every mutant graded
once, none survived; 1 a mutant survived, timed out or is unaccounted for; 3
a shard was not run (not enough disk) or the source changed, the run is
incomplete; 2 usage, or a source that cannot be identified.

    local.py --self-test
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
import hashlib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(Path(__file__).resolve().parent))
sys.path.insert(0, str(ROOT / "scripts" / "lib"))
import incremental  # noqa: E402
import source_identity  # noqa: E402
import supervise  # noqa: E402

CI_FLAGS = ["--no-config", "--all-features"]
TEST_FLAGS = ["--test-tool=nextest", "--profile=mutants", "--", "--profile", "mutation", "--run-ignored", "all"]


# What one worker of a crate's mutation run takes on disk: the build copy of
# the tree and its target directory. Measured here: ~17 GB a server worker
# (docs/handoff.md, environment facts; two need ~40 GB with the margin). The
# other crates build a fraction of it. A larger use measured by a run on this
# machine (`measured.json` in the output directory) replaces the estimate.
PER_WORKER_GB = {"a2a-protocol-server": 17}
PER_WORKER_GB_DEFAULT = 4
MARGIN_GB = 6
# Below this much free, a running shard is stopped: what it would grade next
# the full disk would decide (2026-11-28 and -29: unviable, a linker killed).
FLOOR_GB = 2
# What a shard writes to the output directory: logs and the outcome files.
OUTPUT_GB = 1


def fingerprint(diff: Path, crate: str, shards: int, jobs: int) -> str:
    """The source and configuration a shard's grades are of: the tree (HEAD's,
    what is uncommitted, and every untracked file), the diff, the lockfile
    with them, the toolchain and tools, the flags, and the environment the
    tests read. A shard is kept only for the same fingerprint: a changed
    test can leave every mutant's identity as it was (2026-11-29 review).
    Raises source_identity.Unavailable when the source cannot be read."""
    h = hashlib.sha256()

    def add(*parts: object) -> None:
        for part in parts:
            data = part if isinstance(part, bytes) else str(part).encode()
            h.update(len(data).to_bytes(8, "big") + data)

    def out(*cmd: str) -> bytes:
        try:
            return subprocess.run(cmd, cwd=ROOT, capture_output=True, timeout=120).stdout
        except (OSError, subprocess.SubprocessError):
            return b"unavailable"

    # The source, by the primitive preflight's verdict uses; it raises
    # source_identity.Unavailable when git cannot read the tree.
    tree, rest = source_identity.parts(ROOT)
    add(tree, *rest)
    add(diff.read_bytes() if diff.is_file() else b"no diff", crate, shards, jobs, CI_FLAGS, TEST_FLAGS)
    add(out("rustc", "-V"), out("cargo", "mutants", "--version"), out("cargo", "nextest", "--version"))
    for var in sorted(os.environ):
        if var.startswith(("A2A_", "PG", "RUST", "CARGO_")) and var not in ("CARGO_TARGET_DIR",):
            add(var, os.environ[var])
    return h.hexdigest()


def needs_gb(crate: str, jobs: int, out: Path) -> float:
    """What a shard of `crate` at `jobs` workers needs free to start."""
    per = PER_WORKER_GB.get(crate, PER_WORKER_GB_DEFAULT)
    try:
        per = max(per, float(json.loads((out / "measured.json").read_text(encoding="utf-8")).get(crate, 0)))
    except (OSError, ValueError, AttributeError):
        pass
    return per * jobs + MARGIN_GB


def leftovers() -> list[Path]:
    """Build copies a killed run left behind: each holds what a worker took."""
    return sorted(Path(tempfile.gettempdir()).glob("cargo-mutants-*.tmp"))


def shard_done(d: Path, want: str | None = None) -> bool:
    """Whether shard directory `d` holds a run that graded all it selected,
    of the source and configuration fingerprinted `want`."""
    out = d / "mutants.out"
    if want is not None:
        try:
            if (d / "fingerprint").read_text(encoding="utf-8").strip() != want:
                return False
        except OSError:
            return False
    try:
        outcomes = json.loads((out / "outcomes.json").read_text(encoding="utf-8"))["outcomes"]
        selected = len(json.loads((out / "mutants.json").read_text(encoding="utf-8")))
    except (OSError, ValueError, KeyError):
        return False
    graded = sum(1 for o in outcomes if isinstance(o.get("scenario"), dict))
    machine = sum(1 for o in outcomes if incremental.infrastructure(out, o))
    return graded == selected and machine == 0


def run(diff: Path, crate: str, shards: int, jobs: int, out: Path, min_free: float,
        runner=subprocess.run, free=lambda p: shutil.disk_usage(p).free, fingerprint=fingerprint,
        dev=lambda p: os.stat(p).st_dev, scratch_root: Path | None = None) -> int:
    if os.name != "posix":
        print("local: refused: a shard's processes are supervised on POSIX only (scripts/mutants/supervise.py)",
              file=sys.stderr)
        return 2
    if jobs > 1 and os.environ.get("CARGO_TARGET_DIR"):
        print("local: refused: CARGO_TARGET_DIR is set and --jobs > 1; the workers would share one "
              "target directory and block on its lock", file=sys.stderr)
        return 2
    out.mkdir(parents=True, exist_ok=True)
    # The source is frozen before it is listed: every grade below is of this
    # identity or of nothing (R-009, 2026-12-02).
    try:
        want = fingerprint(diff, crate, shards, jobs)
    except source_identity.Unavailable as e:
        print(f"local: refused: the source cannot be identified ({e})", file=sys.stderr)
        return 2

    def changed() -> bool:
        try:
            return fingerprint(diff, crate, shards, jobs) != want
        except source_identity.Unavailable:
            return True

    # A shard directory of an earlier run with more shards is not this run's.
    for stale in out.glob("shard-*"):
        if stale.is_dir() and not (stale.name[6:].isdigit() and int(stale.name[6:]) < shards):
            shutil.rmtree(stale, ignore_errors=True)
    listed = runner(["cargo", "mutants", "--in-diff", str(diff), "-p", crate, *CI_FLAGS, "--list", "--json"],
                    capture_output=True, text=True)
    if listed.returncode != 0:
        print(f"local: listing failed: {listed.stderr.strip()[-400:]}", file=sys.stderr)
        return 2
    mutants = json.loads(listed.stdout) if listed.stdout.strip() else []
    _, expected = incremental.plan({crate: mutants})
    (out / "expected.json").write_text(json.dumps(expected, indent=1, sort_keys=True), encoding="utf-8")
    print(f"local: {len(mutants)} mutant(s) in the diff of {crate}, {shards} shard(s)")
    if changed():
        print("local: INVALID: the source changed while its mutants were listed; nothing is graded")
        return 3
    if not mutants:
        return 0
    skipped = []
    for k in range(shards):
        d = out / f"shard-{k}"
        if shard_done(d, want):
            print(f"local: shard {k}/{shards}: kept, already graded of this source")
            continue
        # The workers' build copies go to TMPDIR (cargo-mutants' tempdir),
        # the logs to the output directory: each filesystem is charged what
        # it holds, summed where they are one (R-024, 2026-12-02; until then
        # only the output directory was measured).
        need = max(min_free, needs_gb(crate, jobs, out))
        tmp_root = scratch_root or Path(tempfile.gettempdir())
        places = supervise.plan([(tmp_root, need), (out, OUTPUT_GB)], dev=dev)
        if lacking := supervise.short(places, free):
            stale = leftovers()
            print(f"local: shard {k}/{shards}: NOT RUN, {jobs} worker(s) of {crate}: {'; '.join(lacking)}"
                  + (f"; {len(stale)} build cop(ies) a killed run left: {', '.join(map(str, stale))}"
                     if stale else ""))
            skipped.append(k)
            continue
        before = free(tmp_root)
        shutil.rmtree(d, ignore_errors=True)
        d.mkdir(parents=True)
        cmd = ["cargo", "mutants", "--in-diff", str(diff), "-p", crate, *CI_FLAGS, "--output", str(d),
               "--shard", f"{k}/{shards}", "--sharding", "round-robin", "--jobs", str(jobs), *TEST_FLAGS]
        short_at, least = None, {}
        with open(d / "run.log", "w", encoding="utf-8") as log:
            if runner is subprocess.run:
                # Its own session, and its own TMPDIR on the same filesystem,
                # so a stop reaches every process it started and removes only
                # what it wrote.
                own = supervise.scratch()
                try:
                    proc = subprocess.Popen(cmd, stdout=log, stderr=subprocess.STDOUT, start_new_session=True,
                                            env={**os.environ, "TMPDIR": str(own)})
                    try:
                        short_at, least = supervise.watch(proc, places, free, FLOOR_GB)
                    finally:
                        if proc.poll() is None:
                            supervise.stop(proc)
                finally:
                    shutil.rmtree(own, ignore_errors=True)
            else:
                runner(cmd, stdout=log, stderr=subprocess.STDOUT)
        stopped = short_at is not None
        if least.get(places[0][0], float("inf")) != float("inf"):
            used = max(0.0, (before - least[places[0][0]]) / 2**30 / max(1, jobs))
            measured = {}
            try:
                measured = json.loads((out / "measured.json").read_text(encoding="utf-8"))
            except (OSError, ValueError):
                pass
            measured[crate] = round(max(float(measured.get(crate, 0)), used), 1)
            (out / "measured.json").write_text(json.dumps(measured, indent=1), encoding="utf-8")
        if stopped:
            print(f"local: shard {k}/{shards}: STOPPED, less than {FLOOR_GB} GB free at {short_at}: "
                  "nothing it graded is kept")
            shutil.rmtree(d / "mutants.out", ignore_errors=True)
            skipped.append(k)
            continue
        # Bound to the source it ran against. A tree that changed while it
        # ran leaves the shard unkept and the run without a verdict: until
        # 2026-12-02 this printed INCOMPLETE and then accounted the shard's
        # grades and exited 0 (R-009).
        if changed():
            print(f"local: shard {k}/{shards}: INVALID: the source changed while it ran; nothing is graded")
            return 3
        (d / "fingerprint").write_text(want + "\n", encoding="utf-8")
        print(f"local: shard {k}/{shards}: run, {'complete' if shard_done(d, want) else 'INCOMPLETE'}")
    if changed():
        print("local: INVALID: the source changed after the last shard; nothing is graded")
        return 3
    problems, tally = incremental.account(expected, out)
    for p in problems:
        print(f"local: {p}")
    print(f"local: {len(expected)} listed; graded {dict(sorted(tally.items()))}; {len(problems)} problem(s)")
    if skipped:
        print(f"local: INCOMPLETE: shard(s) {skipped} not run; run again with more disk to resume")
        return 3
    return 1 if problems else 0


def self_test() -> int:
    failures = []
    mutant = {"package": "p", "file": "f.rs", "function": {"function_name": "g"}, "genre": "FnValue",
              "replacement": "()", "name": "f.rs:1:1: replace g with ()", "span": {"start": {"line": 1, "column": 1}}}
    calls: list[list[str]] = []

    def fake(cmd, **kw):
        calls.append(cmd)
        if "--list" in cmd:
            return subprocess.CompletedProcess(cmd, 0, json.dumps([mutant]), "")
        d = Path(cmd[cmd.index("--output") + 1]) / "mutants.out"
        d.mkdir(parents=True)
        (d / "mutants.json").write_text(json.dumps([mutant]))
        (d / "outcomes.json").write_text(json.dumps({"outcomes": [
            {"scenario": "Baseline", "summary": "Success"},
            {"scenario": {"Mutant": mutant}, "summary": "CaughtMutant"}]}))
        return subprocess.CompletedProcess(cmd, 0)

    with tempfile.TemporaryDirectory() as tmp:
        out = Path(tmp) / "o"
        roomy = {"free": lambda p: 100 * 2**30, "fingerprint": lambda *a: "same"}
        if run(Path("d.diff"), "p", 1, 1, out, 0, runner=fake, **roomy) != 0:
            failures.append("a clean run did not pass")
        n = len(calls)
        if run(Path("d.diff"), "p", 1, 1, out, 0, runner=fake, **roomy) != 0 or len(calls) != n + 1:
            failures.append("a second run did not resume (it ran the shard again)")
        out2 = Path(tmp) / "o2"
        if run(Path("d.diff"), "p", 2, 1, out2, 99, runner=fake, free=lambda p: 0,
               fingerprint=lambda *a: "same") != 3:
            failures.append("a run with no disk was not INCOMPLETE")
        run_cmd = next(c for c in calls if "--shard" in c)
        for flag in ("--no-config", "--all-features", "--profile=mutants", "mutation"):
            if flag not in run_cmd:
                failures.append(f"the shard command lacks {flag}: {run_cmd}")
        os.environ["CARGO_TARGET_DIR"] = tmp
        try:
            if run(Path("d.diff"), "p", 1, 2, Path(tmp) / "o3", 0, runner=fake, **roomy) != 2:
                failures.append("a shared target directory with two jobs was not refused")
        finally:
            del os.environ["CARGO_TARGET_DIR"]
        # 2026-11-29 review, item 1: a shard is kept only for the source it
        # graded. The catching test changed: the shard runs again.
        out4 = Path(tmp) / "o4"
        run(Path("d.diff"), "p", 1, 1, out4, 0, runner=fake, free=roomy["free"], fingerprint=lambda *a: "tests-v1")
        n = len(calls)
        run(Path("d.diff"), "p", 1, 1, out4, 0, runner=fake, free=roomy["free"], fingerprint=lambda *a: "tests-v2")
        if len(calls) != n + 2:
            failures.append("a shard graded against other tests was kept")
        # Item 2: admission by crate, workers and measured use. A server
        # worker needs ~17 GB: two do not fit in 30 GB free; they do in 45.
        gb = 2**30
        out5 = Path(tmp) / "o5"
        same = {"fingerprint": lambda *a: "same"}
        if run(Path("d.diff"), "a2a-protocol-server", 1, 2, out5, 0, runner=fake, free=lambda p: 30 * gb,
               **same) != 3:
            failures.append("two server workers were admitted with 30 GB free")
        if run(Path("d.diff"), "a2a-protocol-server", 1, 2, Path(tmp) / "o6", 0, runner=fake,
               free=lambda p: 45 * gb, **same) != 0:
            failures.append("two server workers were refused with 45 GB free")
        (out5 / "measured.json").write_text(json.dumps({"a2a-protocol-server": 25}))
        if run(Path("d.diff"), "a2a-protocol-server", 1, 2, out5, 0, runner=fake, free=lambda p: 45 * gb,
               **same) != 3:
            failures.append("a measured 25 GB a worker did not raise what two need above 45 GB")
        # R-024: the output directory roomy and TMPDIR, where the workers'
        # build copies go, full on another filesystem: not run. The disk
        # filling during a shard, and a shard's processes, are
        # supervise.py's self-test.
        scratch_fs = Path(tmp) / "scratch-fs"
        scratch_fs.mkdir()
        out9 = Path(tmp) / "o9"
        split = {"free": lambda p: (1 if Path(p) == scratch_fs else 500) * gb,
                 "dev": lambda p: 2 if Path(p) == scratch_fs else 1, "scratch_root": scratch_fs}
        if run(Path("d.diff"), "a2a-protocol-server", 1, 1, out9, 0, runner=fake, **same, **split) != 3:
            failures.append("a shard was admitted on a roomy output directory while TMPDIR was full (R-024)")
        # R-009 (external review, 2026-12-02): a source that changes during
        # the run, at any point, leaves no passing verdict; the grades are of
        # a tree that is gone.
        for what, seq in (("during the listing", ["a", "b"]), ("during a shard", ["a", "a", "b"]),
                          ("after the last shard", ["a", "a", "a", "b"])):
            fps = iter(seq)
            got = run(Path("d.diff"), "p", 2, 1, Path(tmp) / f"o-{len(what)}", 0, runner=fake, free=roomy["free"],
                      fingerprint=lambda *a: next(fps, seq[-1]))
            if got != 3:
                failures.append(f"a source changed {what} exited {got}, not 3")

        def unreadable(*_a):
            raise source_identity.Unavailable("fixture")
        if run(Path("d.diff"), "p", 1, 1, Path(tmp) / "o7", 0, runner=fake, free=roomy["free"],
               fingerprint=unreadable) != 2:
            failures.append("a source that cannot be identified was run")
        # A shard directory an earlier run with more shards left is not this
        # run's evidence.
        out8 = Path(tmp) / "o8"
        run(Path("d.diff"), "p", 2, 1, out8, 0, runner=fake, **roomy)
        if run(Path("d.diff"), "p", 1, 1, out8, 0, runner=fake, **roomy) != 0 or (out8 / "shard-1").exists():
            failures.append("a stale shard directory of an earlier, wider run was kept")
    total = 15
    for f in failures:
        print(f"local self-test FAIL: {f}")
    print(f"local self-test: {total - min(total, len(failures))} of {total} passed")
    return 1 if failures else 0


def main(argv: list[str]) -> int:
    if argv == ["--self-test"]:
        return self_test()
    opts = {"--shards": "1", "--jobs": "2", "--out": "target/mutants-local", "--min-free-gb": "0"}
    it, diff, crate = iter(argv), None, None
    try:
        for a in it:
            if a == "--diff":
                diff = Path(next(it))
            elif a == "--crate":
                crate = next(it)
            elif a in opts:
                opts[a] = next(it)
            else:
                raise ValueError(a)
        if diff is None or crate is None:
            raise ValueError("--diff and --crate are required")
        return run(diff, crate, int(opts["--shards"]), int(opts["--jobs"]), Path(opts["--out"]),
                   float(opts["--min-free-gb"]))
    except (ValueError, StopIteration) as e:
        print(f"local: usage: {e}\n{__doc__}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
