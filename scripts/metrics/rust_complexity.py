#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""Every function's cognitive complexity and length, as the compiler sees it (ENG-04a).

An analyzer that parses Rust itself has to know the edition: the latest
`rust-code-analysis` (0.0.25) pins `tree-sitter-rust =0.20.3`, older than the
let-chains this repository uses (36 sites in the server crate on 2026-11-28),
so its numbers for those functions would be its parser's guess. This asks
rustc instead: clippy's `cognitive_complexity` and `too_many_lines`, with both
thresholds set to 0 in a configuration of its own (`CLIPPY_CONF_DIR`, so
`clippy.toml` is untouched), report every function, from the compiler's own
syntax tree, with every feature on. A fresh target directory keeps a cached
clippy result from hiding a function.

    rust_complexity.py run [--target-dir DIR] > out.json   runs clippy (minutes)
    rust_complexity.py report out.json [change-history.json]
    rust_complexity.py --self-test

`report` prints the distribution per crate, production and test apart, and
the production functions in the top tenth by complexity whose file is also in
the top tenth by commits (from scripts/metrics/change_history.py): candidates
to look at, by two measurements side by side, not a combined score.

What it cannot see: a function under `#[allow(clippy::cognitive_complexity)]`
or `#[allow(clippy::too_many_lines)]` in the source (an attribute in the code
outranks the command line); `run` counts those attributes and reports them.
Cognitive complexity is clippy's (nesting-weighted branches), not McCabe's.
"""

from __future__ import annotations

import json
import os
import re
import subprocess
import sys
import tempfile
from collections import defaultdict
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts" / "lib"))
from spec_ledger import rust_items  # noqa: E402

SCORE = re.compile(r"\((\d+)/0\)")
TEST_PATH = re.compile(r"(^|/)(tests|benches|examples)/|(^|/)[^/]*_?tests?\.rs$|_tests/")


def is_generated(path: str) -> bool:
    """A build script's output (outside the tree: prost, tonic) or a file
    whose head says it is generated (`src/generated/`, the codegen's)."""
    full = Path(path) if Path(path).is_absolute() else ROOT / path
    try:
        full.relative_to(ROOT)
    except ValueError:
        return True
    if "/out/" in path or "/generated/" in path:
        return True
    try:
        head = full.read_text(encoding="utf-8", errors="replace")[:600]
    except OSError:
        return False
    return "@generated" in head or "Code generated" in head or "DO NOT EDIT" in head


def is_test(path: str, line: int) -> bool:
    if TEST_PATH.search(path):
        return True
    try:
        enclosing = rust_items.enclosing(ROOT / path, line)
    except OSError:
        return False
    return any(it.kind == "mod" and (it.name == "tests" or it.name.endswith("_tests")) for it in enclosing)


def parse(messages: list[dict]) -> list[dict]:
    """Per function: file, line, name, crate, and the scores clippy gave."""
    fns: dict[tuple, dict] = {}
    for m in messages:
        msg = m.get("message") or {}
        code = (msg.get("code") or {}).get("code")
        if code not in ("clippy::cognitive_complexity", "clippy::too_many_lines"):
            continue
        spans = [s for s in msg.get("spans", []) if s.get("is_primary")]
        score = SCORE.search(msg.get("message", ""))
        if not spans or not score:
            continue
        s = spans[0]
        key = (s["file_name"], s["line_start"])
        fn = fns.setdefault(key, {"file": s["file_name"], "line": s["line_start"],
                                  "name": (s.get("text") or [{}])[0].get("text", "").strip()[:80],
                                  "crate": (m.get("target") or {}).get("name", "")})
        fn["cognitive" if code.endswith("complexity") else "lines"] = int(score.group(1))
    out = sorted(fns.values(), key=lambda f: (f["file"], f["line"]))
    for f in out:
        # clippy scores a closure's complexity apart from its function, and
        # measures length for functions only: a scored line that declares no
        # `fn` is a closure, reported but not counted as a function.
        f["closure"] = "lines" not in f and not re.search(r"\bfn\b", f["name"])
        f["generated"] = is_generated(f["file"])
        f["test"] = not f["generated"] and is_test(f["file"], f["line"])
    return out


def run(target_dir: Path) -> int:
    allows = subprocess.run(["git", "-C", str(ROOT), "grep", "-cE",
                             r"allow\((clippy::)?(cognitive_complexity|too_many_lines)", "--", "*.rs"],
                            capture_output=True, text=True).stdout.split()
    with tempfile.TemporaryDirectory() as conf:
        (Path(conf) / "clippy.toml").write_text(
            "cognitive-complexity-threshold = 0\ntoo-many-lines-threshold = 0\n", encoding="utf-8")
        env = dict(os.environ, CLIPPY_CONF_DIR=conf, CARGO_TARGET_DIR=str(target_dir))
        proc = subprocess.run(
            ["cargo", "clippy", "--workspace", "--all-targets", "--all-features", "--message-format=json",
             "--", "-W", "clippy::cognitive_complexity", "-W", "clippy::too_many_lines"],
            cwd=ROOT, env=env, capture_output=True, text=True)
    messages = [json.loads(ln) for ln in proc.stdout.splitlines() if ln.startswith("{")]
    fns = parse(messages)
    sha = subprocess.run(["git", "-C", str(ROOT), "rev-parse", "HEAD"], capture_output=True,
                         text=True).stdout.strip()
    rustc = subprocess.run(["rustc", "-V"], capture_output=True, text=True).stdout.strip()
    json.dump({"sha": sha, "rustc": rustc, "clippy_exit": proc.returncode,
               "allow_attributes": sum(int(a.rsplit(":", 1)[1]) for a in allows if ":" in a),
               "functions": fns}, sys.stdout, indent=1)
    print(file=sys.stdout)
    print(f"rust_complexity: {len(fns)} function(s), clippy exit {proc.returncode}", file=sys.stderr)
    return 0 if fns else 1


def pct(values: list[int], q: float) -> int:
    return sorted(values)[min(len(values) - 1, int(q * len(values)))] if values else 0


def report(data: dict, history: dict | None) -> str:
    closures = sum(1 for f in data["functions"] if f.get("closure"))
    fns = [f for f in data["functions"] if not f.get("closure")]
    lines = [f"Functions at `{data['sha'][:12]}` ({data['rustc']}, every feature): {len(fns)}, and {closures} "
             f"closures scored apart and not counted here; functions under an `allow` of either lint, not seen: up "
             f"to {data['allow_attributes']}.", "",
             "| Crate | Kind | Functions | Cognitive p50 / p90 / max | Lines p50 / p90 / max |",
             "|---|---|---:|---|---|"]
    groups = defaultdict(list)
    for f in fns:
        kind = "generated" if f.get("generated") else "test" if f["test"] else "production"
        groups[(f["crate"], kind)].append(f)
    for (crate, kind), fs in sorted(groups.items()):
        cc = [f.get("cognitive", 0) for f in fs]
        ln = [f.get("lines", 0) for f in fs]
        lines.append(f"| {crate} | {kind} | {len(fs)} | {pct(cc, .5)} / {pct(cc, .9)} / {max(cc)} | "
                     f"{pct(ln, .5)} / {pct(ln, .9)} / {max(ln)} |")
    prod = [f for f in fns if not f["test"] and not f.get("generated")]
    cut = pct([f.get("cognitive", 0) for f in prod], .9)
    if history:
        # The history baseline keeps its own most-changed files (`--top`), so
        # that list is the churn side as given, not a fraction of it.
        hot = {r["path"]: r for r in history["files"]["rust_production"]}
        both = sorted((f for f in prod if f.get("cognitive", 0) >= cut and f["file"] in hot),
                      key=lambda f: (-f.get("cognitive", 0), f["file"]))
        lines += ["", f"Production functions in the top tenth by complexity (>= {cut}) in one of the "
                  f"{len(hot)} production files changed most since {history['since']} "
                  f"(change_history.py's list): {len(both)}.", "",
                  "| Function | File:line | Cognitive | Lines | File commits (fix-linked) |",
                  "|---|---|---:|---:|---|"]
        lines += [f"| `{f['name']}` | {f['file']}:{f['line']} | {f.get('cognitive', 0)} | {f.get('lines', '—')} | "
                  f"{hot[f['file']]['commits']} ({hot[f['file']]['fix_linked']}) |" for f in both]
    return "\n".join(lines) + "\n"


def self_test() -> int:
    def msg(code: str, n: int, file: str, line: int) -> dict:
        return {"reason": "compiler-message", "target": {"name": "c"}, "message": {
            "code": {"code": code}, "message": f"the function has a cognitive complexity of ({n}/0)",
            "spans": [{"is_primary": True, "file_name": file, "line_start": line, "text": [{"text": "fn f() {"}]}]}}
    fns = parse([msg("clippy::cognitive_complexity", 7, "crates/x/src/a.rs", 3),
                 msg("clippy::too_many_lines", 12, "crates/x/src/a.rs", 3),
                 msg("clippy::cognitive_complexity", 2, "crates/x/tests/t.rs", 1),
                 msg("clippy::needless_return", 9, "crates/x/src/a.rs", 9)])
    ok = (len(fns) == 2 and fns[0]["cognitive"] == 7 and fns[0]["lines"] == 12 and not fns[0]["test"]
          and fns[1]["test"])
    rep = report({"sha": "a" * 40, "rustc": "r", "allow_attributes": 0, "functions": fns},
                 {"since": "s", "files": {"rust_production": [{"path": "crates/x/src/a.rs", "commits": 9,
                                                               "fix_linked": 1}]}})
    ok = ok and "`fn f() {`" in rep and "| c | production | 1 |" in rep
    print(f"rust_complexity self-test: {'1 of 1 passed' if ok else 'FAIL ' + str(fns) + rep}")
    return 0 if ok else 1


def main(argv: list[str]) -> int:
    if argv == ["--self-test"]:
        return self_test()
    if argv[:1] == ["run"]:
        target = Path(argv[2]) if argv[1:2] == ["--target-dir"] and len(argv) == 3 else ROOT / "target" / "complexity"
        return run(target)
    if argv[:1] == ["report"] and len(argv) in (2, 3):
        history = json.loads(Path(argv[2]).read_text()) if len(argv) == 3 else None
        print(report(json.loads(Path(argv[1]).read_text()), history), end="")
        return 0
    print(__doc__, file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
