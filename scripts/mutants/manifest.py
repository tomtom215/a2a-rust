#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""The incremental mutation gate's one immutable plan, and the checks that bind
every shard to it (R-035).

The planner and each shard computed `git diff origin/BASE...HEAD` for
themselves. The base branch moves while a run is queued, and a pull request's
merge ref with it, so a shard could mutate a diff the plan never listed, and
only the final accounting noticed, after the work was spent. Now the plan job
writes, once:

    manifest.py impact --base-sha SHA --out DIR [--scope-authorization HEX]

resolves the merge base of SHA and HEAD once; writes DIR/diff.patch and
DIR/numstat.txt (`git diff -M` between them), DIR/impact.json (every changed
path's decision, scripts/mutants/impact.py) and, per crate with something to
examine, DIR/selection/CRATE.diff: the hunks of its `in_diff` files and a
whole-file patch (every line added, the shape `git diff --no-index /dev/null
FILE` prints) for each `whole_file`, which `cargo mutants --in-diff` reads as
"every mutant of this file". Prints the crates to list, one per line, on
stdout. Exit 1, after writing all of that, when a path is unexamined and
HEX is not this plan's scope digest: the plan fails closed, names what was
not examined and prints `scope_digest=` on stderr. The digest is the SHA-256
of the requested base, the merge base, the head, the diff's SHA-256 and every
unexamined path with its reason, so the maintainer's recorded decision that
those paths need no mutants authorizes exactly that head, base, diff and plan
and nothing later (owner decision X4-35, 2026-12-03). A label is not an
authorization: it stays on the pull request while the head changes. The
retired `--justified` is refused rather than ignored.

    manifest.py seal --out DIR

after `cargo mutants $(manifest.py args ...) --list --json > DIR/listing/CRATE.json`
for each crate: sizes the shards (scripts/mutants/incremental.py plan), works
out each shard's mutants (cargo-mutants 27.1.0 deals round-robin after its
diff filter: mutant i of the listing to shard i % N, src/shard.rs and
src/main.rs), and writes DIR/manifest.json with the base, the head, the
selection arguments, every shard's mutant identities and the SHA-256 of every
file above; DIR/matrix.json and DIR/expected.json as before. Prints
`matrix=`, `total=`, `head=` and `manifest_sha256=` for GITHUB_OUTPUT.

    manifest.py args --plan DIR --crate CRATE [--shard K]

prints the cargo-mutants selection arguments, one per line: the crate's
selection diff and flags (for the plan's listing), and with --shard the
sealed manifest's shard count and dealing (for a shard).

    manifest.py verify --plan DIR --sha256 HEX [--no-head]
                       [--crate CRATE --shard K --of N [--listing FILE]]

fails closed unless manifest.json's SHA-256 is HEX (the plan job's output),
every file it names has its recorded digest, HEAD is the manifest's head
(unless --no-head: the aggregator does not check the code out), the shard is
one the manifest planned, and FILE (the shard's own `--list --json`) is the
manifest's list for that shard, in order. It reads no ref: a base that moved
after the plan changes nothing a shard runs.

Tested by scripts/mutants/test_scope.py.
"""

from __future__ import annotations

import hashlib
import json
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import impact  # noqa: E402
import incremental  # noqa: E402

SCHEMA = 1
SHARDING = ["--sharding", "round-robin"]


def git(*args: str, cwd: Path | None = None) -> str:
    return subprocess.run(["git", *args], cwd=cwd, check=True, capture_output=True, text=True).stdout


def sha256(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def whole_file_patch(path: str, text: str) -> str:
    """`path` as a file the diff adds, every line `+`: the format git prints
    for `git diff --no-index /dev/null FILE`, less its `index` line."""
    if not text:
        return ""
    lines = text.split("\n")
    trailing = text.endswith("\n")
    if trailing:
        lines = lines[:-1]
    body = "".join(f"+{line}\n" for line in lines)
    if not trailing:
        body += "\\ No newline at end of file\n"
    return (f"diff --git a/{path} b/{path}\nnew file mode 100644\n--- /dev/null\n+++ b/{path}\n"
            f"@@ -0,0 +1{',' + str(len(lines)) if len(lines) != 1 else ''} @@\n{body}")


class GitTree(impact.Tree):
    """The head tree as checked out (refused unless it is HEAD, clean), and
    files at the merge base through `git show`."""

    def __init__(self, root: Path, base: str):
        if git("status", "--porcelain", "--untracked-files=no", cwd=root).strip():
            raise SystemExit("manifest: the checkout has uncommitted changes; the plan reads HEAD as checked out")
        cache: dict[str, str | None] = {}

        def head(p: str) -> str | None:
            if p not in cache:
                f = root / p
                cache[p] = f.read_text(encoding="utf-8", errors="replace") if f.is_file() else None
            return cache[p]

        def at_base(p: str) -> str | None:
            r = subprocess.run(["git", "show", f"{base}:{p}"], cwd=root, capture_output=True, text=True)
            return r.stdout if r.returncode == 0 else None

        super().__init__(git("ls-tree", "-r", "--name-only", "HEAD", cwd=root).split("\n"), head, at_base)


def scope_digest(base_sha: str, merge_base: str, head: str, diff: str, unexamined: list[dict]) -> str:
    terms = {"base": base_sha, "merge_base": merge_base, "head": head,
             "diff_sha256": hashlib.sha256(diff.encode("utf-8")).hexdigest(),
             "unexamined": [{"path": d["path"], "reason": d["reason"]} for d in unexamined]}
    return hashlib.sha256(json.dumps(terms, sort_keys=True, separators=(",", ":")).encode()).hexdigest()


def build(base_sha: str, out: Path, authorization: str, root: Path) -> int:
    head = git("rev-parse", "HEAD", cwd=root).strip()
    merge_base = git("merge-base", base_sha, head, cwd=root).strip()
    diff = git("diff", "-M", "--no-color", "--no-ext-diff", merge_base, head, cwd=root)
    numstat = git("diff", "-M", "--numstat", merge_base, head, cwd=root)
    tree = GitTree(root, merge_base)
    result = impact.analyse(diff, tree)
    raw = result.pop("raw")
    out.mkdir(parents=True, exist_ok=True)
    (out / "diff.patch").write_text(diff, encoding="utf-8")
    (out / "numstat.txt").write_text(numstat, encoding="utf-8")
    (out / "selection").mkdir(exist_ok=True)
    crates = []
    for crate, sel in result["selection"].items():
        parts = [raw[f] for f in sel["in_diff"]] + [whole_file_patch(f, tree.head(f) or "") for f in sel["whole_file"]]
        text = "".join(p if p.endswith("\n") else p + "\n" for p in parts if p)
        if text:
            (out / "selection" / f"{crate}.diff").write_text(text, encoding="utf-8")
            crates.append(crate)
    unexamined = result["unexamined"]
    digest = scope_digest(base_sha, merge_base, head, diff, unexamined)
    justified = bool(unexamined) and authorization == digest
    result.update(schema=SCHEMA, base={"requested": base_sha, "merge_base": merge_base}, head=head,
                  crates=crates, scope_digest=digest,
                  justification={"scope_digest": digest} if justified else None)
    (out / "impact.json").write_text(json.dumps(result, indent=1, sort_keys=True), encoding="utf-8")
    (out / "summary.md").write_text(summary(result), encoding="utf-8")
    for crate in crates:
        print(crate)
    if unexamined and not justified:
        for d in unexamined:
            print(f"manifest: not examined: {d['path']}: {d['reason']}", file=sys.stderr)
        if authorization:
            print("manifest: the scope authorization given is not this plan's: it was made for another head, "
                  "base, diff or set of unexamined paths.", file=sys.stderr)
        print(f"manifest: {len(unexamined)} change(s) no mutant re-examines; the plan fails closed. If they need "
              f"none, the maintainer records that decision by dispatching this plan with "
              f"scope_authorize={digest}; it authorizes this head, base, diff and plan only.", file=sys.stderr)
        print(f"scope_digest={digest}", file=sys.stderr)
        return 1
    return 0


def summary(result: dict) -> str:
    lines = ["### Mutation scope (R-035)", "",
             f"Head `{result['head']}`, merge base `{result['base']['merge_base']}`.", ""]
    by_action: dict[str, list[dict]] = {}
    for d in result["decisions"]:
        by_action.setdefault(d["action"], []).append(d)
    for action in ("in_diff", "whole_file", "unexamined", "none"):
        for d in by_action.get(action, []):
            files = f" -> {', '.join(f'`{f}`' for f in d['files'])}" if d["files"] else ""
            lines.append(f"- **{action}** `{d['path']}`: {d['reason']}{files}")
    if not result["decisions"]:
        lines.append("- the diff changes nothing")
    if result["unexamined"]:
        lines += ["", f"{len(result['unexamined'])} change(s) not examined by any mutant; the maintainer's scope "
                  f"authorization `{result['scope_digest']}` names this head, base, diff and plan."
                  if result["justification"] else
                  f"{len(result['unexamined'])} change(s) not examined by any mutant: the plan fails. A dispatch "
                  f"with scope_authorize=`{result['scope_digest']}` records the maintainer's decision that they "
                  f"need none, for this head, base, diff and plan only."]
    return "\n".join(lines) + "\n"


def selection_args(plan: Path, crate: str) -> list[str]:
    return ["--in-diff", str(plan / "selection" / f"{crate}.diff"), "-p", crate, "--no-config", "--all-features"]


def seal(out: Path) -> int:
    result = json.loads((out / "impact.json").read_text(encoding="utf-8"))
    listings = {}
    for crate in result["crates"]:
        f = out / "listing" / f"{crate}.json"
        text = f.read_text(encoding="utf-8").strip() if f.is_file() else None
        if text is None:
            print(f"manifest seal: no listing for {crate} at {f}", file=sys.stderr)
            return 1
        listings[crate] = json.loads(text) if text else []
    try:
        include, expected = incremental.plan(listings) if listings else ([], {})
    except ValueError as e:
        print(f"manifest seal: {e}", file=sys.stderr)
        return 1
    selection = {}
    for crate, mutants in sorted(listings.items()):
        ids = incremental.identities(mutants)
        of = next((i["of"] for i in include if i["crate"] == crate), 0)
        # What the shards were sized by (incremental.per_shard), sealed with them.
        selection[crate] = {"args": selection_args(Path(""), crate), "mutants": len(ids), "of": of,
                            "per_shard": incremental.per_shard(crate),
                            "shards": {str(k): ids[k::of] for k in range(of)}}
    (out / "matrix.json").write_text(json.dumps({"include": include}), encoding="utf-8")
    (out / "expected.json").write_text(json.dumps(expected, indent=1, sort_keys=True), encoding="utf-8")
    files = sorted(str(p.relative_to(out)) for p in out.rglob("*")
                   if p.is_file() and p.name not in ("manifest.json", "summary.md"))
    manifest = {"schema": SCHEMA, "base": result["base"], "head": result["head"],
                "tool_flags": SHARDING, "selection": selection, "unexamined": result["unexamined"],
                "justification": result["justification"], "files": {f: sha256(out / f) for f in files}}
    (out / "manifest.json").write_text(json.dumps(manifest, indent=1, sort_keys=True), encoding="utf-8")
    print(f"matrix={json.dumps({'include': include}, separators=(',', ':'))}")
    print(f"total={len(expected)}")
    print(f"head={result['head']}")
    print(f"manifest_sha256={sha256(out / 'manifest.json')}")
    return 0


def verify(plan: Path, want: str, *, head: bool, crate: str | None, shard: int | None, of: int | None,
           listing: Path | None, root: Path) -> list[str]:
    path = plan / "manifest.json"
    if not path.is_file():
        return [f"no manifest at {path}"]
    if sha256(path) != want:
        return [f"{path} has SHA-256 {sha256(path)}, but the plan job sealed {want}: not the plan's manifest"]
    m = json.loads(path.read_text(encoding="utf-8"))
    problems = []
    for name, digest in sorted(m["files"].items()):
        f = plan / name
        if not f.is_file():
            problems.append(f"{name}: missing from the plan")
        elif sha256(f) != digest:
            problems.append(f"{name}: SHA-256 {sha256(f)}, the manifest recorded {digest}")
    if head:
        here = git("rev-parse", "HEAD", cwd=root).strip()
        if here != m["head"]:
            problems.append(f"the checkout is {here}, the manifest's head is {m['head']}: this shard would "
                            "mutate code the plan did not list")
    if crate is not None:
        sel = m["selection"].get(crate)
        if sel is None or of != sel["of"] or str(shard) not in sel["shards"]:
            planned = "no selection" if sel is None else f"{sel['of']} shard(s)"
            problems.append(f"{crate} shard {shard}/{of} is not in the manifest ({planned})")
        elif listing is not None:
            text = listing.read_text(encoding="utf-8").strip() if listing.is_file() else ""
            got = incremental.identities(json.loads(text) if text else [])
            want_ids = sel["shards"][str(shard)]
            if got != want_ids:
                extra, lost = sorted(set(got) - set(want_ids)), sorted(set(want_ids) - set(got))
                problems.append(f"{crate} shard {shard}/{of} lists {len(got)} mutant(s), the manifest "
                                f"{len(want_ids)}; not planned: {extra[:5]}; planned, not listed: {lost[:5]}"
                                + ("; same set, another order" if not extra and not lost else ""))
    return problems


def main(argv: list[str]) -> int:
    opts: dict[str, str] = {}
    flags = set()
    cmd, rest = (argv[0], argv[1:]) if argv else ("", [])
    it = iter(rest)
    for a in it:
        if a == "--no-head":
            flags.add(a)
        elif a.startswith("--"):
            opts[a[2:]] = next(it, "")
        else:
            print(__doc__, file=sys.stderr)
            return 2
    root = Path(git("rev-parse", "--show-toplevel").strip()) if cmd in ("impact", "verify") else Path.cwd()
    if cmd == "impact" and "justified" in opts:
        print("manifest: --justified is retired: a scope exception is --scope-authorization with this plan's "
              "scope digest (X4-35)", file=sys.stderr)
        return 2
    if cmd == "impact" and {"base-sha", "out"} <= opts.keys():
        return build(opts["base-sha"], Path(opts["out"]), opts.get("scope-authorization", ""), root)
    if cmd == "seal" and "out" in opts:
        return seal(Path(opts["out"]))
    if cmd == "args" and {"plan", "crate"} <= opts.keys():
        plan, crate = Path(opts["plan"]), opts["crate"]
        if not (plan / "selection" / f"{crate}.diff").is_file():
            print(f"manifest: {crate} has no selection in {plan}", file=sys.stderr)
            return 1
        args = selection_args(plan, crate)
        if "shard" in opts:
            m = json.loads((plan / "manifest.json").read_text(encoding="utf-8"))
            if crate not in m["selection"]:
                print(f"manifest: {crate} has no selection in the manifest", file=sys.stderr)
                return 1
            args += ["--shard", f"{opts['shard']}/{m['selection'][crate]['of']}"] + m["tool_flags"]
        print("\n".join(args))
        return 0
    if cmd == "verify" and {"plan", "sha256"} <= opts.keys():
        problems = verify(Path(opts["plan"]), opts["sha256"], head="--no-head" not in flags,
                          crate=opts.get("crate"), shard=int(opts["shard"]) if "shard" in opts else None,
                          of=int(opts["of"]) if "of" in opts else None,
                          listing=Path(opts["listing"]) if "listing" in opts else None, root=root)
        for p in problems:
            print(f"manifest verify: {p}", file=sys.stderr)
        if not problems:
            print("manifest verify: the plan, the checkout and the selection are the manifest's")
        return 1 if problems else 0
    print(__doc__, file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
