#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""Disk admission and process supervision for scripts/mutants/local.py (R-024).

Where a mutation shard writes. cargo-mutants 27.1.0 copies the tree once per
worker into `tempfile::Builder::new().prefix(..).suffix(".tmp").tempdir()`
(src/copy_tree.rs), which is `std::env::temp_dir()`: TMPDIR, else /tmp. Each
copy builds into its own `target/` inside it. That is where a worker's ~17 GB
goes, not the output directory, which holds logs. Until 2026-12-02 local.py
admitted and watched a shard by the output directory's free space alone, so
a roomy output disk let a shard start, and keep running, on a full /tmp. Now
each place is charged what it holds, summed when two share a filesystem, and
each is watched.

Who stops what. cargo-mutants starts each cargo it runs in a process group of
its own (`command.process_group(0)`, src/process/unix.rs), so signalling
cargo-mutants' group does not reach the builds. It handles SIGINT (ctrlc,
src/interrupt.rs) by terminating its children's groups and returning, which
drops its temporary trees. So a shard is stopped by SIGINT to its own
session first. After `grace` seconds, every process descended from it is
sent SIGKILL. That set is read from the process table before any signal, so a
process reparented when its parent died is still in it. The shard is then
reaped, and the shard's own TMPDIR (`scratch`) removed: no other directory
is deleted. POSIX only; local.py refuses elsewhere.

    supervise.py --self-test
"""

from __future__ import annotations

import os
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path

GB = 2**30


def scratch() -> Path:
    """A temporary directory this shard owns, on the filesystem TMPDIR names
    (the user's layout kept), to be its cargo-mutants' TMPDIR."""
    return Path(tempfile.mkdtemp(prefix="a2a-mutants-", dir=tempfile.gettempdir()))


def plan(needs: list[tuple[Path, float]], dev=lambda p: os.stat(p).st_dev) -> list[tuple[Path, float]]:
    """`(path, GB)` needs grouped by filesystem: one entry per device, at the
    first path named on it, with the needs on it summed."""
    by_dev: dict[int, tuple[Path, float]] = {}
    for path, gb in needs:
        d = dev(path)
        first, total = by_dev.get(d, (path, 0.0))
        by_dev[d] = (first, total + gb)
    return list(by_dev.values())


def short(places: list[tuple[Path, float]], free) -> list[str]:
    """Each filesystem with less free than it needs, said."""
    return [f"{free(p) / GB:.1f} GB free at {p}, which needs {gb:.0f} GB"
            for p, gb in places if free(p) < gb * GB]


def ps_table() -> dict[int, int]:
    """pid -> parent pid, for every process (`ps -A -o pid=,ppid=`, POSIX)."""
    out = subprocess.run(["ps", "-A", "-o", "pid=,ppid="], capture_output=True, text=True, check=True).stdout
    table = {}
    for line in out.splitlines():
        fields = line.split()
        if len(fields) == 2 and fields[0].isdigit() and fields[1].isdigit():
            table[int(fields[0])] = int(fields[1])
    return table


def descendants(pid: int, table: dict[int, int]) -> list[int]:
    kids: dict[int, list[int]] = {}
    for p, pp in table.items():
        kids.setdefault(pp, []).append(p)
    found, queue = [], [pid]
    while queue:
        for k in kids.get(queue.pop(), []):
            if k not in found and k != pid:
                found.append(k)
                queue.append(k)
    return found


def alive(pid: int) -> bool:
    """Running, as opposed to gone or a zombie awaiting its reaper."""
    try:
        state = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()[0]
        return state != "Z"
    except FileNotFoundError:
        return False
    except OSError:
        pass
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    out = subprocess.run(["ps", "-o", "stat=", "-p", str(pid)], capture_output=True, text=True).stdout.strip()
    return bool(out) and not out.startswith("Z")


def stop(proc, grace: float = 60.0, table=ps_table) -> list[int]:
    """Stops `proc` (started with start_new_session=True) and everything it
    started; reaps it. Returns the pids still running after SIGKILL (none
    expected)."""
    tree = descendants(proc.pid, table())
    try:
        os.killpg(proc.pid, signal.SIGINT)
    except ProcessLookupError:
        pass
    try:
        proc.wait(timeout=grace)
    except subprocess.TimeoutExpired:
        pass
    tree += [p for p in descendants(proc.pid, table()) if p not in tree]
    for pid in [proc.pid, *tree]:
        try:
            os.kill(pid, signal.SIGKILL)
        except (ProcessLookupError, PermissionError):
            pass
    proc.wait()
    deadline = time.monotonic() + 10
    while time.monotonic() < deadline and any(alive(p) for p in tree):
        time.sleep(0.1)
    return [p for p in tree if alive(p)]


def watch(proc, places: list[tuple[Path, float]], free, floor_gb: float, interval: float = 5.0,
          grace: float = 60.0, stopper=None) -> tuple[str | None, dict[Path, float]]:
    """Waits for `proc`; stops it (`stop`) once a watched filesystem has less
    than `floor_gb` free. Returns (the place that ran short, or None; the
    least free seen at each place, in bytes)."""
    least = {p: float("inf") for p, _ in places}
    while proc.poll() is None:
        for p, _ in places:
            now = free(p)
            least[p] = min(least[p], now)
            if now < floor_gb * GB:
                (stopper or stop)(proc, grace)
                return str(p), least
        time.sleep(interval)
    return None, least


def self_test() -> int:
    failures = []
    a, b, c = Path("/out"), Path("/tmp/x"), Path("/cache")
    devs = {a: 1, b: 2, c: 1}
    if plan([(a, 1), (b, 40), (c, 2)], dev=devs.__getitem__) != [(a, 3), (b, 40)]:
        failures.append(f"needs were not grouped by filesystem: {plan([(a, 1), (b, 40), (c, 2)], devs.__getitem__)}")
    if plan([(a, 1), (b, 40)], dev=lambda p: 7) != [(a, 41)]:
        failures.append("needs on one filesystem were not summed")
    # R-024: the output roomy, the worker scratch full: refused.
    roomy_out = {a: 500 * GB, b: 3 * GB}.__getitem__
    if len(short(plan([(a, 1), (b, 40)], dev=devs.__getitem__), roomy_out)) != 1:
        failures.append("a full worker scratch beside a roomy output was admitted")
    # And watched: the scratch filling while the output stays roomy stops it.
    class Proc:
        pid = 0
        def poll(self):
            return None
    stopped = []
    where, _ = watch(Proc(), [(a, 1), (b, 40)], {a: 500 * GB, b: 1 * GB}.__getitem__, floor_gb=2, interval=0,
                     stopper=lambda proc, grace: stopped.append(proc))
    if where != str(b) or not stopped:
        failures.append(f"a scratch falling below the floor did not stop the shard (stopped at {where})")
    # A child and a grandchild, the grandchild in a process group of its own
    # (as cargo-mutants starts cargo): both gone, and the shard reaped.
    with tempfile.TemporaryDirectory() as t:
        pids = Path(t) / "pids"
        script = (f'trap "" INT; setsid sleep 300 & echo $! >> {pids}; '
                  f'bash -c "trap \\"\\" INT; sleep 300 & echo \\$! >> {pids}; wait" & echo $! >> {pids}; wait')
        proc = subprocess.Popen(["bash", "-c", script], start_new_session=True)
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline and (not pids.exists() or len(pids.read_text().split()) < 3):
            time.sleep(0.05)
        started = [int(x) for x in pids.read_text().split()] if pids.exists() else []
        left = stop(proc, grace=1.0)
        running = [p for p in started if alive(p)]
        if len(started) != 3:
            failures.append(f"the fixture started {len(started)} of 3 processes")
        if left or running or proc.returncode is None:
            failures.append(f"after stop: {running or left} still running, returncode {proc.returncode}")
    if os.path.commonpath([scratch_dir := scratch(), tempfile.gettempdir()]) != tempfile.gettempdir():
        failures.append(f"a shard's scratch {scratch_dir} is not under TMPDIR")
    shutil.rmtree(scratch_dir, ignore_errors=True)
    total = 6
    for f in failures:
        print(f"supervise self-test FAIL: {f}")
    print(f"supervise self-test: {total - len(failures)} of {total} passed")
    return 1 if failures else 0


if __name__ == "__main__":
    if sys.argv[1:] != ["--self-test"]:
        print(__doc__, file=sys.stderr)
        sys.exit(2)
    sys.exit(self_test())
