#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""The scheduled full mutation sweep: what each shard finished, what to run
again, and what the next sweep costs (R-014).

Run 46344801784 (2026-11-30, main) ended with 6 of 73 jobs successful and 61
cancelled; shard 44/60 exited 143 on runner shutdown with 241 mutants
listed. The summary job's checks key on a COMPLETED marker and a report
count, so a shard the runner killed after the marker, a shard that graded
part of its list, and an infrastructure outcome each read as complete. This
accounts for every shard by its own evidence:

    sweep.py account REPORTS [--workflow FILE] [--package P] [--head SHA]

REPORTS holds the shards' artifacts (`mutation-report-SHORT-K-N/`, each
cargo-mutants' `mutants.out`). The shards expected are the mutants-crate
matrix of FILE (default .github/workflows/mutants.yml; one package's with
--package). Each is classified:

  completed       COMPLETED marker with cargo-mutants' exit 0, 2 (survivors)
                  or 3 (timeouts); a passing baseline; every mutant
                  mutants.json selected graded exactly once; no outcome the
                  machine decided (scripts/mutants/incremental.py); its
                  HEAD_SHA, when --head is given, that commit
  cancelled       no COMPLETED marker: killed at the job timeout, cancelled
                  or the runner shut down; what it graded is partial
  aborted         a marker with another exit code (a signal, a usage error)
  incomplete      fewer mutants graded than selected, or one graded twice
  baseline        the unmutated baseline did not pass
  infrastructure  a mutant's outcome was the disk or a lock, not the code
  stale           built from another commit than --head
  unreadable      no readable mutants.json / outcomes.json
  missing         no artifact at all

Exit 3 INCOMPLETE when any expected shard is not completed, whatever the
completed ones found, and DIR/resume.json (beside REPORTS) names the shards
to run again; exit 1 FAIL when all completed and a mutant survived, or one
mutant was graded by two shards; exit 0 PASS otherwise. Timeouts are listed,
and do not fail, as in the summary job. A partial sweep is never PASS.

    sweep.py merge --prior DIR --into REPORTS --head SHA

resume: copies into REPORTS each shard of an earlier run (DIR) that is
completed at commit SHA and not completed in REPORTS. Only exact completed
shards are reused; `account --head SHA` then checks every shard's commit.

    sweep.py budget --shard-minutes M --fixed-minutes F --jobs J
                    [--concurrency C] --count CRATE=N... OUTCOMES...

the shards each crate needs so that its slowest shard fits M minutes, from
recorded per-mutant build and test seconds (cargo-mutants' outcomes.json
`phase_results`, as uploaded by earlier shards): per crate, the mean seconds
a graded mutant took, times N mutants, over J workers, plus F minutes of
fixed cost per shard. M, F and the concurrency are policy inputs (DEC-03);
this script has no default for them.

    sweep.py --self-test
"""

from __future__ import annotations

import json
import math
import re
import shutil
import sys
import tempfile
from collections import Counter
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import incremental  # noqa: E402

GRADED_EXITS = {0: "success", 2: "survivors", 3: "timeouts"}
WORKFLOW = Path(__file__).resolve().parents[2] / ".github" / "workflows" / "mutants.yml"


def expected_shards(workflow: Path, package: str = "") -> list[str]:
    """Artifact names of the mutants-crate matrix: `mutation-report-SHORT-K-N`."""
    text = workflow.read_text(encoding="utf-8")
    job = text[text.index("\n  mutants-crate:"):text.index("\n  mutants-summary:")]
    names = []
    for m in re.finditer(r"- crate: (\S+)\s*\n\s*short: (\S+)\s*\n\s*name: [^\n]*\n\s*shard: \"(\d+)/(\d+)\"", job):
        if not package or package in (m.group(1), m.group(2)):
            names.append(f"mutation-report-{m.group(2)}-{m.group(3)}-{m.group(4)}")
    return names


def classify(d: Path, head: str | None = None) -> tuple[str, str, list[str], Counter]:
    """(status, detail, graded identities, tally of graded summaries)."""
    marker = d / "COMPLETED"
    try:
        selected = json.loads((d / "mutants.json").read_text(encoding="utf-8"))
        outcomes = json.loads((d / "outcomes.json").read_text(encoding="utf-8"))["outcomes"]
    except (OSError, ValueError, KeyError) as e:
        selected, outcomes = None, None
        unreadable = e.__class__.__name__
    graded, tally, machine, baseline = [], Counter(), [], None
    for o in outcomes or []:
        if o.get("scenario") == "Baseline":
            baseline = o.get("summary")
            continue
        m = (o.get("scenario") or {}).get("Mutant") if isinstance(o.get("scenario"), dict) else None
        if m is None:
            continue
        why = incremental.infrastructure(d, o) or (
            incremental.unviable_evidence(d, o) if o.get("summary") == "Unviable" else None)
        if why:
            machine.append(f"{m.get('name')}: {why}")
            continue
        graded.append(incremental.identities([m])[0])
        tally[o.get("summary")] += 1
    if not marker.is_file():
        n = len(selected) if selected is not None else "?"
        return "cancelled", f"no COMPLETED marker: {len(graded)} of {n} graded before it stopped", graded, tally
    code = marker.read_text().strip()
    if code == "4":
        return "baseline", "cargo-mutants exited 4: the unmutated baseline failed", graded, tally
    if not code.isdigit() or int(code) not in GRADED_EXITS:
        return "aborted", f"cargo-mutants exited {code or '(none recorded)'}", graded, tally
    if outcomes is None:
        return "unreadable", f"no readable mutants.json and outcomes.json ({unreadable})", graded, tally
    if head is not None and (d / "HEAD_SHA").is_file() and (d / "HEAD_SHA").read_text().strip() != head:
        return "stale", f"built from {(d / 'HEAD_SHA').read_text().strip()}, not {head}", graded, tally
    if head is not None and not (d / "HEAD_SHA").is_file():
        return "stale", "records no HEAD_SHA to compare with the sweep's commit", graded, tally
    if baseline != "Success":
        return "baseline", f"the unmutated baseline was {baseline or 'not run'}", graded, tally
    if machine:
        return "infrastructure", f"{len(machine)} outcome(s) decided by the machine: {machine[:3]}", graded, tally
    want = Counter(incremental.identities(selected))
    got = Counter(graded)
    if got != want:
        lost, twice = sum((want - got).values()), sum(n - 1 for n in got.values() if n > 1)
        return "incomplete", f"{len(graded)} graded of {len(selected)} selected ({lost} never, {twice} twice)", \
            graded, tally
    return "completed", f"{len(graded)} graded {dict(sorted(tally.items()))}", graded, tally


def account(reports: Path, names: list[str], head: str | None = None) -> tuple[int, list[str], dict]:
    lines, resume, seen, totals = [], [], Counter(), Counter()
    survivors, timeouts = [], []
    for name in names:
        d = reports / name
        if not d.is_dir():
            lines.append(f"missing     {name}: no artifact")
            resume.append(name)
            continue
        status, detail, graded, tally = classify(d, head)
        lines.append(f"{status:<11} {name}: {detail}")
        if status != "completed":
            resume.append(name)
            continue
        seen.update(graded)
        totals.update(tally)
        survivors += [ln for ln in _read(d / "missed.txt")]
        timeouts += [ln for ln in _read(d / "timeout.txt")]
    extra = sorted(p.name for p in reports.iterdir() if p.is_dir() and p.name not in names) if reports.is_dir() else []
    lines += [f"unexpected  {n}: not a shard of the matrix" for n in extra]
    twice = sorted(i for i, n in seen.items() if n > 1)
    lines += [f"graded by {seen[i]} shards: {i}" for i in twice]
    lines += [f"survived: {s}" for s in survivors] + [f"timed out (listed, not failing): {t}" for t in timeouts]
    if resume:
        verdict, code = f"INCOMPLETE: {len(resume)} of {len(names)} shard(s) not completed; this sweep is not a " \
                        "measurement of the workspace and has no score", 3
    elif twice or survivors:
        verdict, code = f"FAIL: {len(survivors)} survivor(s), {len(twice)} mutant(s) graded twice", 1
    else:
        verdict, code = f"PASS: {len(names)} shard(s) completed, {sum(totals.values())} mutants graded once", 0
    return code, lines + [verdict], {"resume": resume, "head": head, "totals": dict(totals)}


def _read(p: Path) -> list[str]:
    return [ln for ln in p.read_text(encoding="utf-8").splitlines() if ln.strip()] if p.is_file() else []


def merge(prior: Path, into: Path, head: str, names: list[str]) -> list[str]:
    log = []
    for name in names:
        src, dst = prior / name, into / name
        if dst.is_dir() and classify(dst, head)[0] == "completed":
            continue
        if src.is_dir() and classify(src, head)[0] == "completed":
            if dst.exists():
                shutil.rmtree(dst)
            shutil.copytree(src, dst)
            (dst / "RESUMED_FROM").write_text(str(prior) + "\n")
            log.append(f"reused {name} from {prior}")
    return log


def mutant_seconds(outcomes_files: list[Path]) -> dict[str, list[float]]:
    """Per package, the build+test seconds of each graded mutant."""
    out: dict[str, list[float]] = {}
    for f in outcomes_files:
        for o in json.loads(f.read_text(encoding="utf-8")).get("outcomes", []):
            m = (o.get("scenario") or {}).get("Mutant") if isinstance(o.get("scenario"), dict) else None
            if m and o.get("summary") in ("CaughtMutant", "MissedMutant", "Unviable", "Timeout"):
                out.setdefault(m.get("package"), []).append(
                    sum(float(p.get("duration", 0)) for p in o.get("phase_results") or []))
    return out


def budget(seconds: dict[str, list[float]], counts: dict[str, int], shard_minutes: float, fixed_minutes: float,
           jobs: int, concurrency: int | None) -> tuple[list[str], int]:
    lines, total_shards, problems = [], 0, 0
    room = shard_minutes - fixed_minutes
    if room <= 0:
        return [f"budget: --shard-minutes {shard_minutes} leaves no room after {fixed_minutes} fixed"], 1
    for crate, n in sorted(counts.items()):
        samples = seconds.get(crate, [])
        if not samples:
            lines.append(f"{crate}: no recorded mutant timings; nothing to size from")
            problems += 1
            continue
        mean = sum(samples) / len(samples)
        work = n * mean / jobs / 60
        shards = max(1, math.ceil(work / room))
        total_shards += shards
        lines.append(f"{crate}: {n} mutants x {mean:.1f} s mean ({len(samples)} recorded) / {jobs} jobs = "
                     f"{work:.0f} min; {shards} shard(s) of ~{fixed_minutes + work / shards:.0f} min")
    if concurrency:
        waves = math.ceil(total_shards / concurrency)
        lines.append(f"{total_shards} shard(s), {waves} wave(s) at {concurrency} concurrent: critical path "
                     f"~{waves * shard_minutes:.0f} min at the per-shard bound")
    return lines, 1 if problems else 0


def self_test() -> int:
    failures = []

    def m(n: int) -> dict:
        return {"package": "p", "file": "src/lib.rs", "function": {"function_name": "f"}, "genre": "FnValue",
                "replacement": "()", "name": f"src/lib.rs:{n}: replace f", "span": {"start": {"line": n, "column": 1}}}

    def shard(root: Path, name: str, ids: list[int], *, graded: list[int] | None = None, summary: str = "CaughtMutant",
              marker: str | None = "0", baseline: str = "Success", head: str = "abc", phase: float = 60.0) -> None:
        d = root / name
        d.mkdir(parents=True)
        (d / "mutants.json").write_text(json.dumps([m(i) for i in ids]))
        outs = [{"scenario": "Baseline", "summary": baseline}] + [
            {"scenario": {"Mutant": m(i)}, "summary": summary,
             "phase_results": [{"phase": "Build", "duration": phase / 2}, {"phase": "Test", "duration": phase / 2}]}
            for i in (ids if graded is None else graded)]
        (d / "outcomes.json").write_text(json.dumps({"outcomes": outs}))
        (d / "missed.txt").write_text("".join(f"src/lib.rs:{i}: replace f\n" for i in ids if summary == "MissedMutant"))
        if marker is not None:
            (d / "COMPLETED").write_text(marker + "\n")
        (d / "HEAD_SHA").write_text(head + "\n")

    names = ["mutation-report-a-0-2", "mutation-report-a-1-2"]
    cases = [
        ("all completed", lambda r: (shard(r, names[0], [1, 2]), shard(r, names[1], [3])), 0, "PASS"),
        ("a survivor", lambda r: (shard(r, names[0], [1, 2]), shard(r, names[1], [3], summary="MissedMutant",
                                                                     marker="2")), 1, "survived"),
        ("a shard cancelled by the runner", lambda r: (shard(r, names[0], [1, 2]), shard(r, names[1], [3, 4],
                                                                                         graded=[3], marker=None)),
         3, "cancelled"),
        ("a shard killed after its marker (exit 143)", lambda r: (shard(r, names[0], [1, 2]),
                                                                  shard(r, names[1], [3], marker="143")), 3, "aborted"),
        ("a shard that graded part of its list", lambda r: (shard(r, names[0], [1, 2], graded=[1]),
                                                            shard(r, names[1], [3])), 3, "incomplete"),
        ("a failed baseline", lambda r: (shard(r, names[0], [1, 2], baseline="Failure", graded=[], marker="4"),
                                         shard(r, names[1], [3])), 3, "baseline"),
        ("a missing artifact", lambda r: shard(r, names[0], [1, 2]), 3, "missing"),
        ("one mutant in two shards", lambda r: (shard(r, names[0], [1, 2]), shard(r, names[1], [2])), 1,
         "graded by 2 shards"),
        ("a survivor beside a cancelled shard is still INCOMPLETE",
         lambda r: (shard(r, names[0], [1], summary="MissedMutant", marker="2"), shard(r, names[1], [3], marker=None)),
         3, "INCOMPLETE"),
        ("another commit's shard", lambda r: (shard(r, names[0], [1, 2]), shard(r, names[1], [3], head="old")),
         3, "stale"),
    ]
    with tempfile.TemporaryDirectory() as t:
        for k, (what, setup, want_code, want_text) in enumerate(cases):
            r = Path(t) / f"c{k}"
            r.mkdir()
            setup(r)
            code, lines, _ = account(r, names, head="abc")
            if code != want_code or not any(want_text in ln for ln in lines):
                failures.append(f"{what}: exit {code}, wanted {want_code} with {want_text!r}: {lines}")
        prior, cur = Path(t) / "prior", Path(t) / "cur"
        prior.mkdir(), cur.mkdir()
        shard(prior, names[0], [1, 2])
        shard(prior, names[1], [3], head="old")
        shard(cur, names[1], [3])
        log = merge(prior, cur, "abc", names)
        code, lines, _ = account(cur, names, head="abc")
        if code != 0 or log != [f"reused {names[0]} from {prior}"]:
            failures.append(f"resume of the missing shard only: {log} {lines}")
        cur2 = Path(t) / "cur2"
        cur2.mkdir()
        shard(cur2, names[0], [1, 2])
        if merge(prior, cur2, "abc", names) or account(cur2, names, head="abc")[0] != 3:
            failures.append("a prior shard of another commit was reused")
        secs = mutant_seconds([prior / names[0] / "outcomes.json"])
        lines, code = budget(secs, {"p": 240}, shard_minutes=60, fixed_minutes=10, jobs=4, concurrency=20)
        if code != 0 or "p: 240 mutants x 60.0 s" not in lines[0] or "2 shard(s)" not in lines[0]:
            failures.append(f"budget: {lines}")
        if budget(secs, {"q": 5}, 60, 10, 4, None)[1] != 1:
            failures.append("budget sized a crate with no recorded timings")
    real = expected_shards(WORKFLOW)
    literal = re.search(r"EXPECTED_SHARDS: (\d+)", WORKFLOW.read_text()).group(1)
    if len(real) != int(literal) or len(set(real)) != len(real):
        failures.append(f"the workflow's matrix gives {len(real)} shard names, EXPECTED_SHARDS is {literal}")
    for f in failures:
        print(f"sweep self-test FAIL: {f}")
    total = len(cases) + 5
    print(f"sweep self-test: {total - len(failures)} of {total} passed")
    return 1 if failures else 0


def main(argv: list[str]) -> int:
    if argv == ["--self-test"]:
        return self_test()
    opts, pos, it = {}, [], iter(argv[1:])
    for a in it:
        if a.startswith("--"):
            opts.setdefault(a[2:], []).append(next(it, ""))
        else:
            pos.append(a)
    one = lambda k, d=None: opts.get(k, [d])[0]  # noqa: E731
    names = expected_shards(Path(one("workflow", str(WORKFLOW))), one("package", "") or "")
    if argv[:1] == ["account"] and len(pos) == 1:
        reports = Path(pos[0])
        code, lines, data = account(reports, names, one("head"))
        print("\n".join(f"sweep account: {ln}" for ln in lines))
        (reports.parent / "resume.json").write_text(json.dumps(data, indent=1), encoding="utf-8")
        return code
    if argv[:1] == ["merge"] and {"prior", "into", "head"} <= opts.keys():
        print("\n".join(merge(Path(one("prior")), Path(one("into")), one("head"), names)) or "sweep merge: nothing reused")
        return 0
    if argv[:1] == ["budget"] and {"shard-minutes", "fixed-minutes", "jobs", "count"} <= opts.keys() and pos:
        counts = {c.split("=")[0]: int(c.split("=")[1]) for c in opts["count"]}
        lines, code = budget(mutant_seconds([Path(p) for p in pos]), counts, float(one("shard-minutes")),
                             float(one("fixed-minutes")), int(one("jobs")),
                             int(one("concurrency")) if "concurrency" in opts else None)
        print("\n".join(f"sweep budget: {ln}" for ln in lines))
        return code
    print(__doc__, file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
