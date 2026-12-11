# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""Integration-test mapping helpers for `scripts/mutants/impact.py` (R-035).

Supports Cargo's consolidated `tests/<domain>/main.rs` multi-file integration
test harnesses, submodules that rely on `super::*` or sibling helpers, and
shared `tests/support/*.rs` / `tests/common/mod.rs` helpers included via
resolved `#[path = "..."]` attributes or `mod <dir>;` declarations.
"""

from __future__ import annotations

import posixpath
import re
from typing import TYPE_CHECKING, Callable

if TYPE_CHECKING:
    from impact import Change, Tree

UsedFn = Callable[[str, str, "Tree"], list[str]]
PATH_ATTR = re.compile(r'#\[\s*path\s*=\s*"([^"]+)"\s*\]')
PATH_WITH_MOD = re.compile(
    r'#\[\s*path\s*=\s*"[^"]+"\s*\](?:\s*#\[[^\]]*\])*\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+[A-Za-z_]\w*\s*;'
)
MOD_LINE = re.compile(r"mod\s+([A-Za-z_]\w*)\s*;")
MOD_DECL = re.compile(r"(?m)^\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+([A-Za-z_]\w*)\s*;")


def path_attr_targets(includer: str, body: str) -> set[str]:
    """Resolved repo paths targeted by `#[path = "..."]` attributes in `includer`."""
    base = posixpath.dirname(includer)
    out: set[str] = set()
    for rel in PATH_ATTR.findall(body):
        out.add(posixpath.normpath(f"{base}/{rel}"))
        if not includer.endswith(("/main.rs", "/mod.rs")):
            out.add(posixpath.normpath(f"{includer[:-3]}/{rel}"))
    return out


def mod_decl_targets(includer: str, body: str, tests_root: str) -> set[str]:
    """Resolved repo paths targeted by bare `mod NAME;` declarations in `includer`."""
    base = posixpath.dirname(includer)
    stripped = PATH_WITH_MOD.sub("", body)
    out: set[str] = set()
    for name in MOD_DECL.findall(stripped):
        if includer.endswith(("/main.rs", "/mod.rs")):
            out.update((f"{base}/{name}.rs", f"{base}/{name}/mod.rs"))
        else:
            stem_dir = includer[:-3]
            out.update((f"{stem_dir}/{name}.rs", f"{stem_dir}/{name}/mod.rs"))
            if f"{base}/" == tests_root:
                out.update((f"{base}/{name}.rs", f"{base}/{name}/mod.rs"))
    return out


def suite_modules(
    crate: str,
    prefix: str,
    tree: Tree,
    used_fn: UsedFn,
    *,
    text: str = "",
) -> list[str]:
    """Union of product modules named by a `tests/<suite>/` binary (root + submodules)."""
    mods: set[str] = set()
    if text:
        mods.update(used_fn(crate, text, tree))
    for f in tree.files:
        if f.startswith(prefix) and f.endswith(".rs"):
            mods.update(used_fn(crate, tree.head(f) or "", tree))
    for name in MOD_DECL.findall(PATH_WITH_MOD.sub("", text)):
        for cand in (f"{prefix}{name}.rs", f"{prefix}{name}/mod.rs"):
            body = tree.head(cand) or tree.base(cand)
            if body:
                mods.update(used_fn(crate, body, tree))
    return sorted(mods)


def _find_declaring_parent(path: str, root: str, tree: Tree) -> tuple[str, str] | None:
    """Immediate parent module file that declares `path` in `head` or `base`."""
    rel = path[len(root):]
    parts = rel.split("/")
    parent_parts = parts[:-2] if parts[-1] == "mod.rs" else parts[:-1]
    if not parent_parts:
        return None
    prefix = "/".join(parent_parts)
    for cand in (f"{root}{prefix}/main.rs", f"{root}{prefix}/mod.rs", f"{root}{prefix}.rs"):
        if cand == path:
            continue
        head_body = tree.head(cand) or ""
        base_body = tree.base(cand) or ""
        if not head_body and not base_body:
            continue
        declared = (
            path in path_attr_targets(cand, head_body) | mod_decl_targets(cand, head_body, root)
            or path in path_attr_targets(cand, base_body) | mod_decl_targets(cand, base_body, root)
        )
        if declared:
            return cand, (head_body or base_body)
    return None


def _is_wired_to_root(path: str, root: str, tree: Tree, depth: int = 0) -> bool:
    """Whether `path` reaches a Cargo integration root (`tests/*.rs` or `tests/*/main.rs`)."""
    rel = path[len(root):]
    parts = rel.split("/")
    if len(parts) == 1 or (len(parts) == 2 and parts[1] == "main.rs"):
        return True
    if depth >= 6:
        return False
    parent = _find_declaring_parent(path, root, tree)
    return parent is not None and _is_wired_to_root(parent[0], root, tree, depth + 1)


def _owner_modules(
    crate: str,
    owner: str,
    body: str,
    root: str,
    tree: Tree,
    used_fn: UsedFn,
    depth: int = 0,
) -> list[str]:
    """Product modules exercised by an integration file or `tests/<suite>/main.rs` binary."""
    if owner.endswith("/main.rs"):
        return suite_modules(crate, owner[:-len("main.rs")], tree, used_fn, text=body)
    direct = used_fn(crate, body, tree)
    if direct:
        return direct
    if depth >= 4:
        return []
    parent = _find_declaring_parent(owner, root, tree)
    if parent is None:
        return []
    return _owner_modules(crate, parent[0], parent[1], root, tree, used_fn, depth + 1)


def integration_modules(
    crate: str,
    path: str,
    text: str | None,
    tree: Tree,
    used_fn: UsedFn,
) -> list[str]:
    """Product modules reached by an integration test, harness root, or helper."""
    root = f"crates/{crate}/tests/"
    rel = path[len(root):]
    parts = rel.split("/")
    if len(parts) == 2 and parts[1] == "main.rs":
        return suite_modules(crate, path[:-len("main.rs")], tree, used_fn, text=text or "")
    if len(parts) == 1:
        mods = set(used_fn(crate, text or "", tree))
        if not mods:
            for target in mod_decl_targets(path, text or "", root):
                body = tree.head(target) or tree.base(target)
                if body:
                    mods.update(used_fn(crate, body, tree))
        return sorted(mods)

    is_shared_mod = len(parts) == 2 and parts[1] == "mod.rs"
    deleted = path not in tree.files
    includers: list[tuple[str, str]] = []
    for f in tree.files:
        if not (f.startswith(root) and f.endswith(".rs")) or f == path:
            continue
        head_body = tree.head(f) or ""
        matched = path in path_attr_targets(f, head_body) or (
            is_shared_mod and path in mod_decl_targets(f, head_body, root)
        )
        if not matched and deleted:
            base_body = tree.base(f) or ""
            matched = path in path_attr_targets(f, base_body) or (
                is_shared_mod and path in mod_decl_targets(f, base_body, root)
            )
            if matched:
                includers.append((f, head_body or base_body))
                continue
        if matched:
            includers.append((f, head_body))
    if includers:
        mods = set(used_fn(crate, text or "", tree))
        for f, body in includers:
            mods.update(_owner_modules(crate, f, body, root, tree, used_fn))
        return sorted(mods)

    parent = _find_declaring_parent(path, root, tree)
    if parent is None or not _is_wired_to_root(parent[0], root, tree):
        return []
    direct = used_fn(crate, text or "", tree)
    if direct:
        return direct
    return _owner_modules(crate, parent[0], parent[1], root, tree, used_fn)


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


def scope_rule_cases(crate_dir: str) -> list[tuple[str, dict[str, str | None], str, str, list[str]]]:
    """Regression cases for consolidated harnesses and shared helpers (`test_scope.py`)."""
    c = crate_dir
    return [
        ("a consolidated tests/<suite>/main.rs harness mod addition",
         {f"{c}/tests/suite/main.rs": "mod a;\n", f"{c}/tests/suite/a.rs": "use a2a_protocol_server::seal;\n"},
         f"{c}/tests/suite/main.rs", "whole_file", [f"{c}/src/seal.rs"]),
        ("a non-mod edit to main.rs unions main.rs and submodules",
         {f"{c}/tests/suite/main.rs": "/// see a2a_protocol_server::seal\nmod a;\nfn helper() {}\n",
          f"{c}/tests/suite/a.rs": "use a2a_protocol_server::push;\n"},
         f"{c}/tests/suite/main.rs", "whole_file", [f"{c}/src/push.rs", f"{c}/src/seal.rs"]),
        ("a submodule under tests/<suite>/main.rs using super::*",
         {f"{c}/tests/suite/main.rs": "mod helper;\nmod a;\nuse a2a_protocol_server::seal;\n",
          f"{c}/tests/suite/a.rs": "use a2a_protocol_server::push;\n",
          f"{c}/tests/suite/helper.rs": "pub fn h() {}\n"},
         f"{c}/tests/suite/helper.rs", "whole_file", [f"{c}/src/push.rs", f"{c}/src/seal.rs"]),
        ("a shared tests/support helper unions its own and all includers' modules",
         {f"{c}/tests/suite/main.rs": '#[path = "../support/h.rs"]\nmod h;\nmod a;\nuse a2a_protocol_server::seal;\n',
          f"{c}/tests/suite/a.rs": "use a2a_protocol_server::push;\n",
          f"{c}/tests/support/h.rs": "use a2a_protocol_server::seal;\npub fn f() {}\n"},
         f"{c}/tests/support/h.rs", "whole_file", [f"{c}/src/push.rs", f"{c}/src/seal.rs"]),
        ("an unwired orphan mod.rs fails closed even when another suite includes common/mod.rs",
         {f"{c}/tests/suite/main.rs": '#[path = "../common/mod.rs"]\nmod common;\nmod a;\n',
          f"{c}/tests/suite/a.rs": "use a2a_protocol_server::seal;\n",
          f"{c}/tests/common/mod.rs": "pub fn ok() {}\n",
          f"{c}/tests/orphan/mod.rs": "pub fn dead() {}\n"},
         f"{c}/tests/orphan/mod.rs", "unexamined", []),
        ("an unwired file inside an existing suite directory fails closed",
         {f"{c}/tests/suite/main.rs": "mod a;\n",
          f"{c}/tests/suite/a.rs": "use a2a_protocol_server::seal;\n",
          f"{c}/tests/suite/orphan.rs": "use a2a_protocol_server::push;\n"},
         f"{c}/tests/suite/orphan.rs", "unexamined", []),
    ]
