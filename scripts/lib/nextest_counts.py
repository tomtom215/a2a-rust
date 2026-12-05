#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""Whether a `cargo nextest run` ran every test its selection names.

A run that exits 0 has not run what it was asked to if it selected fewer
tests than its command does: an argument lost or turned into a filter ran
4 of 8,053 tests and exited 0 (a session's test queue, 2026-11-27). So
preflight compares the tests the run's JUnit report records with the tests
`cargo nextest list` selects for the same arguments: by identity
(`binary-id::test`), each once, not only by count, which matches when other
tests ran or one was recorded twice (2026-11-29 review).

The report is structured evidence: the profile CI runs (`--profile ci`)
writes it (`.config/nextest.toml`, `[profile.ci.junit]`), and preflight
deletes it before each run, so a report left by an earlier run is never
counted. Until 2026-11-28 this read the summary line of the run's terminal
output, a presentation format: nextest's colouring once made every leg read
as no summary at all (1fc4c4fb).

    nextest_counts.py <list.json> <junit.xml>   exit 0 when the listing
                                                selects at least one test and
                                                every selected test ran, once,
                                                and none failed; 1 when not; 2
                                                when either file cannot be read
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


def selected_ids(listing: dict) -> set[str]:
    """`binary-id::test` of every test the listing's filter matches."""
    return {
        f"{binary}::{name}"
        for binary, suite in (listing.get("rust-suites") or {}).items()
        for name, case in (suite.get("testcases") or {}).items()
        if (case.get("filter-match") or {}).get("status") == "matches"
    }


def recorded_ids(report: str) -> list[str]:
    """`binary-id::test` of every case the JUnit report records as run, once
    per time it is recorded (nextest names a suite by its binary id)."""
    root = ET.fromstring(report)
    return [f"{suite.get('name')}::{case.get('name')}"
            for suite in root.iter("testsuite")
            for case in suite.iter("testcase") if case.find("skipped") is None]


def identity_problems(want: set[str], ran: list[str], limit: int = 5) -> list[str]:
    """What differs between the tests selected and the tests the report
    records: a count can match while the tests do not (2026-11-29 review)."""
    seen: dict[str, int] = {}
    for test in ran:
        seen[test] = seen.get(test, 0) + 1
    out = []
    twice = sorted(t for t, n in seen.items() if n > 1)
    if twice:
        out.append(f"{len(twice)} test(s) recorded more than once, e.g. "
                   + ", ".join(f"recorded {seen[t]} times: {t}" for t in twice[:limit]))
    missing, extra = sorted(want - seen.keys()), sorted(seen.keys() - want)
    if missing:
        out.append(f"{len(missing)} selected test(s) did not run: " + ", ".join(missing[:limit]))
    if extra:
        out.append(f"{len(extra)} test(s) ran that were not selected: " + ", ".join(extra[:limit]))
    return out


def verify(listing: dict, report: str) -> list[str]:
    """Every reason the run whose JUnit `report` this is did not run exactly
    the tests `listing` selects, none failed; empty when it did. The one
    validator for preflight (`main`) and for ci.yml's legs
    (`scripts/ci/check_leg_reports.py`).

    A listing that selects nothing is a problem, not a vacuous pass: until
    2026-12-02 an empty listing and an empty report read "0 of 0 selected
    tests ran" and passed here while the hosted checker refused them (R-021).
    Raises ValueError or ET.ParseError when either cannot be read."""
    ids = selected_ids(listing)
    ran, failed = recorded(report)
    out = [] if ids else ["its command selects no tests"]
    if failed:
        out.append(f"{failed} test(s) failed")
    if ran != len(ids):
        out.append(f"the report records {ran} test(s) run of {len(ids)} selected")
    return out + identity_problems(ids, recorded_ids(report))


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
        (selected_ids(listing) == {"a::x", "a::y"}, "names the matching tests"),
        (not identity_problems(selected_ids(listing), recorded_ids(two)), "the same tests"),
        (any("did not run: a::y" in p for p in identity_problems(
            selected_ids(listing), recorded_ids(two.replace('name="y"', 'name="z"')))), "others, as many"),
        (any("recorded 2 times: a::x" in p for p in identity_problems(
            selected_ids(listing), recorded_ids(two.replace('name="y"', 'name="x"')))), "one twice"),
        # R-021 (external review, 2026-12-02): an empty listing and an empty
        # report are not a run of every selected test.
        (any("selects no tests" in p for p in verify({"rust-suites": {}}, "<testsuites/>")),
         "an empty selection is refused"),
        (any("selects no tests" in p for p in verify({}, "<testsuites/>")), "a listing without suites is refused"),
        (not verify(listing, two), "a complete run passes"),
        (any("1 test(s) failed" in p for p in verify(listing, failing)), "a failure is a problem"),
        (any("records 1 test(s) run of 2" in p for p in verify(listing, skipped)), "a partial run is a problem"),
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
            listing = json.load(f)
        with open(argv[2], encoding="utf-8") as f:
            report = f.read()
        if not isinstance(listing, dict):
            raise ValueError("the listing is not a JSON object")
        found = verify(listing, report)
        ran, want = recorded(report)[0], len(selected_ids(listing))
    except (OSError, ValueError, ET.ParseError) as e:
        print(f"nextest_counts: cannot read the listing or the report: {e}")
        return 2
    for problem in found:
        print(f"nextest_counts: {problem}")
    if found:
        print(f"nextest_counts: INCOMPLETE, {ran} of {want} selected tests ran (JUnit {argv[2]})")
        return 1
    print(f"nextest_counts: {ran} of {want} selected tests ran (JUnit)")
    return 0

if __name__ == "__main__":
    sys.exit(main(sys.argv))
