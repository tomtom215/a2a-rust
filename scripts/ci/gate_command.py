#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""One gate of ci.yml, as a script to run on its own (FND-13 item 3).

`.github/workflows/ci-debug.yml` re-checks one failing gate on the platform
and toolchain it failed on, without the whole pipeline. So that it runs the
same command CI runs, and not a paraphrase, this reads the step from ci.yml:

    gate_command.py JOB STEP [--matrix KEY=VALUE]... --out DIR

writes DIR/run.sh (the job's own install steps that come before STEP, those
`scripts/lib/ci_gates.sh` SKIP_STEPS names, then STEP's `run:` body, each in
its working directory, and what each appends to `GITHUB_PATH` or `GITHUB_ENV`
applied before the next, as the runner applies it between steps) and DIR/env (ci.yml's and the job's `env:`, then the
step's, as KEY=VALUE lines). It refuses, naming why, a job or step ci.yml
does not have, a step that is not a `run:` step or not bash, a job with
`services:` (run the job itself), and any `${{ }}` other than `matrix.*`
given with --matrix and `runner.temp`. JOB and STEP are matched against the
file, never put in a shell, so only a command ci.yml holds can run.

    gate_command.py --self-test

Exit 0 written, 2 refused.
"""

from __future__ import annotations

import re
import shlex
import sys
import tempfile
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parents[2]
CI = ROOT / ".github" / "workflows" / "ci.yml"
EXPR = re.compile(r"\$\{\{\s*([^}]*?)\s*\}\}")


class Refused(Exception):
    pass


def skip_steps() -> re.Pattern[str]:
    text = (ROOT / "scripts" / "lib" / "ci_gates.sh").read_text(encoding="utf-8")
    m = re.search(r"^SKIP_STEPS='([^']*)'", text, re.M)
    if not m:
        raise Refused("scripts/lib/ci_gates.sh has no SKIP_STEPS")
    return re.compile(m.group(1))


def substitute(text: str, matrix: dict[str, str], where: str) -> str:
    def repl(m: re.Match[str]) -> str:
        expr = m.group(1)
        if expr.startswith("matrix.") and expr[len("matrix."):] in matrix:
            return matrix[expr[len("matrix."):]]
        if expr == "runner.temp":
            return "${RUNNER_TEMP}"
        raise Refused(f"{where}: cannot evaluate ${{{{ {expr} }}}} here")
    return EXPR.sub(repl, text)


def env_lines(scope: dict | None, matrix: dict[str, str], where: str) -> list[str]:
    out = []
    for k, v in (scope or {}).items():
        if not re.fullmatch(r"[A-Za-z_][A-Za-z0-9_]*", str(k)):
            raise Refused(f"{where}: env name {k!r}")
        value = substitute(str(v), matrix, f"{where} env {k}")
        if "\n" in value:
            raise Refused(f"{where}: env {k} spans lines")
        out.append(f"{k}={value}")
    return out


def script_for(step: dict, matrix: dict[str, str], where: str) -> str:
    if "run" not in step:
        raise Refused(f"{where} is not a `run:` step")
    if step.get("shell", "bash") != "bash":
        raise Refused(f"{where} runs under {step['shell']!r}, not bash")
    body = substitute(str(step["run"]), matrix, where)
    env = env_lines(step.get("env"), matrix, where)
    wd = step.get("working-directory")
    lines = [f"# {where}", ': >"$_gate_path"; : >"$_gate_env"', "("]
    lines += [f"  export {shlex.quote(e)}" for e in env]
    if wd:
        lines.append(f"  cd {shlex.quote(substitute(str(wd), matrix, where))}")
    lines += ["  " + ln if ln else "" for ln in body.rstrip("\n").split("\n")]
    lines.append(")")
    # What the step left for the steps after it, as the runner applies it.
    lines.append('while IFS= read -r _p; do [ -n "$_p" ] && PATH="$_p:$PATH"; done <"$_gate_path"')
    lines.append('while IFS= read -r _e; do case "$_e" in *=*) export "$_e" ;; esac; done <"$_gate_env"')
    return "\n".join(lines) + "\n"


def write(doc: dict, job_id: str, step_name: str, matrix: dict[str, str], out: Path) -> None:
    job = (doc.get("jobs") or {}).get(job_id)
    if not isinstance(job, dict):
        raise Refused(f"ci.yml has no job {job_id!r}")
    if job.get("services"):
        raise Refused(f"job {job_id!r} needs services {sorted(job['services'])}: run the job in ci.yml")
    steps = job.get("steps") or []
    names = [s.get("name") for s in steps]
    if step_name not in names:
        known = ", ".join(repr(n) for n in names if n)
        raise Refused(f"job {job_id!r} has no step named {step_name!r}; its steps: {known}")
    skip = skip_steps()
    parts = [
        "set -e",
        '_gate_path=$(mktemp); _gate_env=$(mktemp)',
        'export GITHUB_PATH="$_gate_path" GITHUB_ENV="$_gate_env"',
        'export GITHUB_OUTPUT="${GITHUB_OUTPUT:-/dev/null}" GITHUB_STEP_SUMMARY="${GITHUB_STEP_SUMMARY:-/dev/null}"',
    ]
    for s in steps[: names.index(step_name)]:
        if s.get("name") and skip.fullmatch(s["name"]) and "run" in s:
            parts.append(script_for(s, matrix, f"{job_id}::{s['name']}"))
    parts.append(script_for(steps[names.index(step_name)], matrix, f"{job_id}::{step_name}"))
    env = env_lines(doc.get("env"), matrix, "ci.yml") + env_lines(job.get("env"), matrix, job_id)
    out.mkdir(parents=True, exist_ok=True)
    (out / "run.sh").write_text("\n".join(parts), encoding="utf-8")
    (out / "env").write_text("".join(e + "\n" for e in env), encoding="utf-8")


def self_test() -> int:
    doc = yaml.safe_load("""
env: {A: "1"}
jobs:
  j:
    env: {B: "${{ matrix.rust }}"}
    steps:
      - uses: actions/checkout@x
      - name: Install cargo-nextest
        run: |
          mkdir -p "$PWD/bin" && printf '#!/bin/sh\\necho tool-ran\\n' > "$PWD/bin/tool" && chmod +x "$PWD/bin/tool"
          echo "$PWD/bin" >> "$GITHUB_PATH"
          echo "FROM_INSTALL=yes" >> "$GITHUB_ENV"
      - name: Unrelated
        run: echo unrelated
      - name: Gate
        working-directory: sub
        env: {C: "3"}
        run: |
          echo gate "$C" "$FROM_INSTALL"
          tool
      - name: Pwsh
        shell: pwsh
        run: echo no
      - name: Other runner
        run: echo ${{ runner.os }}
  svc:
    services: {db: {image: x}}
    steps: [{name: S, run: echo s}]
""")
    failures = []
    with tempfile.TemporaryDirectory() as tmp:
        out = Path(tmp)
        write(doc, "j", "Gate", {"rust": "1.94"}, out)
        run, env = (out / "run.sh").read_text(), (out / "env").read_text()
        if 'GITHUB_PATH' not in run or "echo unrelated" in run or 'echo gate "$C"' not in run:
            failures.append(f"run.sh: {run!r}")
        (out / "sub").mkdir()
        import subprocess
        ran = subprocess.run(["bash", str(out / "run.sh")], cwd=out, capture_output=True, text=True)
        if ran.returncode != 0 or "gate 3 yes" not in ran.stdout or "tool-ran" not in ran.stdout:
            failures.append(f"run.sh did not carry GITHUB_PATH and GITHUB_ENV: {ran.stdout!r} {ran.stderr!r}")
        if "cd sub" not in run or "export C=3" not in run:
            failures.append(f"step scope: {run!r}")
        if env != "A=1\nB=1.94\n":
            failures.append(f"env: {env!r}")
        for args, want in [(("nope", "Gate", {}), "no job"), (("j", "Missing", {}), "no step named"),
                           (("j", "Pwsh", {}), "not bash"), (("j", "Other runner", {}), "cannot evaluate"),
                           (("j", "Gate", {}), "cannot evaluate ${{ matrix.rust }}"),
                           (("svc", "S", {}), "needs services")]:
            try:
                write(doc, *args, out)
                failures.append(f"{args}: not refused")
            except Refused as e:
                if want not in str(e):
                    failures.append(f"{args}: {e}")
    for f in failures:
        print(f"gate_command self-test FAIL: {f}")
    print(f"gate_command self-test: {10 - len(failures)} of 10 passed")
    return 1 if failures else 0


def main(argv: list[str]) -> int:
    if argv == ["--self-test"]:
        return self_test()
    matrix: dict[str, str] = {}
    out, pos = None, []
    it = iter(argv)
    try:
        for a in it:
            if a == "--matrix":
                k, _, v = next(it).partition("=")
                matrix[k] = v
            elif a == "--out":
                out = Path(next(it))
            else:
                pos.append(a)
        if len(pos) != 2 or out is None:
            raise Refused("usage: gate_command.py JOB STEP [--matrix KEY=VALUE]... --out DIR")
        write(yaml.safe_load(CI.read_text(encoding="utf-8")), pos[0], pos[1], matrix, out)
    except (Refused, StopIteration) as e:
        print(f"gate_command: refused: {e}", file=sys.stderr)
        return 2
    print(f"gate_command: {pos[0]} / {pos[1]} written to {out}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
