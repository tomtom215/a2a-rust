#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""Publishes the release's crates to crates.io, and only the bytes it attested.

`release.yml`'s package job packages the five crates, writes `SHA256SUMS` and
attests each `.crate`. The publish job used to run `cargo publish` on its own,
and when crates.io answered "already uploaded" it ran `cargo yank --undo || true`
and reported success, without reading what the registry held (P241-02,
2026-12-05). A version that a person had yanked was put back, and a version
holding other bytes than the attested ones passed as published. This script is
that job's whole decision. For each crate, in the order given:

  1. Reads the registry's record of the version (`/api/v1/crates/C/V`).
     The version holding the attested SHA-256, not yanked, and its served bytes
     hashing to it: already published, nothing is written (a resumed release).
     Absent: go on. Anything else (other bytes, yanked, an answer that names
     another crate or version, no checksum, an error or a body it cannot read)
     stops the release here, with the crates after it untouched.
  2. Packages the crate (`cargo package -p C --no-verify --locked`) and refuses
     to upload unless the archive hashes to the attested SHA-256.
  3. `cargo publish -p C --locked`, then reads the registry until the version
     holds the attested bytes, within a bounded number of reads. An upload that
     failed is retried only after the registry has been read as not holding the
     version; an upload whose outcome is unknown is settled by what the registry
     holds, never by the message cargo printed.

It never yanks or unyanks: either is the maintainer's act (RELEASING.md).

Usage
-----
    scripts/release_publish.py publish --version V --artifacts DIR CRATE...
    scripts/release_publish.py --self-test

DIR holds the attested `.crate` files and their `SHA256SUMS`. The `publish`
form runs the self-test first. Exit codes: 0 every crate holds its attested
bytes on crates.io, 1 a crate does not (or could not be shown to).
"""

from __future__ import annotations

import argparse
import hashlib
import json
import pathlib
import re
import subprocess
import sys
import time
import urllib.error
import urllib.request

API = "https://crates.io/api/v1/crates"
STATIC = "https://static.crates.io/crates"
# crates.io refuses a request with no User-Agent (HTTP 403) and asks automated
# clients to name themselves.
USER_AGENT = "a2a-rust release.yml (https://github.com/tomtom215/a2a-rust)"

UPLOADS = 3          # `cargo publish` attempts per crate, each after a read showed the version absent
READS = 12           # registry reads after an upload before its outcome counts as not landed
READ_WAIT = 10       # seconds between those reads
TRANSIENT_TRIES = 3  # tries of one read that met a 429, a 5xx or no answer

# The registry's answers, as `classify` names them.
MATCH, ABSENT, TRANSIENT, REFUSED = "match", "absent", "transient", "refused"


class Refused(Exception):
    """The release stops: the reason is the message."""


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def read_sums(artifacts: pathlib.Path, version: str, crates: list[str]) -> dict[str, str]:
    """Each crate's attested SHA-256, after checking every archive against it.

    `SHA256SUMS` must name exactly the crates to publish, at `version`, and each
    archive beside it must hash to the line that names it.
    """
    sums_file = artifacts / "SHA256SUMS"
    if not sums_file.is_file():
        raise Refused(f"{sums_file} is missing")
    listed: dict[str, str] = {}
    for line in sums_file.read_text(encoding="utf-8").splitlines():
        m = re.fullmatch(r"([0-9a-f]{64}) [ *](?:\./)?([^/\s]+\.crate)", line.strip())
        if not m:
            raise Refused(f"{sums_file}: a line that is not `<sha256>  <name>.crate`: {line!r}")
        if m.group(2) in listed:
            raise Refused(f"{sums_file}: {m.group(2)} is listed twice")
        listed[m.group(2)] = m.group(1)
    want = {f"{c}-{version}.crate": c for c in crates}
    if set(listed) != set(want):
        raise Refused(
            f"{sums_file} lists {sorted(listed)}, not the crates to publish at {version}: {sorted(want)}"
        )
    out = {}
    for name, crate in want.items():
        path = artifacts / name
        if not path.is_file():
            raise Refused(f"{path} is missing")
        got = sha256(path.read_bytes())
        if got != listed[name]:
            raise Refused(f"{path} hashes to {got}, not the {listed[name]} SHA256SUMS attests")
        out[crate] = listed[name]
    return out


def classify(status: int | None, body: bytes, crate: str, version: str, expected: str) -> tuple[str, str]:
    """What one answer of `GET /api/v1/crates/{crate}/{version}` says.

    Returns `(MATCH | ABSENT | TRANSIENT | REFUSED, detail)`. Only the two
    not-found answers crates.io gives (seen 2026-12-05) are ABSENT; any other
    404 is REFUSED, since a release that reads an unknown answer as "absent"
    would upload over whatever it failed to read.
    """
    if status is None or status == 429 or 500 <= status <= 599:
        return TRANSIENT, f"HTTP {status}" if status else "no answer"
    try:
        doc = json.loads(body)
    except ValueError:
        return REFUSED, f"HTTP {status}: a body that is not JSON"
    if not isinstance(doc, dict):
        return REFUSED, f"HTTP {status}: a body that is not a JSON object"
    if status == 404:
        details = [e.get("detail") for e in doc.get("errors") or [] if isinstance(e, dict)]
        absent = {
            f"crate `{crate}` does not exist",
            f"crate `{crate}` does not have a version `{version}`",
        }
        if len(details) == 1 and details[0] in absent:
            return ABSENT, details[0]
        return REFUSED, f"HTTP 404 that is not a not-found answer: {details}"
    if status != 200:
        return REFUSED, f"HTTP {status}"
    v = doc.get("version")
    if not isinstance(v, dict):
        return REFUSED, "no `version` object"
    if v.get("crate") != crate or v.get("num") != version:
        return REFUSED, f"the answer is about {v.get('crate')} {v.get('num')}"
    checksum = v.get("checksum")
    if not isinstance(checksum, str) or not re.fullmatch(r"[0-9a-f]{64}", checksum):
        return REFUSED, f"no SHA-256 checksum ({checksum!r})"
    if v.get("yanked") is not False:
        return REFUSED, f"{crate} {version} is yanked ({v.get('yanked')!r}); unyanking is the maintainer's act"
    if checksum != expected:
        return REFUSED, f"{crate} {version} holds {checksum}, not the attested {expected}"
    return MATCH, checksum


def http_get(url: str) -> tuple[int | None, bytes]:
    req = urllib.request.Request(url, headers={"User-Agent": USER_AGENT, "Accept": "application/json"})
    try:
        with urllib.request.urlopen(req, timeout=30) as resp:
            return resp.status, resp.read()
    except urllib.error.HTTPError as e:
        return e.code, e.read()
    except (urllib.error.URLError, TimeoutError, OSError):
        return None, b""


def registry_state(get, sleep, crate: str, version: str, expected: str) -> tuple[str, str]:
    """The registry's state of one version: MATCH, ABSENT or REFUSED.

    A transient answer is read again a bounded number of times and is REFUSED
    if it persists. On MATCH the bytes crates.io serves are downloaded and must
    hash to the attested SHA-256 as well, so a record that names the right
    checksum over other bytes does not pass.
    """
    for attempt in range(1, TRANSIENT_TRIES + 1):
        state, detail = classify(*get(f"{API}/{crate}/{version}"), crate, version, expected)
        if state != TRANSIENT:
            break
        if attempt < TRANSIENT_TRIES:
            sleep(2 ** attempt)
    else:
        return REFUSED, f"the registry did not answer for {crate} {version}: {detail}"
    if state != MATCH:
        return state, detail
    status, data = get(f"{STATIC}/{crate}/{crate}-{version}.crate")
    if status != 200:
        return REFUSED, f"the archive crates.io serves for {crate} {version} could not be read (HTTP {status})"
    if sha256(data) != expected:
        return REFUSED, f"the archive crates.io serves for {crate} {version} hashes to {sha256(data)}, not {expected}"
    return MATCH, detail


def publish_one(crate: str, version: str, expected: str, run, get, sleep, log,
                package_dir: pathlib.Path = pathlib.Path("target/package")) -> None:
    state, detail = registry_state(get, sleep, crate, version, expected)
    if state == MATCH:
        log(f"{crate} {version}: already on crates.io with the attested bytes ({expected}); nothing written")
        return
    if state != ABSENT:
        raise Refused(f"{crate} {version}: {detail}")
    if run(["cargo", "package", "-p", crate, "--no-verify", "--locked"]) != 0:
        raise Refused(f"{crate} {version}: `cargo package` failed")
    local = package_dir / f"{crate}-{version}.crate"
    if not local.is_file():
        raise Refused(f"{crate} {version}: `cargo package` wrote no {local}")
    got = sha256(local.read_bytes())
    if got != expected:
        raise Refused(
            f"{crate} {version}: this job packages {got}, not the attested {expected}; nothing uploaded "
            "(a toolchain or lockfile that differs from the package job's changes the archive)"
        )
    for upload in range(1, UPLOADS + 1):
        rc = run(["cargo", "publish", "-p", crate, "--locked"])
        for _ in range(READS):
            state, detail = registry_state(get, sleep, crate, version, expected)
            if state == MATCH:
                log(f"{crate} {version}: published; crates.io holds the attested bytes ({expected})")
                return
            if state != ABSENT:
                raise Refused(f"{crate} {version} after upload {upload}: {detail}")
            if rc != 0:
                break  # nothing landed that a read shows; the retry below decides
            sleep(READ_WAIT)
        if rc == 0:
            raise Refused(
                f"{crate} {version}: `cargo publish` exited 0 but crates.io did not show the version "
                f"in {READS} reads {READ_WAIT}s apart"
            )
        log(f"{crate} {version}: upload {upload} failed and crates.io does not hold the version")
        if upload < UPLOADS:
            sleep(15 * upload)
    raise Refused(f"{crate} {version}: {UPLOADS} uploads failed; crates.io does not hold the version")


def publish(crates: list[str], version: str, artifacts: pathlib.Path, run, get, sleep, log,
            package_dir: pathlib.Path = pathlib.Path("target/package")) -> None:
    sums = read_sums(artifacts, version, crates)
    for crate in crates:
        publish_one(crate, version, sums[crate], run, get, sleep, log, package_dir)


def run_command(cmd: list[str]) -> int:
    print("+ " + " ".join(cmd), flush=True)
    return subprocess.run(cmd, check=False).returncode


def main() -> int:
    if sys.argv[1:] == ["--self-test"]:
        from release_publish_selftest import self_test

        return self_test()
    p = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sub = p.add_subparsers(dest="cmd", required=True)
    pp = sub.add_parser("publish")
    pp.add_argument("--version", required=True)
    pp.add_argument("--artifacts", required=True, type=pathlib.Path)
    pp.add_argument("crates", nargs="+")
    args = p.parse_args()
    from release_publish_selftest import self_test

    if self_test():
        return 1
    try:
        publish(args.crates, args.version, args.artifacts, run_command, http_get, time.sleep,
                lambda m: print(m, flush=True))
    except Refused as e:
        print(f"::error::release_publish: {e}", flush=True)
        print("release_publish: crates after this one were not attempted; nothing was yanked or unyanked")
        return 1
    print(f"release_publish: {len(args.crates)} crate(s) hold their attested bytes on crates.io at {args.version}")
    return 0


if __name__ == "__main__":
    sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
    sys.exit(main())
