#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""What the assurance system costs, measured rather than estimated (X4-18).

    measure_authorities.py [--preflight RUN_DIR]

prints one JSON object, the numbers the inventory in
`docs/program/evidence/13-assurance-authorities.md` quotes:

  authorities         the entries each status-bearing file holds
  duplicate_execution every `scripts/...` command a workflow's `run:` lines
                      invoke from more than one job, and in which jobs
  update_sites        per register id (with its aliases), the tracked Markdown
                      files outside the register, the changelogs and frozen
                      evidence that name it: where a status change could also
                      have to be written. The distribution and the ten widest.
                      Only ids with a hyphen are counted: a bare short id
                      (`A3`, `S1`) also names sections and steps, so its
                      count would not be one; those are listed, not counted.
  gate_cost           with --preflight, a sealed preflight record's gates by
                      seconds (scripts/lib/preflight_record.py), total and
                      the ten costliest; and the test identities (binary,
                      path) its legs' JUnit reports share

Reads the tree; changes nothing. Standard library and PyYAML.
"""

from __future__ import annotations

import json
import re
import xml.etree.ElementTree as ET
import subprocess
import sys
from collections import Counter, defaultdict
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = re.compile(r"\b(scripts/[\w./-]+\.(?:py|sh))\b")


def authorities(root: Path) -> dict:
    register = json.loads((root / "docs/backlog/register.json").read_text(encoding="utf-8"))
    status = json.loads((root / "docs/program/status.json").read_text(encoding="utf-8"))
    frozen = json.loads((root / "docs/program/evidence/frozen.json").read_text(encoding="utf-8"))["files"]
    decisions_md = (root / "docs/decisions.md").read_text(encoding="utf-8")
    return {
        "register_rows": len(register),
        "register_rows_needing_a_decision": sum(1 for r in register if r.get("needs_decision")),
        "program_packages": len(status["packages"]),
        "program_decisions": len(status.get("decisions", {})),
        "decisions_md_bullets": sum(1 for line in decisions_md.splitlines() if line.startswith("- ")),
        "frozen_files": len(frozen),
    }


def duplicate_execution(root: Path) -> dict:
    where: dict[str, set[str]] = defaultdict(set)
    for wf in sorted((root / ".github/workflows").glob("*.yml")):
        doc = yaml.safe_load(wf.read_text(encoding="utf-8")) or {}
        for job, body in (doc.get("jobs") or {}).items():
            for step in (body or {}).get("steps") or []:
                for script in SCRIPT.findall(str(step.get("run", ""))):
                    where[script].add(f"{wf.name}::{job}")
    dup = {s: sorted(j) for s, j in sorted(where.items()) if len(j) > 1}
    return {"scripts_invoked": len(where), "invoked_from_more_than_one_job": len(dup), "by_script": dup}


def update_sites(root: Path) -> dict:
    register = json.loads((root / "docs/backlog/register.json").read_text(encoding="utf-8"))
    frozen = set(json.loads((root / "docs/program/evidence/frozen.json").read_text(encoding="utf-8"))["files"])
    files = subprocess.run(["git", "-C", str(root), "ls-files", "*.md"], capture_output=True, text=True,
                           check=True).stdout.split()
    files = [f for f in files if f not in frozen and not f.startswith(("CHANGELOG", "docs/changelog-internal/"))
             and "/target/" not in f]
    texts = {f: (root / f).read_text(encoding="utf-8", errors="replace") for f in files}
    sites, short = {}, []
    for r in register:
        names = [n for n in [r["id"]] + list(r.get("aliases") or []) if "-" in n]
        if not names:
            short.append(r["id"])
            continue
        pattern = re.compile(r"(?<![\w-])(?:" + "|".join(re.escape(n) for n in names) + r")(?![\w-])")
        sites[r["id"]] = sorted(f for f, t in texts.items() if pattern.search(t))
    dist = Counter(len(v) for v in sites.values())
    widest = sorted(sites.items(), key=lambda kv: (-len(kv[1]), kv[0]))[:10]
    return {"files_scanned": len(files), "rows_by_site_count": dict(sorted(dist.items())),
            "rows_named_outside_the_register": sum(1 for v in sites.values() if v),
            "rows_not_measured_short_ids": short,
            "single_site_rows_by_file": dict(Counter(v[0] for v in sites.values() if len(v) == 1).most_common(5)),
            "widest": {k: v for k, v in widest}}


def gate_cost(run_dir: Path) -> dict:
    v = json.loads((run_dir / "verdict.json").read_text(encoding="utf-8"))
    gates = sorted(v["gates"], key=lambda g: -g.get("seconds", 0))
    return {"invocation": v["invocation"], "tier": v["tier"], "head": v["head"], "verdict": v["verdict"],
            "gates": len(gates), "seconds_total": sum(g.get("seconds", 0) for g in gates),
            "costliest": [{"seconds": g.get("seconds"), "command": g["command"]} for g in gates[:10]],
            "leg_overlap": leg_overlap(run_dir)}


def leg_overlap(run_dir: Path) -> dict:
    legs = {}
    for report in sorted(run_dir.glob("evidence/*/a2a-legs/*/junit.xml")):
        tree = ET.parse(report).getroot()
        legs[report.parent.name] = {(s.get("name"), c.get("name")) for s in tree.iter("testsuite")
                                    for c in s.iter("testcase")}
    names = sorted(legs)
    shared = set.intersection(*legs.values()) if legs else set()
    return {"legs": {n: len(legs[n]) for n in names}, "in_every_leg": len(shared),
            "only_in": {n: len(legs[n] - set().union(*(legs[m] for m in names if m != n))) for n in names}}


def main(argv: list[str]) -> int:
    out = {"authorities": authorities(ROOT), "duplicate_execution": duplicate_execution(ROOT),
           "update_sites": update_sites(ROOT)}
    if "--preflight" in argv:
        out["gate_cost"] = gate_cost(Path(argv[argv.index("--preflight") + 1]))
    print(json.dumps(out, indent=1))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
