#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""Refuses a Rust string literal in which two lines were joined without
their `\\` continuation, leaving a run of spaces inside a sentence.

On 2026-11-29 five strings an operator reads were found that way, among
them three of the builder's refusals and both warnings of the lease drain:
"provides its own turn claims and                      fences its writes".
The compiler accepts such a string, and so do the tests that match a
fragment of it. What is refused: in a line of `crates/*/src`, a string
literal holding a run of eight or more spaces between two word characters
(letters, digits, punctuation that ends a word). Column-aligned output is
written with `{:<N}` or a table's own characters, and is not matched.

    check_string_joins.py              checks the tree
    check_string_joins.py --self-test
"""

from __future__ import annotations

import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
STRING = re.compile(r'"(?:[^"\\]|\\.)*(?:"|\\?$)')
JOINED = re.compile(r"[\w,.;:)`'] {8,}[\w(`]")


def hits(text: str) -> list[tuple[int, str]]:
    out = []
    for n, line in enumerate(text.splitlines(), 1):
        if line.lstrip().startswith("//"):
            continue
        # A literal on the line, or one that runs on to a `\` continuation;
        # a line that ends in one is inside a string throughout.
        literals = STRING.findall(line)
        if line.rstrip().endswith("\\"):
            literals.append(line.strip())
        if any(JOINED.search(literal) for literal in literals):
            out.append((n, line.strip()[:100]))
    return out


def self_test() -> int:
    bad = '    "provides its own turn claims and                      fences its writes"\n'
    first = '    "provides its own turn claims and                      fences its writes \\\n     more"\n'
    middle = '    "a \\\n     second line and                      third line \\\n     end"\n'
    good = '    "provides its own turn claims and \\\n     fences its writes"\n'
    table = '    println!("  [ok]        {:<58} {detail}", label);\n'
    comment = '    // "a         b"\n'
    ok = (len(hits(bad)) == 1 and len(hits(first)) == 1 and len(hits(middle)) == 1 and not hits(good)
          and not hits(comment) and not hits(table))
    print(f"check_string_joins self-test: {'6 of 6 passed' if ok else 'FAIL'}")
    return 0 if ok else 1


def main(argv: list[str]) -> int:
    if argv == ["--self-test"]:
        return self_test()
    if argv:
        print(__doc__, file=sys.stderr)
        return 2
    files = subprocess.run(["git", "-C", str(ROOT), "ls-files", "crates/*/src/*.rs", "crates/*/src/**/*.rs"],
                           capture_output=True, text=True, check=True).stdout.split()
    found = 0
    for f in files:
        for n, literal in hits((ROOT / f).read_text(encoding="utf-8", errors="replace")):
            print(f"{f}:{n}: a string joined without its continuation: {literal}")
            found += 1
    print(f"check_string_joins: {len(files)} file(s), {found} joined string(s)")
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
