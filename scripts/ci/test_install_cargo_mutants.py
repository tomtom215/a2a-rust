#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""Behavioural test of scripts/install_cargo_mutants.sh with fake tools (R-034).

The scheduled sweep's shards compiled cargo-nextest from source on every run,
although ci.yml installs it from a checked archive, and rebuilt the patched
cargo-mutants each time (run 46344801784: ~229 s of a shard's setup). This
runs the real installer, on a copy of the real scripts, with `cargo`, `curl`
and `uname` replaced by fakes on PATH that record their arguments, and checks:

  cold            Linux x86_64, nothing installed: the .crate is fetched with
                  its pinned digest and built once; nextest comes from the
                  archive URL with its pinned digest; `cargo install
                  cargo-nextest` never runs; the stamp is written
  warm            the same again: nothing fetched, nothing built
  stale stamp     a stamp naming another patch digest: cargo-mutants rebuilt
  stale binary    the stamp's binary digest is not the installed binary's:
                  rebuilt
  unpatched       a kept binary that fails the patch self-test: rebuilt
  archive digest  the nextest archive is not the pinned one: the install
                  fails, and no source build of nextest is attempted
  crate digest    the .crate is not the pinned one: the install fails before
                  any build
  other platform  Linux aarch64 (no pinned archive): fails naming
                  A2A_NEXTEST_SOURCE_BUILD; with it set to 1, builds nextest
                  from source and succeeds

No network: the fake curl serves files from a fixture directory. The real
release archives are not available offline, so it serves a .crate and a
nextest archive built here, and the copy's patch is a one-line stand-in that
applies to that .crate (applied by the installer's own `patch --fuzz=0`); the
copied installer's CARGO_MUTANTS_SHA256 and the copied install_nextest.sh's
Linux digest are rewritten to the fixtures' digests. The two digest-mismatch
cases leave the pinned digests as committed. Everything else is the committed
scripts, byte for byte.

Usage: scripts/ci/test_install_cargo_mutants.py   (exit 0 all pass, 1 a failure)
"""

from __future__ import annotations

import hashlib
import io
import os
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
VERSION = re.search(r"^CARGO_MUTANTS_VERSION=(\S+)$", (REPO / "scripts/install_cargo_mutants.sh").read_text(),
                    re.M).group(1)
NEXTEST = re.search(r"^CARGO_NEXTEST_VERSION=(\S+)$", (REPO / "scripts/install_cargo_mutants.sh").read_text(),
                    re.M).group(1)

# What the patched build lists for the installer's fixture; the fake binary
# prints it, or (UNPATCHED) prints nothing that the self-test accepts.
PATCHED_LISTING = ("src/lib.rs:7:5: replace alias -> ProbeResult<bool> with Ok(false)\n"
                   "src/lib.rs:11:5: replace boxed -> Pin<Box<dyn Future<Output = bool> + Send + 'a>> "
                   "with Box::pin(async move{false})\n")

FAKE_CARGO = r"""#!/usr/bin/env bash
echo "cargo $*" >> "$FAKE_LOG"
bin="${CARGO_INSTALL_ROOT}/bin"
if [ "$1" = install ] && [ "$4" = --path ]; then
  grep -rqxF -f "$FAKE_MARKER" "$5/src" || { echo "fake cargo: the patch was not applied in $5" >&2; exit 1; }
  mkdir -p "$bin"
  printf '#!/usr/bin/env bash\nif [ -f "$FAKE_UNPATCHED" ]; then echo nothing; else cat "$FAKE_LISTING"; fi\n' \
    > "$bin/cargo-mutants"
  chmod +x "$bin/cargo-mutants"
  exit 0
fi
if [ "$1" = install ] && [ "$4" = cargo-nextest ]; then
  mkdir -p "$bin"
  printf '#!/usr/bin/env bash\necho "cargo-nextest %s (source)"\n' "$6" > "$bin/cargo-nextest"
  chmod +x "$bin/cargo-nextest"
  exit 0
fi
echo "fake cargo: unexpected $*" >&2
exit 1
"""

# Serves `--output FILE URL` from $FAKE_SERVE/<basename of URL>.
FAKE_CURL = r"""#!/usr/bin/env bash
echo "curl $*" >> "$FAKE_LOG"
out= url=
while [ $# -gt 0 ]; do
  case "$1" in --output | -o) out=$2; shift 2 ;; https://*) url=$1; shift ;; *) shift ;; esac
done
src="$FAKE_SERVE/$(basename "$url")"
[ -f "$src" ] || { echo "fake curl: 404 $url" >&2; exit 22; }
cp "$src" "$out"
"""

FAKE_UNAME = r"""#!/usr/bin/env bash
case "$1" in -s) echo "$FAKE_OS" ;; -m) echo "$FAKE_ARCH" ;; -sm) echo "$FAKE_OS $FAKE_ARCH" ;; *) echo "$FAKE_OS" ;; esac
"""


def tar_gz(members: dict[str, bytes]) -> bytes:
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w:gz") as tar:
        for name, data in members.items():
            info = tarfile.TarInfo(name)
            info.size, info.mode = len(data), 0o755
            tar.addfile(info, io.BytesIO(data))
    return buf.getvalue()


# A stand-in for the release and the patch: one source file, and a patch of
# it that adds the line the fake cargo looks for. The installer applies it with
# its own `patch --fuzz=0`, so a patch that does not apply still fails.
STOCK = "fn stock() {}\n// one\n// two\n"
MARKER = "fn patched_by_the_repository() {}"
PATCH = f"""header lines patch(1) ignores
--- a/src/fnvalue.rs
+++ b/src/fnvalue.rs
@@ -1,3 +1,4 @@
 fn stock() {{}}
+{MARKER}
 // one
 // two
"""


class Env:
    def __init__(self, root: Path, *, crate_ok: bool = True, archive_ok: bool = True):
        self.root = root
        self.tree = root / "tree"
        shutil.copytree(REPO / "scripts", self.tree / "scripts",
                        ignore=shutil.ignore_patterns("__pycache__", "mutants", "live", "adversarial", "audit"))
        self.serve = root / "serve"
        self.serve.mkdir()
        (self.tree / f"scripts/cargo-mutants/{VERSION}-result-aliases-and-boxed-futures.patch").write_text(PATCH)
        crate = tar_gz({f"cargo-mutants-{VERSION}/src/fnvalue.rs": STOCK.encode()})
        (root / "marker").write_text(MARKER + "\n")
        (self.serve / f"cargo-mutants-{VERSION}.crate").write_bytes(crate)
        nextest_bin = f'#!/usr/bin/env bash\necho "cargo-nextest {NEXTEST} (archive)"\n'.encode()
        archive = tar_gz({"cargo-nextest": nextest_bin})
        (self.serve / f"cargo-nextest-{NEXTEST}-x86_64-unknown-linux-gnu.tar.gz").write_bytes(archive)
        installer = self.tree / "scripts/install_cargo_mutants.sh"
        nextest_sh = self.tree / "scripts/ci/install_nextest.sh"
        if crate_ok:
            text = installer.read_text()
            installer.write_text(re.sub(r"^CARGO_MUTANTS_SHA256=\S+$",
                                        f"CARGO_MUTANTS_SHA256={hashlib.sha256(crate).hexdigest()}", text, flags=re.M))
        if archive_ok:
            text = nextest_sh.read_text()
            nextest_sh.write_text(re.sub(rf"^(  {re.escape(NEXTEST)}/x86_64-unknown-linux-gnu\) sha=)\S+ ;;$",
                                         rf"\g<1>{hashlib.sha256(archive).hexdigest()} ;;", text, flags=re.M))
        fakes = root / "fakes"
        fakes.mkdir()
        for name, body in (("cargo", FAKE_CARGO), ("curl", FAKE_CURL), ("uname", FAKE_UNAME)):
            (fakes / name).write_text(body)
            (fakes / name).chmod(0o755)
        (root / "listing").write_text(PATCHED_LISTING)
        self.install_root = root / "install"
        self.log = root / "log"
        self.env = dict(os.environ, PATH=f"{fakes}:{os.environ['PATH']}", FAKE_LOG=str(self.log),
                        FAKE_SERVE=str(self.serve), FAKE_LISTING=str(root / "listing"), FAKE_MARKER=str(root / "marker"),
                        FAKE_UNPATCHED=str(root / "unpatched"), FAKE_OS="Linux", FAKE_ARCH="x86_64",
                        CARGO_INSTALL_ROOT=str(self.install_root), FETCH_ATTEMPTS="1", FETCH_RETRY_DELAY="0")
        self.env.pop("A2A_NEXTEST_SOURCE_BUILD", None)

    def run(self, **extra: str) -> tuple[int, str, list[str]]:
        self.log.write_text("")
        proc = subprocess.run(["bash", str(self.tree / "scripts/install_cargo_mutants.sh")],
                              env=dict(self.env, **extra), capture_output=True, text=True, cwd=self.root)
        return proc.returncode, proc.stdout + proc.stderr, self.log.read_text().splitlines()

    @property
    def stamp(self) -> Path:
        return self.install_root / "bin" / "cargo-mutants.a2a-stamp"


def built_mutants(log: list[str]) -> bool:
    return any(line.startswith("cargo install") and "--path" in line for line in log)


def built_nextest(log: list[str]) -> bool:
    return any(line.startswith("cargo install") and "cargo-nextest" in line for line in log)


def fetched(log: list[str], what: str) -> bool:
    return any(line.startswith("curl") and what in line for line in log)


def main() -> int:
    failures: list[str] = []

    def check(case: str, ok: bool, detail: str) -> None:
        print(f"{'ok  ' if ok else 'FAIL'} {case}")
        if not ok:
            failures.append(f"{case}: {detail}")

    with tempfile.TemporaryDirectory() as tmp:
        e = Env(Path(tmp))
        code, out, log = e.run()
        check("cold: installs", code == 0 and "carries the patch" in out, out)
        check("cold: the .crate fetched", fetched(log, f"cargo-mutants-{VERSION}.crate"), "\n".join(log))
        check("cold: cargo-mutants built once", sum(built_mutants([x]) for x in log) == 1, "\n".join(log))
        check("cold: nextest from the pinned archive URL",
              fetched(log, f"releases/download/cargo-nextest-{NEXTEST}/cargo-nextest-{NEXTEST}-x86_64"),
              "\n".join(log))
        check("cold: no cargo install of nextest", not built_nextest(log), "\n".join(log))
        check("cold: the stamp is written", e.stamp.is_file(), out)
        code, out, log = e.run()
        check("warm: nothing fetched or built", code == 0 and not log, "\n".join(log) + out)
        stamp = e.stamp.read_text().splitlines() if e.stamp.is_file() else ["patch ", ""]
        e.stamp.parent.mkdir(parents=True, exist_ok=True)
        e.stamp.write_text(stamp[0].replace("patch ", "patch 0") + "\n" + stamp[1] + "\n")
        code, out, log = e.run()
        check("stale stamp (another patch): rebuilt", code == 0 and built_mutants(log), out)
        e.stamp.write_text(e.stamp.read_text().splitlines()[0] + "\n" + "0" * 64 + "\n")
        code, out, log = e.run()
        check("stale stamp (another binary): rebuilt", code == 0 and built_mutants(log), out)
        (Path(tmp) / "unpatched").write_text("")
        code, out, log = e.run()
        check("unpatched kept binary: rebuilt, then refused", code != 0 and built_mutants(log)
              and "not the patched build" in out, out)

    with tempfile.TemporaryDirectory() as tmp:
        e = Env(Path(tmp), archive_ok=False)
        code, out, log = e.run()
        check("archive digest mismatch: fails", code != 0 and "expected" in out, out)
        check("archive digest mismatch: no source build of nextest", not built_nextest(log), "\n".join(log))

    with tempfile.TemporaryDirectory() as tmp:
        e = Env(Path(tmp), crate_ok=False)
        code, out, log = e.run()
        check("crate digest mismatch: fails before any build", code != 0 and not built_mutants(log)
              and "does not match the pinned SHA-256" in out, out)

    with tempfile.TemporaryDirectory() as tmp:
        e = Env(Path(tmp))
        code, out, log = e.run(FAKE_ARCH="aarch64")
        check("no archive for the platform: fails naming the input", code != 0
              and "A2A_NEXTEST_SOURCE_BUILD=1" in out and not built_nextest(log), out)
        code, out, log = e.run(FAKE_ARCH="aarch64", A2A_NEXTEST_SOURCE_BUILD="1")
        check("no archive, source build asked for: built", code == 0 and built_nextest(log)
              and not fetched(log, "cargo-nextest-"), out)

    for f in failures:
        print(f"test_install_cargo_mutants FAIL: {f}", file=sys.stderr)
    print(f"test_install_cargo_mutants: {len(failures)} failure(s)")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
