# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""The release's attested `.crate` archives: checked as a set, and described
as crates.io is sent them.

`release_publish.py` uploads these archives' own bytes (REL-2): `cargo publish`
packages the crate again while it publishes (seen with cargo 1.100.0 against a
capturing mock registry, 2026-12-05: an archive left in `target/package` is
overwritten and the fresh one sent), so it cannot send bytes attested earlier.
Before anything is sent, every archive of the set is read here:

- a gzip tar of regular files, each under `<crate>-<version>/`, with
  `Cargo.toml`, `Cargo.toml.orig`, `Cargo.lock` and `.cargo_vcs_info.json`;
- its manifest names the crate and the version, and every dependency is a
  plain version requirement (no `path`, `git` or other registry), a dependency
  on another `a2a-protocol-*` crate being one of the set at exactly `version`;
- `.cargo_vcs_info.json` names the commit being released, not dirty;
- its `Cargo.lock` resolves only what the workspace `Cargo.lock` approves, at
  the same checksums, and each sibling of the set at the SHA-256 of that
  sibling's attested archive (`cargo package --workspace` records it so).

The metadata sent before the archive is derived from the archive itself,
field for field as cargo's `prepare_transmit` builds it for crates.io
(cargo 0.101.0, `src/ops/registry/cargo_publish.rs`). crates.io reads `name`,
`vers`, `readme` and `readme_file` from it and everything else from the
archive's `Cargo.toml` (`src/controllers/krate/publish.rs`, read 2026-12-05);
the rest is sent as cargo sends it.
"""

from __future__ import annotations

import hashlib
import io
import json
import re
import tarfile
import tomllib

DEP_TABLES = (("dependencies", "normal"), ("dev-dependencies", "dev"), ("build-dependencies", "build"))
NOT_A_VERSION = ("path", "git", "branch", "tag", "rev", "registry", "registry-index")
REQUIRED = ("Cargo.toml", "Cargo.toml.orig", "Cargo.lock", ".cargo_vcs_info.json")
INTERNAL = "a2a-protocol-"


class ArchiveError(Exception):
    """An archive that must not be uploaded: the reason is the message."""


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def read_archive(data: bytes, crate: str, version: str) -> dict[str, bytes]:
    """The archive's files by path under `<crate>-<version>/`."""
    root = f"{crate}-{version}/"
    files: dict[str, bytes] = {}
    try:
        with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz") as tf:
            for m in tf.getmembers():
                parts = m.name.split("/")
                if not m.name.startswith(root) or ".." in parts or "\\" in m.name:
                    raise ArchiveError(f"{m.name}: outside {root}")
                if not m.isreg():
                    raise ArchiveError(f"{m.name}: not a regular file (tar type {m.type!r})")
                rel = m.name[len(root):]
                if rel in files:
                    raise ArchiveError(f"{m.name}: present twice")
                files[rel] = tf.extractfile(m).read()
    except (tarfile.TarError, OSError, EOFError) as e:
        raise ArchiveError(f"not a readable gzip tar archive: {e}") from e
    missing = [f for f in REQUIRED if f not in files]
    if missing:
        raise ArchiveError(f"no {', '.join(missing)}")
    return files


def toml(files: dict[str, bytes], name: str) -> dict:
    try:
        return tomllib.loads(files[name].decode("utf-8"))
    except (UnicodeDecodeError, tomllib.TOMLDecodeError) as e:
        raise ArchiveError(f"{name} cannot be read: {e}") from e


def manifest_deps(manifest: dict):
    """Every dependency: (target or None, kind, key in the manifest, its table)."""
    scopes = [(None, manifest)] + list((manifest.get("target") or {}).items())
    for target, scope in scopes:
        for table, kind in DEP_TABLES:
            for key, spec in (scope.get(table) or {}).items():
                yield target, kind, key, spec if isinstance(spec, dict) else {"version": spec}


def cargo_req(req: str) -> str:
    """A requirement as cargo sends it (semver's `VersionReq` display): each
    comparator without spaces, a bare version taking `^`, joined by `, `."""
    out = []
    for comparator in req.split(","):
        c = re.sub(r"\s+", "", comparator)
        out.append("^" + c if c[:1].isdigit() else c)
    return ", ".join(out)


def new_crate(manifest: dict, files: dict[str, bytes]) -> dict:
    """The metadata JSON cargo sends crates.io for this manifest."""
    pkg = manifest["package"]
    deps = []
    for target, kind, key, spec in manifest_deps(manifest):
        dep = {
            "optional": bool(spec.get("optional", False)),
            "default_features": bool(spec.get("default-features", spec.get("default_features", True))),
            "name": spec.get("package", key),
            "features": list(spec.get("features", [])),
            "version_req": cargo_req(spec["version"]),
            "target": target,
            "kind": kind,
            # None: the dependency is on the registry published to.
            "registry": None,
        }
        if "package" in spec:
            dep["explicit_name_in_toml"] = key
        deps.append(dep)
    readme_file = pkg.get("readme") if isinstance(pkg.get("readme"), str) else None
    readme = None
    if readme_file is not None:
        if readme_file not in files:
            raise ArchiveError(f"its readme {readme_file} is not in the archive")
        try:
            readme = files[readme_file].decode("utf-8")
        except UnicodeDecodeError as e:
            raise ArchiveError(f"its readme {readme_file} is not UTF-8") from e
    return {
        "name": pkg["name"],
        "vers": pkg["version"],
        "deps": deps,
        "features": {k: list(v) for k, v in sorted((manifest.get("features") or {}).items())},
        "authors": list(pkg.get("authors", [])),
        "description": pkg.get("description"),
        "homepage": pkg.get("homepage"),
        "documentation": pkg.get("documentation"),
        "keywords": list(pkg.get("keywords", [])),
        "categories": list(pkg.get("categories", [])),
        "readme": readme,
        "readme_file": readme_file,
        "repository": pkg.get("repository"),
        "license": pkg.get("license"),
        "license_file": pkg.get("license-file"),
        "badges": manifest.get("badges") or {},
        "links": pkg.get("links"),
        "rust_version": pkg.get("rust-version"),
    }


def check_one(crate: str, version: str, archives: dict[str, bytes], commit: str,
              workspace_lock: dict[tuple[str, str], str | None]) -> dict:
    """One archive of the set checked; its upload metadata."""
    files = read_archive(archives[crate], crate, version)
    manifest = toml(files, "Cargo.toml")
    pkg = manifest.get("package") or {}
    if pkg.get("name") != crate or pkg.get("version") != version:
        raise ArchiveError(f"its Cargo.toml is {pkg.get('name')} {pkg.get('version')}, not {crate} {version}")
    for _, kind, key, spec in manifest_deps(manifest):
        name = spec.get("package", key)
        bad = [k for k in NOT_A_VERSION if k in spec]
        if bad or "version" not in spec:
            raise ArchiveError(f"{kind} dependency {key}: {bad or 'no version requirement'}, not a crates.io version")
        if name.startswith(INTERNAL) and (name not in archives or spec["version"] not in (version, f"={version}")):
            raise ArchiveError(f"{kind} dependency {name} {spec['version']!r}: not this release's {name} {version}")
    try:
        vcs = json.loads(files[".cargo_vcs_info.json"])
        git = vcs["git"]
    except (ValueError, KeyError, TypeError) as e:
        raise ArchiveError(".cargo_vcs_info.json names no git commit") from e
    if git.get("sha1") != commit or git.get("dirty"):
        raise ArchiveError(f"built from {git.get('sha1')}{' (dirty)' if git.get('dirty') else ''}, not {commit}")
    for p in toml(files, "Cargo.lock").get("package", []):
        name, ver, checksum = p.get("name"), p.get("version"), p.get("checksum")
        if name in archives:
            if ver != version:
                raise ArchiveError(f"its Cargo.lock has {name} {ver}, not {version}")
            if checksum is not None and checksum != sha256(archives[name]):
                raise ArchiveError(f"its Cargo.lock has {name} at {checksum}, not its attested archive")
        elif (name, ver) not in workspace_lock:
            raise ArchiveError(f"its Cargo.lock has {name} {ver}, which the workspace Cargo.lock does not")
        elif checksum != workspace_lock[(name, ver)]:
            raise ArchiveError(f"its Cargo.lock has {name} {ver} at {checksum}, not the workspace's checksum")
    return new_crate(manifest, files)


def check_set(archives: dict[str, bytes], version: str, commit: str, lockfile: bytes) -> dict[str, dict]:
    """Every archive of the release checked; each crate's upload metadata."""
    try:
        lock = tomllib.loads(lockfile.decode("utf-8"))
    except (UnicodeDecodeError, tomllib.TOMLDecodeError) as e:
        raise ArchiveError(f"the workspace Cargo.lock cannot be read: {e}") from e
    workspace_lock = {(p["name"], p["version"]): p.get("checksum") for p in lock.get("package", [])}
    out = {}
    for crate in archives:
        try:
            out[crate] = check_one(crate, version, archives, commit, workspace_lock)
        except ArchiveError as e:
            raise ArchiveError(f"{crate}-{version}.crate: {e}") from e
    return out
