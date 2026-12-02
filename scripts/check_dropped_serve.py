#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""Fails when a page a newcomer copies spawns a server and drops its report.

`serve_with_shutdown` returns a `ServeReport`, and a server that refused to
start (a production configuration it cannot meet) says so only there
(`ServeReport::refused`, `into_result`). `tokio::spawn(server.serve_with_shutdown(..))`
with the `JoinHandle` thrown away loses that, and the program goes on as if
it served: the README's quick start did this until 2026-11-29 (devex audit
item 1, plan DVX-01).

Scans the README, each crate's README, the book, and the examples' READMEs
and sources for a spawn (`tokio::spawn(`, `tokio::task::spawn(`, `spawn(`)
whose argument calls `serve_with_shutdown(` and whose result is not bound to
a name, is bound to `_`, or is bound to a name never used again. Exit 0 when no
file holds more such spawns than the baseline records and none fewer, 1 otherwise.
`--self-test` checks the rule on cases written for it.
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
# A spawn whose `JoinHandle` is returned: `tokio::spawn(`, `tokio::task::spawn(`
# or an imported `spawn(`; not a method (`JoinSet::spawn` keeps its tasks).
SPAWN = re.compile(r"(?<![.\w])(?:tokio::)?(?:task::)?spawn\(")
# What may stand before the spawn, in its statement, for the result to be
# kept: `let name =`, `let name: Type =`, or an assignment to a name or field.
BOUND = re.compile(r"(?:\blet\s+(?:mut\s+)?(\w+)\s*(?::[^=]+)?=|([\w.]+)\s*=)\s*$")


def pages(root: Path) -> list[Path]:
    """Every page and example a user copies: the READMEs, the whole book,
    and the examples' READMEs and sources (until 2026-12-02 only the book's
    getting-started pages)."""
    found = [root / "README.md"]
    found += sorted((root / "crates").glob("*/README.md"))
    found += sorted((root / "book" / "src").rglob("*.md"))
    found += sorted((root / "examples").glob("*/README.md"))
    found += sorted((root / "examples").rglob("*.rs"))
    return [p for p in found if p.is_file() and "/target/" not in p.as_posix()]


def argument(text: str, open_at: int) -> str:
    """The text between the parenthesis at `open_at` and its match."""
    depth = 0
    for i in range(open_at, len(text)):
        if text[i] == "(":
            depth += 1
        elif text[i] == ")":
            depth -= 1
            if depth == 0:
                return text[open_at + 1 : i]
    return text[open_at + 1 :]


def dropped(text: str) -> list[int]:
    """The line numbers of each spawned `serve_with_shutdown` whose result is
    dropped: not bound, bound to `_` or an `_`-prefixed name, or bound to a
    name the rest of the text never uses but to abort it (R-028,
    2026-12-02). This is a textual ratchet on pages a newcomer copies, not a
    proof the report is read; `ServeReport` is `#[must_use]` for the code the
    compiler sees, and the examples' own tests run them."""
    lines = []
    for m in SPAWN.finditer(text):
        at, open_at = m.start(), m.end() - 1
        if "serve_with_shutdown(" not in argument(text, open_at):
            continue
        # The statement up to the spawn: from the last `;`, `{` or `}`.
        begin = max(text.rfind(c, 0, at) for c in ";{}") + 1
        bound = BOUND.search(text[begin:at])
        name = (bound.group(1) or bound.group(2)) if bound else None
        end = open_at + len(argument(text, open_at)) + 2
        if not name or name.startswith("_") or not used(text[end:], name):
            lines.append(text.count("\n", 0, at) + 1)
    return lines


def used(rest: str, name: str) -> bool:
    """Whether `name` is used in `rest` other than to abort it."""
    if "." in name:
        return True
    return any(not rest[u.end():].startswith(".abort(")
               for u in re.finditer(rf"(?<![\w.]){re.escape(name)}\b", rest))


def self_test() -> int:
    cases = [
        ("tokio::spawn(server.serve_with_shutdown(d, shutdown_signal()));", 1),
        ("    tokio::spawn(\n        server.serve_with_shutdown(d, s),\n    );", 1),
        ("let serving = tokio::spawn(server.serve_with_shutdown(d, s));\nserving.await?;", 0),
        ("let serving: JoinHandle<ServeReport> = tokio::spawn(server.serve_with_shutdown(d, s));\n"
         "check(serving.await?);", 0),
        ("self.task = tokio::spawn(server.serve_with_shutdown(d, s));", 0),
        ("tokio::spawn(async move { client.run().await });", 0),
        ("server.serve_with_shutdown(d, s).await.into_result()?;", 0),
        # R-028 (external review, 2026-12-02): an explicit discard, a handle
        # never looked at again, a binding split over lines, other spawns.
        ("let _ = tokio::spawn(server.serve_with_shutdown(d, s));", 1),
        ("let _: JoinHandle<ServeReport> = tokio::spawn(server.serve_with_shutdown(d, s));", 1),
        ("let serving = tokio::spawn(server.serve_with_shutdown(d, s));\nrun_client().await;", 1),
        ("let serving = tokio::spawn(server.serve_with_shutdown(d, s));\nserving.abort();", 1),
        ("let serving = tokio::spawn(server.serve_with_shutdown(d, s));\nserving.await?.into_result()?;", 0),
        ("let serving = tokio::spawn(server.serve_with_shutdown(d, s));\nwait_for(serving).await;", 0),
        ("let _serving = tokio::spawn(server.serve_with_shutdown(d, s));", 1),
        ("let serving =\n    tokio::spawn(server.serve_with_shutdown(d, s));\nserving.await?;", 0),
        ("let _ =\n    tokio::spawn(server.serve_with_shutdown(d, s));", 1),
        ("spawn(server.serve_with_shutdown(d, s));", 1),
        ("tokio::task::spawn(server.serve_with_shutdown(d, s));", 1),
        ("set.spawn(server.serve_with_shutdown(d, s));", 0),
        ("let n = tokio::spawn(fetch()); n.await?;", 0),
    ]
    failed = 0
    ratchets = [
        (ratchet({"a.md": [3]}, {}), "a.md:3: a spawned"),
        (ratchet({"a.md": [3, 9]}, {"a.md": 1}), "a.md:3: a spawned"),
        (ratchet({}, {"a.md": 1}), "lower the baseline"),
        (ratchet({"a.md": [3]}, {"a.md": 1}), None),
    ]
    for got, want in ratchets:
        if (want is None and got) or (want is not None and not any(want in p for p in got)):
            failed += 1
            print(f"check_dropped_serve --self-test: ratchet: {got}, wanted {want!r}")
    for text, want in cases:
        got = len(dropped(text))
        if got != want:
            failed += 1
            print(f"check_dropped_serve --self-test: {text!r}: {got} found, {want} expected")
    if failed:
        return 1
    print(f"check_dropped_serve --self-test: {len(cases) + len(ratchets)} of {len(cases) + len(ratchets)} cases")
    return 0


BASELINE = ROOT / "scripts" / "dropped_serve_baseline.txt"


def read_baseline(path: Path) -> dict[str, int]:
    """{path: sites recorded}: the sites the tree held when the scan widened
    (2026-12-02), each to be removed by a fix, never added to."""
    out = {}
    for line in path.read_text(encoding="utf-8").splitlines() if path.is_file() else []:
        if line.strip() and not line.startswith("#"):
            count, _, name = line.strip().partition(" ")
            out[name] = int(count)
    return out


def ratchet(found: dict[str, list[int]], baseline: dict[str, int]) -> list[str]:
    """What the scan `found` breaks of the `baseline`: a page with more
    dropped reports than recorded, or fewer (the baseline is then stale and
    must come down with --update, so a fix cannot be undone unseen)."""
    out = []
    for name in sorted(set(found) | set(baseline)):
        have, had = len(found.get(name, [])), baseline.get(name, 0)
        if have > had:
            out += [f"{name}:{line}: a spawned serve_with_shutdown whose report is dropped: keep the "
                    "JoinHandle and check the report, or await the server (ServeReport::into_result)"
                    for line in found[name]]
        elif have < had:
            out.append(f"{name}: {had} dropped report(s) recorded and {have} found: lower the baseline "
                       "(check_dropped_serve.py --update)")
    return out


def main() -> int:
    if "--self-test" in sys.argv[1:]:
        return self_test()
    scanned = pages(ROOT)
    found = {}
    for page in scanned:
        lines = dropped(page.read_text(encoding="utf-8"))
        if lines:
            found[page.relative_to(ROOT).as_posix()] = lines
    if "--update" in sys.argv[1:]:
        BASELINE.write_text("# check_dropped_serve.py baseline: count path. Lower only; see the script.\n"
                            + "".join(f"{len(v)} {k}\n" for k, v in sorted(found.items())), encoding="utf-8")
        print(f"check_dropped_serve: baseline written, {sum(map(len, found.values()))} site(s)")
        return 0
    problems = ratchet(found, read_baseline(BASELINE))
    for p in problems:
        print(p)
    if problems:
        return 1
    print(f"check_dropped_serve: {len(scanned)} pages, no spawned server's report dropped beyond the "
          f"{sum(map(len, found.values()))} recorded in {BASELINE.relative_to(ROOT)}")
    return 0

if __name__ == "__main__":
    sys.exit(main())
