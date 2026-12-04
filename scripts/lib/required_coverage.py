#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""Which tests must run, said once, independently of what any run selected
(R-016).

`check_leg_reports.py` compares each leg's JUnit report with that leg's own
`cargo nextest list`, both from the leg's command: a test that command stops
selecting leaves both, and the leg still passes. The register already says
which tests must run: each `fixed` row's `closed_by.test`, the regression
test of its fix (`check_backlog.py` holds that it exists and is not ignored
without a `needs ...` reason). This module turns that into checks that do not
read any leg's selection:

  * `missing` (run by `check_leg_reports.py` over the legs' reports): every
    closing test that needs no outside service passed in some leg on this
    platform;
  * `service_problems` (run by `check_backlog.py`, no build needed): every
    closing test that needs PostgreSQL is in a module or target
    `run_postgres_suites.py` runs, where each listed test must pass (R-033),
    and every one that needs another service is run by exact name in a
    workflow step;
  * `exclusion_problems` (also by `check_backlog.py`): every test the
    mutation profile in `.config/nextest.toml` leaves out is accounted for
    in `EXCLUDED`, as run by a named workflow job (and that job names it) or
    as a non-gate with its reason, and nothing accounted for is stale.

Standard library only: `check_leg_reports.py` runs on every runner.
"""

from __future__ import annotations

import json
import re
import sys
import xml.etree.ElementTree as ET
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import test_identity  # noqa: E402

ROOT = Path(__file__).resolve().parents[2]
REGISTER = Path("docs/backlog/register.json")
NEXTEST = Path(".config/nextest.toml")
WORKFLOWS = Path(".github/workflows")
NEEDS = re.compile(r'#\[ignore\s*=\s*"needs ([^"]*)"')

# Each test the mutation profile leaves out, and where it is accounted for:
# ("job", workflow file, job id) when a job runs it, which `exclusion_problems`
# checks the job's text names; ("non-gate", reason) when it is a measurement
# or needs what no runner has. The reasons are `.config/nextest.toml`'s own.
# X2-25 (maintainer, 2026-11-28) admitted the live-peer exclusion only if the
# test runs with its peer elsewhere, accounted for: this entry is that account.
# X4-16 (owner, 2026-12-03) approved the non-gate entries below as non-gates.
# A job entry names where the test runs; that the job ran it, at which head
# and with which peer or database, is checked separately, from the job's own
# record, by scripts/check_obligations.py (a job's text is not that evidence).
EXCLUDED: dict[str, tuple[str, ...]] = {
    "binary(soak)": ("job", "soak.yml", "soak"),
    "binary(soak_multi_replica)": ("job", "soak.yml", "soak"),
    "binary(swarm_scale)": ("non-gate", "a load experiment that prints tables; no bound a shared runner holds"),
    "binary(readiness_bar)": ("non-gate", "a measurement of the readiness bar, not a check"),
    "binary(tool_loop_strict_live)": ("non-gate", "needs a live model"),
    "binary(terminal_truth_live)": ("non-gate", "needs a live model"),
    "binary(tool_loop_journal_live)": ("non-gate", "needs a live model"),
    "binary(tool_loop_review_live)": ("non-gate", "needs a live model"),
    "binary(tool_loop_audit_live)": ("non-gate", "needs a live model"),
    "test(=audit::privacy::tests::cost::what_protection_costs_an_append)":
        ("non-gate", "a cost measurement with no assertion"),
    "test(=third_party_peer::an_a2a_error_from_a_third_party_peer_after_it_stored_the_task_keeps_the_grant)":
        ("job", "tck.yml", "third-party-peer"),
}


def attributes(lines: list[str], name: str) -> list[str] | None:
    """The attribute and comment lines directly above `fn name`, or None."""
    for i, line in enumerate(lines):
        if re.search(rf"\bfn {re.escape(name)}\b", line):
            j, out = i - 1, []
            while j >= 0 and lines[j].strip().startswith(("#[", "//")):
                out.append(lines[j].strip())
                j -= 1
            return out
    return None


def closing_tests(root: Path, rows: list[dict] | None = None) -> list[dict]:
    """Every `fixed` row's closing test: id, path, name (as the register
    writes it), `needs` (the service an ignore names, or None), and its
    identity (`test_identity.identity`): `binary` (nextest's binary id),
    `test` (its full path in that binary) and `platforms` (the runner systems
    every `cfg` above it may hold on); or `error`, why it has none."""
    if rows is None:
        rows = json.loads((root / REGISTER).read_text(encoding="utf-8"))
    out = []
    for row in rows:
        test = (row.get("closed_by") or {}).get("test")
        if row.get("status") != "fixed" or not test:
            continue
        full = root / test["path"]
        lines = full.read_text(encoding="utf-8").splitlines() if full.is_file() else []
        attrs = attributes(lines, test["name"].split("::")[-1]) or []
        needs = next((m.group(1) for a in attrs if (m := NEEDS.search(a))), None)
        entry = {"id": row["id"], "path": test["path"], "name": test["name"], "needs": needs}
        found = test_identity.identity(root, test["path"], test["name"])
        if isinstance(found, str):
            entry["error"] = found
        else:
            entry.update(found)
        out.append(entry)
    return out


def passed(directory: Path) -> set[tuple[str, str]]:
    """(binary id, test path) of every case some leg's JUnit report records
    as passed. nextest names a suite by its binary id (`package`,
    `package::target`, `package::bin/name`) and a case by its full path."""
    out = set()
    for report in sorted(directory.glob("*/junit.xml")) if directory.is_dir() else []:
        try:
            root = ET.fromstring(report.read_text(encoding="utf-8"))
        except (OSError, ET.ParseError):
            continue
        for suite in root.iter("testsuite"):
            binary = suite.get("name") or ""
            for case in suite.iter("testcase"):
                if any(case.find(k) is not None for k in ("skipped", "failure", "error")):
                    continue
                out.add((binary, case.get("name") or ""))
    return out


def missing(required: list[dict], ran: set[tuple[str, str]], os_name: str) -> list[str]:
    """Each closing test that needs no service, runs on `os_name`, and
    passed in no leg here, by its binary and its full path (FUP-06); and
    each that cannot be identified."""
    out = []
    for t in required:
        if t.get("error"):
            out.append(f"{t['id']}: its closing test cannot be identified: {t['error']} (register, FUP-06)")
            continue
        if t["needs"] or os_name not in t["platforms"]:
            continue
        if (t["binary"], t["test"]) not in ran:
            out.append(f"{t['id']}: its closing test {t['binary']} {t['test']} ({t['path']}) "
                       f"passed in no leg on {os_name} (register, R-016)")
    return out


def job_text(workflow: str, job: str) -> str | None:
    """The text of job `job` in a workflow's text, or None."""
    m = re.search(r"^jobs:\s*$", workflow, re.M)
    if not m:
        return None
    body = workflow[m.end():]
    start = re.search(rf"^  {re.escape(job)}:\s*$", body, re.M)
    if not start:
        return None
    end = re.search(r"^  [A-Za-z0-9_-]+:\s*$", body[start.end():], re.M)
    return body[start.end(): start.end() + end.start()] if end else body[start.end():]


def names_test(text: str, name: str) -> bool:
    return re.search(rf"test\(=(?:[\w:]*::)?{re.escape(name)}\)", text) is not None


def service_problems(root: Path, required: list[dict], workflows: dict[str, str]) -> list[str]:
    """Each closing test that needs a service and is run nowhere that holds it."""
    out = []
    pg = None
    for t in required:
        if not t["needs"]:
            continue
        if "PostgreSQL" in t["needs"]:
            if pg is None:
                pg = postgres_units(root)
            if not (pg & units_of(root, t["path"])):
                out.append(f"{t['id']}: its closing test {t['name']} needs PostgreSQL, and "
                           f"run_postgres_suites.py runs no target or module that holds {t['path']}")
        elif not any(names_test(text, t["name"]) for text in workflows.values()):
            out.append(f"{t['id']}: its closing test {t['name']} needs {t['needs']}, and no workflow "
                       f"step runs it by name (test(=...{t['name']}))")
    return out


def postgres_units(root: Path) -> set[str]:
    """`test:target` and `lib:module` units the PostgreSQL runner runs, itself
    or by a step `NAMED_ELSEWHERE` names; never a `NOT_IN_CI` one."""
    sys.path.insert(0, str(root / "scripts"))
    import run_postgres_suites as rps  # noqa: PLC0415

    units = {f"test:{t}" for t in rps.test_targets()} | {f"lib:{m}" for m in rps.lib_modules()}
    return (units | set(rps.NAMED_ELSEWHERE)) - set(rps.NOT_IN_CI)


def units_of(root: Path, path: str) -> set[str]:
    """The units a server test file is part of: its target, or its module and
    the modules above it (a filter on `a::b` runs `a::b::c`)."""
    sys.path.insert(0, str(root / "scripts"))
    import run_postgres_suites as rps  # noqa: PLC0415

    crate = rps.crate_dir()
    full = (root / path).resolve()
    if full.is_relative_to(crate / "tests"):
        rel = full.relative_to(crate / "tests")
        return {f"test:{rel.stem if len(rel.parts) == 1 else rel.parts[0]}"}
    src = crate / "src"
    if not full.is_relative_to(src):
        return set()
    module = rps.module_of(src, full)
    for p in src.rglob("*.rs"):
        for target, name in rps.PATH_MOD.findall(p.read_text(encoding="utf-8")):
            if (p.parent / target).resolve() == full:
                module = rps.module_of(src, p) + [name]
    return {"lib:" + "::".join(module[:k]) for k in range(1, len(module) + 1)}


EXCLUSION = re.compile(r"binary\((\w+)\)|test\(=[^)]*\)")


def exclusions(nextest: str) -> list[str]:
    """What `[profile.mutation]`'s default filter leaves out, as written."""
    m = re.search(r"^\[profile\.mutation\]\s*\ndefault-filter\s*=\s*\"(.*)\"\s*$", nextest, re.M)
    if not m:
        return []
    found = []
    for x in EXCLUSION.finditer(m.group(1)):
        term = x.group(0)
        # `(binary(b) and test(=t))` scopes one test: the test is what is left out.
        if term.startswith("binary(") and m.group(1)[x.end():].lstrip().startswith("and test(="):
            continue
        found.append(term)
    return found


def exclusion_problems(nextest: str, workflows: dict[str, str],
                       accounted: dict[str, tuple[str, ...]] | None = None) -> list[str]:
    accounted = EXCLUDED if accounted is None else accounted
    left_out = exclusions(nextest)
    out = [f"the mutation profile leaves out {x} and EXCLUDED does not say where it runs or why not"
           for x in left_out if x not in accounted]
    out += [f"EXCLUDED accounts for {x}, which the mutation profile no longer leaves out (stale)"
            for x in accounted if x not in left_out]
    for x in left_out:
        how = accounted.get(x)
        if not how or how[0] != "job":
            continue
        text = job_text(workflows.get(how[1], ""), how[2])
        binary = re.fullmatch(r"binary\((\w+)\)", x)
        named = text is not None and (
            (binary and re.search(rf"--test {binary.group(1)}\b|binary\(=?{binary.group(1)}\)", text))
            or (not binary and x in text))
        if not named:
            out.append(f"{x} is accounted for as run by {how[1]} job {how[2]}, which does not run it")
    return out


def workflows_of(root: Path) -> dict[str, str]:
    return {p.name: p.read_text(encoding="utf-8") for p in sorted((root / WORKFLOWS).glob("*.yml"))}


def static_problems(root: Path, rows: list[dict] | None = None) -> list[str]:
    """What `check_backlog.py` adds: the service and exclusion accounting."""
    workflows = workflows_of(root)
    out = service_problems(root, closing_tests(root, rows), workflows)
    nextest = root / NEXTEST
    if nextest.is_file():
        out += exclusion_problems(nextest.read_text(encoding="utf-8"), workflows)
    return out


def self_test() -> list[str]:
    """Each rule on fixtures; the PostgreSQL rule on this tree's runner.
    Returns what failed."""
    failed = []
    peer = {"id": "P-1", "path": "x.rs", "name": "peer_test", "package": "p", "needs": "a peer",
            "linux_only": False}
    flows = {"ci.yml": "jobs:\n  a:\n    steps:\n      - run: cargo nextest run -E 'test(=m::peer_test)'\n"}
    if service_problems(ROOT, [peer], flows):
        failed.append("a peer test run by name was refused")
    if not service_problems(ROOT, [peer], {"ci.yml": flows["ci.yml"].replace("peer_test", "other")}):
        failed.append("a peer test no step runs passed")
    pg = dict(peer, needs="PostgreSQL at A2A_TEST_POSTGRES_URL",
              path="crates/a2a-protocol-server/src/handler/lease/upgrade_postgres_tests.rs")
    if service_problems(ROOT, [pg], {}):
        failed.append("a PostgreSQL test in a module the runner runs was refused")
    if not service_problems(ROOT, [dict(pg, path="crates/a2a-protocol-server/src/lib.rs")], {}):
        failed.append("a PostgreSQL test in no module the runner runs passed")

    nextest = ('[profile.mutation]\ndefault-filter = "not (binary(a) or test(=m::t) or '
               '(binary(b) and test(=n::u)))"\n')
    jobs = {"w.yml": "on: push\njobs:\n  runs:\n    steps:\n      - run: cargo nextest run --test a "
                     "-E 'test(=n::u)'\n  other:\n    steps:\n      - run: echo\n"}
    good = {"binary(a)": ("job", "w.yml", "runs"), "test(=m::t)": ("non-gate", "a measurement"),
            "test(=n::u)": ("job", "w.yml", "runs")}
    cases = [
        ("accounted for", good, jobs, None),
        ("an exclusion accounted for nowhere", {k: v for k, v in good.items() if k != "test(=m::t)"}, jobs,
         "EXCLUDED does not say"),
        ("a stale account", dict(good, **{"binary(z)": ("non-gate", "r")}), jobs, "(stale)"),
        ("a job that does not run it", dict(good, **{"binary(a)": ("job", "w.yml", "other")}), jobs,
         "which does not run it"),
        ("a job that does not exist", dict(good, **{"test(=n::u)": ("job", "w.yml", "gone")}), jobs,
         "which does not run it"),
    ]
    for what, accounted, flows, want in cases:
        got = exclusion_problems(nextest, flows, accounted)
        if (want is None and got) or (want is not None and not any(want in p for p in got)):
            failed.append(f"exclusions, {what}: wanted {want!r}, got {got}")
    if exclusions(nextest) != ["binary(a)", "test(=m::t)", "test(=n::u)"]:
        failed.append(f"parsed {exclusions(nextest)}")

    ran = {("p", "m::req"), ("p::it", "m::other"), ("q", "m::elsewhere")}
    every = frozenset({"Linux", "macOS", "Windows"})
    req = {"id": "R-1", "path": "r.rs", "name": "req", "binary": "p", "test": "m::req", "needs": None,
           "platforms": every}
    unix = frozenset({"Linux", "macOS"})
    for what, test, os_name, want in [
        ("a required test that passed", req, "Linux", False),
        ("a required test that did not", dict(req, test="m::gone"), "Linux", True),
        # FUP-06: identity is the binary and the full path, not the last segment.
        ("the same function in another module", dict(req, test="n::req"), "Linux", True),
        ("the same path in another binary", dict(req, binary="p::it"), "Linux", True),
        ("a suffix of a passed path", dict(req, test="req"), "Linux", True),
        ("one under another package", dict(req, binary="q"), "Linux", True),
        ("a service test, checked elsewhere", dict(req, test="m::gone", needs="a peer"), "Linux", False),
        ("a unix test, absent on Windows", dict(req, test="m::gone", platforms=unix), "Windows", False),
        ("a unix test, absent on macOS", dict(req, test="m::gone", platforms=unix), "macOS", True),
        ("a Windows test, absent on Linux", dict(req, test="m::gone", platforms=frozenset({"Windows"})),
         "Linux", False),
        ("a test with no identity", {"id": "R-2", "path": "r.rs", "name": "x", "needs": None,
                                     "error": "r.rs: x found 2 times"}, "Linux", True),
    ]:
        if bool(missing([test], ran, os_name)) != want:
            failed.append(f"missing, {what}: wanted {'a problem' if want else 'none'}")
    failed += [f"identity: {p}" for p in test_identity.self_test()]
    return failed
