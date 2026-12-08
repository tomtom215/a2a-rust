#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""Publishes the release's crates to crates.io: the attested archives' own bytes.

`release.yml`'s package job packages the five crates, writes `SHA256SUMS` and
attests each `.crate`. Until 2026-12-05 the publish job ran `cargo publish`,
and on "already uploaded" `cargo yank --undo || true`, reading nothing back
(P241-02). A first correction read the registry and compared a fresh
`cargo package` with the attested archive before `cargo publish`; but
`cargo publish` packages again while it publishes (cargo 1.100.0 against a
capturing mock registry: an archive left in `target/package` is overwritten
and the fresh one sent), so what it sent could differ from what was attested
and only a read afterwards would notice (REL-2, the maintainer's D3 of
2026-12-05). This script now sends the attested bytes themselves, through the
registry's documented upload request (`PUT /api/v1/crates/new`: a 32-bit
little-endian length, the metadata JSON, a length, the `.crate`), and cargo is
not run. For the whole release first, then each crate in the order given:

  0. Reads `SHA256SUMS`, checks every archive it lists against it, and checks
     the archives as a set (`release_archive.py`: contents, manifest, commit,
     dependencies, lockfile). Any failure: nothing is read or sent.
  1. Reads the registry's record of the version (`/api/v1/crates/C/V`).
     Holding the attested SHA-256, not yanked, its served bytes hashing to it:
     already published, nothing is sent (a resumed release). Absent: go on.
     Anything else (other bytes, yanked, an answer about another crate or
     version, no checksum, an error or a body it cannot read) stops the
     release here, with the crates after it untouched.
  2. Sends the attested archive with the metadata derived from it, with the
     token in `CARGO_REGISTRY_TOKEN` (never printed), to crates.io only; a
     redirect is not followed. Then reads the registry until the version holds
     the attested bytes, in a bounded number of reads. An answer that is lost
     is settled by those reads; a 429 or 5xx is retried only after a read shows
     the version absent; any other refusal stops the release with
     crates.io's reason.

It never yanks or unyanks: either is the maintainer's act (RELEASING.md).

Usage
-----
    scripts/release_publish.py publish --version V --artifacts DIR --commit SHA --lockfile Cargo.lock CRATE...
    scripts/release_publish.py check   --version V --artifacts DIR --commit SHA --lockfile Cargo.lock
    scripts/release_publish.py --self-test

DIR holds the `.crate` files and their `SHA256SUMS`; SHA is the commit they
were built from; Cargo.lock is that commit's. `check` is step 0 alone, with no
network. Both run the self-test first. Exit codes: 0 every crate holds
its attested bytes on crates.io (or, for `check`, the set is sound), 1 not.
"""

from __future__ import annotations

import argparse
import json
import os
import pathlib
import re
import struct
import sys
import time
import urllib.error
import urllib.request

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import release_archive  # noqa: E402  (beside this file)

API = "https://crates.io/api/v1/crates"
API_NEW = "https://crates.io/api/v1/crates/new"
STATIC = "https://static.crates.io/crates"
# crates.io refuses a request with no User-Agent (HTTP 403) and asks automated
# clients to name themselves.
USER_AGENT = "a2a-rust release.yml (https://github.com/tomtom215/a2a-rust)"

UPLOADS = 3          # uploads per crate, each after a read showed the version absent
READS = 12           # registry reads after an upload before its outcome counts as not landed
READ_WAIT = 10       # seconds between those reads
TRANSIENT_TRIES = 3  # tries of one read that met a 429, a 5xx or no answer

# The registry's answers, as `classify` names them.
MATCH, ABSENT, TRANSIENT, REFUSED = "match", "absent", "transient", "refused"


class Refused(Exception):
    """The release stops: the reason is the message."""


sha256 = release_archive.sha256


def read_sums(artifacts: pathlib.Path, version: str, crates: list[str]) -> dict[str, str]:
    """Each listed crate's attested SHA-256, after checking every archive.

    Every line of `SHA256SUMS` must name a `<crate>-<version>.crate` beside it
    that hashes to the line; the crates to publish must all be listed. The
    other archives it lists are the rest of the release, which the set checks
    read (a dependent's lockfile names its siblings' checksums).
    """
    sums_file = artifacts / "SHA256SUMS"
    if not sums_file.is_file():
        raise Refused(f"{sums_file} is missing")
    listed: dict[str, str] = {}
    suffix = f"-{version}.crate"
    for line in sums_file.read_text(encoding="utf-8").splitlines():
        m = re.fullmatch(r"([0-9a-f]{64}) [ *](?:\./)?([^/\s]+\.crate)", line.strip())
        if not m:
            raise Refused(f"{sums_file}: a line that is not `<sha256>  <name>.crate`: {line!r}")
        if not m.group(2).endswith(suffix):
            raise Refused(f"{sums_file}: {m.group(2)} is not at {version}")
        crate = m.group(2)[: -len(suffix)]
        if crate in listed:
            raise Refused(f"{sums_file}: {m.group(2)} is listed twice")
        listed[crate] = m.group(1)
    missing = [c for c in crates if c not in listed]
    if missing:
        raise Refused(f"{sums_file} lists {sorted(listed)}, not the crates to publish at {version}: {missing}")
    for crate, digest in listed.items():
        path = artifacts / f"{crate}{suffix}"
        if not path.is_file():
            raise Refused(f"{path} is missing")
        got = sha256(path.read_bytes())
        if got != digest:
            raise Refused(f"{path} hashes to {got}, not the {digest} SHA256SUMS attests")
    return listed


def attested_set(artifacts: pathlib.Path, version: str, crates: list[str], commit: str,
                 lockfile: pathlib.Path) -> tuple[dict[str, str], dict[str, bytes], dict[str, dict]]:
    """Step 0: the sums, the archives and each one's upload metadata."""
    sums = read_sums(artifacts, version, crates)
    archives = {c: (artifacts / f"{c}-{version}.crate").read_bytes() for c in sums}
    for c, data in archives.items():
        if sha256(data) != sums[c]:  # read again for the bytes kept; the file may not change between
            raise Refused(f"{c}-{version}.crate changed while it was read")
    try:
        metas = release_archive.check_set(archives, version, commit, lockfile.read_bytes())
    except (release_archive.ArchiveError, OSError) as e:
        raise Refused(f"{e}; nothing was read from or sent to crates.io") from e
    return sums, archives, metas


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
    status, data = None, b""
    for attempt in range(1, TRANSIENT_TRIES + 1):
        status, data = get(f"{STATIC}/{crate}/{crate}-{version}.crate")
        if status == 200 or (status is not None and status != 429 and status < 500):
            break
        if attempt < TRANSIENT_TRIES:
            sleep(2 ** attempt)
    if status != 200:
        return REFUSED, f"the archive crates.io serves for {crate} {version} could not be read (HTTP {status})"
    if sha256(data) != expected:
        return REFUSED, f"the archive crates.io serves for {crate} {version} hashes to {sha256(data)}, not {expected}"
    return MATCH, detail



def upload_body(meta: dict, archive: bytes) -> bytes:
    """The documented upload request's body: length, metadata, length, archive."""
    js = json.dumps(meta, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
    return struct.pack("<I", len(js)) + js + struct.pack("<I", len(archive)) + archive


def http_put(url: str, token: str, body: bytes) -> tuple[int | None, bytes]:
    req = urllib.request.Request(url, data=body, method="PUT", headers={
        "Authorization": token,
        "Content-Type": "application/octet-stream",
        "Accept": "application/json",
        "User-Agent": USER_AGENT,
    })
    # A redirect is an answer, not a new destination for the token: urllib
    # follows one only for GET, HEAD or POST (`HTTPRedirectHandler.
    # redirect_request` raises HTTPError for any other method), so a 3xx to
    # this PUT comes back as its status. The self-test's redirect case holds
    # it to that.
    try:
        with urllib.request.urlopen(req, timeout=300) as resp:
            return resp.status, resp.read()
    except urllib.error.HTTPError as e:
        return e.code, e.read()
    except (urllib.error.URLError, TimeoutError, OSError):
        return None, b""


def refusal_detail(body: bytes) -> str:
    try:
        errors = json.loads(body).get("errors") or []
        return "; ".join(str(e.get("detail")) for e in errors if isinstance(e, dict)) or "no detail"
    except (ValueError, AttributeError):
        return "no detail"


def publish_one(crate: str, version: str, expected: str, archive: bytes, meta: dict, put, token, get,
                sleep, log, api: str = API_NEW) -> None:
    state, detail = registry_state(get, sleep, crate, version, expected)
    if state == MATCH:
        log(f"{crate} {version}: already on crates.io with the attested bytes ({expected}); nothing sent")
        return
    if state != ABSENT:
        raise Refused(f"{crate} {version}: {detail}")
    secret = token()
    if not secret:
        raise Refused(f"{crate} {version}: no crates.io token in CARGO_REGISTRY_TOKEN; nothing sent")
    body = upload_body(meta, archive)
    log(f"{crate} {version}: sending the attested archive ({expected}, {len(archive)} bytes) to crates.io")
    for upload in range(1, UPLOADS + 1):
        status, answer = put(api, secret, body)
        if status is not None and 200 <= status <= 299:
            outcome = "accepted"
        elif status is None:
            outcome = "unknown"
        elif status == 429 or 500 <= status <= 599:
            outcome = "transient"
        else:
            outcome = "refused"
        for _ in range(READS):
            state, detail = registry_state(get, sleep, crate, version, expected)
            if state == MATCH:
                log(f"{crate} {version}: published; crates.io holds the attested bytes ({expected})")
                return
            if state != ABSENT:
                raise Refused(f"{crate} {version} after upload {upload}: {detail}")
            if outcome in ("transient", "refused"):
                break  # nothing landed that a read shows; decided below
            sleep(READ_WAIT)
        if outcome == "refused":
            raise Refused(f"{crate} {version}: crates.io refused the upload (HTTP {status}): {refusal_detail(answer)}")
        if outcome == "accepted":
            raise Refused(
                f"{crate} {version}: crates.io accepted the upload but did not show the version "
                f"in {READS} reads {READ_WAIT}s apart"
            )
        log(f"{crate} {version}: upload {upload} {'got no answer' if status is None else f'met HTTP {status}'}, "
            "and crates.io does not hold the version")
        if upload < UPLOADS:
            sleep(15 * upload)
    raise Refused(f"{crate} {version}: {UPLOADS} uploads failed; crates.io does not hold the version")


def publish(crates: list[str], version: str, artifacts: pathlib.Path, commit: str, lockfile: pathlib.Path,
            put, token, get, sleep, log, api: str = API_NEW) -> None:
    sums, archives, metas = attested_set(artifacts, version, crates, commit, lockfile)
    for crate in crates:
        publish_one(crate, version, sums[crate], archives[crate], metas[crate], put, token, get, sleep, log, api)


def main() -> int:
    if sys.argv[1:] == ["--self-test"]:
        from release_publish_selftest import self_test

        return self_test()
    p = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sub = p.add_subparsers(dest="cmd", required=True)
    for name in ("publish", "check"):
        sp = sub.add_parser(name)
        sp.add_argument("--version", required=True)
        sp.add_argument("--artifacts", required=True, type=pathlib.Path)
        sp.add_argument("--commit", required=True)
        sp.add_argument("--lockfile", required=True, type=pathlib.Path)
        sp.add_argument("crates", nargs="+" if name == "publish" else "*")
    args = p.parse_args()
    from release_publish_selftest import self_test

    if self_test():
        return 1
    try:
        if args.cmd == "check":
            sums, _, _ = attested_set(args.artifacts, args.version, args.crates, args.commit, args.lockfile)
            print(f"release_publish: {len(sums)} archive(s) at {args.version} from {args.commit} checked as a set")
            return 0
        publish(args.crates, args.version, args.artifacts, args.commit, args.lockfile, http_put,
                lambda: os.environ.get("CARGO_REGISTRY_TOKEN", "").strip(), http_get, time.sleep,
                lambda m: print(m, flush=True))
    except Refused as e:
        print(f"::error::release_publish: {e}", flush=True)
        print("release_publish: crates after this one were not attempted; nothing was yanked or unyanked")
        return 1
    print(f"release_publish: {len(args.crates)} crate(s) hold their attested bytes on crates.io at {args.version}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
