#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""Module dependency cycles in a crate's production code (R-037; E11).

Resolves every `crate::a::b` and `super::...` path in the crate's
production files to the longest prefix that is one of its modules (an item
re-exported at a module's root counts as that module), cuts it to DEPTH
segments, and prints the strongly connected components of the graph that
gives, with the edges inside each and the files they come from.

Excluded: comments; test files (a file or directory name containing
`test`); and a `#[cfg(test)]` inline module and everything
after it in its file. A path brought in by a bare `use some_mod::...`
inside a module (no `crate` or `super`), or through a macro, is not seen,
so the graph is a lower bound. An edge between a module and its own parent
or child is not counted.

    module_cycles.py SRC_DIR DEPTH
    module_cycles.py --self-test
"""

from __future__ import annotations

import re
import sys
import tempfile
from pathlib import Path

PATH = re.compile(r"\b((?:crate|super)(?:::(?:super|[a-z_][a-z0-9_]*))+)")
TEST_ATTR = re.compile(r"\s*#\[cfg\(test\)\]")
INLINE_MOD = re.compile(r"\s*(pub(\([\w:]+\))?\s+)?mod \w+\s*\{")
Graph = dict[tuple[str, ...], dict[tuple[str, ...], set[str]]]


def is_module(src: Path, parts: list[str]) -> bool:
    return bool(parts) and ((src / Path(*parts)).is_dir() or (src / Path(*parts)).with_suffix(".rs").is_file())


def production_text(text: str) -> str:
    kept: list[str] = []
    test_attr = False
    for line in text.split("\n"):
        if TEST_ATTR.match(line):
            test_attr = True
            continue
        if test_attr and INLINE_MOD.match(line):
            break
        test_attr = False
        if not line.lstrip().startswith("//"):
            kept.append(line)
    return "\n".join(kept)


def graph(src: Path, depth: int) -> Graph:
    edges: Graph = {}
    for f in sorted(src.rglob("*.rs")):
        rel = f.relative_to(src)
        if any("test" in part for part in rel.parts):
            continue
        me = list(rel.with_suffix("").parts)
        if me[-1] in ("mod", "lib", "main"):
            me = me[:-1]
        for m in PATH.finditer(production_text(f.read_text(encoding="utf-8"))):
            segs = m.group(1).split("::")
            if segs[0] == "crate":
                target = segs[1:]
            else:
                ups = len(segs) - len([s for s in segs if s != "super"])
                target = me[: len(me) - ups] + segs[ups:]
            while target and not is_module(src, target):
                target = target[:-1]
            a, b = tuple(me[:depth]), tuple(target[:depth])
            if not b or a == b or b[: len(a)] == a or a[: len(b)] == b:
                continue
            edges.setdefault(a, {}).setdefault(b, set()).add(str(rel))
    return edges


def components(edges: Graph) -> list[list[tuple[str, ...]]]:
    """Tarjan's strongly connected components of more than one module."""
    nodes = sorted(set(edges) | {b for v in edges.values() for b in v})
    index: dict = {}
    low: dict = {}
    stack: list = []
    on: set = set()
    out: list = []
    sys.setrecursionlimit(max(10000, 4 * len(nodes)))

    def visit(v: tuple[str, ...]) -> None:
        index[v] = low[v] = len(index)
        stack.append(v)
        on.add(v)
        for w in sorted(edges.get(v, {})):
            if w not in index:
                visit(w)
                low[v] = min(low[v], low[w])
            elif w in on:
                low[v] = min(low[v], index[w])
        if low[v] == index[v]:
            comp = []
            while True:
                w = stack.pop()
                on.discard(w)
                comp.append(w)
                if w == v:
                    break
            if len(comp) > 1:
                out.append(sorted(comp))

    for v in nodes:
        if v not in index:
            visit(v)
    return sorted(out, key=lambda c: (-len(c), c))


def report(src: Path, depth: int) -> str:
    edges = graph(src, depth)
    comps = components(edges)
    nodes = set(edges) | {b for v in edges.values() for b in v}
    name = "::".join
    lines = [f"depth {depth}: {len(nodes)} modules, {sum(map(len, edges.values()))} edges, "
             f"{len(comps)} cycles, largest {len(comps[0]) if comps else 0} modules"]
    for comp in comps:
        lines.append(f"  cycle of {len(comp)}: {', '.join(map(name, comp))}")
        for a in comp:
            for b in comp:
                if b in edges.get(a, {}):
                    lines.append(f"    {name(a)} -> {name(b)}  ({', '.join(sorted(edges[a][b]))})")
    return "\n".join(lines)


def self_test() -> int:
    files = {
        "lib.rs": "mod a; mod b; mod c;",
        "a.rs": "use crate::b::Thing;\n// crate::c::ignored\n",
        "b/mod.rs": "pub use self::x::Thing; mod x;\nfn f() { super::a::g(); }",
        "b/x.rs": "pub struct Thing; fn h() { super::super::c::k(); }",
        "c.rs": "#[cfg(test)]\nmod tests {\n use crate::a::g;\n}\n",
        "c_tests.rs": "use crate::a::g;",
        "c/more_tests/x.rs": "use crate::a::g;",
    }
    with tempfile.TemporaryDirectory() as d:
        root = Path(d)
        for rel, text in files.items():
            (root / rel).parent.mkdir(parents=True, exist_ok=True)
            (root / rel).write_text(text)
        edges = graph(root, 1)
        got = {(a[0], b[0]) for a, v in edges.items() for b in v}
        comps = components(edges)
    want = {("a", "b"), ("b", "a"), ("b", "c")}
    failed = 0
    if got != want:
        print(f"self-test FAIL: edges {sorted(got)}, want {sorted(want)}")
        failed += 1
    if comps != [[("a",), ("b",)]]:
        print(f"self-test FAIL: cycles {comps}, want a <-> b only")
        failed += 1
    print(f"module_cycles self-test: {2 - failed} of 2 passed")
    return failed


def main(argv: list[str]) -> int:
    if argv[1:] == ["--self-test"]:
        return 1 if self_test() else 0
    if len(argv) != 3:
        print(__doc__)
        return 2
    print(report(Path(argv[1]), int(argv[2])))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
