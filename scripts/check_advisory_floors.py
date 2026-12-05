#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""Fail when a published crate's manifest admits a version with a RustSec advisory.

`cargo deny check` and `cargo audit` read *this repository's* lockfile. A
consumer never sees that lockfile: cargo resolves our crates against the
consumer's own, and keeps whatever version of a dependency it already holds as
long as our manifest's requirement admits it. So a dependency fixed here by a
lockfile bump is still vulnerable for every consumer who does not bump it
themselves, and bumping an a2a crate does not help them — the requirement
never moved.

That was measured, not supposed. An adopter on 0.12.1 found that
`cargo update -p a2a-protocol-client` left rustls at 0.23.43, inside
RUSTSEC-2026-0285, because our requirement was `>=0.23, <0.24`. On
2026-09-24 the manifests admitted versions under seven advisories across six
dependencies (bytes, ring, rustls, sqlx, time, tokio), while both deny jobs
were green (N24 in `docs/adopter-audit-2026-09-22.md`).

What this checks
----------------
For each normal and build dependency of the four published crates — the
dependencies a consumer compiles — every published, non-yanked version the
requirement admits is tested against every advisory for that crate in the
RustSec database. Any admitted version that is neither patched nor unaffected
fails the check, with the advisory, the affected range and the patched
floor. Informational advisories (`unsound`, `unmaintained`) count too: an
unsound release is worth a floor as much as a vulnerable one.

Dev-dependencies are out of scope, since no consumer compiles them, and so
is `bindings/a2a-protocol-slimrpc`, which has never been published.

Inputs: the RustSec database (cloned fresh unless `--db` names a checkout),
and the crates.io API for the list of published versions. Both are live, so
a new advisory can turn this red with no change here — as it turns
`cargo deny check` red. That is the point of both.
"""

from __future__ import annotations

import argparse
import json
import pathlib
import subprocess
import sys
import tempfile
import time
import tomllib
import urllib.error
import urllib.request

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent / "lib"))
import target_cfg  # noqa: E402
from advisory_graph import (  # noqa: E402
    PUBLISHED, TRANSITIVE_CASES, admitted_in_any, configuration_trees, matches,
    parse_version, transitive_requirements, transitive_self_test,
)

SECTIONS = ["dependencies", "build-dependencies"]
USER_AGENT = "a2a-rust check_advisory_floors (https://github.com/tomtom215/a2a-rust)"

def requirements(root: pathlib.Path) -> dict[str, set[tuple[str, str]]]:
    workspace = tomllib.loads((root / "Cargo.toml").read_text())["workspace"]["dependencies"]
    found: dict[str, set[tuple[str, str]]] = {}
    for crate in PUBLISHED:
        manifest = tomllib.loads((root / "crates" / crate / "Cargo.toml").read_text())
        for section in SECTIONS:
            for name, spec in manifest.get(section, {}).items():
                if isinstance(spec, dict) and spec.get("path"):
                    continue  # a sibling crate, versioned by the release
                if isinstance(spec, dict) and spec.get("workspace"):
                    spec = workspace[name]
                req = spec if isinstance(spec, str) else spec.get("version")
                if not req:
                    sys.exit(f"check_advisory_floors: {crate} {section}.{name} has no version")
                package = spec.get("package", name) if isinstance(spec, dict) else name
                found.setdefault(package, set()).add((crate, req))
    return found


def advisories(db: pathlib.Path) -> dict[str, list[dict]]:
    by_crate: dict[str, list[dict]] = {}
    files = list((db / "crates").glob("*/*.md"))
    if not files:
        sys.exit(f"check_advisory_floors: no advisories under {db}/crates — wrong path?")
    for path in files:
        front = path.read_text().split("```toml", 1)[1].split("```", 1)[0]
        advisory = tomllib.loads(front)
        if advisory["advisory"].get("withdrawn"):
            continue
        by_crate.setdefault(advisory["advisory"]["package"], []).append(advisory)
    return by_crate


# A transient fault is retried, a definite answer is not. One connection reset
# from crates.io failed this gate on a pull request that touched none of its
# inputs (2026-10-14, PR #170), and a gate that a network blip can fail is
# read as noise. 429 and 5xx are the server saying "not now"; any other HTTP
# status is an answer, and a retry would only repeat it.
RETRY_DELAYS = (2.0, 4.0, 8.0)


def transient(err: Exception) -> bool:
    if isinstance(err, urllib.error.HTTPError):
        return err.code == 429 or err.code >= 500
    return isinstance(err, (urllib.error.URLError, ConnectionError, TimeoutError))


def fetch_json(url: str, opener=urllib.request.urlopen, sleep=time.sleep, log=print) -> dict:
    request = urllib.request.Request(url, headers={"User-Agent": USER_AGENT})
    for attempt, delay in enumerate((*RETRY_DELAYS, None), start=1):
        try:
            with opener(request, timeout=60) as response:
                return json.load(response)
        except Exception as err:  # noqa: BLE001 - classified just below
            if delay is None or not transient(err):
                raise
            log(f"check_advisory_floors: {url}: {err} (attempt {attempt}); retrying in {delay:g}s",
                file=sys.stderr)
            sleep(delay)
    raise AssertionError("unreachable")


def self_test() -> int:
    """`fetch_json`'s retry rules, against a fake opener: no network."""
    import contextlib
    import io

    def opener_failing(errors):
        calls = []

        def opener(_request, timeout):
            calls.append(timeout)
            if len(calls) <= len(errors):
                raise errors[len(calls) - 1]
            return contextlib.nullcontext(io.StringIO(json.dumps({"call": len(calls)})))

        return opener, calls

    def http(code):
        return urllib.error.HTTPError("u", code, "x", {}, None)

    reset = urllib.error.URLError(ConnectionResetError(104, "Connection reset by peer"))
    slept: list[float] = []
    cases = [
        ("three resets, then an answer", [reset, reset, reset], True, 4),
        ("a 500, a 503 and a 429, then an answer", [http(500), http(503), http(429)], True, 4),
        ("a 404 is an answer", [http(404)], False, 1),
        ("four resets exhaust the retries", [reset] * 4, False, 4),
    ]
    raised: list[Exception] = []
    failed = 0
    for label, errors, succeeds, want_calls in cases:
        opener, calls = opener_failing(errors)
        try:
            got = fetch_json("https://example.invalid/", opener=opener, sleep=slept.append,
                             log=lambda *_a, **_k: None) == {"call": want_calls}
        except Exception as err:  # noqa: BLE001
            got = False
            raised.append(err)
        if got != succeeds or len(calls) != want_calls:
            failed += 1
            print(f"self-test FAIL: {label}: succeeded={got} after {len(calls)} call(s), "
                  f"want succeeded={succeeds} after {want_calls}")
    if slept[:3] != list(RETRY_DELAYS):
        failed += 1
        print(f"self-test FAIL: backoff {slept[:3]}, want {list(RETRY_DELAYS)}")
    # A failure surfaces as the error the server gave, not as one the retry
    # loop made up on its way out.
    if [type(e) for e in raised] != [urllib.error.HTTPError, urllib.error.URLError]:
        failed += 1
        print(f"self-test FAIL: raised {[type(e).__name__ for e in raised]}, want HTTPError, URLError")
    failed += transitive_self_test()
    total = len(cases) + 2 + len(TRANSITIVE_CASES) + 2
    print(f"check_advisory_floors self-test: {total - failed} of {total} passed")
    return 1 if failed else 0


def published_versions(name: str) -> list[str]:
    url = f"https://crates.io/api/v1/crates/{name}/versions?per_page=100"
    out: list[str] = []
    while url:
        page = fetch_json(url)
        out += [v["num"] for v in page["versions"] if not v["yanked"] and "-" not in v["num"]]
        nxt = page.get("meta", {}).get("next_page")
        url = f"https://crates.io/api/v1/crates/{name}/versions{nxt}" if nxt else ""
    if not out:
        sys.exit(f"check_advisory_floors: crates.io lists no versions of {name}")
    return out


def affected(admitted: list[str], advisories_for: list[dict]) -> list[str]:
    """One line per advisory some admitted version falls under."""
    lines = []
    for advisory in advisories_for:
        ranges = advisory.get("versions", {})
        safe = ranges.get("patched", []) + ranges.get("unaffected", [])
        bad = sorted(
            (v for v in admitted if not any(matches(parse_version(v), r) for r in safe)),
            key=parse_version,
        )
        if bad:
            kind = advisory["advisory"].get("informational", "vulnerability")
            lines.append(
                f"{len(bad)} version(s) under {advisory['advisory']['id']} ({kind}), "
                f"{bad[0]} to {bad[-1]}; patched: {', '.join(ranges.get('patched', [])) or 'none'}"
            )
    return lines


def cargo_metadata(root: pathlib.Path) -> dict:
    out = subprocess.run(
        ["cargo", "metadata", "--format-version", "1", "--all-features", "--locked"],
        cwd=root, check=True, capture_output=True, text=True,
    )
    return json.loads(out.stdout)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--root", type=pathlib.Path, default=pathlib.Path("."))
    parser.add_argument("--db", type=pathlib.Path, help="a RustSec advisory-db checkout")
    parser.add_argument("--self-test", action="store_true", help="check the retry rules, offline")
    args = parser.parse_args()
    # The retry rules are checked offline on every run, so a change that
    # breaks them fails this gate rather than waiting for the next reset.
    if self_test():
        return 2
    if args.self_test:
        return 0

    with tempfile.TemporaryDirectory() as scratch:
        db = args.db
        if db is None:
            db = pathlib.Path(scratch) / "advisory-db"
            subprocess.run(
                ["git", "clone", "--quiet", "--depth", "1",
                 "https://github.com/rustsec/advisory-db", str(db)],
                check=True,
            )
        known = advisories(db)
        reqs = requirements(args.root)
        if not reqs:
            sys.exit("check_advisory_floors: found no dependencies to check")

        failures = 0
        checked = 0
        for name in sorted(reqs):
            if name not in known:
                continue
            versions = published_versions(name)
            for crate, req in sorted(reqs[name]):
                admitted = [v for v in versions if matches(parse_version(v), req)]
                checked += 1
                for line in affected(admitted, known[name]):
                    failures += 1
                    print(f"{crate}: `{name} = {req!r}` admits {line}")
        # The same for what the published crates reach through other crates:
        # a consumer resolves those too, against requirements we never wrote
        # (RUSTSEC-2026-0592: `url` came only through sqlx, which admits 2.2.2,
        # while this gate, reading direct requirements alone, was green).
        metadata = cargo_metadata(args.root)
        transitive = transitive_requirements(metadata, configuration_trees(args.root, metadata),
                                             target_cfg.builtin_targets())
        for pid in sorted(transitive, key=lambda i: transitive[i][:2]):
            name, version, by_root = transitive[pid]
            if name not in known:
                continue
            checked += 1
            versions = published_versions(name)
            for root in sorted(by_root):
                for line in affected(admitted_in_any(versions, by_root[root]), known[name]):
                    failures += 1
                    via = " | ".join("; ".join(f"{dep} `{req}`" for dep, req in sorted(sc)) for sc in by_root[root])
                    print(f"{root}: {name} {version} (reached through {via}) admits {line}")
        print(
            f"{sum(len(u) for u in reqs.values())} requirement(s) on {len(reqs)} crate(s); "
            f"{len(transitive)} reached through other crates; {checked} have advisories on file; "
            f"{failures} requirement/advisory pair(s) admit an affected version"
        )
        return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
