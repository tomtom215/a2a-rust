#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""Whether a `cargo nextest run` ran every test its selection names.

A run that exits 0 has not run what it was asked to if it selected fewer
tests than its command does: an argument lost or turned into a filter ran
4 of 8,053 tests and exited 0 (a session's test queue, 2026-11-27). So
preflight compares the count the run's summary reports with the count
`cargo nextest list` selects for the same arguments.

    nextest_counts.py <list.json> <run.log>   exit 0 when they agree, 1 when
                                              not, 2 when either cannot be read
    nextest_counts.py --self-test
"""

from __future__ import annotations

import json
import re
import sys

SUMMARY = re.compile(r"Summary \[[^\]]*\]\s+(\d+) tests? run")
# nextest colours its output when it can: the codes sit inside the summary
# line ("\x1b[32;1m     Summary\x1b[0m [ 1.0s] \x1b[1m8068\x1b[0m tests run").
ANSI = re.compile(r"\x1b\[[0-9;]*[A-Za-z]")


def selected(listing: dict) -> int:
    """How many tests the listing's filter matches."""
    return sum(
        1
        for suite in (listing.get("rust-suites") or {}).values()
        for case in (suite.get("testcases") or {}).values()
        if (case.get("filter-match") or {}).get("status") == "matches"
    )


def executed(log: str) -> int | None:
    """How many tests the run's last summary line says ran."""
    found = SUMMARY.findall(ANSI.sub("", log))
    return int(found[-1]) if found else None


def self_test() -> int:
    listing = {"rust-suites": {"a": {"testcases": {
        "x": {"filter-match": {"status": "matches"}},
        "y": {"filter-match": {"status": "matches"}},
        "z": {"filter-match": {"status": "mismatch", "reason": "default-filter"}},
    }}}}
    cases = [
        (selected(listing) == 2, "counts the matching tests only"),
        (executed("Summary [ 1.0s] 2 tests run: 2 passed, 1 skipped") == 2, "reads the summary"),
        (executed("Summary [ 0.1s] 1 test run: 1 passed") == 1, "reads a single test"),
        (executed("no summary here") is None, "no summary is unknown, not zero"),
        # A summary as nextest wrote it to a preflight log on 2026-11-28,
        # which the first version of this read as no summary at all.
        (executed("\x1b[32;1m     Summary\x1b[0m [ 200.087s] \x1b[1m8068\x1b[0m tests run: "
                  "\x1b[1m8068\x1b[0m \x1b[32;1mpassed\x1b[0m") == 8068, "reads a coloured summary"),
    ]
    failed = [why for ok, why in cases if not ok]
    for why in failed:
        print(f"nextest_counts self-test FAIL: {why}")
    print(f"nextest_counts self-test: {len(cases) - len(failed)} of {len(cases)} passed")
    return 1 if failed else 0


def main(argv: list[str]) -> int:
    if argv[1:] == ["--self-test"]:
        return self_test()
    if len(argv) != 3:
        print(__doc__, file=sys.stderr)
        return 2
    try:
        with open(argv[1], encoding="utf-8") as f:
            want = selected(json.load(f))
        with open(argv[2], encoding="utf-8", errors="replace") as f:
            got = executed(f.read())
    except (OSError, ValueError) as e:
        print(f"nextest_counts: cannot read: {e}")
        return 2
    if got is None:
        print("nextest_counts: the run printed no summary")
        return 2
    if got != want:
        print(f"nextest_counts: INCOMPLETE: {got} tests ran, {want} selected")
        return 1
    print(f"nextest_counts: {got} of {want} selected tests ran")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
