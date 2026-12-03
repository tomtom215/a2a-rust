#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""Which targets a Cargo target condition holds on.

A manifest declares a dependency for a target either by triple
(`[target.x86_64-pc-windows-gnu.dependencies]`) or by a `cfg(...)` expression.
Two conditions written differently can hold on the same targets:
`cfg(target_arch = "wasm32")` and `cfg(all(target_arch = "wasm32", not(target_os
= "wasi")))` share wasm32-unknown-unknown. Comparing their strings says they
are unrelated. check_advisory_floors.py used to compare strings, so a floor that
the server declares for wasm32 never bound the route that reaches the same crate
on wasm32 through opentelemetry and js-sys (2026-12-02, R-031). Here a condition
is turned into the set of targets it holds on, using each built-in target's
`rustc --print cfg`, and the sets are compared.

The approximation, stated: only rustc's built-in targets are known. A custom
target JSON, and a cfg set through RUSTFLAGS (`--cfg tokio_unstable`), are not
modelled. A predicate no target sets is false on every target, as it is for
cargo without RUSTFLAGS.

    target_cfg.py --self-test
"""

from __future__ import annotations

import re
import subprocess
import sys

Cfg = frozenset  # of (key, value or None)

TOKEN = re.compile(r'\s*(?:(?P<str>"(?:[^"\\]|\\.)*")|(?P<id>[A-Za-z_][A-Za-z0-9_]*)|(?P<op>[(),=]))')


def parse_cfg_lines(text: str) -> Cfg:
    out = set()
    for line in text.splitlines():
        line = line.strip()
        if not line:
            continue
        key, eq, value = line.partition("=")
        out.add((key, value.strip('"') if eq else None))
    return frozenset(out)


def builtin_targets(rustc: str = "rustc") -> dict[str, Cfg]:
    """Every built-in target triple and the cfg rustc sets on it."""
    def run(*args: str) -> str:
        return subprocess.run([rustc, *args], check=True, capture_output=True, text=True).stdout

    return {t: parse_cfg_lines(run("--print", "cfg", "--target", t)) for t in run("--print", "target-list").split()}


def _tokens(text: str) -> list[tuple[str, str]]:
    out, pos = [], 0
    while pos < len(text):
        if text[pos:].strip() == "":
            break
        m = TOKEN.match(text, pos)
        if not m:
            raise ValueError(f"cannot read the cfg expression {text!r} at {pos}")
        kind = m.lastgroup
        value = m.group(kind)
        out.append((kind, value[1:-1] if kind == "str" else value))
        pos = m.end()
    return out


def _parse(tokens: list[tuple[str, str]], i: int):
    """(predicate, next index): predicate is a function of a target's Cfg."""
    kind, value = tokens[i]
    if kind != "id":
        raise ValueError(f"expected a name, found {value!r}")
    if value in ("all", "any", "not") and i + 1 < len(tokens) and tokens[i + 1] == ("op", "("):
        i += 2
        args = []
        while tokens[i] != ("op", ")"):
            pred, i = _parse(tokens, i)
            args.append(pred)
            if tokens[i] == ("op", ","):
                i += 1
            elif tokens[i] != ("op", ")"):
                raise ValueError(f"expected `,` or `)`, found {tokens[i][1]!r}")
        i += 1
        if value == "not":
            if len(args) != 1:
                raise ValueError("not() takes one predicate")
            return (lambda c, p=args[0]: not p(c)), i
        combine = all if value == "all" else any
        return (lambda c, ps=tuple(args), f=combine: f(p(c) for p in ps)), i
    if i + 2 < len(tokens) and tokens[i + 1] == ("op", "=") and tokens[i + 2][0] == "str":
        return (lambda c, k=value, v=tokens[i + 2][1]: (k, v) in c), i + 3
    return (lambda c, k=value: (k, None) in c), i + 1


def holds_on(condition: str | None, targets: dict[str, Cfg]) -> frozenset[str]:
    """The targets `condition` holds on: every target for None, the triple
    itself for a triple (if rustc knows it), else the cfg expression's."""
    if condition is None:
        return frozenset(targets)
    m = re.fullmatch(r"\s*cfg\s*\((.*)\)\s*", condition, re.S)
    if not m:
        return frozenset({condition} & set(targets))
    tokens = _tokens(m.group(1))
    if not tokens:
        raise ValueError(f"empty cfg expression {condition!r}")
    pred, end = _parse(tokens, 0)
    if end != len(tokens):
        raise ValueError(f"trailing input in cfg expression {condition!r}")
    return frozenset(t for t, cfg in targets.items() if pred(cfg))


def _parse3(tokens: list[tuple[str, str]], i: int, known: frozenset[str]):
    """As `_parse`, three-valued: a predicate whose key is not in `known`
    is None (it may hold or not), combined by Kleene's rules."""
    kind, value = tokens[i]
    if kind != "id":
        raise ValueError(f"expected a name, found {value!r}")
    if value in ("all", "any", "not") and i + 1 < len(tokens) and tokens[i + 1] == ("op", "("):
        i += 2
        args = []
        while tokens[i] != ("op", ")"):
            pred, i = _parse3(tokens, i, known)
            args.append(pred)
            if tokens[i] == ("op", ","):
                i += 1
            elif tokens[i] != ("op", ")"):
                raise ValueError(f"expected `,` or `)`, found {tokens[i][1]!r}")
        i += 1
        if value == "not":
            if len(args) != 1:
                raise ValueError("not() takes one predicate")
            return (lambda c, p=args[0]: None if (v := p(c)) is None else not v), i

        def combine(c, ps=tuple(args), stop=(value == "any")):
            values = [p(c) for p in ps]
            if stop in values:
                return stop
            return None if None in values else not stop
        return combine, i
    if i + 2 < len(tokens) and tokens[i + 1] == ("op", "=") and tokens[i + 2][0] == "str":
        k, v = value, tokens[i + 2][1]
        return (lambda c: (k, v) in c if k in known else None), i + 3
    return (lambda c, k=value: (k, None) in c if k in known else None), i + 1


def may_hold(expression: str, cfg: Cfg, known: frozenset[str]) -> bool | None:
    """Whether the cfg `expression` (the inside of `cfg(...)`) holds on a
    target with `cfg`, where only the keys in `known` are fixed: True, False,
    or None when it depends on a key that is not."""
    tokens = _tokens(expression)
    if not tokens:
        raise ValueError(f"empty cfg expression {expression!r}")
    pred, end = _parse3(tokens, 0, known)
    if end != len(tokens):
        raise ValueError(f"trailing input in cfg expression {expression!r}")
    return pred(cfg)


MAY_HOLD_CASES = [("unix", True), ("windows", False), ('feature = "x"', None), ("not(test)", None),
                  ('all(windows, feature = "x")', False), ('any(unix, feature = "x")', True),
                  ('all(unix, feature = "x")', None), ('not(any(windows, target_os = "macos"))', True),
                  ("all()", True), ("any()", False)]


def may_hold_self_test() -> list[str]:
    linux = parse_cfg_lines('target_os="linux"\ntarget_family="unix"\nunix')
    known = frozenset({"unix", "windows", "target_os", "target_family"})
    return [f"may_hold({e}) on Linux: wanted {w}, got {g}"
            for e, w in MAY_HOLD_CASES if (g := may_hold(e, linux, known)) != w]


# A small table for offline self-tests, in rustc's own output format.
SAMPLE = {
    "x86_64-unknown-linux-gnu": parse_cfg_lines(
        'target_arch="x86_64"\ntarget_os="linux"\ntarget_family="unix"\nunix\ntarget_env="gnu"'),
    "x86_64-pc-windows-msvc": parse_cfg_lines(
        'target_arch="x86_64"\ntarget_os="windows"\ntarget_family="windows"\nwindows\ntarget_env="msvc"'),
    "wasm32-unknown-unknown": parse_cfg_lines('target_arch="wasm32"\ntarget_os="unknown"\ntarget_family="wasm"'),
    "wasm32-wasip1": parse_cfg_lines('target_arch="wasm32"\ntarget_os="wasi"\ntarget_family="wasm"'),
}

CASES = [
    (None, set(SAMPLE)),
    ('cfg(target_arch = "wasm32")', {"wasm32-unknown-unknown", "wasm32-wasip1"}),
    ('cfg(all(target_arch = "wasm32", not(target_os = "wasi")))', {"wasm32-unknown-unknown"}),
    ("cfg(windows)", {"x86_64-pc-windows-msvc"}),
    ("cfg(not(windows))", set(SAMPLE) - {"x86_64-pc-windows-msvc"}),
    ('cfg(any(unix, target_os = "wasi"))', {"x86_64-unknown-linux-gnu", "wasm32-wasip1"}),
    ("cfg(all())", set(SAMPLE)),
    ("cfg(any())", set()),
    ("cfg(tokio_unstable)", set()),
    ("x86_64-pc-windows-msvc", {"x86_64-pc-windows-msvc"}),
    ("riscv64-unknown-custom", set()),
    ('cfg(all(unix, target_env = "gnu",))', {"x86_64-unknown-linux-gnu"}),
]


def self_test() -> int:
    failures = []
    for condition, want in CASES:
        got = set(holds_on(condition, SAMPLE))
        if got != want:
            failures.append(f"{condition!r} holds on {sorted(got)}, want {sorted(want)}")
    for bad in ("cfg(all(unix)", "cfg()", "cfg(not(unix, windows))", 'cfg(unix "x")'):
        try:
            holds_on(bad, SAMPLE)
            failures.append(f"{bad!r} was read")
        except (ValueError, IndexError):
            pass
    failures += may_hold_self_test()
    for f in failures:
        print(f"target_cfg self-test FAIL: {f}")
    total = len(CASES) + 4 + len(MAY_HOLD_CASES)
    print(f"target_cfg self-test: {total - len(failures)} of {total} passed")
    return 1 if failures else 0


if __name__ == "__main__":
    if sys.argv[1:] != ["--self-test"]:
        print(__doc__, file=sys.stderr)
        sys.exit(2)
    sys.exit(self_test())
