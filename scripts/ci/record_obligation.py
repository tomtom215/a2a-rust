#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""Writes what a named obligation job ran, with what, at which commit (X4-16).

    record_obligation.py --obligation NAME --outcome OUTCOME --out DIR
                         [--junit FILE ...] [--peer-package P --peer-requirements F]
                         [--postgres-url URL] [--env NAME ...]

Run as the job's last step under `if: always()`, so a failed or cancelled
run still says so. Writes DIR/obligation.json and copies each JUnit report
to DIR/junit-K.xml. `scripts/check_obligations.py verify` reads them; this
script decides nothing, it only records:

  head, run, attempt, workflow, job   from the GitHub environment
  outcome                             the test steps' outcome, as given
  peer                                the version of P installed in this
                                      Python, the pin F names, F's SHA-256
  postgres                            `SHOW server_version_num` through psql,
                                      or the error that stopped it
  env                                 each NAME's value, or null

Standard library only.
"""

from __future__ import annotations

import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
from importlib import metadata
from pathlib import Path

SCHEMA = 1


def peer(package: str, requirements: Path) -> dict:
    text = requirements.read_text(encoding="utf-8") if requirements.is_file() else ""
    pin = re.search(rf"^{re.escape(package)}==(\S+)", text, re.M)
    try:
        installed = metadata.version(package)
    except metadata.PackageNotFoundError:
        installed = None
    return {"package": package, "installed": installed, "pinned": pin.group(1) if pin else None,
            "requirements": str(requirements),
            "requirements_sha256": hashlib.sha256(requirements.read_bytes()).hexdigest()
            if requirements.is_file() else None}


def postgres(url: str) -> dict:
    try:
        r = subprocess.run(["psql", url, "-tAc", "SHOW server_version_num"], capture_output=True, text=True,
                           timeout=30)
    except (OSError, subprocess.TimeoutExpired) as e:
        return {"server_version_num": None, "error": f"{type(e).__name__}: {e}"}
    if r.returncode != 0:
        return {"server_version_num": None, "error": r.stderr.strip()[-300:]}
    return {"server_version_num": r.stdout.strip(), "error": None}


def main(argv: list[str]) -> int:
    opts: dict[str, list[str]] = {}
    key = None
    for a in argv:
        if a.startswith("--"):
            key = a[2:]
            opts.setdefault(key, [])
        elif key is None:
            print(__doc__, file=sys.stderr)
            return 2
        else:
            opts[key].append(a)
    one = {k: v[0] for k, v in opts.items() if len(v) == 1}
    if not {"obligation", "outcome", "out"} <= one.keys():
        print(__doc__, file=sys.stderr)
        return 2
    out = Path(one["out"])
    out.mkdir(parents=True, exist_ok=True)
    reports = []
    for k, f in enumerate(opts.get("junit", [])):
        if Path(f).is_file():
            shutil.copy(f, out / f"junit-{k}.xml")
            reports.append(f"junit-{k}.xml")
    record = {
        "schema": SCHEMA, "obligation": one["obligation"], "outcome": one["outcome"],
        "head": os.environ.get("GITHUB_SHA"), "run_id": os.environ.get("GITHUB_RUN_ID"),
        "run_attempt": os.environ.get("GITHUB_RUN_ATTEMPT"), "workflow_ref": os.environ.get("GITHUB_WORKFLOW_REF"),
        "job": os.environ.get("GITHUB_JOB"), "reports": reports,
        "peer": peer(one["peer-package"], Path(one["peer-requirements"])) if "peer-package" in one else None,
        "postgres": postgres(one["postgres-url"]) if "postgres-url" in one else None,
        "env": {n: os.environ.get(n) for n in opts.get("env", [])},
    }
    (out / "obligation.json").write_text(json.dumps(record, indent=1, sort_keys=True) + "\n", encoding="utf-8")
    print(json.dumps(record, indent=1, sort_keys=True))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
