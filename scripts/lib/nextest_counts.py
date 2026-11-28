#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""Whether a `cargo nextest run` ran every test its selection names.

A run that exits 0 has not run what it was asked to if it selected fewer
tests than its command does: an argument lost or turned into a filter ran
4 of 8,053 tests and exited 0 (a session's test queue, 2026-11-27). So
preflight compares the tests the run's JUnit report records with the count
`cargo nextest list` selects for the same arguments.

The report is structured evidence: the profile CI runs (`--profile ci`)
writes it (`.config/nextest.toml`, `[profile.ci.junit]`), and preflight
deletes it before each run, so a report left by an earlier run is never
counted. Until 2026-11-28 this read the summary line of the run's terminal
output, a presentation format: nextest's colouring once made every leg read
as no summary at all (1fc4c4fb).

    nextest_counts.py <list.json> <junit.xml>   exit 0 when every selected
                                                test ran and none failed, 1
                                                when not, 2 when either file
                                                cannot be read
    nextest_counts.py --self-test
"""

from __future__ import annotations

import json
import sys
import xml.etree.ElementTree as ET


def selected(listing: dict) -> int:
    """How many tests the listing's filter matches."""
    return sum(
        1
        for suite in (listing.get("rust-suites") or {}).values()
        for case in (suite.get("testcases") or {}).values()
        if (case.get("filter-match") or {}).get("status") == "matches"
    )


def recorded(report: str) -> tuple[int, int]:
    """(tests the JUnit report records as run, how many of them failed or
    errored). A `<skipped>` case did not run."""
    root = ET.fromstring(report)
    ran = failed = 0
    for case in root.iter("testcase"):
        if case.find("skipped") is not None:
            continue
        ran += 1
        if case.find("failure") is not None or case.find("error") is not None:
            failed += 1
    return ran, failed


def self_test() -> int:
    listing = {"rust-suites": {"a": {"testcases": {
        "x": {"filter-match": {"status": "matches"}},
        "y": {"filter-match": {"status": "matches"}},
        "z": {"filter-match": {"status": "mismatch", "reason": "default-filter"}},
    }}}}
    two = ('<testsuites><testsuite name="a" tests="2">'
           '<testcase name="x"/><testcase name="y"/></testsuite></testsuites>')
    failing = ('<testsuites><testsuite name="a"><testcase name="x"/>'
               '<testcase name="y"><failure message="no"/></testcase></testsuite></testsuites>')
    skipped = ('<testsuites><testsuite name="a"><testcase name="x"/>'
               '<testcase name="y"><skipped/></testcase></testsuite></testsuites>')
    cases = [
        (selected(listing) == 2, "counts the matching tests only"),
        (recorded(two) == (2, 0), "counts the cases the report records"),
        (recorded(failing) == (2, 1), "counts a failure"),
        (recorded(skipped) == (1, 0), "a skipped case did not run"),
        (recorded("<testsuites/>") == (0, 0), "an empty report is zero, not missing"),
    ]
    for ok, what in cases:
        if not ok:
            print(f"nextest_counts self-test FAILED: {what}")
            return 1
    print(f"nextest_counts self-test: {len(cases)} of {len(cases)} passed")
    return 0


def main(argv: list[str]) -> int:
    if argv[1:] == ["--self-test"]:
        return self_test()
    if len(argv) != 3:
        print(__doc__)
        return 2
    try:
        with open(argv[1], encoding="utf-8") as f:
            want = selected(json.load(f))
        with open(argv[2], encoding="utf-8") as f:
            ran, failed = recorded(f.read())
    except (OSError, ValueError, ET.ParseError) as e:
        print(f"nextest_counts: cannot read the listing or the report: {e}")
        return 2
    if ran != want or failed:
        print(f"nextest_counts: {ran} of {want} selected tests ran, {failed} failed (JUnit {argv[2]})")
        return 1
    print(f"nextest_counts: {ran} of {want} selected tests ran (JUnit)")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
