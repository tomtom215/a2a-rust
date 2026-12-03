#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""The identity of a Rust test as nextest reports it, from its source file
and its function name (FUP-06).

nextest names a test by its binary id (`package` for a library,
`package::target` for an integration test, `package::bin/name` for a binary)
and its path within that binary (`module::inline_module::function`). Until
2026-12-03 `required_coverage.py` kept the package and the function's last
segment, so a test of the same name in another binary, or in another module,
stood in for the one the register requires; and any platform `cfg` on the
function made the test Linux-only, so a `cfg(windows)` test was required on
Linux and a `cfg(unix)` one on no macOS runner.

Here the binary comes from the file's place in its package; the module path
from the file's place in its target (a `#[path = "..."] mod name;` remaps a
file to the module `name` of the file that declares it); then the inline
`mod name { ... }` blocks around the function. The platforms are those of
the three runner systems on which every `cfg` above the test may hold: the
function's, its inline modules', the file's inner `#![cfg(...)]`, and each
`mod` declaration's up to the target's root. A predicate the runners do not
fix (a feature, `test`, an architecture) may hold either way, so it never
removes a platform (three-valued, `target_cfg.may_hold`).

The approximation, stated: the inline-module scan counts braces outside
`//` comments and string literals on one line; a brace in a raw string or a
block comment can mislead it, and the self-test pins the forms this tree
uses. A `cfg_attr` is not a `cfg` and is ignored. A `#[path]` inside an
inline module is not followed.

    test_identity.py --self-test
"""

from __future__ import annotations

import re
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import target_cfg  # noqa: E402

RUNNERS = {
    "Linux": target_cfg.parse_cfg_lines('target_os="linux"\ntarget_family="unix"\nunix'),
    "macOS": target_cfg.parse_cfg_lines('target_os="macos"\ntarget_family="unix"\nunix'),
    "Windows": target_cfg.parse_cfg_lines('target_os="windows"\ntarget_family="windows"\nwindows'),
}
PLATFORM_KEYS = frozenset({"unix", "windows", "target_os", "target_family"})
CFG = re.compile(r"^#\[cfg\((.*)\)\]\s*$")
INNER_CFG = re.compile(r"^#!\[cfg\((.*)\)\]\s*$")
PATH_MOD = re.compile(r'#\[path\s*=\s*"([^"]+)"\]')
MOD_DECL = re.compile(r"^(?:pub(?:\([^)]*\))?\s+)?mod\s+(\w+)\s*;")
MOD_OPEN = re.compile(r"^(?:pub(?:\([^)]*\))?\s+)?mod\s+(\w+)\s*\{")
STRING = re.compile(r'"(?:[^"\\]|\\.)*"')


def package_root(root: Path, path: str) -> tuple[Path, str] | None:
    """The nearest manifest with a `[package]` above `path`: its directory
    and the package name."""
    d = (root / path).parent
    while True:
        manifest = d / "Cargo.toml"
        if manifest.is_file():
            m = re.search(r'^\[package\]\s*(?:\n(?!\[).*)*?\nname\s*=\s*"([^"]+)"',
                          manifest.read_text(encoding="utf-8"), re.M)
            if m:
                return d, m.group(1)
        if d == root or d.parent == d:
            return None
        d = d.parent


def _attrs_above(lines: list[str], i: int) -> list[str]:
    out, j = [], i - 1
    while j >= 0 and lines[j].strip().startswith(("#[", "//")):
        out.append(lines[j].strip())
        j -= 1
    return out


def _cfgs(attrs: list[str]) -> list[str]:
    return [m.group(1) for a in attrs if (m := CFG.match(a))]


def _code(line: str) -> str:
    return STRING.sub('""', line).split("//", 1)[0]


def _inline_mods(lines: list[str], upto: int) -> list[tuple[str, list[str]]]:
    """The inline modules open at line `upto`, outermost first, with their
    `cfg`s."""
    stack: list[tuple[str, list[str], int]] = []
    depth = 0
    for i in range(upto):
        code = _code(lines[i]).strip()
        m = MOD_OPEN.match(code)
        if m:
            stack.append((m.group(1), _cfgs(_attrs_above(lines, i)), depth))
        depth += code.count("{") - code.count("}")
        while stack and depth <= stack[-1][2]:
            stack.pop()
    return [(name, cfgs) for name, cfgs, _ in stack]


def _target(pkg: Path, file: Path) -> tuple[str, Path, list[str]] | None:
    """(binary id suffix, the target's root file, the module path the file's
    place gives it) for a file under `src/` or `tests/`."""
    rel = file.relative_to(pkg)
    if rel.parts[0] == "src":
        lib, main = pkg / "src" / "lib.rs", pkg / "src" / "main.rs"
        root = lib if lib.is_file() else main
        suffix = "" if root == lib else f"bin/{pkg.name}"
        parts = list(rel.with_suffix("").parts[1:])
    elif rel.parts[0] == "tests":
        if len(rel.parts) == 2:
            return rel.stem, file, []
        root = pkg / "tests" / rel.parts[1] / "main.rs"
        suffix = rel.parts[1]
        parts = list(rel.with_suffix("").parts[2:])
    else:
        return None
    if parts and parts[-1] in ("mod", "lib", "main"):
        parts.pop()
    return suffix, root, parts


def _path_declaration(file: Path, src_dir: Path) -> tuple[Path, int, str] | None:
    """The `#[path = "..."] mod name;` that names `file`: (declaring file,
    the `mod` line's index, name)."""
    for p in sorted(src_dir.rglob("*.rs")):
        lines = p.read_text(encoding="utf-8").splitlines()
        for i, line in enumerate(lines):
            m = PATH_MOD.search(line)
            if not m or (p.parent / m.group(1)).resolve() != file.resolve():
                continue
            j, rest = i, line[m.end():].strip()
            while not rest and j + 1 < len(lines):
                j += 1
                rest = "" if lines[j].strip().startswith("#[") else lines[j].strip()
            if d := MOD_DECL.match(rest):
                return p, j, d.group(1)
    return None


def _declaration(file: Path, troot: Path) -> tuple[Path, int, str] | None:
    """Where `file` is declared: (declaring file, line index, module name)."""
    if found := _path_declaration(file, troot.parent):
        return found
    if file.resolve() == troot.resolve():
        return None
    name = file.parent.name if file.stem == "mod" else file.stem
    base = file.parent.parent if file.stem == "mod" else file.parent
    for parent in (base.with_suffix(".rs"), base / "mod.rs", base / "lib.rs", base / "main.rs"):
        if not parent.is_file():
            continue
        lines = parent.read_text(encoding="utf-8").splitlines()
        for i, line in enumerate(lines):
            d = MOD_DECL.match(_code(line).strip())
            if d and d.group(1) == name:
                return parent, i, name
    return None


def _module(pkg: Path, troot: Path, file: Path, depth: int = 0) -> list[str]:
    """The module path of `file` in its target: its place in the tree, or,
    remapped by `#[path]`, the declaring file's module and the name."""
    decl = _path_declaration(file, troot.parent)
    if decl and depth < 32:
        return _module(pkg, troot, decl[0], depth + 1) + [decl[2]]
    return _target(pkg, file)[2]


def identity(root: Path, path: str, name: str) -> dict | str:
    """{binary, test, platforms} of the test `name` (its function, or a
    suffix of its path within the file) in `path`, or why it has none."""
    found = package_root(root, path)
    if not found:
        return f"{path}: in no package"
    pkg, package = found
    file = root / path
    if not file.is_file():
        return f"{path}: no such file"
    target = _target(pkg, file)
    if not target:
        return f"{path}: not under src/ or tests/"
    suffix, troot, _ = target
    lines = file.read_text(encoding="utf-8").splitlines()
    wanted = name.split("::")
    fn = re.compile(rf"\bfn {re.escape(wanted[-1])}\b")
    candidates = []
    for i, line in enumerate(lines):
        if fn.search(_code(line)):
            inline = _inline_mods(lines, i)
            local = [n for n, _ in inline] + [wanted[-1]]
            if local[-len(wanted):] == wanted:
                candidates.append((i, inline, local))
    if len(candidates) != 1:
        return f"{path}: {name} found {len(candidates)} times"
    i, inline, local = candidates[0]
    cfgs = _cfgs(_attrs_above(lines, i)) + [c for _, cs in inline for c in cs]
    cfgs += [m.group(1) for line in lines if (m := INNER_CFG.match(line.strip()))]
    # Up the declaration chain: each `mod` line's cfgs and its file's own.
    module = _module(pkg, troot, file)
    current, seen = file, {file.resolve()}
    while (decl := _declaration(current, troot)) and decl[0].resolve() not in seen:
        seen.add(decl[0].resolve())
        dlines = decl[0].read_text(encoding="utf-8").splitlines()
        cfgs += _cfgs(_attrs_above(dlines, decl[1]))
        cfgs += [c for _, cs in _inline_mods(dlines, decl[1]) for c in cs]
        cfgs += [m.group(1) for line in dlines if (m := INNER_CFG.match(line.strip()))]
        current = decl[0]
    platforms = frozenset(
        os for os, cfg in RUNNERS.items()
        if all(target_cfg.may_hold(c, cfg, PLATFORM_KEYS) is not False for c in cfgs))
    binary = f"{package}::{suffix}" if suffix else package
    return {"binary": binary, "test": "::".join(module + local), "platforms": platforms}


FIXTURE = {
    "Cargo.toml": '[package]\nname = "p"\n',
    "src/lib.rs": "mod a;\n#[cfg(windows)]\nmod win;\n#[cfg(test)]\n#[path = \"b_tests.rs\"]\nmod b;\n",
    "src/a.rs": ("#[test]\nfn same() {}\n\n#[cfg(test)]\nmod tests {\n    // a } in a comment\n"
                 "    fn s() { let _ = \"}\"; }\n    #[cfg(unix)]\n    #[test]\n    fn same() {}\n}\n"
                 "#[cfg(not(windows))]\n#[test]\nfn not_windows() {}\n"),
    "src/win.rs": "#[test]\nfn on_windows() {}\n",
    "src/b_tests.rs": '#![cfg(feature = "x")]\n#[test]\nfn remapped() {}\n',
    "tests/it.rs": '#[cfg(target_os = "linux")]\n#[test]\nfn same() {}\n',
    "tests/e2e/main.rs": "mod cases;\n",
    "tests/e2e/cases.rs": "#[test]\nfn deep() {}\n",
}

ALL = frozenset(RUNNERS)
CASES = [
    ("src/a.rs", "same", "src/a.rs: same found 2 times"),
    ("src/a.rs", "tests::same", ("p", "a::tests::same", frozenset({"Linux", "macOS"}))),
    ("src/a.rs", "not_windows", ("p", "a::not_windows", frozenset({"Linux", "macOS"}))),
    ("src/win.rs", "on_windows", ("p", "win::on_windows", frozenset({"Windows"}))),
    ("src/b_tests.rs", "remapped", ("p", "b::remapped", ALL)),
    ("tests/it.rs", "same", ("p::it", "same", frozenset({"Linux"}))),
    ("tests/e2e/cases.rs", "deep", ("p::e2e", "cases::deep", ALL)),
    ("src/a.rs", "gone", "src/a.rs: gone found 0 times"),
]


def self_test() -> list[str]:
    failed = []
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        for rel, text in FIXTURE.items():
            (root / rel).parent.mkdir(parents=True, exist_ok=True)
            (root / rel).write_text(text, encoding="utf-8")
        for path, name, want in CASES:
            got = identity(root, path, name)
            if isinstance(got, dict):
                got = (got["binary"], got["test"], got["platforms"])
            if got != want:
                failed.append(f"{path} {name}: wanted {want}, got {got}")
    return failed


if __name__ == "__main__":
    if sys.argv[1:] != ["--self-test"]:
        print(__doc__, file=sys.stderr)
        sys.exit(2)
    problems = self_test() + target_cfg.may_hold_self_test()
    for p in problems:
        print(f"test_identity: {p}")
    print(f"test_identity: {'FAIL' if problems else 'ok'}, {len(CASES)} identity cases")
    sys.exit(1 if problems else 0)
