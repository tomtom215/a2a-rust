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

Scans the README, each crate's README and the book's getting-started pages
for a `tokio::spawn(` whose argument calls `serve_with_shutdown(` and whose
result is not bound to a name. Exit 0 when there is none, 1 otherwise.
`--self-test` checks the rule on cases written for it.
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SPAWN = "tokio::spawn("
# What may stand before `tokio::spawn(` on its line for the result to be kept:
# `let name =`, `let name: Type =`, or an assignment to a name or a field.
BOUND = re.compile(r"(\blet\s+(mut\s+)?\w+\s*(:[^=]+)?=|[\w.]+\s*=)\s*$")


def pages(root: Path) -> list[Path]:
    found = [root / "README.md"]
    found += sorted((root / "crates").glob("*/README.md"))
    found += sorted((root / "book" / "src" / "getting-started").glob("*.md"))
    return [p for p in found if p.is_file()]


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
    """The line numbers of each spawned `serve_with_shutdown` whose result is dropped."""
    lines = []
    start = 0
    while (at := text.find(SPAWN, start)) != -1:
        start = at + len(SPAWN)
        if "serve_with_shutdown(" not in argument(text, at + len(SPAWN) - 1):
            continue
        line_start = text.rfind("\n", 0, at) + 1
        if not BOUND.search(text[line_start:at]):
            lines.append(text.count("\n", 0, at) + 1)
    return lines


def self_test() -> int:
    cases = [
        ("tokio::spawn(server.serve_with_shutdown(d, shutdown_signal()));", 1),
        ("    tokio::spawn(\n        server.serve_with_shutdown(d, s),\n    );", 1),
        ("let serving = tokio::spawn(server.serve_with_shutdown(d, s));", 0),
        ("let serving: JoinHandle<ServeReport> = tokio::spawn(server.serve_with_shutdown(d, s));", 0),
        ("self.task = tokio::spawn(server.serve_with_shutdown(d, s));", 0),
        ("tokio::spawn(async move { client.run().await });", 0),
        ("server.serve_with_shutdown(d, s).await.into_result()?;", 0),
    ]
    failed = 0
    for text, want in cases:
        got = len(dropped(text))
        if got != want:
            failed += 1
            print(f"check_dropped_serve --self-test: {text!r}: {got} found, {want} expected")
    if failed:
        return 1
    print(f"check_dropped_serve --self-test: {len(cases)} of {len(cases)} cases")
    return 0


def main() -> int:
    if "--self-test" in sys.argv[1:]:
        return self_test()
    found = 0
    scanned = pages(ROOT)
    for page in scanned:
        for line in dropped(page.read_text()):
            found += 1
            print(
                f"{page.relative_to(ROOT)}:{line}: a spawned serve_with_shutdown whose report is "
                "dropped: keep the JoinHandle and check the report, or await the server "
                "(ServeReport::into_result)"
            )
    if found:
        return 1
    print(f"check_dropped_serve: {len(scanned)} pages, no spawned server's report dropped")
    return 0


if __name__ == "__main__":
    sys.exit(main())
