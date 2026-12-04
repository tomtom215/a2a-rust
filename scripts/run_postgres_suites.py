#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""Runs every PostgreSQL-gated test suite against a live database.

A test that needs PostgreSQL is `#[ignore]`d unless `A2A_TEST_POSTGRES_URL`
is set, so a suite CI does not name passes green having run nothing. CI named
its suites by hand, and on 2026-10-28 ten test binaries and four library
modules with PostgreSQL cases were in no workflow at all, among them the
regression test for the transient-write retry. This finds them instead: every
test target and library module that reads `A2A_TEST_POSTGRES_URL`, run with
`--ignored`.

What must run is listed before the run, by the test binaries themselves
(`--ignored --list`): every test identity each target and module holds. After
the run each listed identity must have passed. Until 2026-12-02 (R-033) the
runner required only one test per target or module, so a target that lost all
but one of its cases still passed; and an empty plan ran nothing and exited 0.
Now an empty plan, a target or module that lists no test, and a listed test
that did not run are each a failure.

Suites a CI step runs by name with flags of their own (a thread limit, a
count it asserts, a feature) are in `NAMED_ELSEWHERE`, which says where;
`--check` (no database needed) fails when an entry no longer appears there,
so the list cannot quietly go stale.

Usage
-----
    python3 scripts/run_postgres_suites.py             # run (needs the URL)
    python3 scripts/run_postgres_suites.py --plan      # print what would run
    python3 scripts/run_postgres_suites.py --check     # NAMED_ELSEWHERE is current
    python3 scripts/run_postgres_suites.py --self-test # the rules, on fixtures

Exit codes: 0 clean, 1 a suite failed or ran no test (or a stale entry), 2
the environment is not set up.
"""

from __future__ import annotations

import os
import pathlib
import re
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
CRATE = "a2a-protocol-server"
URL_ENV = "A2A_TEST_POSTGRES_URL"

# Suites run by a step of their own, and where: test targets by name, library
# modules by path. Each must still appear in that workflow (`--check`).
NAMED_ELSEWHERE = {
    "test:postgres_store_tests": ".github/workflows/ci.yml",
    "test:multi_replica": ".github/workflows/ci.yml",
    "test:encrypted_store": ".github/workflows/ci.yml",
    "test:turn_claims": ".github/workflows/ci.yml",
    "test:replica_processes": ".github/workflows/ci.yml",
    "test:cross_replica_cancel": ".github/workflows/ci.yml",
    "test:stale_write_position": ".github/workflows/ci.yml",
    "test:soak_multi_replica": ".github/workflows/soak.yml",
    "lib:rate_limit::shared::postgres::tests": ".github/workflows/ci.yml",
}

# Suites with PostgreSQL cases that no CI job runs, and why.
NOT_IN_CI = {
    "lib:store::tests::pg_scratch": "a helper that opens a database for the "
    "PostgreSQL tests of other modules, which this gate runs; it holds no test",
    "test:swarm_scale": "load experiments that print tables for a person to "
    "read; each arm takes minutes and none asserts a bound a shared runner "
    "could hold",
}


CRATE_DIR = ROOT / "crates" / CRATE


def crate_dir() -> pathlib.Path:
    return CRATE_DIR


def test_targets() -> list[str]:
    """Test targets (`--test` names) with a file that reads the URL."""
    tests = crate_dir() / "tests"
    found = set()
    for path in tests.rglob("*.rs"):
        if URL_ENV not in path.read_text(encoding="utf-8"):
            continue
        rel = path.relative_to(tests)
        found.add(rel.stem if len(rel.parts) == 1 else rel.parts[0])
    return sorted(found)


PATH_MOD = re.compile(r'#\[path\s*=\s*"([^"]+)"\]\s*(?:#\[[^\]]*\]\s*)*(?:pub(?:\([^)]*\))?\s+)?mod\s+(\w+)\s*;')


def module_of(src: pathlib.Path, path: pathlib.Path) -> list[str]:
    """The module path a file's own place in the tree gives it."""
    parts = list(path.relative_to(src).with_suffix("").parts)
    if parts[-1] == "mod":
        parts.pop()
    return parts


def lib_modules() -> list[str]:
    """Library module paths (`a::b::c`) whose file reads the URL. A file
    included with `#[path = "file.rs"] mod name;` is the module `name` of
    the file that includes it, not the module its file name says: the
    filter for `store::task_store::parked_tests` matched nothing, the test
    module being `store::task_store::parked::tests` (2026-11-29)."""
    src = crate_dir() / "src"
    # Which file includes each file, under which name. The includer's own
    # module is resolved the same way, so a file included from a file that
    # was itself included is under the includer's module, not the one its
    # file name says: `durable_stores.rs`, included by
    # `processor_reserve_tests.rs`, itself `processor::reserve_tests`, read as
    # `processor_reserve_tests::durable_stores` and matched nothing (CI on
    # 6982f4f6, 2026-12-04).
    parent: dict[pathlib.Path, tuple[pathlib.Path, str]] = {}
    for path in src.rglob("*.rs"):
        for target, name in PATH_MOD.findall(path.read_text(encoding="utf-8")):
            parent[(path.parent / target).resolve()] = (path.resolve(), name)

    def module(path: pathlib.Path, seen: frozenset = frozenset()) -> list[str]:
        if path in parent and path not in seen:
            includer, name = parent[path]
            return module(includer, seen | {path}) + [name]
        return module_of(src, path)

    found = set()
    for path in src.rglob("*.rs"):
        if URL_ENV not in path.read_text(encoding="utf-8"):
            continue
        found.add("::".join(module(path.resolve())))
    return sorted(found)


def plan() -> tuple[list[str], list[str]]:
    skip = set(NAMED_ELSEWHERE) | set(NOT_IN_CI)
    tests = [t for t in test_targets() if f"test:{t}" not in skip]
    libs = [m for m in lib_modules() if f"lib:{m}" not in skip]
    return tests, libs


def check() -> int:
    bad = []
    for key, workflow in NAMED_ELSEWHERE.items():
        kind, name = key.split(":", 1)
        text = (ROOT / workflow).read_text(encoding="utf-8")
        needle = rf"--test {re.escape(name)}\b" if kind == "test" else re.escape(name)
        if not re.search(needle, text):
            bad.append(f"{key}: listed as run by {workflow}, which no longer names it")
    known = {f"test:{t}" for t in test_targets()} | {f"lib:{m}" for m in lib_modules()}
    for key in list(NAMED_ELSEWHERE) + list(NOT_IN_CI):
        if key not in known:
            bad.append(f"{key}: listed here but reads no {URL_ENV}; remove it")
    if bad:
        print("\n".join(bad))
        return 1
    tests, libs = plan()
    print(f"run_postgres_suites --check: {len(tests)} test target(s) and {len(libs)} "
          f"library module(s) run here, {len(NAMED_ELSEWHERE)} by name elsewhere, "
          f"{len(NOT_IN_CI)} not in CI with a reason")
    return 0


def run_cargo(args: list[str]) -> tuple[int, str]:
    cmd = ["cargo", "test", "-p", CRATE, "--all-features", *args]
    print("$", " ".join(cmd), flush=True)
    # One stream: cargo names each binary on stderr and libtest reports on
    # stdout, and the counts are read by which result follows which name.
    done = subprocess.run(cmd, cwd=ROOT, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    # CI sets CARGO_TERM_COLOR=always; the counts are read from plain text.
    out = re.sub(r"\x1b\[[0-9;]*m", "", done.stdout)
    print(out[-20000:], flush=True)
    return done.returncode, out


RUNNING = re.compile(r"\s*Running (?:unittests )?(?:tests/([^/\s]+?)(?:\.rs|/main\.rs)|(src/lib\.rs)) \(")


def per_binary(out: str, pattern: re.Pattern) -> dict[str, dict[str, str]]:
    """`{binary: {test: what}}` from one cargo stream: cargo names each binary
    (`Running tests/x.rs (...)`, `Running src/lib.rs (...)`, the library is
    `lib`) and libtest reports under it."""
    found: dict[str, dict[str, str]] = {}
    current = None
    for line in out.splitlines():
        m = RUNNING.match(line)
        if m:
            current = m.group(1) or "lib"
            found.setdefault(current, {})
            continue
        m = pattern.match(line)
        if m and current:
            found[current][m.group(1)] = m.group(2)
    return found


LISTED = re.compile(r"^(\S+): (test)$")
EXECUTED = re.compile(r"^test (\S+) \.\.\. (ok|FAILED|ignored)\b")


def required(listing: str, tests: list[str], libs: list[str]) -> dict[str, set[str]]:
    """Each target's and module's listed test identities: what must run."""
    listed = {b: set(names) for b, names in per_binary(listing, LISTED).items()}
    out = {f"test:{t}": listed.get(t, set()) for t in tests}
    for m in libs:
        out[f"lib:{m}"] = {n for n in listed.get("lib", set()) if n.startswith(m + "::")}
    return out


def verify(need: dict[str, set[str]], run_out: str) -> list[str]:
    """Problems: an empty plan, a target or module listing no test, a listed
    test that did not pass."""
    if not need:
        return ["the plan is empty: no test target or library module reads "
                f"{URL_ENV}, so nothing would run against the database"]
    done = per_binary(run_out, EXECUTED)
    problems = []
    for key, names in sorted(need.items()):
        if not names:
            problems.append(f"{key} lists no ignored test: its cases are no longer #[ignore]d "
                            "behind the URL, or it was renamed")
            continue
        got = done.get(key.split(":", 1)[1] if key.startswith("test:") else "lib", {})
        missing = sorted(n for n in names if got.get(n) != "ok")
        print(f"  {key}: {len(names) - len(missing)} of {len(names)} listed test(s) passed")
        for n in missing:
            problems.append(f"{key}: {n} {'did not run' if n not in got else got[n]}")
    return problems


def run() -> int:
    if not os.environ.get(URL_ENV):
        print(f"{URL_ENV} is not set: there is no database to run against")
        return 2
    # A server that offers TLS is refused by a test's own connection
    # (`statement_count`), and CI's service offers none: plain, unless the
    # caller chose otherwise.
    os.environ.setdefault("PGSSLMODE", "disable")
    tests, libs = plan()
    if not tests and not libs:
        print("\n".join(verify({}, "")))
        return 1
    # One build serves the listing and both runs: the same targets, flags
    # and features each time. The library runs on its own because its module
    # filters would filter the test targets too.
    test_args = [a for t in tests for a in ("--test", t)]
    targets = test_args + (["--lib"] if libs else [])
    code, listing = run_cargo([*targets, "--", "--ignored", "--list", "--format", "terse"])
    if code != 0:
        print("listing the tests failed (output above)")
        return 1
    need = required(listing, tests, libs)
    out, failed = "", False
    for args in ([*test_args, "--", "--ignored"] if tests else None,
                 ["--lib", "--", "--ignored", *libs] if libs else None):
        if args:
            code, text = run_cargo(args)
            out, failed = out + text, failed or code != 0
    problems = verify(need, out)
    if failed:
        problems.insert(0, "a test failed (output above)")
    if problems:
        print("\n".join(problems))
        return 1
    # A nested module's tests are also its parent's: count each once.
    distinct = {(k if k.startswith("test:") else "lib", n) for k, names in need.items() for n in names}
    print(f"run_postgres_suites: {len(tests)} test target(s), {len(libs)} library module(s), "
          f"{len(distinct)} distinct listed test(s), each passed")
    return 0


LISTING = """\
   Running tests/retried_statements.rs (target/debug/deps/retried_statements-1)
a: test
b: test
   Running tests/statement_count/main.rs (target/debug/deps/statement_count-2)
   Running unittests src/lib.rs (target/debug/deps/a2a_protocol_server-3)
store::pg_retry::tests::x: test
store::pg_retry::tests::y: test
store::other::tests::z: test
"""


def ran(*rows: tuple[str, str, str]) -> str:
    out, last = [], None
    for binary, name, what in rows:
        if binary != last:
            out.append("   Running unittests src/lib.rs (x)" if binary == "lib" else f"   Running tests/{binary}.rs (x)")
            last = binary
        out.append(f"test {name} ... {what}")
    return "\n".join(out)


ALL_OK = [("retried_statements", "a", "ok"), ("retried_statements", "b", "ok"),
          ("lib", "store::pg_retry::tests::x", "ok"), ("lib", "store::pg_retry::tests::y", "ok")]


def self_test() -> int:
    import contextlib
    import io
    import tempfile
    global ROOT, CRATE_DIR, NAMED_ELSEWHERE, NOT_IN_CI, plan, run_cargo
    failures = []

    def problems(need, out):
        with contextlib.redirect_stdout(io.StringIO()):
            return verify(need, out)

    need = required(LISTING, ["retried_statements", "statement_count"], ["store::pg_retry::tests"])
    if need != {"test:retried_statements": {"a", "b"}, "test:statement_count": set(),
                "lib:store::pg_retry::tests": {"store::pg_retry::tests::x", "store::pg_retry::tests::y"}}:
        failures.append(f"the listing read as {need}")
    one = {"test:retried_statements": {"a", "b"}, "lib:store::pg_retry::tests":
           {"store::pg_retry::tests::x", "store::pg_retry::tests::y"}}
    cases = [
        ("every listed test passed", one, ran(*ALL_OK), []),
        ("the empty plan", {}, "", ["the plan is empty"]),
        ("one of two listed tests did not run", one, ran(*ALL_OK[:1], *ALL_OK[2:]),
         ["test:retried_statements: b did not run"]),
        ("a listed test failed", one, ran(ALL_OK[0], ("retried_statements", "b", "FAILED"), *ALL_OK[2:]),
         ["test:retried_statements: b FAILED"]),
        ("a listed test reported ignored", one, ran(*ALL_OK[:3], ("lib", "store::pg_retry::tests::y", "ignored")),
         ["lib:store::pg_retry::tests: store::pg_retry::tests::y ignored"]),
        ("a target or helper module that lists no test", {"test:statement_count": set(), **one},
         ran(*ALL_OK), ["test:statement_count lists no ignored test"]),
        ("a passing name under another binary does not count", {"test:retried_statements": {"a"}},
         ran(("lib", "a", "ok")), ["test:retried_statements: a did not run"]),
    ]
    for label, need, out, want in cases:
        got = problems(need, out)
        if len(got) != len(want) or not all(g.startswith(w) for g, w in zip(got, want)):
            failures.append(f"{label}: {got}")
    saved = (ROOT, CRATE_DIR, dict(NAMED_ELSEWHERE), dict(NOT_IN_CI), plan, run_cargo, os.environ.get(URL_ENV))
    try:
        with tempfile.TemporaryDirectory() as t:
            ROOT = pathlib.Path(t)
            CRATE_DIR = ROOT / "crates" / CRATE
            (CRATE_DIR / "src" / "store").mkdir(parents=True)
            (CRATE_DIR / "tests" / "suite").mkdir(parents=True)
            (CRATE_DIR / "src" / "store" / "mod.rs").write_text('#[cfg(test)]\n#[path = "parked_tests.rs"]\nmod tests;\n')
            (CRATE_DIR / "src" / "store" / "parked_tests.rs").write_text(f'std::env::var("{URL_ENV}");\n')
            (CRATE_DIR / "src" / "helper.rs").write_text(f'// opens {URL_ENV}\n')
            # A file included from a file that is itself included.
            (CRATE_DIR / "src" / "run.rs").write_text('#[path = "run_tests.rs"]\nmod tests;\n')
            (CRATE_DIR / "src" / "run_tests").mkdir()
            (CRATE_DIR / "src" / "run_tests.rs").write_text('#[path = "run_tests/stores.rs"]\nmod stores;\n')
            (CRATE_DIR / "src" / "run_tests" / "stores.rs").write_text(f'// {URL_ENV}\n')
            (CRATE_DIR / "tests" / "suite" / "main.rs").write_text(f'// {URL_ENV}\n')
            (CRATE_DIR / "tests" / "flat.rs").write_text(f'// {URL_ENV}\n')
            (ROOT / ".github" / "workflows").mkdir(parents=True)
            (ROOT / ".github" / "workflows" / "ci.yml").write_text("run: cargo test --test flat\n")
            NAMED_ELSEWHERE, NOT_IN_CI = {"test:flat": ".github/workflows/ci.yml"}, {}
            if (test_targets(), lib_modules()) != (["flat", "suite"], ["helper", "run::tests::stores", "store::tests"]):
                failures.append(f"nested #[path] and directory targets: {test_targets()}, {lib_modules()}")
            with contextlib.redirect_stdout(io.StringIO()):
                if check() != 0:
                    failures.append("a current NAMED_ELSEWHERE entry failed --check")
                (ROOT / ".github" / "workflows" / "ci.yml").write_text("run: cargo test --test other\n")
                if check() != 1:
                    failures.append("a NAMED_ELSEWHERE entry its workflow no longer names passed --check")

            def never(*_a, **_k):
                raise AssertionError("ran cargo")
            plan, run_cargo = (lambda: ([], [])), never
            for url, want in (("", 2), ("postgres://fixture.invalid/x", 1)):
                os.environ[URL_ENV] = url
                with contextlib.redirect_stdout(io.StringIO()):
                    got = run()
                if got != want:
                    failures.append(f"an empty plan with URL {url!r} exited {got}, want {want} (R-033)")
    finally:
        ROOT, CRATE_DIR, NAMED_ELSEWHERE, NOT_IN_CI, plan, run_cargo, url = saved
        if url is None:
            os.environ.pop(URL_ENV, None)
        else:
            os.environ[URL_ENV] = url
    for f in failures:
        print(f"run_postgres_suites self-test FAIL: {f}")
    total = 1 + len(cases) + 3 + 2
    print(f"run_postgres_suites self-test: {total - len(failures)} of {total} passed")
    return 1 if failures else 0


if __name__ == "__main__":
    if "--self-test" in sys.argv[1:]:
        sys.exit(self_test())
    if "--check" in sys.argv[1:]:
        sys.exit(check())
    if "--plan" in sys.argv[1:]:
        tests, libs = plan()
        print("test targets:", " ".join(tests) or "-")
        print("library modules:", " ".join(libs) or "-")
        sys.exit(0)
    sys.exit(run())
