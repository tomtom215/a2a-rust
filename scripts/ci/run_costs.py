#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""What a workflow run cost, from the Actions API (FND-13 item 6).

The measure the CI work is judged against: each job's queue time (created to
started) and run time (started to completed), and how many jobs were
cancelled, skipped or failed. Measured, not estimated: it reads the API's
own timestamps. Fetch a run's jobs with

    gh api --paginate repos/OWNER/REPO/actions/runs/RUN_ID/jobs > run.json

(one JSON object per page; `--paginate` concatenates them) and then

    run_costs.py run.json [more.json...]     a table and totals per file
    run_costs.py --self-test

Job minutes are wall-clock per job, the sum GitHub reports as a run's usage
before any multiplier; not a bill. A job that never started counts in the
cancelled or skipped column, with no minutes.
"""

from __future__ import annotations

import json
import sys
from collections import Counter
from datetime import datetime
from pathlib import Path


def _t(s: str | None) -> datetime | None:
    return datetime.fromisoformat(s.replace("Z", "+00:00")) if s else None


def jobs_of(text: str) -> list[dict]:
    """Every job in `text`, one or several concatenated API pages."""
    out, dec, i = [], json.JSONDecoder(), 0
    while i < len(text):
        while i < len(text) and text[i].isspace():
            i += 1
        if i >= len(text):
            break
        page, i = dec.raw_decode(text, i)
        out += page.get("jobs", [])
    return out


def summarise(jobs: list[dict]) -> tuple[list[tuple], dict]:
    rows, conclusions = [], Counter()
    run_min = queue_min = 0.0
    for j in jobs:
        created, started, done = _t(j.get("created_at")), _t(j.get("started_at")), _t(j.get("completed_at"))
        conclusion = j.get("conclusion") or j.get("status") or "unknown"
        conclusions[conclusion] += 1
        ran = (done - started).total_seconds() / 60 if started and done and conclusion != "skipped" else 0.0
        queued = (started - created).total_seconds() / 60 if created and started else 0.0
        run_min += max(ran, 0.0)
        queue_min += max(queued, 0.0)
        rows.append((j.get("name", "?"), conclusion, round(queued, 1), round(ran, 1)))
    return rows, {"jobs": len(jobs), "job_minutes": round(run_min, 1), "queue_minutes": round(queue_min, 1),
                  "conclusions": dict(sorted(conclusions.items()))}


def self_test() -> int:
    page1 = {"jobs": [
        {"name": "a", "conclusion": "success", "created_at": "2026-11-26T10:00:00Z",
         "started_at": "2026-11-26T10:02:00Z", "completed_at": "2026-11-26T10:32:00Z"},
        {"name": "b", "conclusion": "cancelled", "created_at": "2026-11-26T10:00:00Z",
         "started_at": "2026-11-26T10:01:00Z", "completed_at": "2026-11-26T10:11:00Z"}]}
    page2 = {"jobs": [{"name": "c", "conclusion": "skipped", "created_at": "2026-11-26T10:00:00Z",
                       "started_at": "2026-11-26T10:00:00Z", "completed_at": "2026-11-26T10:00:00Z"}]}
    rows, total = summarise(jobs_of(json.dumps(page1) + "\n" + json.dumps(page2)))
    want = {"jobs": 3, "job_minutes": 40.0, "queue_minutes": 3.0,
            "conclusions": {"cancelled": 1, "skipped": 1, "success": 1}}
    ok = total == want and rows[0] == ("a", "success", 2.0, 30.0)
    print(f"run_costs self-test: {'1 of 1 passed' if ok else f'FAIL {total} {rows}'}")
    return 0 if ok else 1


def main(argv: list[str]) -> int:
    if argv == ["--self-test"]:
        return self_test()
    if not argv or any(a.startswith("-") for a in argv):
        print(__doc__, file=sys.stderr)
        return 2
    for path in argv:
        rows, total = summarise(jobs_of(Path(path).read_text(encoding="utf-8")))
        print(f"## {path}\n\n| Job | Conclusion | Queued (min) | Ran (min) |\n|---|---|---:|---:|")
        for name, conclusion, queued, ran in sorted(rows, key=lambda r: -r[3]):
            print(f"| {name} | {conclusion} | {queued} | {ran} |")
        print(f"\n{total['jobs']} jobs, {total['job_minutes']} job minutes, {total['queue_minutes']} "
              f"queue minutes; {total['conclusions']}\n")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
