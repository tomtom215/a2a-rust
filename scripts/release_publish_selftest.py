# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""`release_publish.py --self-test`: every decision of the publish job, offline.

A fake crates.io (a dict of version records, the two not-found answers crates.io
gives, and the archive each record serves) and a fake cargo (`package` writes an
archive, `publish` changes the fake registry as the case says) drive the real
`publish` function. No request leaves the machine and nothing sleeps. Each case
states the verdict, which `cargo` commands ran, and that none of them yanked or
unyanked.
"""

from __future__ import annotations

import json
import pathlib
import tempfile

import release_publish as rp

V = "0.17.0"
CRATES = ["a2a-protocol-types", "a2a-protocol-net", "a2a-protocol-server"]
GOOD = {c: f"archive of {c}".encode() for c in CRATES}
OTHER = b"some other archive"


class Fake:
    """A registry, a cargo and a clock, for one case."""

    def __init__(self, tmp: pathlib.Path, registry=None, publish=None, local=None, api=None, static=None):
        self.tmp = tmp
        self.registry = dict(registry or {})   # crate -> {"bytes": b, "yanked": bool, "checksum": str?}
        self.publish_mode = dict(publish or {})  # crate -> list of modes, one per upload
        self.local = dict(local or {})            # crate -> bytes `cargo package` writes
        self.api = dict(api or {})                # crate -> list of (status, body) answers given first
        self.static = dict(static or {})          # crate -> (status, bytes) for the archive download
        self.commands: list[list[str]] = []
        self.slept = 0

    def run(self, cmd: list[str]) -> int:
        self.commands.append(cmd)
        verb, crate = cmd[1], cmd[3]
        if verb == "package":
            out = self.tmp / "target" / "package"
            out.mkdir(parents=True, exist_ok=True)
            (out / f"{crate}-{V}.crate").write_bytes(self.local.get(crate, GOOD[crate]))
            return 0
        if verb == "publish":
            modes = self.publish_mode.get(crate, ["lands"])
            mode = modes.pop(0) if len(modes) > 1 else modes[0]
            if mode in ("lands", "lands-rc1"):
                self.registry[crate] = {"bytes": GOOD[crate], "yanked": False}
            elif mode == "lands-other":
                self.registry[crate] = {"bytes": OTHER, "yanked": False}
            return 1 if mode in ("lands-rc1", "fails") else 0
        raise AssertionError(f"unexpected command {cmd}")

    def get(self, url: str):
        if url.startswith(rp.STATIC):
            crate = url.split("/")[-2]
            if crate in self.static:
                return self.static[crate]
            rec = self.registry.get(crate)
            return (200, rec["bytes"]) if rec else (403, b"")
        crate, version = url.split("/")[-2:]
        queued = self.api.get(crate)
        if queued:
            return queued.pop(0)
        rec = self.registry.get(crate)
        if rec is None:
            return 404, json.dumps({"errors": [{"detail": f"crate `{crate}` does not exist"}]}).encode()
        checksum = rec.get("checksum", rp.sha256(rec["bytes"]))
        body = {"version": {"crate": crate, "num": version, "checksum": checksum, "yanked": rec["yanked"]}}
        return 200, json.dumps(body).encode()

    def sleep(self, _s: float) -> None:
        self.slept += 1

    def verbs(self) -> list[str]:
        return [f"{c[1]} {c[3]}" for c in self.commands]


def write_artifacts(tmp: pathlib.Path, sums_override=None, bytes_override=None) -> pathlib.Path:
    art = tmp / "artifacts"
    art.mkdir()
    lines = []
    for c in CRATES:
        (art / f"{c}-{V}.crate").write_bytes((bytes_override or {}).get(c, GOOD[c]))
        lines.append(f"{rp.sha256(GOOD[c])}  ./{c}-{V}.crate")
    (art / "SHA256SUMS").write_text(sums_override if sums_override is not None else "\n".join(lines) + "\n")
    return art


def ok_record(c: str) -> dict:
    return {"bytes": GOOD[c], "yanked": False}


def body(doc) -> bytes:
    return json.dumps(doc).encode()


def cases():
    t, n, s = CRATES
    all_up = ["package", "publish"]
    every = [f"{v} {c}" for c in CRATES for v in all_up]
    # (label, fake kwargs, artifacts kwargs, expected refusal substring or None, expected commands)
    yield "a first release: each crate packaged, uploaded and read back", {}, {}, None, every
    yield ("a resumed release: crates already holding the attested bytes are not written",
           {"registry": {t: ok_record(t), n: ok_record(n)}}, {}, None, [f"package {s}", f"publish {s}"])
    yield "every crate already published: nothing written", {"registry": {c: ok_record(c) for c in CRATES}}, {}, None, []
    yield ("a version holding other bytes stops the release before it",
           {"registry": {t: ok_record(t), n: {"bytes": OTHER, "yanked": False}}}, {}, "not the attested", [])
    yield ("a yanked version is refused, not unyanked",
           {"registry": {t: {"bytes": GOOD[t], "yanked": True}}}, {}, "is yanked", [])
    yield ("a yanked flag that is not a boolean is refused",
           {"registry": {t: {"bytes": GOOD[t], "yanked": None}}}, {}, "is yanked", [])
    yield ("an answer about another crate is refused",
           {"api": {t: [(200, body({"version": {"crate": n, "num": V, "checksum": rp.sha256(GOOD[t]), "yanked": False}}))]}},
           {}, "the answer is about", [])
    yield ("an answer about another version is refused",
           {"api": {t: [(200, body({"version": {"crate": t, "num": "0.16.0", "checksum": rp.sha256(GOOD[t]), "yanked": False}}))]}},
           {}, "the answer is about", [])
    yield ("a record with no checksum is refused",
           {"api": {t: [(200, body({"version": {"crate": t, "num": V, "yanked": False}}))]}}, {}, "no SHA-256 checksum", [])
    yield "a 403 is refused", {"api": {t: [(403, b"forbidden")]}}, {}, "not JSON", []
    yield ("a 404 that is not a not-found answer is refused",
           {"api": {t: [(404, body({"errors": [{"detail": "Not Found"}]}))]}}, {}, "not a not-found", [])
    yield "a body that is not JSON is refused", {"api": {t: [(200, b"<html>")]}}, {}, "not JSON", []
    yield ("an outage that persists is refused",
           {"api": {t: [(503, b"")] * rp.TRANSIENT_TRIES}}, {}, "did not answer", [])
    yield ("an outage that passes is read through",
           {"api": {t: [(503, b""), (None, b"")]}}, {}, None, every)
    yield ("the right checksum over other served bytes is refused",
           {"registry": {t: ok_record(t)}, "static": {t: (200, OTHER)}}, {}, "crates.io serves", [])
    yield ("served bytes that cannot be read are refused",
           {"registry": {t: ok_record(t)}, "static": {t: (404, b"")}}, {}, "could not be read", [])
    yield ("this job packaging other bytes uploads nothing",
           {"local": {n: OTHER}}, {}, "nothing uploaded", [f"package {t}", f"publish {t}", f"package {n}"])
    yield ("an upload whose answer was lost but which landed counts as published",
           {"publish": {t: ["lands-rc1"]}}, {}, None, every)
    yield ("a failed upload is retried only after the registry shows it absent",
           {"publish": {t: ["fails", "lands"]}}, {}, None,
           [f"package {t}", f"publish {t}", f"publish {t}"] + every[2:])
    yield ("uploads that keep failing stop the release, the crates after untouched",
           {"publish": {t: ["fails"]}}, {}, "uploads failed", [f"package {t}"] + [f"publish {t}"] * rp.UPLOADS)
    yield ("an upload that leaves other bytes is refused and stops the release",
           {"publish": {t: ["lands-other"]}}, {}, "not the attested", [f"package {t}", f"publish {t}"])
    yield ("cargo reporting success with nothing on the registry is refused",
           {"publish": {t: ["vanishes"]}}, {}, "did not show the version", [f"package {t}", f"publish {t}"])
    yield ("an archive that does not match SHA256SUMS stops the release before the registry is read",
           {}, {"bytes_override": {n: OTHER}}, "not the", [])
    yield ("SHA256SUMS missing a crate is refused",
           {}, {"sums_override": f"{rp.sha256(GOOD[t])}  ./{t}-{V}.crate\n"}, "not the crates to publish", [])
    yield ("SHA256SUMS listing a crate twice is refused",
           {}, {"sums_override": f"{rp.sha256(GOOD[t])}  ./{t}-{V}.crate\n" * 2}, "listed twice", [])
    yield ("a SHA256SUMS line of another shape is refused",
           {}, {"sums_override": "not a checksum line\n"}, "not `<sha256>", [])


def self_test() -> int:
    failed = total = 0
    for label, fake_kw, art_kw, want_refusal, want_cmds in cases():
        total += 1
        with tempfile.TemporaryDirectory() as d:
            tmp = pathlib.Path(d)
            fake = Fake(tmp, **fake_kw)
            art = write_artifacts(tmp, **art_kw)
            refusal = None
            try:
                rp.publish(CRATES, V, art, fake.run, fake.get, fake.sleep, lambda _m: None, tmp / "target" / "package")
            except rp.Refused as e:
                refusal = str(e)
            problems = []
            if want_refusal is None and refusal is not None:
                problems.append(f"refused: {refusal}")
            if want_refusal is not None and (refusal is None or want_refusal not in refusal):
                problems.append(f"wanted a refusal containing {want_refusal!r}, got {refusal!r}")
            if fake.verbs() != want_cmds:
                problems.append(f"commands {fake.verbs()} != {want_cmds}")
            if any("yank" in " ".join(c) for c in fake.commands):
                problems.append("a command yanked or unyanked")
            if want_refusal is None and any(fake.registry.get(c, {}).get("bytes") != GOOD[c] for c in CRATES):
                problems.append("passed with a crate not holding its attested bytes")
            if problems:
                failed += 1
                print(f"release_publish self-test FAIL: {label}: {'; '.join(problems)}")
    print(f"release_publish self-test: {total - failed} of {total} cases passed")
    return 1 if failed else 0
