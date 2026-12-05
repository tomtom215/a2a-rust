#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""Frozen evidence stays as it was frozen (X4-18).

A document whose banner says it is frozen ("**Frozen ...** Not maintained")
is kept as the evidence it was: an audit input, or an outside review kept
verbatim once. Until 2026-12-04 the banner was the only guard, and one such
file, `docs/program/evidence/07-engineering-system.md`, was edited in eight
commits after its banner said it was not maintained. `MANIFEST` lists every
frozen file with its SHA-256:

  * a listed file whose bytes are not its digest, or that is gone, fails;
  * a tracked `.md` file with a frozen banner in its first lines that the
    manifest does not list fails, and so does a listed `.md` with no banner.

Changing a frozen file is therefore a visible change to the manifest, in the
same diff, which the reviewer reads as "this evidence was changed".
`check_backlog.py` runs `problems` and `self_test`.

    frozen.py --write    record the digests of the files listed now
"""

from __future__ import annotations

import hashlib
import json
import re
import subprocess
import sys
import tempfile
from pathlib import Path

MANIFEST = Path("docs/program/evidence/frozen.json")
BANNER = re.compile(r"^> \*\*Frozen\b", re.M)
HEAD_LINES = 12


def sha256(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def has_banner(path: Path) -> bool:
    head = "\n".join(path.read_text(encoding="utf-8", errors="replace").splitlines()[:HEAD_LINES])
    return BANNER.search(head) is not None


def tracked_markdown(root: Path) -> list[str]:
    r = subprocess.run(["git", "-C", str(root), "ls-files", "*.md"], capture_output=True, text=True)
    return [p for p in r.stdout.splitlines() if p] if r.returncode == 0 else []


def problems(root: Path, markdown: list[str] | None = None) -> list[str]:
    manifest_path = root / MANIFEST
    if not manifest_path.is_file():
        return [f"{MANIFEST}: missing"]
    listed: dict[str, str] = json.loads(manifest_path.read_text(encoding="utf-8"))["files"]
    out = []
    for rel, digest in sorted(listed.items()):
        f = root / rel
        if not f.is_file():
            out.append(f"{rel}: frozen ({MANIFEST}), and gone")
        elif sha256(f) != digest:
            out.append(f"{rel}: frozen ({MANIFEST}), and changed: a frozen file is not edited; if this "
                       f"evidence must change, record why and its new digest in {MANIFEST} in the same change")
        elif rel.endswith(".md") and not has_banner(f):
            out.append(f"{rel}: listed in {MANIFEST} with no frozen banner in its first {HEAD_LINES} lines")
    for rel in tracked_markdown(root) if markdown is None else markdown:
        f = root / rel
        if rel not in listed and f.is_file() and has_banner(f):
            out.append(f"{rel}: its banner says frozen, and {MANIFEST} does not list it: list it (--write) "
                       f"or say it is maintained")
    return out


def write(root: Path) -> None:
    manifest_path = root / MANIFEST
    doc = json.loads(manifest_path.read_text(encoding="utf-8"))
    doc["files"] = {rel: sha256(root / rel) for rel in sorted(doc["files"])}
    manifest_path.write_text(json.dumps(doc, indent=1, sort_keys=True) + "\n", encoding="utf-8")


def self_test() -> list[str]:
    failed = []
    banner = "<!-- x -->\n\n> **Frozen on 2026-12-04.** Not maintained.\n\n# Doc\n"
    with tempfile.TemporaryDirectory() as t:
        root = Path(t)
        (root / MANIFEST).parent.mkdir(parents=True)
        (root / "a.md").write_text(banner)
        (root / "b.md").write_text("# Maintained\n")
        (root / "c.json").write_text("{}\n")
        (root / MANIFEST).write_text(json.dumps({"files": {"a.md": "", "c.json": ""}}))
        write(root)
        md = ["a.md", "b.md"]
        cases = [
            ("as frozen", lambda: None, None),
            ("a frozen file edited", lambda: (root / "a.md").write_text(banner + "more\n"), "changed"),
            ("a frozen json edited", lambda: (root / "c.json").write_text("{\"x\": 1}\n"), "changed"),
            ("a frozen file removed", lambda: (root / "a.md").unlink(), "gone"),
            ("a banner the manifest does not list",
             lambda: (root / "b.md").write_text(banner.replace("Doc", "B")), "does not list it"),
        ]
        for what, change, want in cases:
            (root / "a.md").write_text(banner)
            (root / "b.md").write_text("# Maintained\n")
            (root / "c.json").write_text("{}\n")
            change()
            got = problems(root, md)
            if (want is None and got) or (want is not None and not any(want in p for p in got)):
                failed.append(f"frozen, {what}: wanted {want!r}, got {got}")
        (root / "a.md").write_text("# no banner\n")
        write(root)
        if not any("no frozen banner" in p for p in problems(root, md)):
            failed.append("frozen, a listed file with no banner passed")
    return failed


if __name__ == "__main__":
    here = Path(__file__).resolve().parents[2]
    if sys.argv[1:] == ["--write"]:
        write(here)
    elif sys.argv[1:] == ["--self-test"]:
        f = self_test()
        print("\n".join(f) or "frozen self-test: ok")
        sys.exit(1 if f else 0)
    found = problems(here)
    print("\n".join(found) or "frozen: every frozen file is as recorded")
    sys.exit(1 if found else 0)
