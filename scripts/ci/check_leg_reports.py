#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""Whether every test leg of ci.yml's `test` job ran and left its own evidence.

Each leg runs through `scripts/ci/leg.sh NAME ...`, which keeps the leg's JUnit
report, its `cargo nextest list` and a `meta` file in
`${RUNNER_TEMP:-target}/a2a-legs/NAME/` (FND-13). This reads them all and fails
when a leg the workflow names for this platform:

  * left nothing (it did not run, or its evidence was lost);
  * left a report of another commit;
  * left no JUnit report, an empty one, or one that records fewer tests than
    its listing selects (an argument lost or turned into a filter);
  * recorded tests other than those it selects, or one more than once
    (identities, `binary-id::test`, not only counts: 2026-11-29 review);
  * was run with a command other than the workflow's for that leg;
  * records an OS, toolchain or host triple other than this job's;
  * recorded a failed test, or exited non-zero;

and when a directory names a leg the workflow does not (a stale or renamed
leg), or the workflow names one leg twice, or when a test the register
requires (a fixed row's closing test that needs no outside service) passed
in no leg on this platform: a leg's report is checked against its own
listing, which its own command decides, so a required test that command
stopped selecting would leave both and pass (R-016;
`scripts/lib/required_coverage.py`). Every problem is listed, not the
first. The legs and the platforms each runs on are read from the workflow's
own `run: scripts/ci/leg.sh NAME` lines and their `if:`, so the list here
cannot drift from what runs.

    check_leg_reports.py [DIR]            DIR defaults to ${RUNNER_TEMP:-target}/a2a-legs
    check_leg_reports.py --healthy-fixture DIR
    check_leg_reports.py --leg NAME COMMAND DIR   one leg's evidence in DIR, run
                                          with COMMAND (preflight, R-025)
    check_leg_reports.py --self-test

The commit expected is `GITHUB_SHA` when set, else `git rev-parse HEAD`; the
platform is `RUNNER_OS` when set, else this machine's; the toolchain and host
triple are those of the `rustc` this job runs, and when `A2A_MATRIX_RUST` names
a version (ci.yml passes `matrix.rust`) that `rustc` must be it. Standard library only:
it runs on every runner, Windows included.

Exit 0 when every leg holds, 1 when not, 2 on a usage or workflow error.
"""

from __future__ import annotations

import json
import os
import platform
import re
import subprocess
import sys
import tempfile
import xml.etree.ElementTree as ET
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts" / "lib"))
import nextest_counts  # noqa: E402
import required_coverage  # noqa: E402

WORKFLOW = ROOT / ".github" / "workflows" / "ci.yml"
LEG_RUN = re.compile(r"^\s+run: scripts/ci/leg\.sh ([a-z0-9][a-z0-9-]*) ")


def expected_legs(text: str) -> dict[str, bool]:
    """{leg: runs on Linux only} for the `test` job of the workflow `text`."""
    legs: dict[str, bool] = {}
    in_job, step_if = False, ""
    for line in text.split("\n"):
        if re.match(r"^  [a-z0-9_-]+:\s*$", line):
            in_job = line.strip() == "test:"
            continue
        if not in_job:
            continue
        if re.match(r"^\s+- ", line):
            step_if = ""
        m = re.match(r"^\s+(?:- )?if:\s*(.*)$", line)
        if m:
            step_if = m.group(1)
        m = LEG_RUN.match(line)
        if m:
            name = m.group(1)
            if name in legs:
                raise ValueError(f"the workflow names leg {name!r} twice")
            legs[name] = "runner.os == 'Linux'" in step_if
    return legs


def expected_commands(text: str) -> dict[str, str]:
    """{leg: the command the workflow runs it with} for the `test` job, as
    `leg.sh` records it in the leg's meta (what follows the leg's name)."""
    return {m.group(1): line[m.end():].strip()
            for line in text.split("\n") if (m := LEG_RUN.match(line))}


def this_os() -> str:
    return os.environ.get("RUNNER_OS") or {"Darwin": "macOS"}.get(platform.system(), platform.system())


def head_sha() -> str:
    return os.environ.get("GITHUB_SHA") or subprocess.run(
        ["git", "-C", str(ROOT), "rev-parse", "HEAD"], capture_output=True, text=True, check=True
    ).stdout.strip()


def read_meta(path: Path) -> dict[str, str]:
    meta = {}
    for line in path.read_text(encoding="utf-8", errors="replace").splitlines():
        key, _, value = line.partition("=")
        meta[key] = value
    return meta


def problems(legs: dict[str, bool], directory: Path, os_name: str, sha: str,
             commands: dict[str, str] | None = None,
             env: dict[str, str] | None = None,
             required: list[dict] | None = None) -> list[str]:
    # Without an explicit environment, this machine's: never none at all.
    env = env if env is not None else this_env(os_name)
    want = {leg for leg, linux_only in legs.items() if os_name == "Linux" or not linux_only}
    found = {p.name for p in directory.iterdir() if p.is_dir()} if directory.is_dir() else set()
    out = [f"{leg}: the workflow names it and it left no evidence (did it run?)" for leg in sorted(want - found)]
    out += [f"{leg}: a leg the workflow does not name on {os_name} (stale, renamed or duplicated)"
            for leg in sorted(found - want)]
    for leg in sorted(want & found):
        out += leg_problems(leg, directory / leg, sha, env, commands)
    if required is not None:
        out += required_coverage.missing(required, required_coverage.passed(directory), os_name)
    return out


def leg_problems(leg: str, d: Path, sha: str, env: dict[str, str],
                 commands: dict[str, str] | None = None) -> list[str]:
    """Every reason the evidence in `d` is not leg `leg`'s complete, passing
    run at commit `sha` on the machine `env` describes, run with its command
    in `commands` (not compared when None); empty when it is. The one check
    of a leg's evidence, for this job (`problems`) and for preflight
    (`--leg`, R-025)."""
    if not d.is_dir():
        return [f"{leg}: it left no evidence (did it run?)"]
    if not (d / "meta").is_file():
        return [f"{leg}: no meta file"]
    out = []
    meta = read_meta(d / "meta")
    if meta.get("leg") != leg:
        out.append(f"{leg}: its meta names leg {meta.get('leg')!r}")
    if meta.get("sha") != sha:
        out.append(f"{leg}: a report of commit {meta.get('sha')!r}, not of {sha}")
    if meta.get("exit") != "0":
        out.append(f"{leg}: the run exited {meta.get('exit')!r}")
    if commands is not None and meta.get("command") != commands.get(leg):
        out.append(f"{leg}: run with {meta.get('command')!r}, not the workflow's {commands.get(leg)!r}")
    for key in ("os", "toolchain", "host"):
        if meta.get(key) != env.get(key):
            out.append(f"{leg}: its meta records {key} {meta.get(key)!r}, not this job's {env.get(key)!r}")
    try:
        report = (d / "junit.xml").read_text(encoding="utf-8")
        nextest_counts.recorded(report)
    except (OSError, ET.ParseError) as e:
        return out + [f"{leg}: no readable JUnit report ({e.__class__.__name__})"]
    try:
        listing = json.loads((d / "list.json").read_text(encoding="utf-8"))
        if not isinstance(listing, dict):
            raise ValueError("not a JSON object")
        found = nextest_counts.verify(listing, report)
    except (OSError, ValueError, AttributeError, TypeError) as e:
        # AttributeError, TypeError: JSON of another shape than nextest's.
        return out + [f"{leg}: no readable listing of what it selects ({e.__class__.__name__})"]
    return out + [f"{leg}: {p}" for p in found]


def one_leg(leg: str, command: str, d: Path) -> int:
    """`--leg`: preflight's check of the one leg it has just run, in the
    directory of its own invocation it pointed `leg.sh` at (R-025): the same
    `leg_problems` as the test job's, against the command preflight ran,
    this checkout's HEAD and this machine. The checks across legs (every leg
    the workflow names, the register's required tests) stay the job's: a
    preflight tier runs some of the legs."""
    sha = head_sha()
    found = leg_problems(leg, d, sha, this_env(this_os()), {leg: command})
    for p in found:
        print(f"check_leg_reports: {p}")
    if found:
        print(f"check_leg_reports: INCOMPLETE, leg {leg} at {sha[:12]}: {found[0]}")
        return 1
    report = (d / "junit.xml").read_text(encoding="utf-8")
    listing = json.loads((d / "list.json").read_text(encoding="utf-8"))
    print(f"check_leg_reports: leg {leg} at {sha[:12]}: {nextest_counts.recorded(report)[0]} of "
          f"{len(nextest_counts.selected_ids(listing))} selected tests ran (JUnit), its meta holds")
    return 0


def this_env(os_name: str) -> dict[str, str]:
    """What a leg's meta must record of the machine that ran it: the OS
    (`os_name`), and the toolchain and host triple of the `rustc` this job
    runs, which the matrix installed. `leg.sh` records the same three. Until
    2026-12-02 the meta's OS and toolchain were written and never compared, so a
    report from another platform or compiler passed (R-022)."""
    def rustc(*args: str) -> str:
        r = subprocess.run(["rustc", *args], capture_output=True, text=True)
        return r.stdout.replace("\r", "").strip() if r.returncode == 0 else ""
    host = next((l.split(":", 1)[1].strip() for l in rustc("-vV").splitlines() if l.startswith("host:")), "")
    return {"os": os_name, "toolchain": rustc("-V"), "host": host}


def toolchain_problem(env: dict[str, str], wanted: str) -> str | None:
    """Why this job's `rustc` is not the toolchain the matrix names (`wanted`,
    ci.yml's `matrix.rust`), or None. A channel name (`stable`) names no
    version and is checked only as non-empty; a version (`1.94`) must be the
    compiler's, `1.94` matching `1.94.x`."""
    tc = env.get("toolchain", "")
    if not tc:
        return "this job's rustc reports no version"
    if re.fullmatch(r"\d+\.\d+(\.\d+)?", wanted):
        version = tc.split()[1] if len(tc.split()) > 1 else ""
        if version != wanted and not version.startswith(wanted + "."):
            return f"this job's rustc is {tc!r}, not the matrix's {wanted}"
    return None


def write_healthy(directory: Path, legs: dict[str, bool], os_name: str, sha: str,
                  commands: dict[str, str] | None = None,
                  env: dict[str, str] | None = None,
                  required: list[dict] | None = None) -> None:
    """A complete, passing set of leg reports for `os_name`: one test each,
    and in each leg every test in `required` that runs on `os_name`, under
    its binary and by its full path."""
    env = env or {"os": os_name, "toolchain": "rustc", "host": "h"}
    for leg, linux_only in legs.items():
        if linux_only and os_name != "Linux":
            continue
        d = directory / leg
        d.mkdir(parents=True, exist_ok=True)
        command = (commands or {}).get(leg, "x")
        (d / "meta").write_text(f"leg={leg}\nsha={sha}\nos={env['os']}\ntoolchain={env['toolchain']}\n"
                                f"host={env['host']}\nexit=0\ncommand={command}\n", encoding="utf-8")
        suites: dict[str, list[str]] = {"s": ["t"]}
        for t in required or []:  # two rows may share a closing test
            if t.get("error") or os_name not in t["platforms"]:
                continue
            if t["test"] not in suites.setdefault(t["binary"], []):
                suites[t["binary"]].append(t["test"])
        (d / "junit.xml").write_text(
            "<testsuites>" + "".join(f'<testsuite name="{s}">' + "".join(f'<testcase name="{n}"/>' for n in names)
                                     + "</testsuite>" for s, names in suites.items())
            + "</testsuites>", encoding="utf-8")
        match = {"filter-match": {"status": "matches"}}
        listing = {"rust-suites": {s: {"testcases": {n: match for n in names}} for s, names in suites.items()}}
        (d / "list.json").write_text(json.dumps(listing), encoding="utf-8")


def self_test() -> int:
    workflow = ("jobs:\n  test:\n    steps:\n"
                "      - name: A\n        run: scripts/ci/leg.sh all cargo nextest run --profile ci\n"
                "      - name: B\n        if: ${{ !cancelled() && runner.os == 'Linux' }}\n"
                "        shell: bash\n        run: scripts/ci/leg.sh linux cargo nextest run --profile ci\n"
                "  other:\n    steps:\n      - run: scripts/ci/leg.sh elsewhere cargo nextest run\n")
    legs = expected_legs(workflow)
    commands = expected_commands(workflow)
    failures = []
    if legs != {"all": False, "linux": True}:
        failures.append(f"parsed {legs}")
    sha = "a" * 40

    every = frozenset({"Linux", "macOS", "Windows"})
    need = [{"id": "X-1", "path": "p.rs", "name": "req", "binary": "p", "test": "m::req", "needs": None,
             "platforms": every},
            {"id": "X-2", "path": "p.rs", "name": "svc", "binary": "p", "test": "m::svc", "needs": "a peer",
             "platforms": every},
            {"id": "X-3", "path": "p.rs", "name": "nix", "binary": "p", "test": "m::nix", "needs": None,
             "platforms": frozenset({"Linux", "macOS"})},
            {"id": "X-4", "path": "p.rs", "name": "win", "binary": "p", "test": "m::win", "needs": None,
             "platforms": frozenset({"Windows"})}]

    def verdict(os_name: str, defect=None) -> list[str]:
        with tempfile.TemporaryDirectory() as tmp:
            d = Path(tmp)
            env = {"os": os_name, "toolchain": "rustc", "host": "h"}
            write_healthy(d, legs, os_name, sha, commands, env, need[:1] + need[2:])  # X-2 needs a peer
            if defect:
                defect(d)
            return problems(legs, d, os_name, sha, commands, env, need)

    def drop_required(name: str):
        def apply(d: Path) -> None:
            for leg in [p for p in d.iterdir() if p.is_dir()]:
                edit(leg.name, "junit.xml", f'<testcase name="{name}"/>', "")(d)
                edit(leg.name, "list.json", f'"{name}": {{"filter-match": {{"status": "matches"}}}}', '')(d)
                p = leg / "list.json"
                p.write_text(p.read_text(encoding="utf-8").replace("{, ", "{").replace(", }", "}")
                             .replace(", ,", ","), encoding="utf-8")
        return apply

    def edit(leg: str, file: str, old: str, new: str):
        def apply(d: Path) -> None:
            p = d / leg / file
            p.write_text(p.read_text(encoding="utf-8").replace(old, new), encoding="utf-8")
        return apply

    cases = [
        ("healthy on Linux", verdict("Linux"), None),
        ("healthy on Windows, where the Linux leg does not run", verdict("Windows"), None),
        ("missing leg", verdict("Linux", lambda d: __import__("shutil").rmtree(d / "linux")), "left no evidence"),
        ("another commit", verdict("Linux", edit("all", "meta", sha, "b" * 40)), "a report of commit"),
        ("empty report", verdict("Linux", lambda d: (d / "all" / "junit.xml").write_text(
            "<testsuites></testsuites>", encoding="utf-8")), "records 0 test(s) run of 3 selected"),
        ("nothing selected", verdict("Linux", edit("all", "list.json", '"matches"', '"mismatch"')),
         "selects no tests"),
        ("a failed test", verdict("Linux", edit("all", "junit.xml", '<testcase name="t"/>',
                                                '<testcase name="t"><failure/></testcase>')), "1 test(s) failed"),
        ("a non-zero exit", verdict("Linux", edit("all", "meta", "exit=0", "exit=101")), "exited '101'"),
        ("no report", verdict("Linux", lambda d: (d / "all" / "junit.xml").unlink()), "no readable JUnit"),
        ("no listing", verdict("Linux", lambda d: (d / "all" / "list.json").unlink()), "no readable listing"),
        ("a stale leg", verdict("Linux", lambda d: (d / "renamed").mkdir()), "does not name"),
        ("a Linux leg on Windows", verdict("Windows", lambda d: write_healthy(d, legs, "Linux", sha)),
         "does not name on Windows"),
        ("meta of another leg", verdict("Linux", edit("all", "meta", "leg=all", "leg=linux")),
         "its meta names leg 'linux'"),
        # 2026-11-29 review: equal counts are not the same tests.
        ("as many tests, but others", verdict("Linux", edit("all", "junit.xml", '<testcase name="t"/>',
                                                            '<testcase name="u"/>')), "did not run: s::t"),
        ("one test recorded twice for two selected", verdict("Linux", lambda d: (
            edit("all", "junit.xml", '<testcase name="t"/>', '<testcase name="t"/><testcase name="t"/>')(d),
            edit("all", "list.json", '"t": {', '"v": {"filter-match": {"status": "matches"}}, "t": {')(d))),
         "recorded 2 times: s::t"),
        ("a leg run with another command", verdict("Linux", edit("all", "meta", "command=", "command=x ")),
         "not the workflow's"),
        # R-022 (external review, 2026-12-02): the meta's platform and compiler
        # are the job's, not only its commit and command.
        ("a report from another OS", verdict("Linux", edit("all", "meta", "os=Linux", "os=Windows")),
         "records os 'Windows'"),
        ("a report from another compiler", verdict("Linux", edit("all", "meta", "toolchain=rustc", "toolchain=wrong")),
         "records toolchain 'wrong'"),
        ("a report from another host", verdict("Linux", edit("all", "meta", "host=h", "host=x")), "records host 'x'"),
        ("a meta without a toolchain", verdict("Linux", edit("all", "meta", "toolchain=rustc\n", "")),
         "records toolchain None"),
        # R-016: a required test gone from a leg's listing and its report
        # alike passes the per-leg checks; the register still requires it.
        ("a required test in no listing and no report", verdict("Linux", drop_required("m::req")),
         "X-1: its closing test p m::req (p.rs) passed in no leg on Linux"),
        ("a required test that failed", verdict("Linux", lambda d: [
            edit(leg, "junit.xml", '<testcase name="m::req"/>', '<testcase name="m::req"><failure/></testcase>')(d)
            for leg in ("all", "linux")]), "X-1: its closing test"),
        # FUP-06: the same function in another module, or the same path in
        # another binary of the package, is not the required test.
        ("the required name in another module", verdict("Linux", lambda d: [
            edit(leg, f, '"m::req"', '"other::req"')(d) for leg in ("all", "linux")
            for f in ("junit.xml", "list.json")]), "X-1: its closing test"),
        ("the required path in another binary", verdict("Linux", lambda d: [
            edit(leg, f, '"p"', '"p::it"')(d) for leg in ("all", "linux") for f in ("junit.xml", "list.json")]),
         "X-1: its closing test"),
        ("a Windows-only required test, absent on Linux", verdict("Linux", drop_required("m::win")), None),
        ("a Windows-only required test, absent on Windows", verdict("Windows", drop_required("m::win")),
         "X-4: its closing test"),
        ("a unix-only required test, absent on macOS", verdict("macOS", drop_required("m::nix")),
         "X-3: its closing test"),
        ("a required test under another package", verdict("Linux", lambda d: [
            edit(leg, f, '"p"', '"q"')(d) for leg in ("all", "linux") for f in ("junit.xml", "list.json")]),
         "X-1: its closing test"),
        ("a unix-only required test, absent on Windows", verdict("Windows", drop_required("m::nix")), None),
    ]
    for what, got, want in cases:
        ok = not got if want is None else any(want in p for p in got)
        if not ok:
            failures.append(f"{what}: wanted {'nothing' if want is None else want!r}, got {got}")
    try:
        expected_legs(workflow.replace("leg.sh linux", "leg.sh all"))
        failures.append("a leg named twice was accepted")
    except ValueError:
        pass
    with tempfile.TemporaryDirectory() as tmp:
        d, env = Path(tmp), {"os": "Linux", "toolchain": "rustc", "host": "h"}
        write_healthy(d, legs, "Linux", sha, commands, env)
        one = {"all": commands["all"]}
        leg_cases = [
            ("one leg, healthy", lambda: None, None),
            ("one leg, run with another command", lambda: (d / "all" / "meta").write_text(
                (d / "all" / "meta").read_text().replace("command=", "command=x "), encoding="utf-8"),
             "not the workflow's"),
            ("one leg, a listing of another shape", lambda: (d / "all" / "list.json").write_text(
                '{"rust-suites": {"s": []}}', encoding="utf-8"), "no readable listing of what it selects"),
            ("one leg, no directory", lambda: __import__("shutil").rmtree(d / "all"), "left no evidence"),
        ]
        for what, defect, want in leg_cases:
            defect()
            got = leg_problems("all", d / "all", sha, env, one)
            if not (not got if want is None else any(want in p for p in got)):
                failures.append(f"{what}: wanted {'nothing' if want is None else want!r}, got {got}")
    tc_cases = [
        ({"toolchain": "rustc 1.94.1 (x)"}, "1.94", None), ({"toolchain": "rustc 1.94.1 (x)"}, "stable", None),
        ({"toolchain": "rustc 1.100.0 (x)"}, "1.94", "not the matrix's"),
        ({"toolchain": "rustc 1.940.0 (x)"}, "1.94", "not the matrix's"),
        ({"toolchain": ""}, "stable", "no version"),
    ]
    for env, wanted, want in tc_cases:
        got = toolchain_problem(env, wanted)
        if (got is None) != (want is None) or (want and want not in got):
            failures.append(f"toolchain {env} vs {wanted}: wanted {want!r}, got {got!r}")
    for f in failures:
        print(f"check_leg_reports self-test FAIL: {f}")
    total = len(cases) + 2 + len(leg_cases) + len(tc_cases)
    print(f"check_leg_reports self-test: {total - len(failures)} of {total} passed")
    return 1 if failures else 0


def main(argv: list[str]) -> int:
    if argv == ["--self-test"]:
        return self_test()
    if argv[:1] == ["--leg"]:
        if len(argv) != 4:
            print(__doc__, file=sys.stderr)
            return 2
        return one_leg(argv[1], argv[2], Path(argv[3]))
    try:
        text = WORKFLOW.read_text(encoding="utf-8")
        legs, commands = expected_legs(text), expected_commands(text)
    except (OSError, ValueError) as e:
        print(f"check_leg_reports: {e}", file=sys.stderr)
        return 2
    if not legs:
        print(f"check_leg_reports: {WORKFLOW} names no `scripts/ci/leg.sh` legs", file=sys.stderr)
        return 2
    env = this_env(this_os())
    if len(argv) == 2 and argv[0] == "--healthy-fixture":
        write_healthy(Path(argv[1]), legs, this_os(), head_sha(), commands, env,
                      required_coverage.closing_tests(ROOT))
        return 0
    if len(argv) > 1 or (argv and argv[0].startswith("-")):
        print(__doc__, file=sys.stderr)
        return 2
    base = os.environ.get("RUNNER_TEMP") or str(ROOT / "target")
    directory = Path(argv[0]) if argv else Path(base) / "a2a-legs"
    os_name, sha = this_os(), head_sha()
    found = problems(legs, directory, os_name, sha, commands, env, required_coverage.closing_tests(ROOT))
    wanted = os.environ.get("A2A_MATRIX_RUST", "")
    tc = toolchain_problem(env, wanted) if wanted else None
    if tc:
        found.append(tc)
    for p in found:
        print(f"check_leg_reports: {p}")
    ran = sum(1 for leg, linux_only in legs.items() if os_name == "Linux" or not linux_only)
    verdict = "FAIL" if found else "ok"
    print(f"check_leg_reports: {verdict}, {ran} leg(s) expected on {os_name} at {sha[:12]}, "
          f"{len(found)} problem(s)")
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
