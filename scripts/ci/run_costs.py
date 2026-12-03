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
    run_costs.py --steps REGEX run.json...   each step of the jobs whose name
                                             matches REGEX, e.g. `^Test \\(`:
                                             what each test leg cost (R-015)
    run_costs.py --self-test

Job minutes are wall-clock per job, the sum GitHub reports as a run's usage
before any multiplier; not a bill. A job that never started counts in the
cancelled or skipped column, with no minutes.
"""

from __future__ import annotations

import json
import re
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


def steps_of(jobs: list[dict], pattern: str) -> list[tuple]:
    """(job, step, conclusion, seconds) of each step of each job whose name
    matches `pattern`, in the job's order: the API's own step timestamps. A
    step that never started has no seconds."""
    rx, rows = re.compile(pattern), []
    for j in jobs:
        if not rx.search(j.get("name", "")):
            continue
        for st in j.get("steps") or []:
            started, done = _t(st.get("started_at")), _t(st.get("completed_at"))
            secs = (done - started).total_seconds() if started and done else 0.0
            rows.append((j.get("name", "?"), st.get("name", "?"),
                         st.get("conclusion") or st.get("status") or "unknown", round(max(secs, 0.0), 1)))
    return rows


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
    page1["jobs"][0]["steps"] = [
        {"name": "Test (default features)", "conclusion": "success",
         "started_at": "2026-11-26T10:02:00Z", "completed_at": "2026-11-26T10:12:30Z"},
        {"name": "Test (signing feature)", "conclusion": "skipped", "started_at": None, "completed_at": None}]
    page1["jobs"][1]["steps"] = [{"name": "x", "conclusion": "success",
                                  "started_at": "2026-11-26T10:01:00Z", "completed_at": "2026-11-26T10:02:00Z"}]
    steps = steps_of(jobs_of(json.dumps(page1)), "^a$")
    ok_steps = steps == [("a", "Test (default features)", "success", 630.0),
                         ("a", "Test (signing feature)", "skipped", 0.0)]
    passed = ok + ok_steps
    print(f"run_costs self-test: {passed} of 2 passed" + ("" if ok else f"; FAIL {total} {rows}")
          + ("" if ok_steps else f"; FAIL steps {steps}"))
    return 0 if passed == 2 else 1


def main(argv: list[str]) -> int:
    if argv == ["--self-test"]:
        return self_test()
    if argv[:1] == ["--steps"] and len(argv) >= 3:
        for path in argv[2:]:
            rows = steps_of(jobs_of(Path(path).read_text(encoding="utf-8")), argv[1])
            if not rows:  # a measure of nothing is not a measure
                print(f"run_costs: no step of a job matching {argv[1]!r} in {path}", file=sys.stderr)
                return 1
            print(f"## {path}: steps of jobs matching {argv[1]!r}\n\n"
                  "| Job | Step | Conclusion | Seconds |\n|---|---|---|---:|")
            for row in rows:
                print("| {} | {} | {} | {} |".format(*row))
            per_job: dict[str, float] = {}
            for job, _, _, secs in rows:
                per_job[job] = per_job.get(job, 0.0) + secs
            print("\n" + "; ".join(f"{job}: {round(t / 60, 1)} step minutes" for job, t in per_job.items()) + "\n")
        return 0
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
