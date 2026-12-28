#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""Render Homebrew formula and winget manifests from release CLI checksums.

Reads the draft templates under `packaging/homebrew/` and `packaging/winget/`,
substitutes `@VERSION@` and every `@SHA256_<TARGET>@` placeholder from the
`a2a-rust-cli-v<VERSION>-<target>.{tar.gz,zip}.sha256` files produced by `release.yml`'s
`cli-binaries` job, and writes ready-to-publish packaging files to `--out`.

Fails closed (non-zero exit) when:
  * any expected target checksum file is missing;
  * any checksum is not a valid 64-character hex SHA-256 digest;
  * any `@PLACEHOLDER@` token remains unsubstituted in any rendered file.

Usage:
    python3 scripts/render_packaging.py --version 0.17.0 --checksums dist/ --out dist/packaging
    python3 scripts/render_packaging.py --self-test
"""

from __future__ import annotations

import argparse
import re
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
HEX64 = re.compile(r"^[0-9a-fA-F]{64}$")
UNSUBSTITUTED = re.compile(r"@[A-Z0-9_]+@")
SEMVER = re.compile(r"^[0-9]+\.[0-9]+\.[0-9]+(-[A-Za-z0-9.]+)?(\+[A-Za-z0-9.]+)?$")

TARGETS = (
    ("aarch64-apple-darwin", "tar.gz", "SHA256_AARCH64_APPLE_DARWIN"),
    ("x86_64-unknown-linux-gnu", "tar.gz", "SHA256_X86_64_UNKNOWN_LINUX_GNU"),
    ("aarch64-unknown-linux-gnu", "tar.gz", "SHA256_AARCH64_UNKNOWN_LINUX_GNU"),
    ("x86_64-pc-windows-msvc", "zip", "SHA256_X86_64_PC_WINDOWS_MSVC"),
)


def parse_sha256_file(path: Path) -> str:
    """Extract and validate a 64-hex-char SHA-256 digest from a `.sha256` file."""
    if not path.is_file():
        raise ValueError(f"missing checksum file: {path}")
    text = path.read_text(encoding="utf-8").strip()
    if not text:
        raise ValueError(f"empty checksum file: {path}")
    digest = text.split()[0]
    if not HEX64.match(digest):
        raise ValueError(f"malformed SHA-256 digest in {path}: {digest!r}")
    return digest.lower()


def load_checksums(version: str, checksum_dir: Path) -> dict[str, str]:
    """Load and validate all four target checksums for `version`."""
    digests: dict[str, str] = {}
    for target, archive, key in TARGETS:
        filename = f"a2a-rust-cli-v{version}-{target}.{archive}.sha256"
        digests[key] = parse_sha256_file(checksum_dir / filename)
    return digests


def render_template(src: Path, replacements: dict[str, str], *, uppercase_hashes: bool = False) -> str:
    """Substitute all placeholders and reject any remaining `@...@` tokens."""
    content = src.read_text(encoding="utf-8")
    # Strip the DRAFT banner line from rendered release outputs.
    lines = [
        line
        for line in content.splitlines(keepends=True)
        if not line.startswith("# DRAFT —") and not line.startswith("# placeholder from a release")
    ]
    rendered = "".join(lines)
    for key, value in replacements.items():
        token = f"@{key}@"
        actual = value.upper() if uppercase_hashes and key.startswith("SHA256_") else value
        rendered = rendered.replace(token, actual)
    leftover = UNSUBSTITUTED.findall(rendered)
    if leftover:
        raise ValueError(f"{src.name}: unsubstituted placeholder(s): {', '.join(sorted(set(leftover)))}")
    return rendered


def render_all(version: str, checksum_dir: Path, out_dir: Path, templates_dir: Path | None = None) -> list[Path]:
    """Render Homebrew and winget manifests into `out_dir`."""
    if not SEMVER.match(version):
        raise ValueError(f"invalid version: {version!r}")
    base = templates_dir or (ROOT / "packaging")
    replacements = {"VERSION": version}
    replacements.update(load_checksums(version, checksum_dir))

    written: list[Path] = []
    hb_out = out_dir / "homebrew" / "a2a-rust-cli.rb"
    hb_out.parent.mkdir(parents=True, exist_ok=True)
    hb_out.write_text(
        render_template(base / "homebrew" / "a2a-rust-cli.rb", replacements, uppercase_hashes=False),
        encoding="utf-8",
    )
    written.append(hb_out)

    winget_dir = base / "winget"
    winget_out_dir = out_dir / "winget"
    winget_out_dir.mkdir(parents=True, exist_ok=True)
    for yaml_path in sorted(winget_dir.glob("*.yaml")):
        dest = winget_out_dir / yaml_path.name
        dest.write_text(
            render_template(yaml_path, replacements, uppercase_hashes=True),
            encoding="utf-8",
        )
        written.append(dest)
    return written


def self_test() -> int:
    """Verify happy path and fail-closed error paths on synthetic inputs."""
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        ck = root / "checksums"
        ck.mkdir()
        out = root / "out"
        ver = "0.18.0"
        sample_hashes = {
            "aarch64-apple-darwin": "a" * 64,
            "x86_64-unknown-linux-gnu": "b" * 64,
            "aarch64-unknown-linux-gnu": "c" * 64,
            "x86_64-pc-windows-msvc": "d" * 64,
        }
        for target, archive, _ in TARGETS:
            h = sample_hashes[target]
            (ck / f"a2a-rust-cli-v{ver}-{target}.{archive}.sha256").write_text(
                f"{h}  a2a-rust-cli-v{ver}-{target}.{archive}\n",
                encoding="utf-8",
            )

        written = render_all(ver, ck, out)
        assert len(written) == 4, f"expected 4 rendered files, got {len(written)}"
        hb = (out / "homebrew" / "a2a-rust-cli.rb").read_text(encoding="utf-8")
        assert f'version "{ver}"' in hb
        assert 'class A2aRustCli < Formula' in hb
        assert 'bin.install "a2a-rust-cli"' in hb
        assert f'sha256 "{"a" * 64}"' in hb
        assert f'sha256 "{"b" * 64}"' in hb
        assert f'sha256 "{"c" * 64}"' in hb
        assert not UNSUBSTITUTED.search(hb)

        wg = (out / "winget" / "TomF.A2ACli.installer.yaml").read_text(encoding="utf-8")
        assert f'PackageVersion: "{ver}"' in wg
        assert f'a2a-rust-cli-v{ver}-x86_64-pc-windows-msvc\\a2a-rust-cli.exe' in wg
        assert 'PortableCommandAlias: a2a-rust-cli' in wg
        assert f'InstallerSha256: "{"D" * 64}"' in wg
        assert not UNSUBSTITUTED.search(wg)

        # Defect 1: malformed digest must fail closed.
        bad_ck = root / "bad_ck"
        bad_ck.mkdir()
        for target, archive, _ in TARGETS:
            h = "not-a-sha256" if target == "aarch64-apple-darwin" else sample_hashes[target]
            (bad_ck / f"a2a-rust-cli-v{ver}-{target}.{archive}.sha256").write_text(f"{h}  file\n", encoding="utf-8")
        try:
            render_all(ver, bad_ck, root / "out_bad")
            raise AssertionError("expected ValueError on malformed digest")
        except ValueError as err:
            assert "malformed SHA-256" in str(err)

        # Defect 2: missing target checksum file must fail closed.
        miss_ck = root / "miss_ck"
        miss_ck.mkdir()
        try:
            render_all(ver, miss_ck, root / "out_miss")
            raise AssertionError("expected ValueError on missing checksum")
        except ValueError as err:
            assert "missing checksum file" in str(err)

        # Defect 3: invalid semver must fail closed.
        try:
            render_all("not-a-version", ck, root / "out_ver")
            raise AssertionError("expected ValueError on invalid version")
        except ValueError as err:
            assert "invalid version" in str(err)

    print("render_packaging self-test: 4 of 4 passed")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--self-test", action="store_true", help="Run built-in self-tests and exit.")
    parser.add_argument("--version", help="Release version without leading 'v' (e.g. 0.18.0).")
    parser.add_argument("--checksums", type=Path, help="Directory holding a2a-rust-cli-v<VERSION>-<target>.<ext>.sha256 files.")
    parser.add_argument("--out", type=Path, help="Output directory for rendered manifests.")
    args = parser.parse_args()

    if args.self_test:
        return self_test()
    if not (args.version and args.checksums and args.out):
        parser.error("--version, --checksums, and --out are required unless --self-test is set")
    try:
        written = render_all(args.version, args.checksums, args.out)
    except ValueError as err:
        print(f"error: {err}", file=sys.stderr)
        return 1
    for path in written:
        print(f"rendered {path}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
