#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""The incremental mutation gate's scope and plan binding, run from the
workflow itself (R-035).

Each case builds a throwaway git repository (a base commit, a pull request's
head), puts a fake `cargo` on PATH that answers `cargo mutants --in-diff F
--list --json` the way cargo-mutants 27.1.0 does for these fixtures (one
mutant per product file the diff's added lines, or the lines either side of a
removal, reach; refusing a diff whose text is not the checkout's), and runs
the real `run:` bodies of `.github/workflows/mutants.yml`:

  plan       the plan job's listing step, for a production addition, a
             deletion-only change, a test-only change, a fixture change, a
             dependency change and a [features] change in a mutated crate
             (each must plan mutants), a docs-only change (must plan none and
             pass), and a workspace nextest configuration change (must fail
             closed naming it, also with the retired label on)
  scope      that configuration change again: the plan passes with the scope
             digest its failed run printed, and fails closed with that digest
             after another commit on the head, after the base moves, with a
             wrong digest, and when given the retired --justified (X4-35)
  shards     after the plan, the base branch moves and the pull request's
             merge ref is recomputed: the shard job's steps, checked out as
             the workflow checks them out, must run the plan's selection of
             the plan's head; a checkout of another commit (a head mismatch)
             and a tampered plan file must each fail closed

and checks scripts/mutants/impact.py's finer rules on the same kind of
repository (an inline test module, a deleted file, a rename, an integration
test through a re-export, a lockfile, an unnamed fixture, a gate file), and
that a whole-file selection is the text `git diff --no-index` prints.

    test_scope.py [--root DIR]

DIR (default: this checkout) is the tree whose workflow and scripts are run:
pointed at an earlier commit's export, the cases show what that commit did.
Exit 0 every case holds, 1 otherwise. Needs git and PyYAML; runs no cargo.
"""

from __future__ import annotations

import importlib.util
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

import yaml

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import impact  # noqa: E402  (this checkout's: the fake cargo's diff reading)

CRATE = "a2a-protocol-server"
C = f"crates/{CRATE}"
BASE_FILES = {
    f"{C}/Cargo.toml": '[package]\nname = "a2a-protocol-server"\nversion = "0.1.0"\n\n[features]\n'
                       'default = []\nsigning = []\n\n[dependencies]\nserde = "1"\n',
    f"{C}/src/lib.rs": "pub mod push;\npub mod seal;\npub use push::Lane;\n",
    f"{C}/src/push.rs": "mod lanes;\npub use lanes::Lane;\n",
    f"{C}/src/push/lanes.rs": "pub struct Lane;\n\npub fn width(n: u32) -> u32 {\n    if n > 4 {\n        return 4;\n"
                              "    }\n    n\n}\n\n#[cfg(test)]\n#[path = \"lanes_tests.rs\"]\nmod tests;\n",
    f"{C}/src/push/lanes_tests.rs": "use super::*;\n\n#[test]\nfn caps() {\n    assert_eq!(width(9), 4);\n}\n",
    f"{C}/src/seal.rs": "#[cfg(feature = \"signing\")]\npub fn sign() -> bool {\n    serde::de::IgnoredAny;\n"
                        "    true\n}\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn t() {\n        let x = 1;\n"
                        "        assert_eq!(x, 1);\n    }\n}\n",
    f"{C}/tests/sealed.rs": "use a2a_protocol_server::seal;\n\n#[test]\nfn fixture() {\n"
                            "    let _ = include_str!(\"fixtures/sealed.json\");\n}\n",
    f"{C}/tests/fixtures/sealed.json": '{"v": 1}\n',
    ".config/nextest.toml": "[profile.mutation]\nslow-timeout = \"60s\"\n",
    "docs/guide.md": "# Guide\n",
    "Cargo.lock": '[[package]]\nname = "serde"\nversion = "1.0.1"\n\n[[package]]\nname = "zeroize"\nversion = "1.0.0"\n',
}

FAKE_CARGO = r'''#!/usr/bin/env python3
import json, sys
sys.path.insert(0, sys.argv[0].rsplit("/", 1)[0])
import impact
args = sys.argv[1:]
assert args[0] == "mutants", args
opt = lambda k: args[args.index(k) + 1] if k in args else None
diff, pkg, shard = opt("--in-diff"), opt("-p"), opt("--shard")
assert "--list" in args and "--json" in args and diff and pkg, args
out = []
for c in impact.parse_diff(open(diff).read()):
    if not c.path.startswith(f"crates/{pkg}/") or not impact.is_product(c.path):
        continue
    src = open(c.path).read().split("\n")
    lines = []
    for h in c.hunks:
        n, prev_removed = h.new_start, False
        for line in h.lines:
            if line[:1] in " +":
                if src[n - 1] != line[1:]:
                    print(f"Diff content doesn't match source file: {c.path} line {n}", file=sys.stderr)
                    sys.exit(1)
                if line[0] == "+" or prev_removed:
                    lines.append(n)
                prev_removed = False
                n += 1
            else:
                prev_removed = True
                lines.append(max(n - 1, 1))
    if lines:
        out.append({"package": pkg, "file": c.path, "function": {"function_name": "f"}, "genre": "FnValue",
                    "replacement": "()", "name": f"{c.path}:{min(lines)}:1: replace f with ()",
                    "span": {"start": {"line": min(lines), "column": 1}, "end": {"line": min(lines), "column": 9}}})
if shard:
    k, n = map(int, shard.split("/"))
    out = out[k::n]
if out:
    print(json.dumps(out))
'''


def git(repo: Path, *args: str) -> str:
    return subprocess.run(["git", "-C", str(repo), *args], check=True, capture_output=True, text=True).stdout.strip()


def commit(repo: Path, files: dict[str, str | None], msg: str) -> str:
    for path, text in files.items():
        f = repo / path
        if text is None:
            f.unlink()
        else:
            f.parent.mkdir(parents=True, exist_ok=True)
            f.write_text(text)
    git(repo, "add", "-A")
    git(repo, "commit", "-q", "--allow-empty", "-m", msg)
    return git(repo, "rev-parse", "HEAD")


class Repo:
    """A pull request: main at `base`, the branch `pr` at `head`."""

    def __init__(self, tmp: Path, root: Path, change: dict[str, str | None]):
        self.path = tmp / "repo"
        self.path.mkdir(parents=True)
        git(self.path, "init", "-q", "-b", "main")
        git(self.path, "config", "user.email", "t@example.com")
        git(self.path, "config", "user.name", "T")
        (self.path / ".gitignore").write_text("/scripts/mutants/\n/bin/\n/plan/\n/shard-listing.json\n/pr-src.diff\n")
        self.base = commit(self.path, BASE_FILES, "base")
        git(self.path, "update-ref", "refs/remotes/origin/main", self.base)
        git(self.path, "checkout", "-q", "-b", "pr")
        self.head = commit(self.path, change, "change")
        shutil.copytree(root / "scripts" / "mutants", self.path / "scripts" / "mutants",
                        ignore=shutil.ignore_patterns("__pycache__", "push-outbox-*"))
        (self.path / "bin").mkdir()
        (self.path / "bin" / "cargo").write_text(FAKE_CARGO)
        (self.path / "bin" / "cargo").chmod(0o755)
        shutil.copy(HERE / "impact.py", self.path / "bin" / "impact.py")

    def merge_ref(self) -> str:
        """refs/pull/N/merge as GitHub computes it now: the head merged into main."""
        git(self.path, "checkout", "-q", "--detach", "main")
        git(self.path, "merge", "-q", "--no-ff", "-m", "merge", self.head)
        ref = git(self.path, "rev-parse", "HEAD")
        git(self.path, "checkout", "-q", "pr")
        return ref

    def move_base(self) -> None:
        git(self.path, "checkout", "-q", "main")
        self.base = commit(self.path, {f"{C}/src/push/lanes.rs":
                                       "// moved\n" + BASE_FILES[f"{C}/src/push/lanes.rs"]}, "base moves")
        git(self.path, "update-ref", "refs/remotes/origin/main", self.base)
        git(self.path, "checkout", "-q", "pr")


def steps(root: Path, job: str) -> list[dict]:
    doc = yaml.safe_load((root / ".github/workflows/mutants.yml").read_text())
    return doc["jobs"][job]["steps"]


def step(root: Path, job: str, name: str) -> dict | None:
    return next((s for s in steps(root, job) if s.get("name") == name), None)


def run_step(raw: dict, ctx: dict[str, str], cwd: Path) -> tuple[int, str, dict[str, str]]:
    missing = []

    def sub(text: str) -> str:
        def repl(m: re.Match) -> str:
            if m.group(1) not in ctx:
                missing.append(m.group(1))
            return ctx.get(m.group(1), "")
        return re.sub(r"\$\{\{\s*(.+?)\s*\}\}", repl, text)

    body = sub(raw["run"])
    env = dict(os.environ, PATH=f"{cwd / 'bin'}:{os.environ['PATH']}",
               **{k: sub(str(v)) for k, v in (raw.get("env") or {}).items()})
    if missing:
        return 2, f"unresolved expressions: {sorted(set(missing))}", {}
    with tempfile.TemporaryDirectory() as t:
        out, summary, script = Path(t) / "out", Path(t) / "summary", Path(t) / "step.sh"
        out.touch()
        script.write_text(body)
        env.update(GITHUB_OUTPUT=str(out), GITHUB_STEP_SUMMARY=str(summary))
        p = subprocess.run(["bash", "-e", str(script)], cwd=cwd, env=env, capture_output=True, text=True)
        outputs = dict(line.split("=", 1) for line in out.read_text().splitlines() if "=" in line)
        return p.returncode, p.stdout + p.stderr, outputs


def context(repo: Repo, labels: tuple[str, ...] = ("mutation-test",), scope: str = "") -> dict[str, str]:
    has = lambda label: "true" if label in labels else "false"  # noqa: E731
    return {"inputs.scope_authorize": scope, "github.base_ref": "main", "github.event.pull_request.base.sha": repo.base,
            "github.event.pull_request.head.sha": repo.head,
            # A pull request event: its own head and base, no dispatch input.
            "github.event.pull_request.base.sha || inputs.pr_base": repo.base,
            "github.event.pull_request.head.sha || inputs.pr_head": repo.head, "inputs.authorize": "",
            "github.event.pull_request.head.sha || github.sha": repo.head,
            "inputs.shards": "",
            "contains(github.event.pull_request.labels.*.name, 'mutation-test')": has("mutation-test")}


def plan(root: Path, repo: Repo, labels: tuple[str, ...] = ("mutation-test",), scope: str = "") -> tuple[int, str, dict]:
    raw = step(root, "mutants-incremental-plan", "List the mutants the diff selects, and plan the shards")
    shutil.rmtree(repo.path / "plan", ignore_errors=True)
    return run_step(raw, context(repo, labels, scope), repo.path)


def lanes(text: str) -> dict[str, str]:
    return {f"{C}/src/push/lanes.rs": text}


ADD = lanes(BASE_FILES[f"{C}/src/push/lanes.rs"].replace("    n\n}", "    n + 0\n}"))
PLAN_CASES = [
    # (what, the pull request's change, labels, wants: "mutants" | "none" | "fails closed")
    ("a production addition", ADD, (), "mutants"),
    ("a deletion-only change", lanes(BASE_FILES[f"{C}/src/push/lanes.rs"].replace(
        "    if n > 4 {\n        return 4;\n    }\n", "")), (), "mutants"),
    ("a test-only change (an assertion removed)", {f"{C}/src/push/lanes_tests.rs":
                                                   BASE_FILES[f"{C}/src/push/lanes_tests.rs"].replace(
                                                       "    assert_eq!(width(9), 4);\n", "")}, (), "mutants"),
    ("a fixture change", {f"{C}/tests/fixtures/sealed.json": '{"v": 2}\n'}, (), "mutants"),
    ("a dependency change in a mutated crate", {f"{C}/Cargo.toml": BASE_FILES[f"{C}/Cargo.toml"].replace(
        'serde = "1"', 'serde = "1.0.2"')}, (), "mutants"),
    ("a [features] change", {f"{C}/Cargo.toml": BASE_FILES[f"{C}/Cargo.toml"].replace(
        "signing = []", 'signing = ["dep:serde"]')}, (), "mutants"),
    ("a docs-only change", {"docs/guide.md": "# Guide\n\nMore.\n"}, (), "none"),
    ("a configuration change no mutant maps", {".config/nextest.toml": "[profile.mutation]\n"}, (), "fails closed"),
    # The retired label authorizes nothing: it outlives the head it was added for.
    ("the same, with the retired label", {".config/nextest.toml": "[profile.mutation]\n"},
     ("mutation-scope-reviewed",), "fails closed"),
]


def check_plan(root: Path, tmp: Path, failures: list[str]) -> None:
    for k, (what, change, labels, want) in enumerate(PLAN_CASES):
        d = tmp / f"plan{k}"
        d.mkdir()
        repo = Repo(d, root, change)
        code, out, outputs = plan(root, repo, ("mutation-test",) + labels)
        total = int(outputs.get("total", "-1"))
        got = "fails closed" if code != 0 else "mutants" if total > 0 else "none"
        if code == 2 and "unresolved" in out:
            got = out
        if got != want:
            failures.append(f"plan, {what}: wanted {want}, got {got} (exit {code}, total {total})\n{out[-800:]}")
        elif want == "fails closed" and ".config/nextest.toml" not in out:
            failures.append(f"plan, {what}: failed without naming what was not examined:\n{out[-800:]}")


def check_scope(root: Path, tmp: Path, failures: list[str]) -> None:
    """A scope exception is the plan's own digest, for its head, base, diff
    and plan only (X4-35)."""
    unmapped = {".config/nextest.toml": "[profile.mutation]\n"}
    repo = Repo(tmp / "scope", root, unmapped)
    code, out, _ = plan(root, repo)
    digest = next((line.split("=", 1)[1] for line in out.splitlines() if line.startswith("scope_digest=")), "")
    if code == 0 or len(digest) != 64:
        failures.append(f"scope: an unmapped change did not fail closed printing its digest (exit {code}):\n{out[-600:]}")
        return

    def attempt(what: str, given: str, want_pass: bool) -> None:
        code, out, outputs = plan(root, repo, scope=given)
        if (code == 0) != want_pass:
            failures.append(f"scope, {what}: wanted {'pass' if want_pass else 'fails closed'}, got exit {code}"
                            f"\n{out[-600:]}")
        elif want_pass:
            impact_json = json.loads((repo.path / "plan" / "impact.json").read_text())
            manifest = json.loads((repo.path / "plan" / "manifest.json").read_text())
            if impact_json.get("justification") != {"scope_digest": given} or \
                    manifest.get("justification") != {"scope_digest": given}:
                failures.append(f"scope, {what}: the plan does not record the digest that authorized it: "
                                f"{impact_json.get('justification')} / {manifest.get('justification')}")
            elif outputs.get("total") != "0":
                failures.append(f"scope, {what}: wanted no mutants, got total {outputs.get('total')}")
        elif ".config/nextest.toml" not in out:
            failures.append(f"scope, {what}: failed without naming what was not examined:\n{out[-600:]}")

    attempt("the plan's own digest", digest, True)
    attempt("a wrong digest", "0" * 64, False)
    attempt("the digest with the label on", "", False)
    repo.head = commit(repo.path, {"docs/guide.md": "# Guide\n\nLater.\n"}, "a later push")
    attempt("the digest after another commit on the head", digest, False)
    repo.move_base()
    attempt("the digest after the base moves", digest, False)
    shutil.rmtree(repo.path / "plan", ignore_errors=True)
    r = subprocess.run([sys.executable, "scripts/mutants/manifest.py", "impact", "--base-sha", repo.base,
                        "--out", "plan", "--justified", "true"], cwd=repo.path, capture_output=True, text=True)
    if r.returncode != 2 or "retired" not in r.stderr:
        failures.append(f"scope, the retired --justified: wanted refused (exit 2), got {r.returncode}: {r.stderr[-300:]}")


def checkout_step(root: Path, job: str) -> dict:
    """The job's first `actions/checkout` step (a guard may come before it)."""
    return next(s for s in steps(root, job) if str(s.get("uses", "")).startswith("actions/checkout@"))


def check_shards(root: Path, tmp: Path, failures: list[str]) -> None:
    repo = Repo(tmp / "shards", root, ADD)
    ctx = context(repo)
    git(repo.path, "checkout", "-q", "--detach", repo.merge_ref())  # what the plan job's default checkout is
    plan_raw = step(root, "mutants-incremental-plan", "List the mutants the diff selects, and plan the shards")
    checkout = (checkout_step(root, "mutants-incremental-plan").get("with") or {}).get("ref")
    if checkout:
        git(repo.path, "checkout", "-q", "--detach", ctx[checkout.strip("${} ")])
    code, out, outputs = run_step(plan_raw, ctx, repo.path)
    if code != 0 or outputs.get("total", "0") == "0":
        failures.append(f"shards: the plan did not plan mutants (exit {code}):\n{out[-800:]}")
        return
    planned_head = git(repo.path, "rev-parse", "HEAD")
    check_allowance(root, repo, ctx, outputs, failures)
    planned = {p.name: p.read_text() for p in sorted((repo.path / "plan").rglob("*.diff"))}
    shutil.copytree(repo.path / "plan", tmp / "sealed-plan")
    repo.move_base()
    moved_merge = repo.merge_ref()
    ctx.update({f"needs.mutants-incremental-plan.outputs.{k}": v for k, v in outputs.items()})
    ctx.update({"matrix.crate": CRATE, "matrix.shard": "0", "matrix.of": "1",
                "github.base_ref": "main", "github.event.pull_request.base.sha": repo.base})
    shard_ref = (checkout_step(root, "mutants-incremental-shard").get("with") or {}).get("ref")
    # A pull request event: the shard checks out the plan's head.
    ctx["github.event_name == 'workflow_dispatch' && github.sha || needs.mutants-incremental-plan.outputs.head"] = \
        ctx["needs.mutants-incremental-plan.outputs.head"]

    def shard_steps(at: str) -> tuple[int, str, str]:
        """Run the shard's steps before cargo-mutants builds anything, at
        checkout `at`; return the status, the output and the selection the
        mutation step would read."""
        git(repo.path, "checkout", "-q", "--detach", at)
        shutil.rmtree(repo.path / "plan", ignore_errors=True)
        shutil.copytree(tmp / "sealed-plan", repo.path / "plan")  # "Download the plan"
        log = ""
        for raw in steps(root, "mutants-incremental-shard"):
            if raw.get("name") == "Run incremental mutation testing":
                break
            if "run" not in raw or raw.get("name") in ("Free runner disk space", "Install cargo-mutants and nextest"):
                continue
            code, out, _ = run_step(raw, ctx, repo.path)
            log += out
            if code != 0:
                return code, log, ""
        sel = repo.path / "pr-src.diff"
        if not sel.is_file():
            args = subprocess.run(["python3", "scripts/mutants/manifest.py", "args", "--plan", "plan", "--crate", CRATE],
                                  cwd=repo.path, capture_output=True, text=True).stdout.split("\n")
            sel = repo.path / args[1] if len(args) > 1 else sel
        return 0, log, sel.read_text() if sel.is_file() else ""

    at = ctx[shard_ref.strip("${} ")] if shard_ref else moved_merge
    code, log, selection = shard_steps(at)
    head_now = git(repo.path, "rev-parse", "HEAD")
    if code != 0 or head_now != planned_head or selection not in planned.values():
        failures.append("shards, the base moved: the shard does not run the plan's selection of the plan's head "
                        f"(exit {code}, checkout {head_now[:8]}, planned {planned_head[:8]}, selection planned: "
                        f"{selection in planned.values()})\n{log[-800:]}")
    code, log, _ = shard_steps(moved_merge)
    if code == 0 or "the manifest's head" not in log:
        failures.append(f"shards, a head mismatch: a checkout of another commit did not fail closed (exit {code})")
    (tmp / "sealed-plan" / "selection").mkdir(exist_ok=True)
    (tmp / "sealed-plan" / "selection" / f"{CRATE}.diff").write_text("tampered\n")
    code, log, _ = shard_steps(planned_head)
    if code == 0 or "SHA-256" not in log:
        failures.append(f"shards, a tampered plan: a changed selection file did not fail closed (exit {code})")


def check_allowance(root: Path, repo: Repo, ctx: dict[str, str], plan_out: dict[str, str],
                    failures: list[str]) -> None:
    """The plan job's allowance step, as written: a planned run with no token
    (a pull request event, the label on) authorizes nothing; the token it
    prints authorizes this plan; another token does not."""
    raw = step(root, "mutants-incremental-plan", "Quote the plan against the hosted allowance")
    ctx = dict(ctx, **{f"steps.plan.outputs.{k}": v for k, v in plan_out.items()})
    code, out, got = run_step(raw, ctx, repo.path)
    if code != 0 or got.get("authorized") != "false" or not got.get("token"):
        failures.append(f"allowance, the label alone: wanted not authorized, got {got} (exit {code})\n{out[-400:]}")
        return
    for token, want in ((got["token"], "true"), ("0" * 64, "false")):
        code, out, again = run_step(raw, dict(ctx, **{"inputs.authorize": token}), repo.path)
        if code != 0 or again.get("authorized") != want:
            failures.append(f"allowance, token {token[:8]}: wanted authorized={want}, got {again} (exit {code})")
    # Each part the step prints is authorized by its own token, as a subset.
    parts = json.loads(got.get("parts") or "[]")
    if got.get("shards", "0") != "0" and not parts:
        failures.append(f"allowance: a plan of {got.get('shards')} shard(s) printed no parts")
    for part in parts:
        code, out, again = run_step(raw, dict(ctx, **{"inputs.authorize": part["token"],
                                                      "inputs.shards": part["subset"]}), repo.path)
        if code != 0 or again.get("authorized") != "true":
            failures.append(f"allowance, part {part['subset']}: not authorized by its token, got {again} (exit {code})")
    (repo.path / "plan" / "allowance.txt").unlink(missing_ok=True)


def decisions(root: Path, tmp: Path, change: dict[str, str | None], name: str) -> list[dict]:
    repo = Repo(tmp / name, root, change)
    out = tmp / name / "out"
    subprocess.run(["python3", "scripts/mutants/manifest.py", "impact", "--base-sha", repo.base, "--out", str(out)],
                   cwd=repo.path, capture_output=True, text=True)
    f = out / "impact.json"
    return json.loads(f.read_text())["decisions"] if f.is_file() else []


def check_rules(root: Path, tmp: Path, failures: list[str]) -> None:
    seal = BASE_FILES[f"{C}/src/seal.rs"]
    cases = [
        ("an inline test module's assertion", {f"{C}/src/seal.rs": seal.replace("let x = 1;", "let x = 2;")},
         f"{C}/src/seal.rs", "whole_file", [f"{C}/src/seal.rs"]),
        ("a deleted product file", {f"{C}/src/push/lanes.rs": None, f"{C}/src/push/lanes_tests.rs": None},
         f"{C}/src/push/lanes.rs", "whole_file", [f"{C}/src/push.rs"]),
        ("a rename with no content change", {f"{C}/src/seal.rs": None, f"{C}/src/sealing.rs": seal},
         f"{C}/src/sealing.rs", "none", []),
        ("an integration test through a re-export", {f"{C}/tests/lane.rs":
                                                     "use a2a_protocol_server::Lane;\n#[test]\nfn t() {}\n"},
         f"{C}/tests/lane.rs", "whole_file", [f"{C}/src/push.rs"]),
        ("a consolidated tests/<suite>/main.rs harness mod addition",
         {f"{C}/tests/suite/main.rs": "mod a;\n", f"{C}/tests/suite/a.rs": "use a2a_protocol_server::seal;\n"},
         f"{C}/tests/suite/main.rs", "whole_file", [f"{C}/src/seal.rs"]),
        ("a submodule under tests/<suite>/main.rs using super::*",
         {f"{C}/tests/suite/main.rs": "mod helper;\nuse a2a_protocol_server::seal;\n",
          f"{C}/tests/suite/helper.rs": "pub fn h() {}\n"},
         f"{C}/tests/suite/helper.rs", "whole_file", [f"{C}/src/seal.rs"]),
        ("a shared tests/support helper included via #[path]",
         {f"{C}/tests/suite/main.rs": '#[path = "../support/h.rs"]\nmod h;\nmod a;\n',
          f"{C}/tests/suite/a.rs": "use a2a_protocol_server::seal;\n", f"{C}/tests/support/h.rs": "pub fn f() {}\n"},
         f"{C}/tests/support/h.rs", "whole_file", [f"{C}/src/seal.rs"]),
        ("an unwired integration test file still fails closed",
         {f"{C}/tests/orphan/unused.rs": "pub fn f() {}\n"}, f"{C}/tests/orphan/unused.rs", "unexamined", []),
        ("a lockfile bump of a dependency the source names", {"Cargo.lock": BASE_FILES["Cargo.lock"].replace(
            '"1.0.1"', '"1.0.2"')}, "Cargo.lock serde", "whole_file", [f"{C}/src/seal.rs"]),
        ("a lockfile bump of a dependency nothing names", {"Cargo.lock": BASE_FILES["Cargo.lock"].replace(
            '"1.0.0"', '"1.0.9"')}, "Cargo.lock zeroize", "unexamined", []),
        ("a fixture nothing names", {f"{C}/tests/fixtures/orphan.bin": "x\n"},
         f"{C}/tests/fixtures/orphan.bin", "unexamined", []),
        ("a gate file", {"scripts/check_mutation_scope.sh": "x\n"}, "scripts/check_mutation_scope.sh",
         "unexamined", []),
        ("a build script", {f"{C}/build.rs": "fn main() {}\n"}, f"{C}/build.rs", "unexamined", []),
        ("package metadata", {f"{C}/Cargo.toml": BASE_FILES[f"{C}/Cargo.toml"].replace("0.1.0", "0.2.0")},
         f"{C}/Cargo.toml [package] version", "none", []),
    ]
    for k, (what, change, path, action, files) in enumerate(cases):
        got = [d for d in decisions(root, tmp, change, f"rule{k}") if d["path"] == path]
        if len(got) != 1 or got[0]["action"] != action or sorted(got[0]["files"]) != files:
            failures.append(f"rule, {what}: wanted {path} {action} {files}, got {got}")
    with tempfile.TemporaryDirectory() as t:
        f = Path(t) / "x.rs"
        for text in ("a\nb\n", "a\nb", "one line\n"):
            f.write_text(text)
            p = subprocess.run(["git", "diff", "--no-index", "--no-color", "--", "/dev/null", str(f)],
                               capture_output=True, text=True).stdout
            want = re.sub(r"(?m)^index .*\n", "", p.replace(str(f).lstrip("/"), "x.rs"))
            src = root / "scripts" / "mutants" / "manifest.py"
            if src.is_file():
                spec = importlib.util.spec_from_file_location("manifest_under_test", src)
                module = importlib.util.module_from_spec(spec)
                spec.loader.exec_module(module)
                got = module.whole_file_patch("x.rs", text)
            else:
                got = f"no {src}"
            if got != want:
                failures.append(f"whole-file patch of {text!r}: {got!r}, git prints {want!r}")


def main(argv: list[str]) -> int:
    root = Path(argv[argv.index("--root") + 1]).resolve() if "--root" in argv else HERE.parent.parent
    failures: list[str] = []
    with tempfile.TemporaryDirectory() as tmp:
        for name, check in (("plan", check_plan), ("scope", check_scope), ("shards", check_shards), ("rules", check_rules)):
            before = len(failures)
            (Path(tmp) / name).mkdir()
            try:
                check(root, Path(tmp) / name, failures)
            except Exception as e:  # a missing step or script is a failure of the tree under test
                failures.append(f"{name}: {type(e).__name__}: {e}")
            print(f"test_scope: {name}: {'ok' if len(failures) == before else 'FAIL'}")
    for f in failures:
        print(f"test_scope FAIL: {f}")
    print(f"test_scope: {len(failures)} failure(s) against {root}")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
