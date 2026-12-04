#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""Checks the one register of what is open, `docs/backlog/register.json`
(FND-05; E06 §9), and the ROADMAP block generated from it.

Six documents said what was open, and none was authoritative on closure:
fixes landed without a register changing, ten id series collided, and line
citations drifted at every release. Status now lives in this file alone, and
this checker refuses, for every row:

  * an id that is not unique, or an alias that is another row's id or alias;
  * a status outside the closed set, or a `blocks` entry that names no row;
  * an evidence path that does not exist, or an anchor not found in it (an
    anchor is a heading, a test name or a symbol, never a line number: one
    that is only digits, or `path:line`, is refused);
  * a `fixed` row whose `closed_by` names neither a test nor an artifact; a
    test that is not a `fn` of that name in that file, or is `#[ignore]`d for
    a reason other than `needs ...` (the convention for a test CI runs with
    its service); an artifact (for a documentation, configuration or
    compiler-enforced-type row, which no test pins, or a `check`: a script's
    self-test, a CI step, an example's harness) whose kind is not one of
    those, or whose anchor is not in its file;
  * a `verification` other than `executed` (a regression test was run, and
    failed before the fix) or `read-only` (the code was read, nothing run),
    or an `executed` fixed row whose `closed_by` names no test or check;
  * a `sources` path (where the row was first written down, kept as a path:
    its old line numbers drifted) that does not exist;
  * a row that is not `fixed` and has `closed_by` set;

and refuses a ROADMAP whose block between the markers is not the one
`render()` makes from the register (`--write` rewrites it).

It also checks where the tests the register requires, and the tests the
mutation profile leaves out, run (R-016; `scripts/lib/required_coverage.py`):
a closing test that needs PostgreSQL must be in a module or target
`run_postgres_suites.py` runs, and one that needs another service must be
run by name in a workflow step; each mutation-profile exclusion must be
accounted for as run by a job that names it, or as a non-gate with its
reason; each job so named is an obligation that records what it ran
(`scripts/check_obligations.py --check`, X4-16), whose records
`check_obligations.py verify` checks for an exact head. That a closing test needing no service passed is checked over the
CI legs' reports, by `scripts/ci/check_leg_reports.py`.

It also holds frozen evidence to its recorded digests
(`scripts/lib/frozen.py`, X4-18).

    check_backlog.py              checks
    check_backlog.py --write      rewrites ROADMAP's generated block
    check_backlog.py --show ID    where one finding (register id or alias),
                                  program package or decision stands: the one
                                  place each is kept (X4-18)
    check_backlog.py --self-test
"""

from __future__ import annotations

import json
import re
import sys
import tempfile
from collections import Counter, defaultdict
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "scripts" / "lib"))
import required_coverage  # noqa: E402

sys.path.insert(0, str(ROOT / "scripts"))
import check_obligations  # noqa: E402
import frozen  # noqa: E402
STATUS = Path("docs/program/status.json")
REGISTER = Path("docs/backlog/register.json")
ROADMAP = Path("ROADMAP.md")
BEGIN = "<!-- backlog-register:begin -->"
END = "<!-- backlog-register:end -->"
STATUSES = ("open", "partial", "decision", "maintainer-action", "waiting-upstream", "accepted", "fixed",
            "stale")
LIVE = ("open", "partial", "decision", "maintainer-action", "waiting-upstream")
VERIFICATIONS = ("executed", "read-only")
LINE_ANCHOR = re.compile(r"^\d+$|:\d+$")


SHORT = 12


def anchor_found(text: str, anchor: str) -> bool:
    """The anchor, or a symbol path's last segment, appears in the file; a
    short one (under SHORT characters) only if it is defined there (`fn`,
    `struct`, `enum`, `trait`, `mod`, `type`, `const`, `static`) or occurs
    once, so that `open` cannot stand for any line that says open."""
    parts = anchor.split("::")
    if len(parts) > 1 and re.search(rf"\b(?:struct|enum|trait|impl)\s+{re.escape(parts[-2])}\b", text):
        return parts[-1] in text  # `Type::member`, the type defined here
    if anchor not in text:
        anchor = parts[-1]
        if anchor not in text:
            return False
    if len(anchor) >= SHORT:
        return True
    defined = re.search(rf"\b(?:fn|struct|enum|trait|mod|type|const|static)\s+{re.escape(anchor)}\b", text)
    return bool(defined) or text.count(anchor) == 1


def test_problem(root: Path, test: dict) -> str | None:
    path, name = test.get("path"), test.get("name")
    if not path or not name:
        return "names no test (path and name)"
    name = name.split("::")[-1]  # a test named with its module path
    full = root / path
    if not full.is_file():
        return f"test file {path} does not exist"
    lines = full.read_text(encoding="utf-8", errors="replace").splitlines()
    for i, line in enumerate(lines):
        if re.search(rf"\bfn {re.escape(name)}\b", line):
            # Only the attributes and comments directly above this `fn`; one
            # of them must make it a test (a helper or the fixed code itself
            # is not one).
            j, is_test = i - 1, False
            while j >= 0 and lines[j].strip().startswith(("#[", "//")):
                m = re.search(r'#\[ignore(?:\s*=\s*"([^"]*)")?', lines[j])
                if m and not (m.group(1) or "").startswith("needs "):
                    return f"test {name} is ignored ({m.group(1) or 'no reason'})"
                is_test = is_test or bool(re.match(r"\s*#\[(\w+::)*test\b", lines[j]))
                j -= 1
            return None if is_test else f"fn {name} in {path} is not a test (no #[test] attribute)"
    return f"no fn {name} in {path}"


ARTIFACT_KINDS = ("documentation", "configuration", "type", "check")


def artifact_problem(root: Path, artifact: dict) -> str | None:
    path, anchor, kind = artifact.get("path", ""), artifact.get("anchor", ""), artifact.get("kind")
    if kind not in ARTIFACT_KINDS:
        return f"artifact kind {kind!r} is not one of {', '.join(ARTIFACT_KINDS)}"
    full = root / path
    if not path or not full.is_file():
        return f"artifact {path!r} does not exist"
    if not anchor or not anchor_found(full.read_text(encoding="utf-8", errors="replace"), anchor):
        return f"artifact anchor {anchor!r} not found in {path}"
    return None


def problems(root: Path, rows: list[dict]) -> list[str]:
    out = []
    ids = Counter(r.get("id") for r in rows)
    out += [f"{i}: the id is not unique ({n} rows)" for i, n in ids.items() if n > 1]
    names: dict[str, str] = {r["id"]: r["id"] for r in rows if "id" in r}
    for r in rows:
        for alias in r.get("aliases", []):
            if alias in names and names[alias] != r["id"]:
                out.append(f"{r['id']}: alias {alias} is already {names[alias]}")
            names.setdefault(alias, r["id"])
    for r in rows:
        rid = r.get("id", "?")
        status = r.get("status")
        if status not in STATUSES:
            out.append(f"{rid}: status {status!r} is not one of {', '.join(STATUSES)}")
        for b in r.get("blocks", []):
            if b not in names:
                out.append(f"{rid}: blocks {b}, which is no row's id or alias")
        for ev in r.get("evidence", []):
            path, anchor = ev.get("path", ""), ev.get("anchor", "")
            full = root / path
            if not path or not full.exists():
                out.append(f"{rid}: evidence path {path!r} does not exist")
            elif LINE_ANCHOR.search(anchor or "") or not anchor:
                out.append(f"{rid}: evidence anchor {anchor!r} in {path} is a line, or empty")
            elif full.is_file() and not anchor_found(full.read_text(encoding="utf-8", errors="replace"), anchor):
                out.append(f"{rid}: anchor {anchor!r} not found in {path}")
        for src in r.get("sources", []):
            if not (root / src).exists():
                out.append(f"{rid}: source {src!r} does not exist")
        verification = r.get("verification")
        if verification not in VERIFICATIONS:
            out.append(f"{rid}: verification {verification!r} is not one of {', '.join(VERIFICATIONS)}")
        elif verification == "executed" and status == "fixed":
            c = r.get("closed_by") or {}
            if not c.get("test") and (c.get("artifact") or {}).get("kind") != "check":
                out.append(f"{rid}: executed, but its closed_by names no test or check that was run")
        closed = r.get("closed_by")
        if status == "fixed":
            closed = closed or {}
            artifact = closed.get("artifact")
            if closed.get("test") or not artifact:
                why = test_problem(root, closed.get("test") or {})
            else:
                why = artifact_problem(root, artifact)
            if why:
                out.append(f"{rid}: fixed, but its closed_by {why}")
        elif closed:
            out.append(f"{rid}: {status}, but closed_by is set")
    return out


def render(rows: list[dict]) -> str:
    live = [r for r in rows if r.get("status") in LIVE]
    counts = Counter(r.get("status") for r in rows)
    head = ", ".join(f"{counts[s]} {s}" for s in STATUSES if counts[s])
    out = [BEGIN, "",
           f"Generated from [`{REGISTER}`]({REGISTER}) by `scripts/check_backlog.py --write`; do not edit "
           f"between the markers. {len(rows)} rows: {head}. The {len(live)} not done, by area:", ""]
    by_area = defaultdict(list)
    for r in live:
        by_area[r.get("area", "other")].append(r)
    for area in sorted(by_area):
        out.append(f"- **{area}**")
        for r in sorted(by_area[area], key=lambda r: r["id"]):
            target = f" `[{r['target']}]`" if r.get("target") else ""
            out.append(f"  - `{r['id']}` ({r['status']}){target}: {r.get('title', '').strip()}")
    out += ["", END]
    return "\n".join(out)


def block_of(text: str) -> str | None:
    if text.count(BEGIN) != 1 or text.count(END) != 1:
        return None
    return text[text.index(BEGIN):text.index(END) + len(END)]


def check(root: Path, write: bool = False, coverage: bool = False) -> int:
    rows = json.loads((root / REGISTER).read_text(encoding="utf-8"))
    found = problems(root, rows)
    if coverage:
        found += required_coverage.static_problems(root, rows)
        found += check_obligations.static_problems(root)
        found += frozen.problems(root)
    roadmap = (root / ROADMAP).read_text(encoding="utf-8")
    block, want = block_of(roadmap), render(rows)
    if block is None:
        found.append(f"{ROADMAP}: needs exactly one {BEGIN} ... {END} block")
    elif block != want:
        if write:
            (root / ROADMAP).write_text(roadmap.replace(block, want), encoding="utf-8")
        else:
            found.append(f"{ROADMAP}: the generated block differs from the register (run with --write)")
    for p in found:
        print(f"check_backlog: {p}")
    counts = Counter(r.get("status") for r in rows)
    print(f"check_backlog: {len(rows)} rows ({', '.join(f'{n} {s}' for s, n in sorted(counts.items()))}); "
          f"{len(found)} problem(s)")
    return 1 if found else 0


def self_test() -> int:
    good = {"id": "A-1", "aliases": ["OLD-1"], "title": "t", "area": "x", "status": "fixed",
            "verification": "executed",
            "evidence": [{"path": "src.rs", "anchor": "fn pinned"}],
            "closed_by": {"commit": "abc1234", "test": {"path": "src.rs", "name": "pinned"}}}
    other = {"id": "B-1", "title": "u", "area": "x", "status": "open", "blocks": ["OLD-1"],
             "verification": "read-only",
             "evidence": [{"path": "src.rs", "anchor": "Heading"}]}
    cases = {
        "a duplicate id": [good, dict(other, id="A-1")],
        "an unresolved alias": [good, dict(other, blocks=["NOPE-9"])],
        "an alias taken twice": [good, dict(other, aliases=["OLD-1"])],
        "a missing evidence path": [good, dict(other, evidence=[{"path": "gone.rs", "anchor": "x"}])],
        "a line anchor": [good, dict(other, evidence=[{"path": "src.rs", "anchor": "src.rs:12"}])],
        "a fixed row with no test": [dict(good, closed_by={"commit": "abc1234"}), other],
        "a fixed row whose test is ignored": [dict(good, closed_by={"test": {"path": "src.rs",
                                                                              "name": "skipped"}}), other],
        "an open row with closed_by": [good, dict(other, closed_by={"commit": "x"})],
        "a fixed row whose test is a helper": [dict(good, closed_by={"test": {"path": "src.rs",
                                                                               "name": "helper"}}), other],
        "an artifact of no known kind": [dict(good, closed_by={"artifact": {"path": "src.rs", "anchor": "Heading",
                                                                            "kind": "vibes"}}), other],
        "an artifact whose anchor is gone": [dict(good, closed_by={"artifact": {"path": "src.rs", "anchor": "Nope",
                                                                                "kind": "documentation"}}), other],
        "a missing source": [good, dict(other, sources=["gone.md"])],
        "no verification": [good, {k: v for k, v in other.items() if k != "verification"}],
        "executed, closed by a page": [dict(good, closed_by={"artifact": {
            "path": "src.rs", "anchor": "Heading", "kind": "documentation"}}), other],
        "a short anchor that is neither defined nor unique": [good, dict(other, evidence=[
            {"path": "src.rs", "anchor": "test"}])],
        "a status outside the set": [good, dict(other, status="done")],
    }
    failed = []
    with tempfile.TemporaryDirectory() as d:
        root = Path(d)
        (root / "src.rs").write_text("// Heading\n#[test]\nfn pinned() {}\n#[test]\n#[ignore]\nfn skipped() {}\n"
                                     "#[test]\n#[ignore = \"needs PostgreSQL\"]\nfn served() {}\nfn helper() {}\n")
        (root / REGISTER).parent.mkdir(parents=True)

        def run(rows: list[dict], roadmap: str | None = None) -> int:
            (root / REGISTER).write_text(json.dumps(rows))
            (root / ROADMAP).write_text(roadmap if roadmap is not None else f"# R\n\n{render(rows)}\n")
            return check(root)

        if run([good, other]) != 0:
            failed.append("a good register was refused")
        needs = dict(good, closed_by={"test": {"path": "src.rs", "name": "served"}})
        if run([needs, other]) != 0:
            failed.append("a test ignored for `needs ...` was refused")
        doc = dict(good, closed_by={"artifact": {"path": "src.rs", "anchor": "Heading", "kind": "documentation"}},
                   sources=["src.rs"], verification="read-only")
        if run([doc, other]) != 0:
            failed.append("a documentation row closed by its artifact was refused")
        for name, rows in cases.items():
            if run(rows) == 0:
                failed.append(f"{name} passed")
        if run([good, other], roadmap=f"# R\n\n{render([good])}\n") == 0:
            failed.append("a ROADMAP block that differs from the register passed")
    failed += [f"required coverage: {f}" for f in required_coverage.self_test()]
    failed += [f"obligations: {f}" for f in check_obligations.self_test()]
    failed += frozen.self_test()
    total = len(cases) + 5
    print(f"check_backlog self-test: {total - len(failed)} of {total} passed"
          + "".join(f"\n  FAIL: {f}" for f in failed))
    return 1 if failed else 0


def show(root: Path, ident: str) -> int:
    """Print where `ident` stands, from the one place it is kept: a register
    row (by id or alias), a program package or a decision in status.json."""
    rows = json.loads((root / REGISTER).read_text(encoding="utf-8"))
    status = json.loads((root / STATUS).read_text(encoding="utf-8"))
    found = [(str(REGISTER), r) for r in rows if ident == r["id"] or ident in (r.get("aliases") or [])]
    found += [(str(STATUS), p) for p in status["packages"] if p["id"] == ident]
    if ident in status.get("decisions", {}):
        found.append((f"{STATUS} decisions", {"id": ident, "decision": status["decisions"][ident]}))
    if not found:
        print(f"check_backlog: {ident} is in neither {REGISTER} nor {STATUS}", file=sys.stderr)
        return 1
    keys = ("id", "aliases", "title", "status", "needs_decision", "remains", "last_verified", "closed_by",
            "landed", "deps", "decision")
    for where, entry in found:
        print(f"{ident}: {where}")
        for k in keys:
            if entry.get(k) not in (None, [], ""):
                print(f"  {k}: {json.dumps(entry[k], ensure_ascii=False) if not isinstance(entry[k], str) else entry[k]}")
    return 0


def main(argv: list[str]) -> int:
    if argv == ["--self-test"]:
        return self_test()
    if len(argv) == 2 and argv[0] == "--show":
        return show(ROOT, argv[1])
    if argv in ([], ["--write"]):
        return check(ROOT, write=argv == ["--write"], coverage=True)
    print(__doc__, file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
