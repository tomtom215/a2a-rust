#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""The hosted runner allowance of an incremental mutation run, and the
authorization that binds it to one plan (X4-14, X4-35; owner decision
2026-12-03: a pilot of at most 4 concurrent jobs and 16 runner-hours per
dispatch).

Limiting concurrency alone does not limit what a run consumes: a plan of 40
server shards at 4 at a time still spends 40 shard timeouts. And a pull
request's `mutation-test` label stays on it, so it ran the shards again for
every later head, at whatever size the new diff needed. Now:

    allowance.py quote --plan DIR --manifest-sha256 HEX [--authorize TOKEN]

reads the sealed plan (scripts/mutants/manifest.py: manifest.json, whose
SHA-256 must be HEX, and matrix.json) and prints, for GITHUB_OUTPUT:

  shards=N               the shard jobs the plan needs
  ceiling_minutes=M      N x the shard job's timeout-minutes: what the run may
                         consume at most, whatever the shards' real durations
  within=true|false      M <= the allowance and the job's max-parallel <= the
                         concurrency allowed
  token=HEX              SHA-256 of the plan's manifest digest, head, base, the
                         exact shard set and the allowance terms
  authorized=true|false  within, and TOKEN is this plan's token

The terms are read from this file's constants, which the self-test checks
against .github/workflows/mutants.yml (the shard job's timeout-minutes and
max-parallel): a budget restated in two places once drifted (R-014). The
token is shown on every planned run; only a dispatch that names it runs the
shards, so it authorizes this head, base and plan and nothing later: a push,
a moved base or another selection gives another token. Shard timeouts are
not shortened to fit: a plan over the allowance is not run, and says what it
would need (unfinished work stays INCOMPLETE).

    allowance.py --self-test
"""

from __future__ import annotations

import hashlib
import json
import re
import sys
import tempfile
from pathlib import Path

# The pilot's terms (owner decision 2026-12-03). SHARD_MINUTES is the shard
# job's timeout, not a measured duration: the ceiling is what a run may cost.
ALLOWANCE_MINUTES = 16 * 60
MAX_PARALLEL = 4
SHARD_MINUTES = 180
WORKFLOW = Path(__file__).resolve().parents[2] / ".github" / "workflows" / "mutants.yml"


def sha256(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def quote(plan: Path, manifest_sha256: str, authorize: str = "") -> dict:
    manifest_path = plan / "manifest.json"
    if sha256(manifest_path) != manifest_sha256:
        raise ValueError(f"{manifest_path} is not the sealed manifest {manifest_sha256}")
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    include = json.loads((plan / "matrix.json").read_text(encoding="utf-8"))["include"]
    shards = sorted((i["crate"], int(i["shard"]), int(i["of"])) for i in include)
    # The matrix must be the manifest's selection, shard for shard.
    planned = sorted((c, int(k), s["of"]) for c, s in manifest["selection"].items() for k in s["shards"]
                     if s["of"])
    if shards != planned:
        raise ValueError(f"matrix.json's {len(shards)} shard(s) are not the manifest's {len(planned)}")
    ceiling = len(shards) * SHARD_MINUTES
    terms = {"manifest_sha256": manifest_sha256, "head": manifest["head"], "base": manifest["base"],
             "shards": [list(s) for s in shards], "shard_minutes": SHARD_MINUTES, "max_parallel": MAX_PARALLEL,
             "allowance_minutes": ALLOWANCE_MINUTES}
    token = hashlib.sha256(json.dumps(terms, sort_keys=True, separators=(",", ":")).encode()).hexdigest()
    within = ceiling <= ALLOWANCE_MINUTES
    return {"shards": len(shards), "ceiling_minutes": ceiling, "within": within, "token": token,
            "authorized": within and bool(shards) and authorize == token, "head": manifest["head"],
            "base": manifest["base"]}


def workflow_terms(workflow: Path) -> tuple[int | None, int | None]:
    """The shard job's timeout-minutes and max-parallel in the workflow."""
    text = workflow.read_text(encoding="utf-8")
    start = text.index("\n  mutants-incremental-shard:")
    end = text.index("\n  mutants-incremental:", start)
    job = text[start:end]
    timeout = re.search(r"^    timeout-minutes: (\d+)", job, re.M)
    parallel = re.search(r"^      max-parallel: (\d+)", job, re.M)
    return (int(timeout.group(1)) if timeout else None, int(parallel.group(1)) if parallel else None)


def self_test() -> int:
    failures = []

    def plan(root: Path, shards: dict[str, int], head: str = "h", base: str = "b") -> tuple[Path, str]:
        root.mkdir(parents=True)
        selection = {c: {"of": n, "shards": {str(k): [] for k in range(n)}} for c, n in shards.items()}
        (root / "manifest.json").write_text(json.dumps({"head": head, "base": base, "selection": selection}))
        (root / "matrix.json").write_text(json.dumps({"include": [
            {"crate": c, "shard": k, "of": n} for c, n in shards.items() for k in range(n)]}))
        return root, sha256(root / "manifest.json")

    with tempfile.TemporaryDirectory() as t:
        p, digest = plan(Path(t) / "a", {"server": 3, "client": 2})
        q = quote(p, digest)
        if (q["shards"], q["ceiling_minutes"], q["within"], q["authorized"]) != (5, 900, True, False):
            failures.append(f"an unauthorized plan within the allowance: {q}")
        if not quote(p, digest, q["token"])["authorized"]:
            failures.append("the plan's own token did not authorize it")
        # A later head, a moved base and another shard set: another token.
        for what, kw in (("head", {"head": "h2"}), ("base", {"base": "b2"})):
            p2, d2 = plan(Path(t) / what, {"server": 3, "client": 2}, **kw)
            if quote(p2, d2, q["token"])["authorized"]:
                failures.append(f"a token authorized another {what}")
        p3, d3 = plan(Path(t) / "more", {"server": 4, "client": 1})
        if quote(p3, d3, q["token"])["authorized"]:
            failures.append("a token authorized another shard set")
        # Over the allowance: not run, even with its own token; not shortened.
        p4, d4 = plan(Path(t) / "big", {"server": 6})
        q4 = quote(p4, d4)
        if q4["within"] or quote(p4, d4, q4["token"])["authorized"] or q4["ceiling_minutes"] != 1080:
            failures.append(f"a plan over the allowance was authorized: {q4}")
        # A manifest that is not the sealed one, and a matrix that is not its.
        try:
            quote(p, "0" * 64)
            failures.append("an unsealed manifest was quoted")
        except ValueError:
            pass
        (p / "matrix.json").write_text(json.dumps({"include": [{"crate": "server", "shard": 0, "of": 3}]}))
        try:
            quote(p, digest)
            failures.append("a matrix other than the manifest's was quoted")
        except ValueError:
            pass
        p5, d5 = plan(Path(t) / "empty", {})
        if quote(p5, d5, quote(p5, d5)["token"])["authorized"]:
            failures.append("an empty plan was authorized to run shards")
    timeout, parallel = workflow_terms(WORKFLOW)
    if (timeout, parallel) != (SHARD_MINUTES, MAX_PARALLEL):
        failures.append(f"mutants.yml's shard job has timeout-minutes {timeout} and max-parallel {parallel}; "
                        f"this file's terms are {SHARD_MINUTES} and {MAX_PARALLEL}")
    for f in failures:
        print(f"allowance self-test FAIL: {f}")
    total = 10
    print(f"allowance self-test: {total - len(failures)} of {total} passed")
    return 1 if failures else 0


def main(argv: list[str]) -> int:
    if argv == ["--self-test"]:
        return self_test()
    opts, it = {}, iter(argv[1:])
    for a in it:
        if not a.startswith("--"):
            break
        opts[a[2:]] = next(it, "")
    if argv[:1] == ["quote"] and {"plan", "manifest-sha256"} <= opts.keys():
        try:
            q = quote(Path(opts["plan"]), opts["manifest-sha256"], opts.get("authorize", ""))
        except (OSError, ValueError, KeyError) as e:
            print(f"allowance: refused: {e}", file=sys.stderr)
            return 1
        for k in ("shards", "ceiling_minutes", "within", "token", "authorized"):
            v = q[k]
            print(f"{k}={str(v).lower() if isinstance(v, bool) else v}")
        return 0
    print(__doc__, file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
