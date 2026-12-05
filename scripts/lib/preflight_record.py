#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""Each preflight run's own sealed record: verdict and evidence, kept once.

`target/preflight/verdict.json` is the latest run's verdict, deleted when any
run starts. On 2026-12-03 the default tier's PASS (invocation 1e55f95d, at
6f05ac81) was lost that way: the pre-push hook's quick tier, run at the next
push, deleted and replaced it, and its gate logs were left in a mktemp
directory nothing keeps. So every run also seals a record of its own:

    <runs>/<invocation>/verdict.json   the verdict, naming the evidence digest
    <runs>/<invocation>/evidence/      a copy of the run's logs and leg evidence
    <runs>/<invocation>/SHA256SUMS     one line per evidence file

`claim RUNS INVOCATION` creates the directory, and refuses one that exists: two
runs cannot share a record, and a run cannot write into another's. `seal` copies
the evidence in, writes SHA256SUMS and the verdict (exclusive creates, never a
replace) and removes write permission. `check RUNS/INVOCATION` re-reads a record
and fails on a verdict that names another invocation, an evidence file missing,
added or changed, or a digest that does not match.

Usage: preflight_record.py claim RUNS INVOCATION
       preflight_record.py seal RUN_DIR LOG_DIR VERDICT_JSON
       preflight_record.py check RUN_DIR
       preflight_record.py --self-test
"""

from __future__ import annotations

import hashlib
import json
import os
import pathlib
import shutil
import stat
import sys


def claim(runs: pathlib.Path, invocation: str) -> pathlib.Path:
    """The new run's record directory; raises FileExistsError if it exists."""
    if not invocation or "/" in invocation or invocation in (".", ".."):
        raise ValueError(f"not an invocation id: {invocation!r}")
    runs.mkdir(parents=True, exist_ok=True)
    run = runs / invocation
    run.mkdir()  # not exist_ok: the claim is the exclusive create
    return run


def _digest(path: pathlib.Path) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def _files(root: pathlib.Path) -> list[str]:
    return sorted(
        p.relative_to(root).as_posix()
        for p in root.rglob("*")
        if p.is_file() or p.is_symlink()
    )


def _sums(evidence: pathlib.Path) -> str:
    return "".join(f"{_digest(evidence / rel)}  {rel}\n" for rel in _files(evidence))


def _write_new(path: pathlib.Path, text: str) -> None:
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(fd, "w", encoding="utf-8") as f:
        f.write(text)


def seal(run: pathlib.Path, log_dir: pathlib.Path, verdict: dict) -> dict:
    """Seals `run` with `log_dir`'s files and `verdict`; returns the verdict
    as written (with its evidence digest)."""
    if verdict.get("invocation") != run.name:
        raise ValueError(f"verdict names {verdict.get('invocation')!r}, record is {run.name!r}")
    evidence = run / "evidence"
    if evidence.exists() or (run / "verdict.json").exists():
        raise FileExistsError(f"{run} is already sealed")
    # Symlinks are copied as files: the record keeps what they named then.
    shutil.copytree(log_dir, evidence, symlinks=False)
    sums = _sums(evidence)
    _write_new(run / "SHA256SUMS", sums)
    doc = dict(verdict)
    doc["record"] = {
        "evidence_files": len(sums.splitlines()),
        "evidence_sha256": hashlib.sha256(sums.encode()).hexdigest(),
    }
    _write_new(run / "verdict.json", json.dumps(doc, indent=1) + "\n")
    for p in [run, *run.rglob("*")]:
        mode = p.stat().st_mode
        p.chmod(mode & ~(stat.S_IWUSR | stat.S_IWGRP | stat.S_IWOTH))
    return doc


def check(run: pathlib.Path) -> list[str]:
    """What is wrong with a sealed record; empty when it is intact."""
    errors = []
    try:
        doc = json.loads((run / "verdict.json").read_text(encoding="utf-8"))
        sums = (run / "SHA256SUMS").read_text(encoding="utf-8")
    except (OSError, ValueError) as e:
        return [f"{run}: unreadable record: {e}"]
    if doc.get("invocation") != run.name:
        errors.append(f"{run}: verdict names invocation {doc.get('invocation')!r}")
    record = doc.get("record") or {}
    if record.get("evidence_sha256") != hashlib.sha256(sums.encode()).hexdigest():
        errors.append(f"{run}: SHA256SUMS does not match the verdict's digest")
    if record.get("evidence_files") != len(sums.splitlines()):
        errors.append(f"{run}: the verdict counts {record.get('evidence_files')} evidence files, SHA256SUMS lists {len(sums.splitlines())}")
    listed = {}
    for line in sums.splitlines():
        digest, _, rel = line.partition("  ")
        listed[rel] = digest
    evidence = run / "evidence"
    present = set(_files(evidence)) if evidence.is_dir() else set()
    for rel in sorted(present - listed.keys()):
        errors.append(f"{run}: evidence/{rel} is not in SHA256SUMS")
    for rel in sorted(listed.keys() - present):
        errors.append(f"{run}: evidence/{rel} is missing")
    for rel in sorted(present & listed.keys()):
        if _digest(evidence / rel) != listed[rel]:
            errors.append(f"{run}: evidence/{rel} changed")
    return errors


def self_test() -> int:
    import tempfile
    import threading

    failures = 0

    def expect(cond: bool, what: str) -> None:
        nonlocal failures
        if not cond:
            failures += 1
            print(f"FAIL: {what}")

    def verdict(inv: str, tier: str) -> dict:
        return {"invocation": inv, "tier": tier, "verdict": "PASS", "exit": 0}

    with tempfile.TemporaryDirectory() as t:
        tmp = pathlib.Path(t)
        runs = tmp / "runs"

        def logs(name: str, text: str) -> pathlib.Path:
            d = tmp / f"logs-{name}"
            (d / "gate-0.log.legs" / "a2a-legs" / "leg").mkdir(parents=True)
            (d / "gate-0.log").write_text(text)
            (d / "gate-0.log.legs" / "a2a-legs" / "leg" / "junit.xml").write_text(f"<x>{text}</x>")
            return d

        # A default run and a quick run, sealed at once from two threads: each
        # record is its own, intact.
        default_logs, quick_logs = logs("default", "default"), logs("quick", "quick")
        a, b = claim(runs, "inv-default"), claim(runs, "inv-quick")
        threads = [
            threading.Thread(target=seal, args=(a, default_logs, verdict("inv-default", "default"))),
            threading.Thread(target=seal, args=(b, quick_logs, verdict("inv-quick", "quick"))),
        ]
        for th in threads:
            th.start()
        for th in threads:
            th.join()
        expect(check(a) == [] and check(b) == [], f"concurrent seals intact: {check(a)} {check(b)}")
        expect(json.loads((a / "verdict.json").read_text())["tier"] == "default", "default record kept its tier")
        expect((a / "evidence" / "gate-0.log").read_text() == "default", "default record kept its own log")

        # A later run cannot claim, or seal into, an existing record.
        try:
            claim(runs, "inv-default")
            expect(False, "a second claim of one invocation was allowed")
        except FileExistsError:
            pass
        try:
            seal(a, quick_logs, verdict("inv-default", "quick"))
            expect(False, "a sealed record was sealed again")
        except (FileExistsError, PermissionError):
            pass
        # A verdict naming another invocation cannot be sealed into this one.
        c = claim(runs, "inv-c")
        try:
            seal(c, quick_logs, verdict("inv-default", "quick"))
            expect(False, "a record was sealed with another invocation's verdict")
        except ValueError:
            pass
        for bad in ("", "../x", ".."):
            try:
                claim(runs, bad)
                expect(False, f"claimed invocation {bad!r}")
            except ValueError:
                pass
        expect(check(a) == [], "the refused attempts left the record intact")

        # The source logs going away (a mktemp directory cleaned) leaves the record.
        shutil.rmtree(default_logs)
        expect(check(a) == [], "the record survives its source logs")

        # Tampering is found: changed, added and removed evidence, and a verdict
        # that names another invocation.
        def tampered(mutate, what: str) -> None:
            copy = tmp / "copies" / "inv-default"
            if copy.exists():
                for p in [copy, *copy.rglob("*")]:
                    p.chmod(p.stat().st_mode | stat.S_IWUSR)
                shutil.rmtree(copy)
            shutil.copytree(a, copy)
            for p in [copy, *copy.rglob("*")]:
                p.chmod(p.stat().st_mode | stat.S_IWUSR)
            mutate(copy)
            expect(check(copy) != [], f"{what} was not found")

        tampered(lambda r: (r / "evidence" / "gate-0.log").write_text("PASS"), "a changed log")
        tampered(lambda r: (r / "evidence" / "extra.log").write_text("x"), "an added file")
        tampered(lambda r: (r / "evidence" / "gate-0.log").unlink(), "a removed log")
        tampered(lambda r: (r / "verdict.json").write_text(json.dumps(verdict("inv-quick", "default"))), "a verdict naming another run")
        tampered(lambda r: (r / "verdict.json").unlink(), "a missing verdict")
        tampered(lambda r: (r / "SHA256SUMS").write_text(""), "an emptied SHA256SUMS")

    print(f"preflight_record self-test: {'ok' if failures == 0 else f'{failures} failure(s)'}")
    return 1 if failures else 0


def main(argv: list[str]) -> int:
    if argv[1:] == ["--self-test"]:
        return self_test()
    if len(argv) == 4 and argv[1] == "claim":
        try:
            print(claim(pathlib.Path(argv[2]), argv[3]))
        except (FileExistsError, ValueError) as e:
            print(f"preflight_record: refused: {e}", file=sys.stderr)
            return 2
        return 0
    if len(argv) == 5 and argv[1] == "seal":
        doc = json.loads(pathlib.Path(argv[4]).read_text(encoding="utf-8"))
        seal(pathlib.Path(argv[2]), pathlib.Path(argv[3]), doc)
        return 0
    if len(argv) == 3 and argv[1] == "check":
        errors = check(pathlib.Path(argv[2]))
        for e in errors:
            print(e)
        return 1 if errors else 0
    print(__doc__.split("Usage:")[1], file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv))
