#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""The named obligations the mutation profile hands to other jobs, verified
from what those jobs recorded, not from the workflow naming them (X4-16).

`scripts/lib/required_coverage.py` `EXCLUDED` says where each test the
mutation profile leaves out runs: a named job, or a non-gate with its reason
(owner decision X4-16, 2026-12-03: the measurements and live-model
experiments are approved non-gates). A job entry was satisfied by the job's
text naming the test, which shows the job would run it, not that it did. Each
job entry is an obligation here, verified separately from every other gate:

    check_obligations.py --check
        static: every EXCLUDED job entry is an OBLIGATIONS entry for the same
        workflow and job, covering what it leaves out; every obligation's
        tests have an identity (scripts/lib/test_identity.py); its job records
        it (scripts/ci/record_obligation.py --obligation NAME) and uploads the
        record as `obligation-NAME`, both under `if: always()`; a peer's
        requirements pin it. Run by check_backlog.py --coverage.

    check_obligations.py fetch --repo OWNER/NAME --head SHA --out DIR
        downloads every `obligation-*` artifact of the runs for exactly SHA
        (gh api) to DIR/NAME/, the latest attempt of each.

    check_obligations.py verify --evidence DIR --head SHA
        each obligation VERIFIED or INCOMPLETE, with why. INCOMPLETE: no
        record (the job was absent, skipped, or lost before uploading); a
        record of another obligation, head, workflow or job; an outcome other
        than success (failure, cancelled, skipped); a required test absent
        from the reports, skipped, failed, or reported more than once; a peer
        installed at another version than the tree pins, or under another
        requirements file; no PostgreSQL server answering (the wrong database
        mode), or a mode variable the obligation needs turned off. Exit 0 only
        when every obligation is VERIFIED.

    check_obligations.py --self-test

Standard library only (and `gh` for fetch).
"""

from __future__ import annotations

import hashlib
import io
import json
import re
import subprocess
import sys
import tempfile
import xml.etree.ElementTree as ET
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "scripts" / "lib"))
import required_coverage  # noqa: E402
import test_identity  # noqa: E402

OBLIGATIONS: dict[str, dict] = {
    "soak": {
        "workflow": "soak.yml", "job": "soak",
        "tests": [("crates/a2a-protocol-server/tests/soak.rs", "server_survives_sustained_load_without_leaking"),
                  ("crates/a2a-protocol-server/tests/soak_multi_replica.rs", "two_replicas_survive_sustained_load")],
        # The two-replica soak's subject is the shared PostgreSQL tables, with
        # turn claims and the upgrade guard on (the test's defaults).
        "postgres": True, "not_off": ["A2A_SOAK_TURN_CLAIMS", "A2A_SOAK_UPGRADE_GUARD"],
    },
    "third-party-peer": {
        "workflow": "tck.yml", "job": "third-party-peer",
        "tests": [("crates/a2a-protocol-client/tests/delegation_journal/third_party_peer.rs",
                   "an_a2a_error_from_a_third_party_peer_after_it_stored_the_task_keeps_the_grant")],
        "peer": {"package": "a2a-sdk", "requirements": ".github/requirements/a2a-sdk-peer.txt"},
    },
}


def identities(root: Path, name: str) -> list[tuple[str, str]] | str:
    out = []
    for path, fn in OBLIGATIONS[name]["tests"]:
        found = test_identity.identity(root, path, fn)
        if isinstance(found, str):
            return found
        out.append((found["binary"], found["test"]))
    return out


def static_problems(root: Path, obligations: dict | None = None, excluded: dict | None = None,
                    workflows: dict[str, str] | None = None) -> list[str]:
    obligations = OBLIGATIONS if obligations is None else obligations
    excluded = required_coverage.EXCLUDED if excluded is None else excluded
    workflows = required_coverage.workflows_of(root) if workflows is None else workflows
    out = []
    ids: dict[str, list[tuple[str, str]]] = {}
    for name, ob in obligations.items():
        found = identities(root, name) if obligations is OBLIGATIONS else [
            (b, t) for b, t in ob["tests"]]
        if isinstance(found, str):
            out.append(f"obligation {name}: a test has no identity: {found}")
            continue
        ids[name] = found
        text = required_coverage.job_text(workflows.get(ob["workflow"], ""), ob["job"])
        if text is None:
            out.append(f"obligation {name}: {ob['workflow']} has no job {ob['job']}")
            continue
        record = re.search(rf"if: always\(\)\s*\n\s*(?:env:[^\n]*\n(?:\s+[A-Z_]+:[^\n]*\n)*)?\s*run: [^\n]*"
                           rf"record_obligation\.py --obligation {re.escape(name)}\b", text)
        upload = re.search(rf"if: always\(\)\s*\n\s*uses: actions/upload-artifact@[^\n]*\n\s*with:\s*\n"
                           rf"\s*name: obligation-{re.escape(name)}\s*\n", text)
        if not record:
            out.append(f"obligation {name}: job {ob['job']} does not record it under if: always() "
                       f"(record_obligation.py --obligation {name})")
        if not upload:
            out.append(f"obligation {name}: job {ob['job']} does not upload obligation-{name} under if: always()")
        if "peer" in ob:
            req = root / ob["peer"]["requirements"]
            pkg = ob["peer"]["package"]
            if not req.is_file() or not re.search(rf"^{re.escape(pkg)}==\S+", req.read_text(encoding="utf-8"), re.M):
                out.append(f"obligation {name}: {ob['peer']['requirements']} does not pin {pkg}")
    for term, how in excluded.items():
        if how[0] != "job":
            continue
        owners = [n for n, ob in obligations.items() if (ob["workflow"], ob["job"]) == (how[1], how[2])]
        if not owners:
            out.append(f"EXCLUDED {term} is run by {how[1]} job {how[2]}, which is no obligation (X4-16)")
            continue
        binary = re.fullmatch(r"binary\((\w+)\)", term)
        test = re.fullmatch(r"test\(=(.+)\)", term)
        covered = any((binary and b.endswith(f"::{binary.group(1)}")) or (test and t == test.group(1))
                      for n in owners for b, t in ids.get(n, []))
        if not covered:
            out.append(f"EXCLUDED {term}: obligation {owners[0]} names no test it leaves out")
    return out


def cases(directory: Path) -> list[tuple[str, str, str]]:
    """(binary, test, status) of every case in DIR/junit-*.xml; status is
    passed, skipped or failed."""
    out = []
    for report in sorted(directory.glob("junit-*.xml")):
        try:
            tree = ET.fromstring(report.read_text(encoding="utf-8"))
        except (OSError, ET.ParseError):
            out.append(("", report.name, "unreadable"))
            continue
        for suite in tree.iter("testsuite"):
            for case in suite.iter("testcase"):
                status = ("skipped" if case.find("skipped") is not None else
                          "failed" if case.find("failure") is not None or case.find("error") is not None
                          else "passed")
                out.append((suite.get("name") or "", case.get("name") or "", status))
    return out


def verify_one(root: Path, name: str, directory: Path, head: str, required: list[tuple[str, str]],
               ob: dict) -> list[str]:
    rec_path = directory / "obligation.json"
    if not rec_path.is_file():
        return ["no record: the job was absent or skipped, or ended before uploading it"]
    try:
        rec = json.loads(rec_path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as e:
        return [f"unreadable record: {e}"]
    why = []
    for field, want in (("obligation", name), ("head", head), ("job", ob["job"])):
        if rec.get(field) != want:
            why.append(f"the record's {field} is {rec.get(field)!r}, not {want!r}")
    if f"/.github/workflows/{ob['workflow']}@" not in (rec.get("workflow_ref") or ""):
        why.append(f"the record is from workflow {rec.get('workflow_ref')!r}, not {ob['workflow']}")
    if rec.get("outcome") != "success":
        why.append(f"the job's outcome is {rec.get('outcome')!r}")
    got = cases(directory)
    for binary, test in required:
        seen = [s for b, t, s in got if (b, t) == (binary, test)]
        if not seen:
            why.append(f"{binary} {test} is in no report")
        elif len(seen) > 1:
            why.append(f"{binary} {test} is reported {len(seen)} times")
        elif seen[0] != "passed":
            why.append(f"{binary} {test} {seen[0]}")
    if ob.get("peer"):
        peer = rec.get("peer") or {}
        req = root / ob["peer"]["requirements"]
        pin = re.search(rf"^{re.escape(ob['peer']['package'])}==(\S+)", req.read_text(encoding="utf-8"), re.M)
        if not pin or peer.get("installed") != pin.group(1):
            why.append(f"the peer {ob['peer']['package']} ran at {peer.get('installed')!r}, the tree pins "
                       f"{pin.group(1) if pin else None!r}")
        if peer.get("requirements_sha256") != hashlib.sha256(req.read_bytes()).hexdigest():
            why.append(f"the peer was installed from another {ob['peer']['requirements']} than the tree's")
    if ob.get("postgres"):
        pg = rec.get("postgres") or {}
        if not re.fullmatch(r"\d{5,6}", str(pg.get("server_version_num") or "")):
            why.append(f"no PostgreSQL server answered (the wrong database mode): {pg.get('error')!r}")
    for var in ob.get("not_off", []):
        if (rec.get("env") or {}).get(var, "") == "off" or var not in (rec.get("env") or {}):
            why.append(f"{var} is {(rec.get('env') or {}).get(var, 'not recorded')!r}; the obligation needs it on")
    return why


def verify(root: Path, evidence: Path, head: str, obligations: dict | None = None) -> dict[str, list[str]]:
    obligations = OBLIGATIONS if obligations is None else obligations
    out = {}
    for name, ob in obligations.items():
        required = identities(root, name) if obligations is OBLIGATIONS else list(ob["tests"])
        if isinstance(required, str):
            out[name] = [f"a test has no identity: {required}"]
            continue
        out[name] = verify_one(root, name, evidence / name, head, required, ob)
    return out


def gh(path: str) -> bytes:
    return subprocess.run(["gh", "api", "-H", "Accept: application/vnd.github+json", path], check=True,
                          capture_output=True).stdout


def fetch(repo: str, head: str, out: Path) -> int:
    runs, page = [], 1
    while True:
        got = json.loads(gh(f"repos/{repo}/actions/runs?head_sha={head}&per_page=100&page={page}"))
        runs += got.get("workflow_runs", [])
        if len(got.get("workflow_runs", [])) < 100:
            break
        page += 1
    latest: dict[str, dict] = {}
    for run in runs:
        arts = json.loads(gh(f"repos/{repo}/actions/runs/{run['id']}/artifacts?per_page=100"))["artifacts"]
        for a in arts:
            name = a["name"]
            if name.startswith("obligation-") and not a.get("expired"):
                key = name[len("obligation-"):]
                if key not in latest or (run["run_attempt"], run["id"]) > latest[key]["at"]:
                    latest[key] = {"id": a["id"], "at": (run["run_attempt"], run["id"])}
    for key, a in sorted(latest.items()):
        data = gh(f"repos/{repo}/actions/artifacts/{a['id']}/zip")
        with zipfile.ZipFile(io.BytesIO(data)) as z:
            z.extractall(out / key)
        print(f"fetched obligation-{key} from run {a['at'][1]} attempt {a['at'][0]}")
    return 0


def self_test() -> list[str]:
    failed = []
    req_text = "peerpkg==1.2.3 \\\n    --hash=sha256:00\n"
    ob = {"good": {"workflow": "w.yml", "job": "j", "tests": [("p::it", "m::t")],
                   "peer": {"package": "peerpkg", "requirements": "req.txt"},
                   "postgres": True, "not_off": ["MODE"]}}
    head = "a" * 40

    def junit(status: str = "passed", name: str = "m::t", twice: bool = False) -> str:
        body = {"passed": "", "skipped": "<skipped/>", "failed": "<failure/>"}[status]
        case = f'<testcase name="{name}">{body}</testcase>'
        return f'<testsuites><testsuite name="p::it">{case}{case if twice else ""}</testsuite></testsuites>'

    def record(**over) -> dict:
        rec = {"schema": 1, "obligation": "good", "outcome": "success", "head": head, "job": "j",
               "workflow_ref": "o/r/.github/workflows/w.yml@refs/heads/x",
               "peer": {"installed": "1.2.3", "requirements_sha256": hashlib.sha256(req_text.encode()).hexdigest()},
               "postgres": {"server_version_num": "160004", "error": None}, "env": {"MODE": None}}
        rec.update(over)
        return rec

    cases_ = [
        ("a complete record", record(), junit(), None),
        ("the job absent (no record)", None, None, "no record"),
        ("the job cancelled", record(outcome="cancelled"), junit(), "outcome is 'cancelled'"),
        ("the job skipped", record(outcome="skipped"), None, "outcome is 'skipped'"),
        ("another head", record(head="b" * 40), junit(), "head"),
        ("another workflow", record(workflow_ref="o/r/.github/workflows/v.yml@x"), junit(), "workflow"),
        ("the required peer test skipped", record(), junit("skipped"), "m::t skipped"),
        ("the required test failed", record(), junit("failed"), "m::t failed"),
        ("the same count, another test", record(), junit(name="m::other"), "in no report"),
        ("the test reported twice", record(), junit(twice=True), "2 times"),
        ("the peer at another version", record(peer={"installed": "1.2.4", "requirements_sha256":
                                                     hashlib.sha256(req_text.encode()).hexdigest()}),
         junit(), "ran at '1.2.4'"),
        ("the peer from another requirements file", record(peer={"installed": "1.2.3", "requirements_sha256": "0"}),
         junit(), "another req.txt"),
        ("the wrong database mode (no server)", record(postgres={"server_version_num": None,
                                                                 "error": "connection refused"}),
         junit(), "wrong database mode"),
        ("a mode turned off", record(env={"MODE": "off"}), junit(), "MODE is 'off'"),
        ("a mode not recorded", record(env={}), junit(), "not recorded"),
    ]
    with tempfile.TemporaryDirectory() as t:
        root = Path(t)
        (root / "req.txt").write_text(req_text)
        for k, (what, rec, report, want) in enumerate(cases_):
            ev = root / f"ev{k}"
            (ev / "good").mkdir(parents=True)
            if rec is not None:
                (ev / "good" / "obligation.json").write_text(json.dumps(rec))
            if report is not None:
                (ev / "good" / "junit-0.xml").write_text(report)
            why = verify(root, ev, head, ob)["good"]
            if (want is None and why) or (want is not None and not any(want in w for w in why)):
                failed.append(f"verify, {what}: wanted {want!r}, got {why}")

    flows = {"w.yml": "jobs:\n  j:\n    steps:\n      - run: cargo nextest run\n"
                      "      - if: always()\n        run: python3 scripts/ci/record_obligation.py --obligation good"
                      " --outcome x --out o\n      - if: always()\n        uses: actions/upload-artifact@abc\n"
                      "        with:\n          name: obligation-good\n          path: o\n"}
    static_ob = {"good": dict(ob["good"], tests=[("p::it", "m::t")])}
    excl = {"test(=m::t)": ("job", "w.yml", "j"), "binary(x)": ("non-gate", "a measurement")}
    with tempfile.TemporaryDirectory() as t:
        root = Path(t)
        (root / "req.txt").write_text(req_text)
        for what, flows_, excl_, want in [
            ("an obligation recorded and uploaded", flows, excl, None),
            ("a job that does not record", {"w.yml": flows["w.yml"].replace("--obligation good", "--obligation x")},
             excl, "does not record it"),
            ("a record not under always()", {"w.yml": flows["w.yml"].replace(
                "      - if: always()\n        run:", "      - run:")}, excl, "does not record it"),
            ("a job that does not upload", {"w.yml": flows["w.yml"].replace("obligation-good", "other")},
             excl, "does not upload"),
            ("an exclusion run by a job that is no obligation", flows,
             dict(excl, **{"binary(y)": ("job", "w.yml", "elsewhere")}), "which is no obligation"),
            ("an exclusion its obligation does not name", flows,
             dict(excl, **{"test(=m::u)": ("job", "w.yml", "j")}), "names no test it leaves out"),
        ]:
            got = static_problems(root, static_ob, excl_, flows_)
            if (want is None and got) or (want is not None and not any(want in p for p in got)):
                failed.append(f"static, {what}: wanted {want!r}, got {got}")
    return failed


def main(argv: list[str]) -> int:
    opts: dict[str, str] = {}
    it = iter(argv[1:])
    for a in it:
        if a.startswith("--"):
            opts[a[2:]] = next(it, "")
    cmd = argv[0] if argv else ""
    if cmd == "--self-test":
        failed = self_test()
        for f in failed:
            print(f"check_obligations self-test FAIL: {f}")
        print(f"check_obligations self-test: {len(failed)} failure(s)")
        return 1 if failed else 0
    if cmd == "--check":
        found = static_problems(ROOT)
        for p in found:
            print(f"check_obligations: {p}")
        print(f"check_obligations: {len(OBLIGATIONS)} obligation(s), {len(found)} problem(s)")
        return 1 if found else 0
    if cmd == "fetch" and {"repo", "head", "out"} <= opts.keys():
        return fetch(opts["repo"], opts["head"], Path(opts["out"]))
    if cmd == "verify" and {"evidence", "head"} <= opts.keys():
        result = verify(ROOT, Path(opts["evidence"]), opts["head"])
        for name, why in result.items():
            print(f"{name}: {'VERIFIED' if not why else 'INCOMPLETE'}")
            for w in why:
                print(f"  {w}")
        return 1 if any(result.values()) else 0
    print(__doc__, file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
