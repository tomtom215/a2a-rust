#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""When the mutation jobs run: the `if:` of every job in mutants.yml, evaluated
for each kind of event the workflow takes.

Incremental mutation testing is opt-in (the maintainer's decision of
2026-12-05): a pull request without the `mutation-test` label skips the plan,
the shards and the aggregator; with the label the plan and the aggregator run
(and fail closed on anything not graded); a dispatch naming a pull request's
head runs them; the full sweep runs on the schedule and on a dispatch naming no
head. A job whose `if:` has no status function runs only when every job it
needs succeeded, as GitHub Actions evaluates it.

    test_policy.py [--workflow PATH]

Exit 0 when every case holds, 1 otherwise. Needs PyYAML.
"""
from __future__ import annotations

import re
import sys
from pathlib import Path

import yaml

WORKFLOW = Path(__file__).resolve().parents[2] / ".github" / "workflows" / "mutants.yml"
TOKEN = re.compile(r"\s*(?:(?P<s>'[^']*')|(?P<op>&&|\|\||==|!=|!|\(|\)|,)|(?P<id>[A-Za-z_][\w.*-]*))")


def tokens(text: str) -> list[tuple[str, str]]:
    out, i, text = [], 0, text.strip()
    while i < len(text):
        m = TOKEN.match(text, i)
        if not m or m.end() == i:
            raise ValueError(f"cannot read {text[i:]!r}")
        kind = m.lastgroup
        out.append((kind, m.group(kind)))
        i = m.end()
    return out


def evaluate(text: str, ctx: dict, status: dict) -> bool:
    """A GitHub Actions expression over `ctx`. `status` answers always() and
    success(). Unknown names are '' (GitHub's null), never an error."""
    toks, pos = tokens(text), 0

    def peek() -> str:
        return toks[pos][1] if pos < len(toks) else ""

    def take() -> tuple[str, str]:
        nonlocal pos
        pos += 1
        return toks[pos - 1]

    def primary():
        kind, val = take()
        if val == "(":
            v = disjunction()
            assert take()[1] == ")"
            return v
        if val == "!":
            return not truthy(primary())
        if kind == "s":
            return val[1:-1]
        if peek() == "(":
            take()
            args = []
            while peek() != ")":
                args.append(disjunction())
                if peek() == ",":
                    take()
            take()
            if val in status:
                return status[val]
            if val == "contains":
                return args[1] in args[0] if isinstance(args[0], list) else str(args[1]) in str(args[0])
            raise ValueError(f"function {val}() is not modelled")
        if val in ("true", "false"):
            return val == "true"
        return ctx.get(val, "")

    def comparison():
        v = primary()
        while peek() in ("==", "!="):
            op, rhs = take()[1], primary()
            v = (v == rhs) if op == "==" else (v != rhs)
        return v

    def conjunction():
        v = comparison()
        while peek() == "&&":
            take()
            rhs = comparison()
            v = v if not truthy(v) else rhs
        return v

    def disjunction():
        v = conjunction()
        while peek() == "||":
            take()
            rhs = conjunction()
            v = v if truthy(v) else rhs
        return v

    result = disjunction()
    if pos != len(toks):
        raise ValueError(f"trailing {toks[pos:]}")
    return truthy(result)


def truthy(v) -> bool:
    return bool(v) and v != "false"


def runs(jobs: dict, ctx: dict) -> dict[str, bool]:
    """Which jobs run, in dependency order, for one event."""
    ran: dict[str, bool] = {}
    pending = list(jobs)
    while pending:
        for name in pending:
            needs = jobs[name].get("needs") or []
            needs = [needs] if isinstance(needs, str) else needs
            if all(n in ran for n in needs):
                break
        else:
            raise ValueError(f"cyclic needs among {pending}")
        pending.remove(name)
        cond = str(jobs[name].get("if", "true"))
        # A needed job's success stands for its having run; these cases run no
        # step, so a job that ran is taken to have succeeded.
        ok = all(ran[n] for n in needs)
        if not re.search(r"\b(always|success|failure|cancelled)\(", cond):
            cond = f"success() && ({cond})"
        ran[name] = evaluate(cond, ctx, {"always": True, "success": ok, "failure": False, "cancelled": False})
    return ran


def event(name: str, labels: tuple[str, ...] = (), pr_head: str = "", authorized: bool = False) -> dict:
    return {
        "github.event_name": name,
        "github.event.pull_request.labels.*.name": list(labels),
        "inputs.pr_head": pr_head,
        "needs.mutants-incremental-plan.outputs.total": "3",
        "needs.mutants-incremental-plan.outputs.authorized": "true" if authorized else "false",
    }


INCREMENTAL = ("mutants-incremental-plan", "mutants-incremental-shard", "mutants-incremental")
SWEEP = ("mutants-crate", "mutants-summary")
# (what, the event, the jobs that must run; every other job must be skipped)
CASES = [
    ("a pull request without the label", event("pull_request"), ()),
    ("a pull request with another label only", event("pull_request", ("documentation",)), ()),
    ("a pull request with the label", event("pull_request", ("mutation-test",)),
     ("mutants-incremental-plan", "mutants-incremental")),
    ("a dispatch naming a head, unauthorized", event("workflow_dispatch", pr_head="a" * 40),
     ("mutants-incremental-plan", "mutants-incremental")),
    ("a dispatch naming a head, authorized", event("workflow_dispatch", pr_head="a" * 40, authorized=True),
     INCREMENTAL),
    ("the weekly schedule", event("schedule"), SWEEP),
    ("a dispatch naming no head", event("workflow_dispatch"), SWEEP),
]


def main(argv: list[str]) -> int:
    path = Path(argv[argv.index("--workflow") + 1]) if "--workflow" in argv else WORKFLOW
    jobs = yaml.safe_load(path.read_text())["jobs"]
    failures = []
    for what, ctx, want in CASES:
        got = runs(jobs, ctx)
        wrong = {j: got[j] for j in got if got[j] != (j in want)}
        if wrong:
            failures.append(f"{what}: wanted {sorted(want) or 'none'} to run; got " +
                            ", ".join(f"{j} {'runs' if r else 'skipped'}" for j, r in sorted(wrong.items())))
    for f in failures:
        print(f"test_policy: {f}")
    print(f"test_policy: {len(CASES) - len(failures)} of {len(CASES)} case(s) hold against {path.name}")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
