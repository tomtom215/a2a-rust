#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""What a consumer's cargo may choose for each crate a published crate
compiles: the graph half of scripts/check_advisory_floors.py, split from it
on 2026-12-02 when R-031 made it per crate, configuration and target.
Its self-test runs from that script's.
"""

from __future__ import annotations

import pathlib
import re
import subprocess
import sys

import target_cfg
from target_cfg import holds_on

PUBLISHED = [
    "a2a-protocol-types",
    "a2a-protocol-extensions",
    "a2a-protocol-net",
    "a2a-protocol-telemetry",
    "a2a-protocol-client",
    "a2a-protocol-server",
    "a2a-protocol-sdk",
]

Version = tuple[int, int, int]


def parse_version(text: str) -> Version:
    core = text.split("-")[0].split("+")[0]
    parts = [int(x) for x in core.split(".")]
    return tuple((parts + [0, 0, 0])[:3])  # type: ignore[return-value]


def matches(version: Version, requirement: str) -> bool:
    """Cargo's requirement grammar, for the comparators these manifests and
    the advisory database use: `>=`, `>`, `<`, `<=`, `=`, `^` and a bare
    version (which is `^`), comma-separated."""
    for clause in requirement.split(","):
        clause = clause.strip()
        m = re.fullmatch(r"(>=|<=|>|<|=|\^|~)?\s*([0-9][0-9.]*)(?:-[0-9A-Za-z.\-]+)?", clause)
        if not m:
            sys.exit(f"check_advisory_floors: cannot parse requirement clause {clause!r}")
        op, bound = m.group(1) or "^", parse_version(m.group(2))
        given = m.group(2).count(".") + 1
        if op == ">=" and not version >= bound:
            return False
        if op == ">" and not version > bound:
            return False
        if op == "<" and not version < bound:
            return False
        if op == "<=" and not version <= bound:
            return False
        if op == "=" and version[:given] != bound[:given]:
            return False
        if op == "~":
            if version < bound or version[: min(given, 2)] != bound[: min(given, 2)]:
                return False
        if op == "^":
            if version < bound:
                return False
            if bound[0] > 0 or given == 1:
                if version[0] != bound[0]:
                    return False
            elif bound[1] > 0 or given == 2:
                if version[:2] != bound[:2]:
                    return False
            elif version != bound:
                return False
    return True


CONSUMED_KINDS = {None, "build"}


Edges = set[tuple[str, str]]


def resolve_edges(metadata: dict, root: str) -> Edges:
    """Every normal or build edge reachable from `root` in `metadata`'s
    resolve (all features unified): the fallback when no per-configuration
    trees are given."""
    nodes = {n["id"]: n for n in metadata["resolve"]["nodes"]}
    edges, seen, queue = set(), {root}, [root]
    while queue:
        parent = queue.pop()
        for e in nodes[parent]["deps"]:
            if {k["kind"] for k in e["dep_kinds"]} & CONSUMED_KINDS:
                edges.add((parent, e["pkg"]))
                if e["pkg"] not in seen:
                    seen.add(e["pkg"])
                    queue.append(e["pkg"])
    return edges


def transitive_requirements(metadata: dict, trees: dict[tuple[str, str], Edges] | None = None,
                            targets: dict[str, frozenset] | None = None) -> dict[str, tuple[str, str, dict[str, list[frozenset]]]]:
    """What a consumer's cargo may choose for each package a published crate
    reaches through normal and build edges, per published crate and feature
    configuration a consumer may build it in.

    `trees` maps `(root package id, configuration)` to the edges cargo
    compiles together in that configuration (`cargo tree`, all targets; see
    `configuration_trees`); without it, each published crate's whole
    all-features resolve is one configuration. Keyed by package id:
    `(name, our locked version, {"root [configuration]": scenarios})`. A
    scenario is a set of `(dependent, req)` that bind a consumer at once: a
    consumer building one configuration for one target is bound by every
    declaration that holds on that target (`target_cfg.holds_on`, over
    rustc's built-in targets; `targets`, default `target_cfg.SAMPLE`) on a
    path that holds there too. The versions a consumer may hold are the
    union over scenarios. Until 2026-12-02 target conditions were compared as
    strings, so a floor written `cfg(target_arch = "wasm32")` did not bind a
    route reached under `cfg(all(target_arch = "wasm32", ...))`.

    Until 2026-12-02 (R-031) this walked all published crates as one graph,
    intersected every dependent's requirement, and dropped any package a
    published crate names itself, so a consumer of one crate alone, or of a
    configuration without the floor, was checked against a floor it never
    compiles. Approximation, stated: dependents are taken at the versions
    our lockfile holds; configurations are the default, none, and each
    feature alone, so a route that needs two features together and a floor
    that only one of them brings is not modelled. Workspace members are not
    reported; their own dependencies are.
    """
    packages = {p["id"]: p for p in metadata["packages"]}
    members = set(metadata["workspace_members"])
    targets = target_cfg.SAMPLE if targets is None else targets
    if trees is None:
        trees = {(r, "all features"): resolve_edges(metadata, r)
                 for r in sorted(members) if packages[r]["name"] in PUBLISHED}
    def declarations(parent: str, child: str) -> list[dict]:
        version = parse_version(packages[child]["version"])
        return [d for d in packages[parent]["dependencies"]
                if d.get("kind") in CONSUMED_KINDS and d["name"] == packages[child]["name"]
                and matches(version, d["req"])]

    def active(parent: str, child: str) -> list[tuple[frozenset[str], tuple[str, str]]]:
        """Each declaration of the child, with the targets it holds on."""
        return [(holds_on(d.get("target"), targets), (packages[parent]["name"], d["req"]))
                for d in declarations(parent, child)]

    found: dict[str, tuple[str, str, dict[str, list[frozenset]]]] = {}
    for (root, config), edges in sorted(trees.items()):
        # The targets each package is compiled on: through any path, the
        # targets every declaration on that path holds on. An edge cargo
        # reports but whose declaration is not found counts on every target.
        children: dict[str, list[str]] = {}
        for parent, child in edges:
            children.setdefault(parent, []).append(child)
        everywhere = frozenset(targets)
        reached: dict[str, frozenset[str]] = {root: everywhere}
        queue = [root]
        while queue:
            parent = queue.pop()
            for child in children.get(parent, []):
                on = frozenset().union(*(t for t, _ in active(parent, child))) if active(parent, child) else everywhere
                new = reached[parent] & on
                if not new <= reached.get(child, frozenset()):
                    reached[child] = reached.get(child, frozenset()) | new
                    queue.append(child)
        # A consumer building for one target is bound by every declaration
        # active there; one scenario per distinct set of requirements.
        binding: dict[str, dict[str, set[tuple[str, str]]]] = {}
        for parent, child in edges:
            if child in members:
                continue
            per_target = binding.setdefault(child, {})
            for on, req in active(parent, child):
                for t in on & reached.get(parent, frozenset()):
                    per_target.setdefault(t, set()).add(req)
        for child, per_target in binding.items():
            scenarios = {frozenset(reqs) for reqs in per_target.values()}
            if not scenarios:
                continue
            entry = found.setdefault(child, (packages[child]["name"], packages[child]["version"], {}))
            entry[2][f"{packages[root]['name']} [{config}]"] = sorted(scenarios, key=sorted)
    return found


def configuration_trees(root: pathlib.Path, metadata: dict) -> dict[tuple[str, str], Edges]:
    """`cargo tree` of each published crate in each configuration a consumer
    may choose: default features, none, and each feature alone."""
    packages = {p["id"]: p for p in metadata["packages"]}
    by_name_version = {(p["name"], p["version"]): p["id"] for p in metadata["packages"]}
    trees = {}
    for pid in sorted(metadata["workspace_members"]):
        pkg = packages[pid]
        if pkg["name"] not in PUBLISHED:
            continue
        configs = [("default", []), ("no default features", ["--no-default-features"])]
        configs += [(f, ["--no-default-features", "--features", f])
                    for f in sorted(pkg.get("features", {})) if f != "default"]
        for config, flags in configs:
            out = subprocess.run(
                ["cargo", "tree", "--locked", "-p", f"{pkg['name']}@{pkg['version']}", "-e", "normal,build",
                 "--target", "all", "--prefix", "depth", "--format", "{p}", *flags],
                cwd=root, check=True, capture_output=True, text=True).stdout
            edges, stack = set(), []
            for line in out.splitlines():
                m = re.match(r"(\d+)(\S+) v(\S+)", line)
                if not m:
                    continue
                depth, ident = int(m.group(1)), by_name_version.get((m.group(2), m.group(3)))
                if ident is None:
                    sys.exit(f"check_advisory_floors: cargo tree names {m.group(2)} {m.group(3)}, "
                             "which cargo metadata does not")
                del stack[depth:]
                if stack:
                    edges.add((stack[-1], ident))
                stack.append(ident)
            trees[(pid, config)] = edges
    return trees


def admitted_in_any(versions: list[str], scenarios: list[frozenset]) -> list[str]:
    """The versions some scenario admits: what a consumer may hold."""
    return [v for v in versions if any(all(matches(parse_version(v), r) for _, r in sc) for sc in scenarios)]


def _graph(direct_on_c: bool) -> dict:
    """a2a-protocol-server -> b -> c, server -dev-> e, d -> c; the server
    names c itself when `direct_on_c`."""
    def dep(name, req, kind=None):
        return {"name": name, "req": req, "kind": kind}

    def node(pid, *edges):
        return {"id": pid, "deps": [{"pkg": p, "dep_kinds": [{"kind": k, "target": None}]}
                                    for p, k in edges]}

    server_deps = [dep("b", "^1"), dep("d", "^1"), dep("e", "^1", "dev")]
    server_edges = [("b 1.0.0", None), ("d 1.0.0", None), ("e 1.0.0", "dev")]
    if direct_on_c:
        server_deps.append(dep("c", ">=2.5.9"))
        server_edges.append(("c 2.5.9", None))
    return {
        "workspace_members": ["srv"],
        "packages": [
            {"id": "srv", "name": "a2a-protocol-server", "version": "0.16.0", "dependencies": server_deps},
            {"id": "b 1.0.0", "name": "b", "version": "1.0.0", "dependencies": [dep("c", "^2.2")]},
            {"id": "d 1.0.0", "name": "d", "version": "1.0.0",
             "dependencies": [dep("c", ">=2.4"), dep("f", "^1", "dev")]},
            {"id": "c 2.5.9", "name": "c", "version": "2.5.9", "dependencies": []},
            {"id": "e 1.0.0", "name": "e", "version": "1.0.0", "dependencies": [dep("c", "^2")]},
        ],
        "resolve": {"nodes": [
            node("srv", *server_edges),
            node("b 1.0.0", ("c 2.5.9", None)),
            node("d 1.0.0", ("c 2.5.9", None)),
            node("c 2.5.9"),
            node("e 1.0.0", ("c 2.5.9", None)),
        ]},
    }


def _two_roots() -> dict:
    """The packet's R-031 counterexample: a2a-protocol-types names c >=2.5.9;
    a2a-protocol-client reaches c only through helper's ^2.2."""
    def dep(name, req, **kw):
        return {"name": name, "req": req, "kind": None, **kw}

    def node(pid, *children):
        return {"id": pid, "deps": [{"pkg": c, "dep_kinds": [{"kind": None, "target": None}]} for c in children]}
    return {"workspace_members": ["t", "cl"], "packages": [
        {"id": "t", "name": "a2a-protocol-types", "version": "0.16.0", "dependencies": [dep("c", ">=2.5.9")]},
        {"id": "cl", "name": "a2a-protocol-client", "version": "0.16.0", "dependencies": [dep("helper", "^1")]},
        {"id": "h", "name": "helper", "version": "1.0.0", "dependencies": [dep("c", "^2.2")]},
        {"id": "c", "name": "c", "version": "2.5.9", "dependencies": []}],
        "resolve": {"nodes": [node("t", "c"), node("cl", "h"), node("h", "c"), node("c")]}}


def _floor_graph(**floor: object) -> dict:
    """a2a-protocol-server -> b -> c ^2.2, -> d -> c >=2.4, and the server's
    own floor on c `>=2.5.9` declared with `floor` (a target, say)."""
    g = _graph(True)
    for p in g["packages"]:
        if p["id"] == "srv":
            for d in p["dependencies"]:
                if d["name"] == "c":
                    d.update(floor)
    return g


def _wasm_graph(route: str = 'cfg(target_arch = "wasm32")') -> dict:
    """The server reaches w only on `route`, w needs c ^2, and the server's
    floor on c is declared for wasm32: the bumpalo shape (2026-12-02)."""
    wasm = 'cfg(target_arch = "wasm32")'
    return {"workspace_members": ["srv"], "packages": [
        {"id": "srv", "name": "a2a-protocol-server", "version": "0.16.0", "dependencies": [
            {"name": "w", "req": "^1", "kind": None, "target": route},
            {"name": "c", "req": ">=2.5.9", "kind": None, "target": wasm}]},
        {"id": "w", "name": "w", "version": "1.0.0", "dependencies": [{"name": "c", "req": "^2", "kind": None}]},
        {"id": "c", "name": "c", "version": "2.5.9", "dependencies": []}], "resolve": {"nodes": []}}


S = frozenset
SRV = "a2a-protocol-server"
ROUTE = {("srv", "b 1.0.0"), ("b 1.0.0", "c 2.5.9")}
TRANSITIVE_CASES = [
    ("a crate reached only through others carries every dependent's requirement",
     lambda: transitive_requirements(_graph(False)),
     {"c 2.5.9": ("c", "2.5.9", {f"{SRV} [all features]": [S({("b", "^2.2"), ("d", ">=2.4")})]}),
      "b 1.0.0": ("b", "1.0.0", {f"{SRV} [all features]": [S({(SRV, "^1")})]}),
      "d 1.0.0": ("d", "1.0.0", {f"{SRV} [all features]": [S({(SRV, "^1")})]})}),
    ("a floor the published crate declares, compiled with the route, narrows it",
     lambda: transitive_requirements(_graph(True))["c 2.5.9"][2],
     {f"{SRV} [all features]": [S({("b", "^2.2"), ("d", ">=2.4"), (SRV, ">=2.5.9")})]}),
    # R-031 (external review, 2026-12-02).
    ("a floor in another published crate does not narrow this one's route",
     lambda: transitive_requirements(_two_roots())["c"][2],
     {"a2a-protocol-types [all features]": [S({("a2a-protocol-types", ">=2.5.9")})],
      "a2a-protocol-client [all features]": [S({("helper", "^2.2")})]}),
    ("a configuration without the floor's feature is checked without the floor",
     lambda: transitive_requirements(_graph(True), {
         ("srv", "no default features"): ROUTE,
         ("srv", "floor"): ROUTE | {("srv", "c 2.5.9")}})["c 2.5.9"][2],
     {f"{SRV} [no default features]": [S({("b", "^2.2")})],
      f"{SRV} [floor]": [S({("b", "^2.2"), (SRV, ">=2.5.9")})]}),
    ("a floor for a target binds the routes reached only on that target",
     lambda: transitive_requirements(_wasm_graph(), {("srv", "default"): {("srv", "w"), ("w", "c"), ("srv", "c")}}
                                     )["c"][2],
     {f"{SRV} [default]": [S({("w", "^2"), (SRV, ">=2.5.9")})]}),
    # The live shape: opentelemetry reaches js-sys (and bumpalo) under a
    # narrower cfg than the one the floor is written for. Their strings
    # differ; the targets they hold on overlap.
    ("a floor binds a route written with a different cfg on the targets both hold on",
     lambda: transitive_requirements(
         _wasm_graph('cfg(all(target_arch = "wasm32", not(target_os = "wasi")))'),
         {("srv", "default"): {("srv", "w"), ("w", "c"), ("srv", "c")}})["c"][2],
     {f"{SRV} [default]": sorted([S({(SRV, ">=2.5.9")}), S({("w", "^2"), (SRV, ">=2.5.9")})], key=sorted)}),
    ("a target-only floor binds only its own target's scenario",
     lambda: transitive_requirements(_floor_graph(target="cfg(windows)"),
                                     {("srv", "default"): ROUTE | {("srv", "c 2.5.9")}})["c 2.5.9"][2],
     {f"{SRV} [default]": sorted([S({("b", "^2.2")}), S({("b", "^2.2"), (SRV, ">=2.5.9")})], key=sorted)}),
]


def transitive_self_test() -> int:
    failed = 0
    for label, got_fn, want in TRANSITIVE_CASES:
        got = got_fn()
        if got != want:
            failed += 1
            print(f"self-test FAIL: {label}: got {got}, want {want}")
    # A consumer may hold what any one scenario admits; within one, every
    # requirement binds.
    versions = ["2.2.0", "2.3.9", "2.4.0", "2.5.8", "2.5.9", "3.0.0"]
    both = [S({("b", "^2.2"), ("d", ">=2.4")})]
    if admitted_in_any(versions, both) != ["2.4.0", "2.5.8", "2.5.9"]:
        failed += 1
        print(f"self-test FAIL: intersection admitted {admitted_in_any(versions, both)}")
    routes = [S({("helper", "^2.2")}), S({("t", ">=2.5.9")})]
    if admitted_in_any(versions, routes) != versions:
        failed += 1
        print(f"self-test FAIL: union admitted {admitted_in_any(versions, routes)}")
    return failed
