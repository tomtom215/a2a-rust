# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""Integration-test mapping helpers for `scripts/mutants/impact.py` (R-035).

Supports Cargo's consolidated `tests/<domain>/main.rs` multi-file integration
test harnesses, submodules that rely on `super::*` or sibling helpers, and
shared `tests/support/*.rs` / `tests/common/mod.rs` helpers included via
`#[path = "..."]` or `mod <dir>;`.
"""

from __future__ import annotations

import re
from typing import TYPE_CHECKING, Callable

if TYPE_CHECKING:
    from impact import Change, Tree

UsedFn = Callable[[str, str, "Tree"], list[str]]
MOD_LINE = re.compile(r"mod\s+([A-Za-z_]\w*)\s*;")
MOD_DECL = re.compile(r"(?m)^\s*mod\s+([A-Za-z_]\w*)\s*;")


def suite_modules(
    crate: str,
    prefix: str,
    tree: Tree,
    used_fn: UsedFn,
    *,
    text: str = "",
    exclude: str = "",
) -> list[str]:
    """Union of product modules named by a `tests/<suite>/` directory."""
    mods: set[str] = set()
    for f in tree.files:
        if f.startswith(prefix) and f.endswith(".rs") and f != exclude:
            mods.update(used_fn(crate, tree.head(f) or "", tree))
    for name in MOD_DECL.findall(text):
        for cand in (f"{prefix}{name}.rs", f"{prefix}{name}/mod.rs"):
            body = tree.head(cand) or tree.base(cand)
            if body:
                mods.update(used_fn(crate, body, tree))
    return sorted(mods)


def integration_modules(
    crate: str,
    path: str,
    text: str | None,
    tree: Tree,
    used_fn: UsedFn,
) -> list[str]:
    """Product modules reached by an integration test, harness root, or helper."""
    root = f"crates/{crate}/tests/"
    direct = used_fn(crate, text or "", tree)
    if direct:
        return direct
    rel = path[len(root):]
    parts = rel.split("/")
    for k in range(len(parts) - 1, 0, -1):
        prefix = "/".join(parts[:k])
        for cand in (f"{root}{prefix}.rs", f"{root}{prefix}/main.rs"):
            if cand == path or cand not in tree.files:
                continue
            body = tree.head(cand) or ""
            found = used_fn(crate, body, tree)
            if not found and cand.endswith("/main.rs"):
                found = suite_modules(crate, f"{root}{prefix}/", tree, used_fn, text=body, exclude=cand)
            if found:
                return found
    if rel.endswith("/main.rs"):
        return suite_modules(crate, path[:-len("main.rs")], tree, used_fn, text=text or "", exclude=path)
    stem = parts[-1]
    needles = {f'/{stem}"', f'"{stem}"'}
    if stem == "mod.rs" and len(parts) > 1:
        needles.add(f"mod {parts[0]};")
    includer_mods: set[str] = set()
    for f in tree.files:
        if not (f.startswith(root) and f.endswith(".rs")) or f == path:
            continue
        body = tree.head(f) or ""
        if not any(n in body for n in needles):
            continue
        if f.endswith("/main.rs"):
            includer_mods.update(
                used_fn(crate, body, tree)
                or suite_modules(crate, f[:-len("main.rs")], tree, used_fn, text=body, exclude=f)
            )
        else:
            includer_mods.update(used_fn(crate, body, tree))
    return sorted(includer_mods)


def main_mod_targets(change: Change, crate: str, tree: Tree, used_fn: UsedFn) -> list[str]:
    """When a `tests/<domain>/main.rs` diff only adds/removes `mod NAME;` lines,
    return the product modules used by those named submodules (`head` or `base`).
    Returns `[]` on any non-`mod` change or unmapped submodule so callers fall
    back to the whole suite.
    """
    prefix_root = f"crates/{crate}/tests/"
    if not (change.path.startswith(prefix_root) and change.path.endswith("/main.rs")):
        return []
    if change.status == "D" or not change.hunks:
        return []
    lines = [
        line.strip()
        for h in change.hunks
        for _, line in h.added() + h.removed()
        if line.strip() and not line.strip().startswith("//")
    ]
    if not lines:
        return []
    mods: list[str] = []
    for line in lines:
        m = MOD_LINE.fullmatch(line)
        if not m:
            return []
        mods.append(m.group(1))
    suite_prefix = change.path[:-len("main.rs")]
    per_mod: list[list[str]] = []
    for name in mods:
        found: set[str] = set()
        for cand in (f"{suite_prefix}{name}.rs", f"{suite_prefix}{name}/mod.rs"):
            body = tree.head(cand) or tree.base(cand)
            if body:
                found.update(used_fn(crate, body, tree))
        if not found:
            return []
        per_mod.append(sorted(found))
    return sorted({f for group in per_mod for f in group})
