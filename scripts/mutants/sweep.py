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
cargo-mutants' `mutants.out` with the shard's IDENTITY.json and LISTING.json).
The shards expected are the mutants-crate matrix of FILE (default
.github/workflows/mutants.yml; one package's with --package). Every verdict
is derived from the structured outcomes (outcomes.json); missed.txt,
timeout.txt and the other sidecars, the outcome header's counts and the exit
code are checked against them and never read in their place (on 2026-12-03 a
survivor that missed.txt did not list, or with no missed.txt, passed). Each
shard is classified:

  completed       COMPLETED marker with cargo-mutants' exit 0, 2 (survivors)
                  or 3 (timeouts), agreeing with its outcomes; exactly one
                  baseline, passing; only known summaries; every mutant its
                  mutants.json selected graded exactly once; mutants.json
                  round-robin slice K/N of LISTING.json; no outcome the
                  machine decided (scripts/mutants/incremental.py)
  cancelled       no COMPLETED marker: killed at the job timeout, cancelled
                  or the runner shut down; what it graded is partial
  aborted         a marker with another exit code (a signal, a usage error)
  unidentified    no IDENTITY.json, or one missing a field
  stale           built from another commit than --head
  mismatched      IDENTITY.json names another crate or shard than the
                  matrix, another listing or cargo-mutants than the
                  artifact holds, or mutants.json is not its slice
  unreadable      no readable mutants.json / outcomes.json / LISTING.json
  baseline        no baseline, more than one, or one that did not pass
  invalid         an outcome of a summary cargo-mutants does not grade with
  inconsistent    a sidecar missing or not listing its outcomes, a header
                  count, or the exit code, disagreeing with the outcomes
  infrastructure  a mutant's outcome was the disk or a lock, not the code
  incomplete      fewer mutants graded than selected, or one graded twice
  missing         no artifact at all

Exit 1 FAIL when REPORTS holds anything that is not a shard of the matrix, or
two completed shards of one crate name different identities (other than the
shard): that evidence is not one sweep. Otherwise exit 3 INCOMPLETE when any
expected shard is not completed, whatever the completed ones found, and
DIR/resume.json (beside REPORTS) names the shards to run again; exit 1 FAIL
when all completed and a mutant survived, or one mutant was graded by two
shards; exit 0 PASS otherwise. Timeouts are listed, and do not fail, as in
the summary job. A partial sweep is never PASS.

    sweep.py merge --prior DIR --into REPORTS --head SHA

resume: copies into REPORTS each shard of an earlier run (DIR) that is
completed at commit SHA and not completed in REPORTS, only when its whole
IDENTITY.json but the shard index equals that of a completed shard of the
same crate in REPORTS: the commit alone is not the execution (another
cargo-mutants, toolchain, nextest, runner, selection or listing grades
another sweep). With no completed shard of the crate in REPORTS nothing is
reused. `account --head SHA` then checks every shard again.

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

import hashlib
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
# cargo-mutants' graded summaries, and its sidecar file for each. Any other
# summary of a mutant is not a grade this accounting knows.
SIDECARS = {"CaughtMutant": "caught.txt", "MissedMutant": "missed.txt", "Unviable": "unviable.txt",
            "Timeout": "timeout.txt"}
HEADER = {"CaughtMutant": "caught", "MissedMutant": "missed", "Unviable": "unviable", "Timeout": "timeout"}
# IDENTITY.json, written by each shard: what it ran, on what, from which plan.
# Two shards of a crate must agree on every field but `shard`, and a shard
# is reused only into a sweep whose identity is the same (merge).
IDENTITY_FIELDS = ("head", "crate", "shard", "sharding", "selection", "test_args", "cargo_mutants", "rustc",
                   "nextest", "runner", "listing_sha256")


def matrix(workflow: Path, package: str = "") -> list[tuple[str, str, int, int]]:
    """(artifact name, crate, K, N) of each shard of the mutants-crate matrix."""
    text = workflow.read_text(encoding="utf-8")
    job = text[text.index("\n  mutants-crate:"):text.index("\n  mutants-summary:")]
    out = []
    for m in re.finditer(r"- crate: (\S+)\s*\n\s*short: (\S+)\s*\n\s*name: [^\n]*\n\s*shard: \"(\d+)/(\d+)\"", job):
        if not package or package in (m.group(1), m.group(2)):
            out.append((f"mutation-report-{m.group(2)}-{m.group(3)}-{m.group(4)}", m.group(1),
                        int(m.group(3)), int(m.group(4))))
    return out


def expected_shards(workflow: Path, package: str = "") -> list[str]:
    """Artifact names of the mutants-crate matrix: `mutation-report-SHORT-K-N`."""
    return [name for name, *_ in matrix(workflow, package)]


def _json(p: Path):
    return json.loads(p.read_text(encoding="utf-8"))


def identity(d: Path) -> tuple[dict | None, str]:
    """The shard's IDENTITY.json, or None and why it is not one."""
    try:
        doc = _json(d / "IDENTITY.json")
    except (OSError, ValueError) as e:
        return None, f"no readable IDENTITY.json ({e.__class__.__name__})"
    bad = [f for f in IDENTITY_FIELDS if not isinstance(doc.get(f), str) or not doc[f].strip()]
    extra = sorted(set(doc) - set(IDENTITY_FIELDS))
    if bad or extra:
        return None, f"IDENTITY.json fields missing or empty {bad}, unknown {extra}"
    return doc, ""


def plan_key(ident: dict) -> tuple:
    """What every shard of one sweep of one crate shares."""
    return tuple(ident[f] for f in IDENTITY_FIELDS if f != "shard")


def classify(d: Path, head: str | None = None, where: tuple[str, int, int] | None = None) \
        -> tuple[str, str, list[str], Counter, list[str], list[str]]:
    """(status, detail, graded identities, tally, survivors, timeouts), all
    from the shard's structured outcomes. `where` is the matrix's (crate, K,
    N) for this artifact; the sidecar files and the outcome header are checked
    against the outcomes, never read in their place."""
    graded, tally, survivors, timeouts = [], Counter(), [], []

    def out(status: str, detail: str):
        return status, detail, graded, tally, survivors, timeouts

    marker = d / "COMPLETED"
    if not marker.is_file():
        try:
            n = len(_json(d / "mutants.json"))
        except (OSError, ValueError):
            n = "?"
        return out("cancelled", f"no COMPLETED marker: its run did not return ({n} selected)")
    code = marker.read_text().strip()
    if code == "4":
        return out("baseline", "cargo-mutants exited 4: the unmutated baseline failed")
    if not code.isdigit() or int(code) not in GRADED_EXITS:
        return out("aborted", f"cargo-mutants exited {code or '(none recorded)'}")
    ident, why = identity(d)
    if ident is None:
        return out("unidentified", why)
    if head is not None and ident["head"] != head:
        return out("stale", f"built from {ident['head']}, not {head}")
    if where is not None and (ident["crate"], ident["shard"]) != (where[0], f"{where[1]}/{where[2]}"):
        return out("mismatched", f"IDENTITY.json is {ident['crate']} {ident['shard']}, the matrix "
                                 f"{where[0]} {where[1]}/{where[2]}")
    try:
        selected = _json(d / "mutants.json")
        doc = _json(d / "outcomes.json")
        outcomes = doc["outcomes"]
        listing_bytes = (d / "LISTING.json").read_bytes()
        listing = json.loads(listing_bytes)
    except (OSError, ValueError, KeyError, TypeError) as e:
        return out("unreadable", f"no readable mutants.json, outcomes.json and LISTING.json ({e.__class__.__name__})")
    if hashlib.sha256(listing_bytes).hexdigest() != ident["listing_sha256"]:
        return out("mismatched", "LISTING.json is not the listing IDENTITY.json names")
    version = str(doc.get("cargo_mutants_version", ""))
    if not version or version not in ident["cargo_mutants"]:
        return out("mismatched", f"outcomes.json is cargo-mutants {version or '?'}, IDENTITY.json "
                                 f"{ident['cargo_mutants']!r}")
    k, n = (int(x) for x in ident["shard"].split("/")) if re.fullmatch(r"\d+/\d+", ident["shard"]) else (-1, 0)
    if not 0 <= k < n:
        return out("mismatched", f"shard {ident['shard']!r} is not K/N")
    plan = [m for i, m in enumerate(listing) if i % n == k]
    if Counter(incremental.identities(selected)) != Counter(incremental.identities(plan)):
        return out("mismatched", f"mutants.json ({len(selected)}) is not shard {k}/{n} of LISTING.json "
                                 f"({len(plan)} of {len(listing)})")
    baselines = [o.get("summary") for o in outcomes if o.get("scenario") == "Baseline"]
    if baselines != ["Success"]:
        return out("baseline", f"the unmutated baseline(s): {baselines or 'none run'}")
    machine, by_summary, unknown, other = [], {s: [] for s in SIDECARS}, [], 0
    for o in outcomes:
        if o.get("scenario") == "Baseline":
            continue
        m = (o.get("scenario") or {}).get("Mutant") if isinstance(o.get("scenario"), dict) else None
        if not isinstance(m, dict):
            other += 1
            continue
        summary = o.get("summary")
        if summary not in SIDECARS:
            unknown.append(f"{m.get('name')}: {summary!r}")
            continue
        by_summary[summary].append(m.get("name"))
        why = incremental.infrastructure(d, o) or (
            incremental.unviable_evidence(d, o) if summary == "Unviable" else None)
        if why:
            machine.append(f"{m.get('name')}: {why}")
            continue
        graded.append(incremental.identities([m])[0])
        tally[summary] += 1
        if summary == "MissedMutant":
            survivors.append(m.get("name"))
        elif summary == "Timeout":
            timeouts.append(m.get("name"))
    if unknown or other:
        return out("invalid", f"{len(unknown)} outcome(s) of an unknown summary {unknown[:3]}, "
                              f"{other} of no mutant scenario")
    # The header's counts, the sidecar files and the exit code must each agree
    # with the outcomes; a missing sidecar is not an empty one.
    disagree = [f"header {HEADER[s]} {doc.get(HEADER[s])} != {len(v)}" for s, v in by_summary.items()
                if doc.get(HEADER[s]) != len(v)]
    if doc.get("total_mutants") != len(selected):
        disagree.append(f"header total_mutants {doc.get('total_mutants')} != {len(selected)} selected")
    for s, f in SIDECARS.items():
        if not (d / f).is_file():
            disagree.append(f"{f} missing")
        elif Counter(_read(d / f)) != Counter(by_summary[s]):
            disagree.append(f"{f} does not list the {s} outcomes")
    want = 2 if by_summary["MissedMutant"] else 3 if by_summary["Timeout"] else 0
    if int(code) != want:
        disagree.append(f"cargo-mutants exited {code}, its outcomes say {want}")
    if disagree:
        return out("inconsistent", "; ".join(disagree))
    if machine:
        return out("infrastructure", f"{len(machine)} outcome(s) decided by the machine: {machine[:3]}")
    if Counter(graded) != Counter(incremental.identities(selected)):
        got, want_ids = Counter(graded), Counter(incremental.identities(selected))
        lost, twice = sum((want_ids - got).values()), sum(v - 1 for v in got.values() if v > 1)
        return out("incomplete", f"{len(graded)} graded of {len(selected)} selected ({lost} never, {twice} twice)")
    return out("completed", f"{len(graded)} graded {dict(sorted(tally.items()))}")


def account(reports: Path, shards: list[tuple[str, str, int, int]], head: str | None = None) \
        -> tuple[int, list[str], dict]:
    lines, resume, seen, totals = [], [], Counter(), Counter()
    survivors, timeouts, plans = [], [], {}
    names = [s[0] for s in shards]
    for name, crate, k, n in shards:
        d = reports / name
        if not d.is_dir():
            lines.append(f"missing     {name}: no artifact")
            resume.append(name)
            continue
        status, detail, graded, tally, missed, slow = classify(d, head, (crate, k, n))
        lines.append(f"{status:<11} {name}: {detail}")
        if status != "completed":
            resume.append(name)
            continue
        plans.setdefault(crate, {}).setdefault(plan_key(identity(d)[0]), []).append(name)
        seen.update(graded)
        totals.update(tally)
        survivors += missed
        timeouts += slow
    extra = sorted(p.name for p in reports.iterdir() if p.name not in names) if reports.is_dir() else []
    lines += [f"unexpected  {n}: not a shard of the matrix" for n in extra]
    split = {c: p for c, p in plans.items() if len(p) > 1}
    for crate, p in sorted(split.items()):
        lines.append(f"mismatched plans for {crate}: " + " | ".join(", ".join(v) for v in p.values()))
    twice = sorted(i for i, c in seen.items() if c > 1)
    lines += [f"graded by {seen[i]} shards: {i}" for i in twice]
    lines += [f"survived: {s}" for s in survivors] + [f"timed out (listed, not failing): {t}" for t in timeouts]
    if extra or split:
        verdict, code = f"FAIL: {len(extra)} unexpected artifact(s), {len(split)} crate(s) graded under " \
                        "different plans; this evidence is not one sweep", 1
    elif resume:
        verdict, code = f"INCOMPLETE: {len(resume)} of {len(names)} shard(s) not completed; this sweep is not a " \
                        "measurement of the workspace and has no score", 3
    elif twice or survivors:
        verdict, code = f"FAIL: {len(survivors)} survivor(s), {len(twice)} mutant(s) graded twice", 1
    else:
        verdict, code = f"PASS: {len(names)} shard(s) completed, {sum(totals.values())} mutants graded once", 0
    return code, lines + [verdict], {"resume": resume, "head": head, "totals": dict(totals)}


def _read(p: Path) -> list[str]:
    return [ln for ln in p.read_text(encoding="utf-8").splitlines() if ln.strip()] if p.is_file() else []


def merge(prior: Path, into: Path, head: str, shards: list[tuple[str, str, int, int]]) -> list[str]:
    """Copies into `into` each shard completed in `prior` and not in `into`,
    only when its whole identity but the shard index is that of a shard
    completed in `into`: the same commit is not enough (another tool, flags,
    toolchain, runner or listing grades another sweep)."""
    log, current = [], {}
    for name, crate, k, n in shards:
        d = into / name
        if d.is_dir() and classify(d, head, (crate, k, n))[0] == "completed":
            current.setdefault(crate, set()).add(plan_key(identity(d)[0]))
    for name, crate, k, n in shards:
        src, dst = prior / name, into / name
        if crate in current and dst.is_dir() and classify(dst, head, (crate, k, n))[0] == "completed":
            continue
        if not src.is_dir() or classify(src, head, (crate, k, n))[0] != "completed":
            continue
        if len(current.get(crate, ())) != 1:
            log.append(f"not reused {name}: no one identity of a completed {crate} shard in {into} to bind it to")
            continue
        if plan_key(identity(src)[0]) not in current[crate]:
            log.append(f"not reused {name}: its identity is not this sweep's")
            continue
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
    import sweep_selftest  # noqa: PLC0415 - its fixtures are the probe's too
    return sweep_selftest.run()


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
    shards = matrix(Path(one("workflow", str(WORKFLOW))), one("package", "") or "")
    if argv[:1] == ["account"] and len(pos) == 1:
        reports = Path(pos[0])
        code, lines, data = account(reports, shards, one("head"))
        print("\n".join(f"sweep account: {ln}" for ln in lines))
        (reports.parent / "resume.json").write_text(json.dumps(data, indent=1), encoding="utf-8")
        return code
    if argv[:1] == ["merge"] and {"prior", "into", "head"} <= opts.keys():
        print("\n".join(merge(Path(one("prior")), Path(one("into")), one("head"), shards)) or "sweep merge: nothing reused")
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
