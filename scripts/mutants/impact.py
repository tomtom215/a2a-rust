#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""What a pull request's diff can weaken, and the mutants that re-examine it (R-035).

The incremental gate mutated the lines a diff added to a crate's library
source, and planned no shards when there were none. A diff that deletes
product lines, removes an assertion, changes a fixture, a feature or a
dependency loses mutation assurance without adding such a line, and it passed
with nothing said. This decides, for every changed path, one of:

  in_diff      product source: cargo-mutants' `--in-diff` selects the mutants
               of the functions the hunks touch (added lines, and the lines
               on either side of a removal)
  whole_file   re-examine whole files, each named with the reason:
                 - a product hunk that removes lines and adds none, or that
                   touches an inline `#[cfg(test)]` module, a test attribute
                   or an assertion: the file itself;
                 - a test module in src (`tests.rs`, `X_tests.rs`, `tests/`,
                   `X_tests/`): the module it tests;
                 - an integration test: the modules its `use` paths name
                   (through the crate root's `pub use` for re-exports);
                 - a fixture: whatever the files naming it map to;
                 - a manifest's `[features]` entry: the files that `cfg` on
                   the feature; a dependency (a manifest or Cargo.lock): the
                   files that name the crate;
                 - a deleted product file: its parent module;
  none         nothing a mutant of these crates can grade: documentation,
               package metadata, a target the tests do not run, a path outside
               the mutated packages, a rename with no content change
  unexamined   what cannot be mapped: a build script, the toolchain, cargo or
               nextest configuration, the gate itself, a dependency or a
               feature nothing names, a test whose module is not found

An `unexamined` path fails the plan closed (scripts/mutants/manifest.py),
naming what was not examined, unless the plan is dispatched with its own
scope digest: the maintainer's recorded decision that the paths listed need
no mutants, for that head, base, diff and plan only (X4-35). The full scheduled sweep is unchanged; this is the
incremental gate's scope, not whole-repository coverage.

Pure functions over a parsed diff and two trees (head and base); git is read
by scripts/mutants/manifest.py, and scripts/mutants/test_scope.py tests both.
`impact.py crates` prints MUTATED_CRATES; `impact.py reach` reads paths on
stdin and prints those a mutated crate's source rule reaches
(scripts/check_mutation_scope.sh).
"""

from __future__ import annotations

import re
import sys
from dataclasses import dataclass, field
from typing import Callable

MUTATED_CRATES = ("a2a-protocol-types", "a2a-protocol-extensions", "a2a-protocol-net", "a2a-protocol-telemetry",
                  "a2a-protocol-client", "a2a-protocol-sdk", "a2a-protocol-discovery", "a2a-protocol-server")

SRC = re.compile(r"^crates/([^/]+)/src/(.+)$")
TEST_MODULE = re.compile(r"(^|/)(tests\.rs$|[^/]+_tests\.rs$|tests/|[^/]+_tests/)")
INLINE_TEST = re.compile(r"#\[(?:tokio::)?test\b|#\[cfg\(test\)\]|\b(?:debug_)?assert(?:_eq|_ne|_matches)?!")
UNMAPPABLE = [
    (re.compile(r"^(rust-toolchain(\.toml)?|\.cargo/.*|\.config/nextest\.toml)$"),
     "changes how every mutant is built or tested"),
    (re.compile(r"^(\.github/workflows/mutants\.yml|scripts/mutants/.*|scripts/install_cargo_mutants\.sh|"
                r"scripts/cargo-mutants/.*|scripts/check_mutation_scope\.sh)$"),
     "changes the mutation gate itself: its self-tests in ci.yml examine the scripts, no mutant does"),
]
METADATA = {"version", "description", "readme", "keywords", "categories", "documentation", "homepage",
            "repository", "license", "license-file", "authors", "exclude", "include", "publish", "rust-version"}
GENERIC_DIRS = {"fixtures", "golden", "tests", "testdata", "data", "src"}


@dataclass
class Hunk:
    old_start: int
    new_start: int
    lines: list[str]

    def removed(self) -> list[tuple[int, str]]:
        return self._side("-", self.old_start)

    def added(self) -> list[tuple[int, str]]:
        return self._side("+", self.new_start)

    def _side(self, sign: str, start: int) -> list[tuple[int, str]]:
        out, n = [], start
        for line in self.lines:
            if line[:1] == sign:
                out.append((n, line[1:]))
            if line[:1] in (sign, " "):
                n += 1
        return out


@dataclass
class Change:
    path: str
    old_path: str
    status: str  # A, D, M or R
    raw: str
    hunks: list[Hunk] = field(default_factory=list)
    binary: bool = False


def parse_diff(text: str) -> list[Change]:
    """`git diff -M --no-color` output, one Change per file."""
    changes: list[Change] = []
    blocks = re.split(r"(?m)^(?=diff --git )", text)
    for block in blocks:
        if not block.startswith("diff --git "):
            continue
        m = re.match(r"diff --git a/(.+?) b/(.+)$", block.splitlines()[0])
        old, new = m.group(1), m.group(2)
        status = "M"
        for line in block.splitlines()[1:]:
            if line.startswith("@@"):
                break
            if line.startswith("new file mode"):
                status = "A"
            elif line.startswith("deleted file mode"):
                status = "D"
            elif line.startswith("rename from "):
                status, old = "R", line[len("rename from "):]
            elif line.startswith("rename to "):
                new = line[len("rename to "):]
        c = Change(new, old, status, block, binary="\nBinary files " in "\n" + block)
        hunk = None
        for line in block.splitlines():
            h = re.match(r"@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@", line)
            if h:
                hunk = Hunk(int(h.group(1)), int(h.group(2)), [])
                c.hunks.append(hunk)
            elif hunk is not None and line[:1] in ("+", "-", " ") and not line.startswith(("+++ ", "--- ")):
                hunk.lines.append(line)
        changes.append(c)
    return changes


@dataclass
class Tree:
    """What the decisions read: the head tree's files, and a file at head or
    at the merge base."""
    files: list[str]
    head: Callable[[str], "str | None"]
    base: Callable[[str], "str | None"]


@dataclass
class Decision:
    path: str
    action: str
    reason: str
    files: list[str] = field(default_factory=list)

    def to_json(self) -> dict:
        return {"path": self.path, "action": self.action, "reason": self.reason, "files": self.files}


def crate_of(path: str) -> str | None:
    m = re.match(r"^crates/([^/]+)/", path)
    return m.group(1) if m and m.group(1) in MUTATED_CRATES else None


def is_product(path: str) -> bool:
    m = SRC.match(path)
    return bool(m and m.group(1) in MUTATED_CRATES and path.endswith(".rs") and not TEST_MODULE.search(m.group(2)))


def is_src_test(path: str) -> bool:
    m = SRC.match(path)
    return bool(m and m.group(1) in MUTATED_CRATES and path.endswith(".rs") and TEST_MODULE.search(m.group(2)))


def test_regions(text: str | None) -> list[tuple[int, int]]:
    """Line ranges of inline `#[cfg(test)] mod NAME { ... }` modules, by brace
    count. A module whose braces never balance runs to the end of the file, so
    a miscount widens what is re-examined, never narrows it."""
    if not text:
        return []
    lines, out = text.splitlines(), []
    for i, line in enumerate(lines):
        if not re.match(r"\s*#\[cfg\(test\)\]", line):
            continue
        j = next((k for k in range(i + 1, min(i + 4, len(lines))) if re.match(r"\s*(pub(\([^)]*\))?\s+)?mod\s+\w+", lines[k])), None)
        if j is None or "{" not in "".join(lines[j:j + 2]):
            continue
        depth, opened, end = 0, False, len(lines)
        for k in range(j, len(lines)):
            depth += lines[k].count("{") - lines[k].count("}")
            opened = opened or "{" in lines[k]
            if opened and depth <= 0:
                end = k + 1
                break
        out.append((i + 1, end))
    return out


def _in(regions: list[tuple[int, int]], n: int) -> bool:
    return any(a <= n <= b for a, b in regions)


def parent_modules(path: str, tree: Tree) -> list[str]:
    """The module files that may declare `path` (`a/b.rs` or `a/b/mod.rs` is
    declared by `a.rs`, `a/mod.rs`, or the crate root at `src/`)."""
    d, name = path.rsplit("/", 1)
    if name == "mod.rs":
        d = d.rsplit("/", 1)[0]
    if re.match(r"^crates/[^/]+/src$", d):
        cands = [f"{d}/lib.rs", f"{d}/main.rs"]
    else:
        cands = [f"{d}.rs", f"{d}/mod.rs"]
    return [c for c in cands if c in tree.files]


def declaring_module(path: str, tree: Tree) -> str | None:
    """The file that declares `path` as a module: its parent module with
    `mod STEM;`, or any file of its directory or parent module naming it in
    `#[path = "..."]` (how `X_tests.rs` is usually attached)."""
    d, name = path.rsplit("/", 1)
    stem = name[:-3]
    siblings = [f for f in tree.files if f.rsplit("/", 1)[0] == d and f.endswith(".rs") and f != path]
    for f in parent_modules(path, tree) + sorted(siblings):
        text = tree.head(f) or ""
        if f'"{name}"' in text or re.search(rf"\bmod\s+{re.escape(stem)}\s*;", text):
            return f
    return None


def module_under_test(path: str, tree: Tree, depth: int = 0) -> list[str]:
    """The product module a test module tests: the module that declares it
    (followed through test modules that declare other test modules), else
    the naming convention (`X_tests.rs` tests `X.rs`; `tests.rs` its parent)."""
    owner = declaring_module(path, tree)
    if owner and is_product(owner):
        return [owner]
    if owner and is_src_test(owner) and depth < 8:
        return module_under_test(owner, tree, depth + 1)
    m = re.search(r"^(.*?)/?([^/]+)_tests(?:\.rs|/.*)$", path)
    if m:
        stem = f"{m.group(1)}/{m.group(2)}" if m.group(1) else m.group(2)
        return [c for c in (f"{stem}.rs", f"{stem}/mod.rs") if c in tree.files][:1]
    m = re.search(r"^(.*?)/tests(?:\.rs|/.*)$", path)
    if m:
        return parent_modules(m.group(1) + "/x.rs", tree)[:1]
    return []


def _module_file(crate: str, segments: list[str], tree: Tree) -> str | None:
    root = f"crates/{crate}/src"
    for k in range(len(segments), 0, -1):
        stem = "/".join(segments[:k])
        for c in (f"{root}/{stem}.rs", f"{root}/{stem}/mod.rs"):
            if c in tree.files:
                return c
    return None


def reexports(crate: str, tree: Tree) -> dict[str, list[str]]:
    """Item -> module path, from the crate root's `pub use self::a::b::{X, Y}` lines."""
    text = tree.head(f"crates/{crate}/src/lib.rs") or ""
    out: dict[str, list[str]] = {}
    for m in re.finditer(r"pub\s+use\s+(?:self::|crate::)?([a-z_][\w:]*?)::(\{[^}]*\}|\w+)\s*;", text):
        mod = m.group(1).split("::")
        for item in re.findall(r"\b([A-Za-z_]\w*)\b", m.group(2)):
            out.setdefault(item, mod)
    return out


def used_modules(crate: str, text: str, tree: Tree) -> list[str]:
    """Source files the paths `CRATE::a::b` in `text` name, the crate root excluded."""
    ident = crate.replace("-", "_")
    exports = reexports(crate, tree)
    found: set[str] = set()
    paths = [m.group(1) for m in re.finditer(rf"\b{ident}::([\w:]+)", text)]
    for m in re.finditer(rf"\buse\s+{ident}::\{{([^;]*)\}}\s*;", text, re.S):
        paths += re.findall(r"[A-Za-z_][\w:]*", m.group(1))
    for p in paths:
        segs = [s for s in p.split("::") if s]
        if segs and segs[0] in exports:
            segs = exports[segs[0]] + segs
        mods = [s for s in segs if re.fullmatch(r"[a-z_][a-z0-9_]*", s)]
        f = _module_file(crate, mods, tree) if mods else None
        if f and not f.endswith(("/lib.rs", "/main.rs")):
            found.add(f)
    return sorted(found)


def naming(crate: str, ident: str, tree: Tree, *, tests: bool) -> list[str]:
    """Rust files of the crate that name `ident` as a path or a `cfg` feature."""
    pat = re.compile(rf"\b{re.escape(ident)}::|\bextern crate {re.escape(ident)}\b|\buse {re.escape(ident)}\b")
    roots = (f"crates/{crate}/src/",) + ((f"crates/{crate}/tests/",) if tests else ())
    return [f for f in tree.files if f.startswith(roots) and f.endswith(".rs") and pat.search(tree.head(f) or "")]


def gating(crate: str, feature: str, tree: Tree) -> list[str]:
    pat = re.compile(rf'feature\s*=\s*"{re.escape(feature)}"')
    return [f for f in tree.files if f.startswith(f"crates/{crate}/src/") and f.endswith(".rs")
            and pat.search(tree.head(f) or "")]


def toml_keys(text: str | None, numbers: list[int]) -> list[tuple[str, str]]:
    """(section, key) of each numbered line of a TOML file: the key is the one
    the line, or the array it continues, assigns."""
    lines = (text or "").splitlines()
    out = []
    for n in numbers:
        section, key = "", ""
        for k in range(n - 1, -1, -1):
            line = lines[k].strip() if k < len(lines) else ""
            if not key and (m := re.match(r'^"?([\w.-]+)"?\s*=', line)):
                key = m.group(1)
            if m := re.match(r"^\[\[?([^\]]+)\]\]?", line):
                section = m.group(1).strip()
                break
        out.append((section, key))
    return out


def map_rust(path: str, text: str | None, tree: Tree, why: str) -> Decision:
    """A Rust file the change reaches, other than through its own hunks."""
    crate = crate_of(path)
    if is_product(path):
        return Decision(path, "whole_file", why, [path])
    if is_src_test(path):
        files = module_under_test(path, tree)
        return (Decision(path, "whole_file", f"{why}; a test module of {files[0]}", files) if files
                else Decision(path, "unexamined", f"{why}; a test module whose module under test is not found"))
    if crate and path.startswith(f"crates/{crate}/tests/"):
        import integration
        files = integration.integration_modules(crate, path, text, tree, used_modules)
        return (Decision(path, "whole_file", f"{why}; an integration test using these modules", files) if files
                else Decision(path, "unexamined", f"{why}; an integration test naming no module of {crate}"))
    return Decision(path, "unexamined", f"{why}; no rule maps this Rust file")


def decide_product(c: Change, tree: Tree) -> Decision:
    if c.status == "D":
        files = parent_modules(c.old_path, tree)
        return (Decision(c.path, "whole_file", "deleted: its parent module is re-examined", files) if files
                else Decision(c.path, "unexamined", "deleted, and no parent module is left to re-examine"))
    if not c.hunks:
        return Decision(c.path, "none", "renamed or mode changed, no content change")
    head_tests = test_regions(tree.head(c.path))
    base_tests = test_regions(tree.base(c.old_path))
    for h in c.hunks:
        added, removed = h.added(), h.removed()
        if removed and not added:
            return Decision(c.path, "whole_file", "a hunk removes lines and adds none", [c.path])
        if (any(_in(head_tests, n) or INLINE_TEST.search(t) for n, t in added)
                or any(_in(base_tests, n) or INLINE_TEST.search(t) for n, t in removed)):
            return Decision(c.path, "whole_file", "a hunk changes an inline test or an assertion", [c.path])
    return Decision(c.path, "in_diff", "product source: the functions its hunks touch")


def decide_manifest(c: Change, tree: Tree, crates: list[str], workspace: bool) -> list[Decision]:
    """A Cargo.toml: each changed line's section and key."""
    pairs = (toml_keys(tree.head(c.path), [n for h in c.hunks for n, _ in h.added()])
             + toml_keys(tree.base(c.old_path), [n for h in c.hunks for n, _ in h.removed()]))
    out = []
    for section, key in sorted(set(pairs)):
        what = f"{c.path} [{section}] {key}".rstrip()
        if section in ("package", "workspace.package") and key in METADATA or section.startswith(
                ("package.metadata", "badges", "lints", "workspace.lints", "workspace.metadata")):
            out.append(Decision(what, "none", "package metadata or lint levels"))
        elif section == "features" and key == "default":
            out.append(Decision(what, "none", "the default set: the mutation run builds with --all-features"))
        elif section == "features" and not workspace:
            files = gating(crates[0], key, tree)
            out.append(Decision(what, "whole_file", f"feature `{key}`: the files that cfg on it", files) if files
                       else Decision(what, "unexamined", f"feature `{key}` gates no source line found"))
        elif re.search(r"(^|\.)(dev-|build-)?dependencies(\.|$)", section):
            dep = key if section.endswith("dependencies") else section.rsplit(".", 1)[-1]
            files = sorted({f for cr in crates for f in naming(cr, dep.replace("-", "_"), tree, tests=True)})
            out.append(dependency_decision(what, dep, files, tree))
        else:
            out.append(Decision(what, "unexamined", "a manifest setting no rule maps to mutants"))
    return out


def dependency_decision(what: str, dep: str, files: list[str], tree: Tree) -> Decision:
    targets = sorted({t for f in files for t in map_rust(f, tree.head(f), tree, "").files})
    return (Decision(what, "whole_file", f"dependency `{dep}`: the files that use it", targets) if targets
            else Decision(what, "unexamined", f"dependency `{dep}` is named by no source or test of a mutated crate"))


def lock_packages(text: str | None) -> dict[str, set[str]]:
    out: dict[str, set[str]] = {}
    for m in re.finditer(r'\[\[package\]\]\s*\nname = "([^"]+)"\s*\nversion = "([^"]+)"', text or ""):
        out.setdefault(m.group(1), set()).add(m.group(2))
    return out


def decide_lock(c: Change, tree: Tree) -> list[Decision]:
    head, base = lock_packages(tree.head(c.path)), lock_packages(tree.base(c.old_path))
    changed = sorted(n for n in set(head) | set(base) if head.get(n) != base.get(n) and n not in MUTATED_CRATES)
    out = []
    for name in changed:
        files = sorted({f for cr in MUTATED_CRATES for f in naming(cr, name.replace("-", "_"), tree, tests=True)})
        out.append(dependency_decision(f"Cargo.lock {name}", name, files, tree))
    return out or [Decision(c.path, "none", "no package other than the mutated crates changes version")]


def fixture_tokens(path: str) -> list[str]:
    parts = path.split("/")[2:]  # below crates/CRATE/
    tokens = [parts[-1]]
    dirs = parts[:-1]
    tokens += ["/".join(dirs[k:]) for k in range(len(dirs) - 1) if len(dirs) - k >= 2]
    if dirs and dirs[-1] not in GENERIC_DIRS:
        tokens.append(dirs[-1])
    return tokens


def decide(c: Change, tree: Tree) -> list[Decision]:
    path, crate = c.path, crate_of(c.path) or crate_of(c.old_path)
    for pat, why in UNMAPPABLE:
        if pat.match(path) or pat.match(c.old_path):
            return [Decision(path, "unexamined", why)]
    if is_product(path) or (c.status == "D" and is_product(c.old_path)):
        return [decide_product(c, tree)]
    if path == "Cargo.lock":
        return decide_lock(c, tree)
    if path == "Cargo.toml":
        return decide_manifest(c, tree, list(MUTATED_CRATES), workspace=True)
    if crate is None:
        why = "documentation" if re.search(r"(\.md$|^docs/|^book/)", path) else "outside the mutated packages"
        return [Decision(path, "none", why)]
    rel = path[len(f"crates/{crate}/"):]
    if rel == "Cargo.toml":
        return decide_manifest(c, tree, [crate], workspace=False)
    if rel == "build.rs":
        return [Decision(path, "unexamined", "a build script's effect cannot be mapped to mutants")]
    if rel.startswith(("benches/", "examples/")):
        return [Decision(path, "none", "a target the mutation run's tests do not run")]
    if path.endswith(".md"):
        return [Decision(path, "none", "documentation")]
    if path.endswith(".rs"):
        text = tree.head(path) if c.status != "D" else tree.base(c.old_path)
        if c.status == "R" and not c.hunks:
            return [Decision(path, "none", "renamed, no content change")]
        import integration
        if files := integration.main_mod_targets(c, crate, tree, used_modules):
            return [Decision(path, "whole_file", "a test harness changed; modules of the touched submodules", files)]
        return [map_rust(path, text, tree, "a test changed" if c.status != "D" else "a test deleted")]
    tokens = fixture_tokens(path)
    users = [f for f in tree.files if f.startswith(f"crates/{crate}/") and f.endswith(".rs")
             and any(t in (tree.head(f) or "") for t in tokens)]
    decisions = [map_rust(f, tree.head(f), tree, f"a fixture named by {f}") for f in users]
    files = sorted({f for d in decisions for f in d.files})
    if files and not any(d.action == "unexamined" for d in decisions):
        return [Decision(path, "whole_file", "a fixture: the modules its users test", files)]
    reason = "; ".join(d.reason for d in decisions if d.action == "unexamined") or "no Rust file names it"
    return [Decision(path, "unexamined", f"a fixture or data file: {reason}")]


def analyse(diff_text: str, tree: Tree) -> dict:
    """The impact of a diff: every decision, the selection per crate (files
    whose hunks go to --in-diff, files re-examined whole) and what was not
    examined."""
    changes = parse_diff(diff_text)
    decisions = [d for c in changes for d in decide(c, tree)]
    selection: dict[str, dict[str, list[str]]] = {}
    whole = {f for d in decisions if d.action == "whole_file" for f in d.files}
    for f in sorted(whole):
        selection.setdefault(crate_of(f), {"in_diff": [], "whole_file": []})["whole_file"].append(f)
    for d in decisions:
        if d.action == "in_diff" and d.path not in whole:
            selection.setdefault(crate_of(d.path), {"in_diff": [], "whole_file": []})["in_diff"].append(d.path)
    empty = [d for d in decisions if d.action == "whole_file" and not d.files]
    unexamined = [d for d in decisions if d.action == "unexamined"] + [
        Decision(d.path, "unexamined", d.reason + ", but no file was found") for d in empty]
    return {"decisions": [d.to_json() for d in decisions],
            "selection": {k: selection[k] for k in sorted(selection)},
            "unexamined": [d.to_json() for d in unexamined],
            "raw": {c.path: c.raw for c in changes}}


def main(argv: list[str]) -> int:
    if argv == ["crates"]:
        print("\n".join(MUTATED_CRATES))
        return 0
    if argv == ["reach"]:
        for path in sys.stdin.read().split():
            if is_product(path) or is_src_test(path):
                print(path)
        return 0
    print(__doc__, file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
