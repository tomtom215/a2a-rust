# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""`release_publish.py --self-test`: every decision of the publish job, offline.

Real `.crate` archives (gzip tars a fake release of three crates is built
into, with the manifest, lockfile and VCS record `cargo package` writes) and a
fake crates.io drive the real `publish` function. Registry reads go to a dict;
every upload goes over real HTTP, through `http_put`, to a server on
127.0.0.1 that records the request and applies what the case says it does
(lands, answers 5xx, drops the connection, refuses, redirects). What lands in
the fake registry is the archive the request carried, so each read-back
checks the bytes that left the process, and each request is also checked
directly: method, path, token, content type, body framing, archive bytes
equal to the attested ones and metadata equal to the archive's own. No request
leaves the machine and nothing sleeps. Two fixtures hold the metadata cargo
1.100.0 itself sent for two of the real crates (captured from a mock registry,
2026-12-05), and the derivation must reproduce it.
"""

from __future__ import annotations

import gzip
import http.server
import io
import json
import pathlib
import struct
import tarfile
import tempfile
import threading

import release_archive as ra
import release_publish as rp

V = "0.17.0"
COMMIT = "0123456789abcdef0123456789abcdef01234567"
TOKEN = "cio-selftest-token-never-printed"
CRATES = ["a2a-protocol-types", "a2a-protocol-net", "a2a-protocol-server"]
SERDE_SUM = "a" * 64
WORKSPACE_LOCK = f'''version = 4
[[package]]
name = "serde"
version = "1.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "{SERDE_SUM}"
''' + "".join(f'[[package]]\nname = "{c}"\nversion = "{V}"\n' for c in CRATES)
OTHER = b"some other archive"
FIXTURES = pathlib.Path(__file__).resolve().parent / "release_publish_fixtures"


def tar(crate: str, files: dict[str, bytes], extra=None) -> bytes:
    # gzip's header carries a time; 0 keeps the same files the same bytes, so
    # a case can name an archive of `good` by its SHA-256 (two builds a second
    # apart once differed, and a mutation keyed on that hash changed nothing).
    raw = io.BytesIO()
    with tarfile.open(fileobj=raw, mode="w", format=tarfile.PAX_FORMAT) as tf:
        for name, data in sorted(files.items()):
            info = tarfile.TarInfo(f"{crate}-{V}/{name}")
            info.size = len(data)
            tf.addfile(info, io.BytesIO(data))
        for info in extra or []:
            tf.addfile(info)
    return gzip.compress(raw.getvalue(), mtime=0)


def release(mutate=None, crates=CRATES, commit=COMMIT) -> dict[str, bytes]:
    """The archives (by default the three here), the server's lockfile
    naming the crates before it at their archives' checksums as
    `cargo package --workspace` does; `mutate(crate, files)` may change a
    crate's files (or return extra tar members) first. Also the fixture of
    `prove_workflow_gates_fail.py`'s probe of release.yml's set check."""
    out: dict[str, bytes] = {}
    for i, c in enumerate(crates):
        sibs = crates[:i] if c.endswith("server") else []
        deps = "".join(f'\n[dependencies.{s}]\nversion = "{V}"\n' for s in sibs)
        manifest = (f'[package]\nname = "{c}"\nversion = "{V}"\ndescription = "x"\nlicense = "Apache-2.0"\n'
                    f'readme = "README.md"\nrust-version = "1.94"\n\n[features]\ndefault = []\n'
                    f'\n[dependencies.serde]\nversion = "1"\noptional = true\n{deps}')
        lock = WORKSPACE_LOCK.split('[[package]]\nname = "a2a')[0] + f'[[package]]\nname = "{c}"\nversion = "{V}"\n'
        for s in sibs:
            lock += (f'[[package]]\nname = "{s}"\nversion = "{V}"\n'
                     f'source = "registry+https://github.com/rust-lang/crates.io-index"\nchecksum = "{ra.sha256(out[s])}"\n')
        files = {"Cargo.toml": manifest.encode(), "Cargo.toml.orig": b"[package]\n", "Cargo.lock": lock.encode(),
                 ".cargo_vcs_info.json": json.dumps({"git": {"sha1": commit}, "path_in_vcs": f"crates/{c}"}).encode(),
                 "README.md": f"# {c}\n".encode(), "src/lib.rs": b"//! x\n"}
        extra = mutate(c, files) if mutate else None
        out[c] = tar(c, files, extra)
    return out


class Fake:
    """crates.io for one case: version records read through `get`, uploads
    taken by the HTTP server below as `modes` says."""

    def __init__(self, attested, registry=None, modes=None, api=None, static=None):
        self.attested = attested
        self.registry = {c: dict(r) for c, r in (registry or {}).items()}  # crate -> {"bytes", "yanked", "checksum"?}
        self.modes = {c: list(m) for c, m in (modes or {}).items()}       # crate -> upload outcomes, in order
        self.api = {c: list(a) for c, a in (api or {}).items()}           # crate -> (status, body) answers first
        self.static = {c: (list(v) if isinstance(v, list) else [v]) for c, v in (static or {}).items()}
        self.requests: list[dict] = []
        self.reads = 0
        self.logs: list[str] = []

    def get(self, url: str):
        self.reads += 1
        if url.startswith(rp.STATIC):
            crate = url.split("/")[-2]
            if self.static.get(crate):
                answers = self.static[crate]
                return answers.pop(0) if len(answers) > 1 else answers[0]
            rec = self.registry.get(crate)
            return (200, rec["bytes"]) if rec else (403, b"")
        crate, version = url.split("/")[-2:]
        if self.api.get(crate):
            return self.api[crate].pop(0)
        rec = self.registry.get(crate)
        if rec is None:
            return 404, json.dumps({"errors": [{"detail": f"crate `{crate}` does not exist"}]}).encode()
        body = {"version": {"crate": crate, "num": version, "checksum": rec.get("checksum", ra.sha256(rec["bytes"])),
                            "yanked": rec["yanked"]}}
        return 200, json.dumps(body).encode()

    def mode(self, crate: str) -> str:
        m = self.modes.get(crate, ["lands"])
        return m.pop(0) if len(m) > 1 else m[0]


CASE: dict = {}


class Upload(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_a):
        pass

    def answer(self, status: int, body: bytes = b"{}", location=None):
        self.send_response(status)
        if location:
            self.send_header("Location", location)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        CASE["fake"].requests.append({"method": "GET", "path": self.path})
        self.answer(404)

    def do_PUT(self):
        fake = CASE["fake"]
        data = self.rfile.read(int(self.headers.get("Content-Length", "0")))
        req = {"method": "PUT", "path": self.path, "headers": dict(self.headers.items()), "body": data}
        fake.requests.append(req)
        try:
            jl = struct.unpack("<I", data[:4])[0]
            meta = json.loads(data[4:4 + jl])
            cl = struct.unpack("<I", data[4 + jl:8 + jl])[0]
            req.update(meta=meta, archive=data[8 + jl:8 + jl + cl], framed=8 + jl + cl == len(data))
        except (struct.error, ValueError):
            return self.answer(400, b'{"errors":[{"detail":"unreadable body"}]}')
        crate = meta.get("name")
        mode = fake.mode(crate)
        if mode in ("lands", "lands-500", "lands-drop"):
            fake.registry[crate] = {"bytes": req["archive"], "yanked": False}
        elif mode == "lands-other":
            fake.registry[crate] = {"bytes": OTHER, "yanked": False}
        if mode == "lands-drop":
            self.close_connection = True
            return  # no answer at all
        status = {"lands": 200, "accepted-vanishes": 200, "lands-other": 200, "lands-500": 500, "fails-503": 503,
                  "refuses-400": 400, "redirect": 307}[mode]
        body = b'{"errors":[{"detail":"crate name is reserved"}]}' if mode == "refuses-400" else b"{}"
        self.answer(status, body, location="/steal" if mode == "redirect" else None)


def payload_problems(fake: Fake) -> list[str]:
    out = []
    for r in fake.requests:
        if r["method"] != "PUT" or r["path"] != "/api/v1/crates/new":
            out.append(f"a request other than the upload: {r['method']} {r['path']}")
            continue
        h = {k.lower(): v for k, v in r["headers"].items()}
        if h.get("authorization") != TOKEN or h.get("content-type") != "application/octet-stream":
            out.append("an upload without the token or the content type")
        if not r.get("framed"):
            out.append("an upload body whose lengths do not frame it")
            continue
        c = r["meta"].get("name")
        if c not in fake.attested or r["archive"] != fake.attested[c]:
            out.append(f"{c}: the archive sent is not the attested one")
            continue
        files = ra.read_archive(fake.attested[c], c, V)
        if r["meta"] != ra.new_crate(ra.toml(files, "Cargo.toml"), files) or r["meta"]["vers"] != V:
            out.append(f"{c}: the metadata sent is not the archive's")
    return out


def body(doc) -> bytes:
    return json.dumps(doc).encode()


def cases():
    t, n, s = CRATES
    every = [t, n, s]
    good = release()
    rec = {c: {"bytes": good[c], "yanked": False} for c in CRATES}

    def setf(crate, name, fn):
        def m(c, files):
            if c == crate:
                changed = fn(files[name])
                if changed == files[name]:
                    raise AssertionError(f"the case's change to {crate}'s {name} changed nothing")
                files[name] = changed
        return m

    # (label, fake kwargs, how artifacts differ, expected refusal or None, crates uploaded in order)
    yield "a first release: each crate sent and read back", {}, {}, None, every
    yield "a resumed release: crates already holding the attested bytes are not sent", {"registry": {t: rec[t], n: rec[n]}}, {}, None, [s]
    yield "every crate already published: nothing sent", {"registry": rec}, {}, None, []
    yield "a version holding other bytes stops the release before it", {"registry": {t: rec[t], n: {"bytes": OTHER, "yanked": False}}}, {}, "not the attested", []
    yield "a yanked version is refused, not unyanked", {"registry": {t: {"bytes": good[t], "yanked": True}}}, {}, "is yanked", []
    yield "a yanked flag that is not a boolean is refused", {"registry": {t: {"bytes": good[t], "yanked": None}}}, {}, "is yanked", []
    yield ("an answer about another crate is refused",
           {"api": {t: [(200, body({"version": {"crate": n, "num": V, "checksum": ra.sha256(good[t]), "yanked": False}}))]}}, {}, "the answer is about", [])
    yield ("an answer about another version is refused",
           {"api": {t: [(200, body({"version": {"crate": t, "num": "0.16.0", "checksum": ra.sha256(good[t]), "yanked": False}}))]}}, {}, "the answer is about", [])
    yield "a record with no checksum is refused", {"api": {t: [(200, body({"version": {"crate": t, "num": V, "yanked": False}}))]}}, {}, "no SHA-256 checksum", []
    yield "a 403 is refused", {"api": {t: [(403, b"forbidden")]}}, {}, "not JSON", []
    yield "a 404 that is not a not-found answer is refused", {"api": {t: [(404, body({"errors": [{"detail": "Not Found"}]}))]}}, {}, "not a not-found", []
    yield "a body that is not JSON is refused", {"api": {t: [(200, b"<html>")]}}, {}, "not JSON", []
    yield "an outage that persists is refused", {"api": {t: [(503, b"")] * rp.TRANSIENT_TRIES}}, {}, "did not answer", []
    yield "an outage that passes is read through", {"api": {t: [(503, b""), (None, b"")]}}, {}, None, every
    yield "the right checksum over other served bytes is refused", {"registry": {t: rec[t]}, "static": {t: (200, OTHER)}}, {}, "crates.io serves", []
    yield "served bytes that cannot be read are refused", {"registry": {t: rec[t]}, "static": {t: (404, b"")}}, {}, "could not be read", []
    yield "a transient static.crates.io outage is retried and passes", {"registry": rec, "static": {t: [(503, b""), (None, b""), (200, good[t])]}}, {}, None, []
    yield "a persistent static.crates.io outage is refused", {"registry": {t: rec[t]}, "static": {t: [(503, b"")] * rp.TRANSIENT_TRIES}}, {}, "could not be read", []
    yield "an upload whose answer was lost but which landed counts as published", {"modes": {t: ["lands-drop"]}}, {}, None, every
    yield "an upload answered 500 that landed counts as published", {"modes": {t: ["lands-500"]}}, {}, None, every
    yield "a 503 is retried only after the registry shows the version absent", {"modes": {t: ["fails-503", "lands"]}}, {}, None, [t, t, n, s]
    yield "uploads that keep failing stop the release, the crates after untouched", {"modes": {t: ["fails-503"]}}, {}, "uploads failed", [t] * rp.UPLOADS
    yield "a refused upload stops the release with crates.io's reason", {"modes": {t: ["refuses-400"]}}, {}, "crate name is reserved", [t]
    yield "a redirect is not followed with the token", {"modes": {t: ["redirect"]}}, {}, "HTTP 307", [t]
    yield "an accepted upload that never shows is refused", {"modes": {t: ["accepted-vanishes"]}}, {}, "did not show the version", [t]
    yield "an upload that leaves other bytes is refused and stops the release", {"modes": {t: ["lands-other"]}}, {}, "not the attested", [t]
    yield "no token: nothing sent", {}, {"token": ""}, "no crates.io token", []
    yield "an archive that does not match SHA256SUMS: nothing read or sent", {}, {"bytes": {n: OTHER}}, "not the", []
    yield "SHA256SUMS missing a crate is refused", {}, {"sums": lambda L: L[:1]}, "not the crates to publish", []
    yield "SHA256SUMS listing a crate twice is refused", {}, {"sums": lambda L: L + L[:1]}, "listed twice", []
    yield "a SHA256SUMS line of another shape is refused", {}, {"sums": lambda L: ["not a checksum line"]}, "not `<sha256>", []
    yield "SHA256SUMS naming another version is refused", {}, {"sums": lambda L: [x.replace(V, "0.16.0") for x in L]}, "is not at", []
    yield "a manifest naming another version", {}, {"mutate": setf(n, "Cargo.toml", lambda b: b.replace(V.encode(), b"0.17.1", 1))}, "its Cargo.toml is", []
    yield "a manifest naming another crate", {}, {"mutate": setf(n, "Cargo.toml", lambda b: b.replace(b"protocol-net", b"protocol-nett", 1))}, "its Cargo.toml is", []
    yield "a sibling required at another version", {}, {"mutate": setf(s, "Cargo.toml", lambda b: b.replace(f'[dependencies.{t}]\nversion = "{V}"'.encode(), f'[dependencies.{t}]\nversion = "0.16.0"'.encode()))}, "not this release's", []
    yield "a dependency by path", {}, {"mutate": setf(s, "Cargo.toml", lambda b: b + b'path = "../x"\n')}, "not a crates.io version", []
    yield "an archive built from another commit", {}, {"mutate": setf(n, ".cargo_vcs_info.json", lambda b: b.replace(COMMIT.encode(), b"f" * 40))}, "built from", []
    yield "an archive built from a dirty tree", {}, {"mutate": setf(n, ".cargo_vcs_info.json", lambda b: b.replace(b'"git": {', b'"git": {"dirty": true, '))}, "(dirty)", []
    yield "a lockfile naming a sibling at other bytes", {}, {"mutate": setf(s, "Cargo.lock", lambda b: b.replace(ra.sha256(good[t]).encode(), b"b" * 64))}, "not its attested archive", []
    yield "a lockfile resolving what the workspace does not", {}, {"mutate": setf(t, "Cargo.lock", lambda b: b.replace(b'"1.0.0"', b'"1.0.1"'))}, "does not", []
    yield "a lockfile at another checksum than the workspace's", {}, {"mutate": setf(t, "Cargo.lock", lambda b: b.replace(SERDE_SUM.encode(), b"c" * 64))}, "not the workspace's checksum", []
    yield "a readme the archive does not hold", {}, {"mutate": setf(t, "README.md", lambda b: None)}, "readme", []
    yield "an archive missing its lockfile", {}, {"mutate": setf(t, "Cargo.lock", lambda b: None)}, "no Cargo.lock", []

    def outside(c, files):
        if c == t:
            info = tarfile.TarInfo("elsewhere/x")
            return [info]

    def link(c, files):
        if c == t:
            info = tarfile.TarInfo(f"{t}-{V}/link")
            info.type, info.linkname = tarfile.SYMTYPE, "/etc/passwd"
            return [info]
    yield "a member outside the crate's directory", {}, {"mutate": outside}, "outside", []
    yield "a member that is not a regular file", {}, {"mutate": link}, "not a regular file", []
    yield "an archive that is not a gzip tar", {}, {"raw": {t: b"\x1f\x8b junk"}}, "not a readable gzip", []


def run_case(server_url, fake_kw, art_kw, tmp: pathlib.Path):
    def mutate(c, files):
        extra = (art_kw["mutate"])(c, files) if "mutate" in art_kw else None
        for k in [k for k, v in files.items() if v is None]:
            del files[k]
        return extra
    archives = release(mutate)
    archives.update(art_kw.get("raw", {}))
    attested = dict(archives)
    art = tmp / "artifacts"
    art.mkdir()
    lines = []
    for c in CRATES:
        lines.append(f"{ra.sha256(archives[c])}  ./{c}-{V}.crate")
        (art / f"{c}-{V}.crate").write_bytes(art_kw.get("bytes", {}).get(c, archives[c]))
    lines = art_kw["sums"](lines) if "sums" in art_kw else lines
    (art / "SHA256SUMS").write_text("\n".join(lines) + "\n")
    (tmp / "Cargo.lock").write_text(WORKSPACE_LOCK)
    fake = Fake(attested, **fake_kw)
    CASE["fake"] = fake
    token = art_kw.get("token", TOKEN)
    refusal = None
    try:
        rp.publish(CRATES, V, art, COMMIT, tmp / "Cargo.lock", rp.http_put, lambda: token, fake.get,
                   lambda _s: None, fake.logs.append, api=f"{server_url}/api/v1/crates/new")
    except rp.Refused as e:
        refusal = str(e)
    return fake, refusal


def fidelity_problems() -> list[str]:
    out = []
    for d in sorted(FIXTURES.iterdir()):
        files = {"Cargo.toml": (d / "manifest.toml").read_bytes(), "README.md": (d / "README.md").read_bytes()}
        cargo = json.loads((d / "cargo-1.100.0-upload-metadata.json").read_text(encoding="utf-8"))
        for dep in cargo["deps"]:  # sent to a mock registry; to crates.io itself cargo sends None
            dep["registry"] = None if dep["registry"] == "https://github.com/rust-lang/crates.io-index" else dep["registry"]
        if ra.new_crate(ra.toml(files, "Cargo.toml"), files) != cargo:
            out.append(f"{d.name}: the metadata derived from the archive is not what cargo 1.100.0 sent")
    return out if len(list(FIXTURES.iterdir())) == 2 else out + ["the two cargo fixtures are not both present"]


def self_test() -> int:
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Upload)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    url = f"http://127.0.0.1:{server.server_address[1]}"
    failed = total = 0
    try:
        for label, fake_kw, art_kw, want_refusal, want_sent in cases():
            total += 1
            with tempfile.TemporaryDirectory() as d:
                fake, refusal = run_case(url, fake_kw, art_kw, pathlib.Path(d))
            problems = payload_problems(fake)
            sent = [r["meta"]["name"] for r in fake.requests if "meta" in r]
            if want_refusal is None and refusal is not None:
                problems.append(f"refused: {refusal}")
            if want_refusal is not None and (refusal is None or want_refusal not in refusal):
                problems.append(f"wanted a refusal containing {want_refusal!r}, got {refusal!r}")
            if sent != want_sent:
                problems.append(f"uploads {sent} != {want_sent}")
            if any(TOKEN in m for m in fake.logs + [refusal or ""]):
                problems.append("the token was printed")
            if want_refusal is None and any(fake.registry.get(c, {}).get("bytes") != fake.attested[c] for c in CRATES):
                problems.append("passed with a crate not holding its attested bytes")
            if "mutate" in art_kw or "sums" in art_kw or "bytes" in art_kw or "raw" in art_kw:
                if fake.reads:
                    problems.append(f"read the registry {fake.reads} time(s) after a defective artifact")
            if problems:
                failed += 1
                print(f"release_publish self-test FAIL: {label}: {'; '.join(problems)}")
        total += 1
        problems = fidelity_problems()
        if problems:
            failed += 1
            print(f"release_publish self-test FAIL: cargo fidelity: {'; '.join(problems)}")
    finally:
        server.shutdown()
    print(f"release_publish self-test: {total - failed} of {total} cases passed")
    return 1 if failed else 0
