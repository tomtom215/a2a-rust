#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""Behavioural test of preflight's toolchain selection (check_toolchain in
scripts/lib/preflight_prechecks.sh, R-029).

Each case runs the real function in a throwaway tree whose
`.github/ci-stable.txt` names the pin, with fake `rustup` and `rustc` first on
PATH. Like rustup's proxy, the fake `rustc` reports the toolchain
RUSTUP_TOOLCHAIN names, or the default when it is unset:

  selects          the pin installed, RUSTUP_TOOLCHAIN unset: it is selected,
                   exit 0, pinned (until 2026-12-02 the default was refused)
  absent           the pin not installed: refused, exit 2, with the command
                   that installs it; nothing installed
  component        the default tier's clippy missing: refused, exit 2, naming
                   `rustup component add`; the quick tier needs rustfmt alone
  explicit_pin     RUSTUP_TOOLCHAIN set to the pin: exit 0, pinned
  msrv             RUSTUP_TOOLCHAIN set to the MSRV: refused, exit 2
  override         the same with PREFLIGHT_ANY_TOOLCHAIN=1: exit 0, and the
                   run is recorded as off the pin
  no_rustup        no rustup: the `rustc` on PATH is judged as it is

Usage: scripts/ci/test_preflight_toolchain.py   (exit 0 all pass, 1 a failure)
"""

from __future__ import annotations

import os
import subprocess
import sys
import tempfile
from pathlib import Path

PRECHECKS = Path(__file__).resolve().parents[2] / "scripts" / "lib" / "preflight_prechecks.sh"
PIN, DEFAULT, MSRV = "1.100.0", "1.97.0", "1.88.0"

RUSTUP = """#!/usr/bin/env bash
case "$1 $2" in
    "toolchain list") for t in $FAKE_TOOLCHAINS; do echo "$t-x86_64-unknown-linux-gnu"; done ;;
    "component list") for c in $FAKE_COMPONENTS; do echo "$c-x86_64-unknown-linux-gnu"; done ;;
    *) echo "fake rustup: unexpected $*" >&2; exit 1 ;;
esac
"""
RUSTC = """#!/usr/bin/env bash
v=${RUSTUP_TOOLCHAIN:-$FAKE_DEFAULT}
case " $FAKE_TOOLCHAINS $FAKE_DEFAULT " in *" $v "*) ;; *) echo "toolchain '$v' is not installed" >&2; exit 1 ;; esac
echo "rustc $v (fake 2026-01-01)"
"""
SCRIPT = """REPO_ROOT=$1; TIER=$2; FORCE=0; source "$3"; check_toolchain
echo "rustup=${RUSTUP_TOOLCHAIN-<unset>} rustc=$PREFLIGHT_TOOLCHAIN_RUSTC pinned=$PREFLIGHT_TOOLCHAIN_PINNED"
"""


def run(tmp: Path, tier: str = "quick", rustup: bool = True, **env: str) -> tuple[int, str]:
    root = tmp / "repo"
    (root / ".github").mkdir(parents=True, exist_ok=True)
    (root / ".github" / "ci-stable.txt").write_text(PIN + "\n")
    bin_dir = tmp / "bin"
    bin_dir.mkdir(exist_ok=True)
    for name, body in (("rustup", RUSTUP), ("rustc", RUSTC)):
        f = bin_dir / name
        if name == "rustup" and not rustup:
            f.unlink(missing_ok=True)
            continue
        f.write_text(body)
        f.chmod(0o755)
    # PATH holds the fakes and the system tools, not ~/.cargo/bin's rustup.
    path = f"{bin_dir}:/usr/bin:/bin"
    base = {k: v for k, v in os.environ.items()
            if k not in ("RUSTUP_TOOLCHAIN", "PREFLIGHT_ANY_TOOLCHAIN", "PATH")}
    full = {**base, "PATH": path, "FAKE_DEFAULT": DEFAULT, "FAKE_TOOLCHAINS": PIN,
            "FAKE_COMPONENTS": "rustfmt clippy rustc cargo", **env}
    r = subprocess.run(["bash", "-c", SCRIPT, "bash", str(root), tier, str(PRECHECKS)],
                       env=full, capture_output=True, text=True)
    return r.returncode, r.stdout + r.stderr


def expect(got: tuple[int, str], code: int, *texts: str) -> str | None:
    status, out = got
    if status != code:
        return f"exit {status}, want {code}: {out.strip()}"
    missing = [t for t in texts if t not in out]
    return f"output lacks {missing}: {out.strip()}" if missing else None


CASES = {
    "selects": lambda t: expect(run(t), 0, f"rustup={PIN} rustc={PIN} pinned=1"),
    "absent": lambda t: expect(run(t, FAKE_TOOLCHAINS=""), 2,
                               f"rustup toolchain install {PIN} --profile minimal -c rustfmt"),
    "component": lambda t: expect(run(t, tier="default", FAKE_COMPONENTS="rustfmt"), 2,
                                  f"rustup component add --toolchain {PIN} clippy")
    or expect(run(t, tier="quick", FAKE_COMPONENTS="rustfmt"), 0, "pinned=1"),
    "explicit_pin": lambda t: expect(run(t, RUSTUP_TOOLCHAIN=PIN), 0, f"rustc={PIN} pinned=1"),
    "msrv": lambda t: expect(run(t, RUSTUP_TOOLCHAIN=MSRV, FAKE_TOOLCHAINS=f"{PIN} {MSRV}"), 2,
                             f"RUSTUP_TOOLCHAIN={MSRV} chose it"),
    "override": lambda t: expect(run(t, RUSTUP_TOOLCHAIN=MSRV, FAKE_TOOLCHAINS=f"{PIN} {MSRV}",
                                     PREFLIGHT_ANY_TOOLCHAIN="1"), 0, f"rustc={MSRV} pinned=0", "off the pin"),
    "no_rustup": lambda t: expect(run(t, rustup=False), 2, f"rustc is {DEFAULT}")
    or expect(run(t, rustup=False, FAKE_DEFAULT=PIN), 0, "pinned=1"),
}


def main() -> int:
    failed = []
    for name, case in CASES.items():
        with tempfile.TemporaryDirectory() as d:
            why = case(Path(d))
        print(f"  {'ok  ' if why is None else 'FAIL'} {name}{'' if why is None else ': ' + why}")
        if why is not None:
            failed.append(name)
    print(f"test_preflight_toolchain: {len(CASES) - len(failed)} of {len(CASES)} passed")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
