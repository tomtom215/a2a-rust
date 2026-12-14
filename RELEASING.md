<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# Releasing

This document describes the release process for the `a2a-rust` workspace.

## Prerequisites

- Commit access to `main`
- **crates.io Trusted Publishing** configured for each of the seven crates
  (one-time, per crate, by a crate owner): on crates.io open the crate →
  *Settings* → *Trusted Publishing* → *Add a new GitHub publisher* with
  repository owner `tomtom215`, repository `a2a-rust`, workflow filename
  `release.yml`, environment `crates-io`. The `publish` job then exchanges
  its GitHub OIDC token for a short-lived crates.io token
  (`rust-lang/crates-io-auth-action`); no long-lived secret is involved.
- Until every crate has a trusted publisher, the `CARGO_REGISTRY_TOKEN`
  secret in the `crates-io` GitHub environment is the fallback. The job
  prints a warning when it falls back and fails if neither credential is
  available. Delete the secret once the fallback has not been used for a
  release.
- All CI checks passing on `main`
- No `protoc` install is needed: the `grpc` feature builds against the vendored `protoc-bin-vendored` binary

## Workspace crate dependency order

Publishing must happen in topological order of **all** dependency edges —
including dev-dependencies, because `cargo package` keeps versioned
`path + version` dev-dependencies in the published manifest, where they name
crates.io versions:

1. `a2a-protocol-types` — no workspace dependencies
2. `a2a-protocol-net` — no workspace dependencies (the outbound-HTTP
   primitives client and server share; added after 0.16.0 was published,
   X4-26). It has never been published, and a Trusted Publishing token cannot
   create a crate (crates.io's `src/controllers/krate/publish.rs`, read
   2026-12-05: "Trusted Publishing tokens do not support creating new
   crates"), so the publish job would stop at `a2a-protocol-net`, before
   server, client and sdk, with nothing after it written. The first release
   that carries it publishes it by hand, the release's own attested archive
   and no placeholder version (the maintainer's D2 and D3, 2026-12-05), after
   the package job has attested the release and before the publish job is
   approved:
   1. Download the run's `release-artifacts` (`gh run download RUN_ID --name
      release-artifacts --dir release-artifacts`) and verify every archive's
      provenance: `gh attestation verify release-artifacts/<crate>-<version>.crate
      --repo tomtom215/a2a-rust` for each, and `cd release-artifacts &&
      sha256sum -c SHA256SUMS`.
   2. From a clean checkout of the tag, with a crates.io token limited to
      publishing new crates (`EndpointScope::PublishNew` in crates.io's
      source) for `a2a-protocol-net` alone, with the shortest expiry crates.io
      offers, read into the environment without echo or history
      (`read -rs CARGO_REGISTRY_TOKEN && export CARGO_REGISTRY_TOKEN`):

      ```sh
      python3 scripts/release_publish.py publish --version <version> \
        --artifacts release-artifacts --commit "$(git rev-parse HEAD)" \
        --lockfile Cargo.lock a2a-protocol-net
      ```

      It is the publish job's own path: it checks all five archives as a set
      against the tag and its `Cargo.lock`, reads crates.io immediately before
      sending (the name and version must be absent), sends the attested
      archive's bytes, and reads crates.io back until it holds them. Then
      `unset CARGO_REGISTRY_TOKEN` and revoke the token on crates.io.
   3. Independently of the script: the SHA-256 in
      `https://crates.io/api/v1/crates/a2a-protocol-net/<version>` and of the
      file `https://static.crates.io/crates/a2a-protocol-net/a2a-protocol-net-<version>.crate`
      must both be the one `SHA256SUMS` lists.
   4. Add the crate's trusted publisher (*Prerequisites*), then approve the
      publish job. It reads `a2a-protocol-net`, finds the attested bytes and
      sends nothing for it; any other bytes stop the release there.
3. `a2a-protocol-extensions` — depends on `a2a-protocol-types` (first-time
   publish follows the same `EndpointScope::PublishNew` steps above)
4. `a2a-protocol-telemetry` — depends on `a2a-protocol-net` (first-time publish
   follows the same `EndpointScope::PublishNew` steps above)
5. `a2a-protocol-server` — depends on `a2a-protocol-types`,
   `a2a-protocol-extensions`, `a2a-protocol-net`, and `a2a-protocol-telemetry`
6. `a2a-protocol-client` — depends on `a2a-protocol-types`,
   `a2a-protocol-extensions`, and `a2a-protocol-net`; **dev-depends on
   `a2a-protocol-server`** (integration tests), so server must already be on
   crates.io
7. `a2a-protocol-sdk` — depends on types, extensions, server, and client

The edges are `cargo metadata`'s, every kind included. Re-derive them before a
release that adds or moves a workspace dependency:

```sh
cargo metadata --no-deps --format-version 1 | python3 -c 'import json,sys; m=json.load(sys.stdin); p={x["name"]: x for x in m["packages"] if x["name"].startswith("a2a-protocol") and x.get("publish") is None}; [print(n, sorted({(d["name"], d["kind"] or "normal") for d in p[n]["dependencies"] if d["name"] in p})) for n in sorted(p)]'
```

This matches the order used by `.github/workflows/release.yml`. Publishing
client before server fails: the client's versioned dev-dependency on the
not-yet-published server cannot be resolved from the index.

### What this means for a local pre-flight

Use `cargo package --workspace`, **not** `cargo package -p <crate>`. The
workspace form resolves sibling `path + version` dependencies against the local
crates; the per-crate form resolves them against the crates.io index, which does
not yet carry the new version, so it fails with:

```
failed to select a version for the requirement `a2a-protocol-types = "^0.9.0"`
candidate versions found which didn't match: 0.8.0, 0.7.0, ...
```

That is not a broken manifest — it is the per-crate form asking the registry a
question only the registry can answer after publication. `ci.yml` and
`release.yml` both use the workspace form for exactly this reason.

Every `publish = false` member must be `--exclude`d, because such crates depend
on their siblings by bare `path` with no version, and packaging rejects that.
The list is duplicated across `ci.yml`, `release.yml` and this file, so adding a
new example silently breaks packaging — which is what
`scripts/check_package_excludes.py` now prevents.

## Release checklist

### 1. Prepare the release

```bash
# Create a release branch
git checkout -b release/vX.Y.Z main

# Update the version in every publishable crate's Cargo.toml and the CLI's
# (they must all match; release.yml's "Verify all crate versions match tag"
# reads exactly these):
# crates/a2a-protocol-types/Cargo.toml
# crates/a2a-protocol-net/Cargo.toml
# crates/a2a-protocol-extensions/Cargo.toml
# crates/a2a-protocol-telemetry/Cargo.toml
# crates/a2a-protocol-client/Cargo.toml
# crates/a2a-protocol-server/Cargo.toml
# crates/a2a-protocol-sdk/Cargo.toml
# tools/a2a-cli/Cargo.toml  (unpublished; its release binaries report this)
# crates/a2a-protocol-discovery stays `publish = false` and is not released.
#
# ...and the inter-crate *dependency pins*, the further version strings in
# those same manifests, which are NOT what release.yml checks — it
# reads only the first `^version` line per manifest. Leaving them stale does
# not fail the release and does not fail the build, because `version =
# "X.Y.Z"` means `^X.Y.Z`. What it does is publish, say, an sdk X.Y.Z+1 that
# declares a dependency on server X.Y.Z, so a consumer who bumps only the sdk
# against an existing lockfile keeps the old server and never receives the
# fix. On a patch release whose whole content is a server fix, that defeats
# the release. Find them all with:
#     git grep -n 'a2a-protocol-\(types\|net\|extensions\|telemetry\|client\|server\|sdk\)\s*=' -- crates
#
# Then refresh every tracked lockfile (those that depend on the crates carry
# their versions):
#     for l in $(git ls-files '*Cargo.lock'); do
#       (cd "$(dirname "$l")" && cargo metadata --format-version 1 >/dev/null)
#     done
#     ./scripts/check_lockfiles.sh     # the same check CI runs
# The loop named four directories until 0.17.0, whose bump found
# benches/sdk-comparison/harness/agent-a2a-rust/Cargo.lock stale as well.
# This said "BOTH" and named two until 2026-09-24, by which point
# itk/Cargo.lock pinned 0.11.0 against 0.13.0 manifests and the upstream
# a2a-itk harness (which builds with --locked) could not build our agent. It
# then said "THREE" for a day, until the 0.14.0 bump found fuzz/Cargo.lock
# stale as well; the loop and the check leave no count to go wrong.

# On a MINOR release, the dependency snippets in prose move too — every
# `a2a-protocol-* = "X.Y"` a reader is told to copy, in the root README, the
# crates README, the book and two module docs. They name the release *line*,
# not the patch, so a patch release changes none of them. This one is checked:
#     python3 scripts/check_doc_versions.py
# It fails CI until they match and names every site, so it is a to-do list
# rather than something to remember. It went unchecked until 0.12.1, by which
# point 28 snippets across 14 files named 0.7, 0.8 or 0.11.

# If this release changes an extension or a binding this SDK defines in a
# way an older peer cannot follow, give it a new URI, and keep serving the
# old one while peers move (spec §4.6.3: "A new URI MUST be created for
# breaking changes to an extension"; §5.8, the same for a binding). The
# URIs are the `*_EXTENSION_URI` constants and `WEBSOCKET_BINDING_URI` in
# crates/a2a-protocol-types/src, all `/v1`; find them with
#     git grep -n '_URI: &str = "https://a2a-rust.com' -- crates
# Noticing is checked: each URI is pinned to a snapshot of its wire contract
# (keys, field and variant names, tokens, sample values, the binding's
# frames), and a change to one with its URI unchanged fails CI —
#     cargo test -p a2a-protocol-types --all-features --test uri_contracts
#     cargo test -p a2a-protocol-server --features websocket --test uri_contract_websocket
# Deciding is not: a person reads the diff the failure prints and either
# bumps the URI (breaking) or re-blesses the snapshot with
# A2A_BLESS_URI_CONTRACTS=1 on the same command (not breaking, e.g. a new
# optional field), saying why in the commit. Snapshots: tests/golden/uri_contracts/
# in each crate. Read the CHANGELOG's Breaking Changes for anything that
# touches them too: a meaning can change with no byte of the wire changing.

# Update ROADMAP.md's "Current release:" line, and add a section to
# book/src/reference/changelog.md — neither is checked by anything, and both
# have rotted before.

# Update CHANGELOG.md: move [Unreleased] content to [X.Y.Z] with date
# (the heading must be `## [X.Y.Z] - YYYY-MM-DD` — the release workflow
# rejects undated headings). Add new empty [Unreleased] section.

# Generate the release evidence manifest at the commit you are about to tag, and
# keep it with the release (attach it to the GitHub release; do not commit it, since
# a manifest cannot name the commit that adds it). It ties the tree to its lockfile
# and waiver hashes, the advisory waivers and their reasons, the deployment profiles
# and feature names, the findings register's counts and open rows, the measured
# limits of docs/readiness-bar.md, the unreleased breaking changes, and the exit
# status of the static gates:
#     scripts/release_evidence.py generate --run-gates --out release-evidence.json
#     scripts/release_evidence.py verify release-evidence.json --head
# `verify` says the manifest still describes that commit, not that the commit is
# good. release.yml's package job runs both on the tagged commit and attaches
# the manifest to the release (since 2026-11-13); run them by hand first to see
# what it will see.

# Update CITATION.cff: set `version` and `date-released` to the new release
# (validated against the tag by the release workflow)

# Update SECURITY.md: make sure the Supported Versions table covers the
# new minor line (validated by the release workflow)

# Regenerate docs/provenance-manifest.md and commit it. THIS IS A HARD GATE:
#     scripts/provenance_manifest.sh HEAD
#
# `.github/workflows/release.yml:100` runs
# `./scripts/check_provenance_manifest.py "$GITHUB_SHA"`, and that check
# passes only when the tagged tree differs from the manifest's pinned commit
# by *nothing but the manifest itself*. `ci.yml` does not run it, so a stale
# manifest never reddens a content pull request — it fails the tag, after the
# tag exists. Check it before you tag:
#     python3 scripts/check_provenance_manifest.py "$(git rev-parse HEAD)"
#
# ORDERING CONSTRAINT — this is the part that bites. Regenerating the manifest
# must be the LAST substantive change before the tag. Anything committed after
# it (another fix, a doc touch, a bot pushing benchmark results to `main`)
# re-breaks the gate, because that file now differs from the pinned commit too.
# That is why 0.12.1 shipped as two pull requests, content then prep, with the
# manifest regenerated in the prep commit (docs/handoff-history.md, "0.12.1").
# One pull request works as well, and 0.14.0 shipped that way (0.15.0 was
# prepared that way): the content commits, then the prep commit, then the
# manifest commit, last; merged with a merge commit, never squashed (a squash
# leaves the pinned commit outside `main`'s history); and the tag cut on that
# merge commit before any bot push lands on `main`. The
# v0.11.0 tag died on 2026-08-30 to the other half of the same rule: the
# manifest was regenerated before a benchmark bot push landed, so it pinned a
# tree the release no longer had. Wait for automation to settle, regenerate,
# then tag.

# Verify everything builds and passes
cargo fmt --all
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps

# Verify packaging (mirror the exclude list in ci.yml / release.yml exactly)
cargo package --workspace --exclude a2a-example-harness --exclude hello-agent --exclude a2a-book-tests --exclude echo-agent --exclude agent-team --exclude multi-lang-team --exclude rig-a2a-agent --exclude mcp-a2a-agent --exclude a2a-mcp-bridge --exclude resilient-agent --exclude swarm --exclude langfuse-agent --exclude tool-loop-agent --exclude live-model --exclude a2a-tck-sut --exclude a2a-benchmarks --exclude a2a-cli --exclude a2a-protocol-discovery
```

### 2. Merge to main

```bash
git add -A && git commit -m "chore: prepare release vX.Y.Z"
# Open PR, get review, merge to main
```

### 3. Tag and push

```bash
git checkout main && git pull
git tag -s vX.Y.Z -m "Release vX.Y.Z"   # signed; -s implies -a
scripts/verify_tag_signature.sh vX.Y.Z   # the check release.yml will run
git push origin vX.Y.Z
```

**The tag must be signed** (since 2026-10-08), by an SSH or OpenPGP key
listed in [`.github/release-signers/`](.github/release-signers/README.md) on
`main`, and must point at a commit on `main`. `release.yml` refuses anything
else before building. The directory holds the maintainer's SSH key (added for
0.15.0, the first release the gate can pass); the README there has the
commands for adding another.

> **Known gap — the first ten tags do not match this step.** Ten release
> tags (`v0.2.0` … `v0.7.0`) are *lightweight*: bare refs to a commit,
> with no tagger, no date, and no signature. `git cat-file -t v0.7.0` prints
> `commit`, not `tag`. The `-a` above was documented but not applied in
> practice — creating a release through the GitHub UI produces a lightweight
> tag, which is the likely cause.
>
> Consequences, so nobody assumes more than is true:
> * A tag alone does not attest who cut the release, or when.
> * Nothing here is GPG/SSH-signed, so `git tag -v` cannot verify any release.
> * Adopters needing a verifiable link from a version to this repository must
>   use the build provenance attestations the release workflow attaches
>   (`gh attestation verify`, step 3 below), which *are* signed, rather than
>   the tag.
>
> Using `-a` as written fixes this for future releases; it does not
> retroactively fix the ten existing tags, and re-tagging published releases
> would move refs that downstreams may already pin. Adopting signed tags
> (`git tag -s`) is a separate, unmade decision — it needs a maintainer key
> and a documented way for adopters to obtain it. Tracked in
> [`ROADMAP.md`](ROADMAP.md).
>
> **Enforced since 2026-08-10.** The `-a` above was an instruction with
> nothing behind it, which is how ten lightweight tags got pushed past a
> documented step. `release.yml`'s validate job now runs `git cat-file -t` on
> the pushed tag and fails the release if it is not a `tag` object, with the
> delete-and-recreate commands in the error. Creating the release through the
> GitHub UI will now stop the workflow rather than quietly produce an
> eleventh lightweight tag.
>
> **And it worked.** The two releases cut since — `v0.8.0` and `v0.9.0` — are
> both annotated tag objects, the first two in this project's history that
> record a tagger and a date. Neither is signed; that half is still open.
>
> That check deliberately did **not** require a signature: a gate for a key
> that did not exist could never fail, and would have read as signing
> coverage this project did not have.
>
> **Superseded 2026-10-08: signatures are required.** The maintainer chose
> their own SSH or OpenPGP key over keyless signing or provenance alone.
> `scripts/verify_tag_signature.sh` verifies the tag against
> `.github/release-signers/` as it stands on `main`, failing closed when no
> key is configured; its `--self-test`, run by the same step, proves it
> refuses an unsigned tag, a lightweight tag, a tag signed by any other key,
> and an OpenPGP key that is present but not listed by fingerprint. The ten
> lightweight and the annotated-but-unsigned tags before this stay as they
> are; re-tagging published releases would move refs downstreams pin.

This triggers the release workflow (`.github/workflows/release.yml`) which:

1. **Validates** that the publishable crates' versions (types, net, server, client, sdk) and `tools/a2a-cli`'s match the tag and CHANGELOG entry
   exists, and that the tag publishes what its notes describe (below)
2. **Runs CI** (fmt, clippy, test, doc, MSRV check) and **security audit** (cargo-deny).
   This is a reduced copy of `ci.yml`, so it also **requires `ci.yml` to have
   passed for the tagged commit** (job `ci-evidence`, `scripts/ci_evidence.py`):
   the newest completed `push` or `workflow_dispatch` run of `ci.yml` for that
   exact SHA must have concluded `success` with no job failed, cancelled or
   timed out. A `pull_request` run does not count (it tested a merge with
   `main`). Skipped jobs are listed. Tag only after `main`'s CI is green on the
   commit; a red or unfinished run fails the release before anything is built
3. **Packages** all crates with SLSA build provenance attestation and a
   CycloneDX SBOM attestation per crate, after writing and verifying the
   **release evidence manifest** (`scripts/release_evidence.py generate
   --run-gates`, then `verify --head`): it fails if a static gate it runs does
   not exit 0. The manifest (`release-evidence.json`) and the CI evidence
   (`ci-evidence.json`) are attached to the GitHub release
4. **Runs the A2A conformance suite (ACTS)** on the tagged commit over every
   binding (`acts.yml`), fails on any failed or errored test, and attests the
   summary onto each `.crate` (predicate type
   `https://a2a-rust.com/attestations/acts-conformance/v1`; verify with
   `gh attestation verify <crate>.crate -R tomtom215/a2a-rust --predicate-type …`).
   The GitHub release, and so the publish, waits on it
5. **Runs a publish dry run** to verify packages are publishable
6. **Creates a GitHub Release** with notes extracted from CHANGELOG.md and attached `.crate` artifacts. GitHub refuses a release body over 125,000 characters, so a section longer than 120,000 is released as its Known Limitations, Breaking Changes, Deprecated and Security sections plus a link to the whole section at the tag (0.15.0's section is about 289,000)
7. **Publishes to crates.io** in dependency order (requires `crates-io` environment approval; authenticates with Trusted Publishing, falling back to the environment secret), through `scripts/release_publish.py`. It first checks the attested archives as a set (`scripts/release_archive.py`: their files, manifests, the tagged commit, their dependencies on one another at this version, and each one's `Cargo.lock` against the tag's, each sibling at its archive's SHA-256), the check the package job also ran before attesting them. Then, for each crate, it reads crates.io, sends the attested archive's own bytes through crates.io's documented upload request with the metadata derived from that archive (no `cargo publish`, which would package the crate again: REL-2), and passes the crate only when the registry holds those bytes (its SHA-256 in the version record and in the bytes crates.io serves), not yanked. A version already holding the attested bytes is not written again; one holding other bytes, yanked, or an answer the script cannot read stops the release there. It never yanks or unyanks (until 2026-12-05 the job unyanked on "already uploaded" and reported success without reading the registry)
8. **Publishes the `deploy-agent` image** to `ghcr.io/tomtom215/a2a-rust/deploy-agent:<version>` once the GitHub release exists (job `deploy-agent-image`; set the repository variable `PUBLISH_DEPLOY_AGENT_IMAGE` to `false` to skip it). Built from the tagged tree with `examples/deploy-agent/Dockerfile`, tagged with the version only (no `latest`), with BuildKit's SBOM and maximum provenance in the image index and a Sigstore-signed build-provenance attestation stored beside it; the job verifies that attestation with `gh attestation verify` before it finishes. `examples/deploy-agent/deployment.yaml` names this image at the workspace version, so a release bumps that line with the version (`scripts/check_doc_versions.py` is the gate)

### The tag must be the release-preparation commit

`v0.13.0` was tagged on the merge of #138 instead of on its release
preparation, and shipped nineteen changes — one breaking — that the tagged
`CHANGELOG.md` still listed under `[Unreleased]` and the release notes never
mentioned (`docs/adopter-audit-2026-09-22.md`, N7). Four checks in
`release.yml`, all in `scripts/check_release_tree.py`, now refuse that (and a fifth, from 0.16.0, refuses release notes with no summary):

| Step | Refuses |
|---|---|
| `Nothing is left under [Unreleased] in the tagged tree` | any entry under `## [Unreleased]`; the placeholder `Nothing yet.` is allowed |
| `The tag is the release-preparation commit` | any file packaged into the publishable crates (their directories, and the root `Cargo.toml` they inherit from) that differs between the tag and the last commit that edited the release's own `## [X.Y.Z]` section — apart from the crates' version strings and pins |
| `Breaking releases keep the STABILITY.md cadence` | a `### Breaking Changes` section in a patch release, or in a second release in the same calendar month as another breaking one, unless that release's section declares `**Cadence exception:** <reason>` (STABILITY.md §3) |
| `The release notes open with a Highlights block` | from 0.16.0, a `## [X.Y.Z]` section with no `### Highlights` block, an empty one, or one over 15 non-blank lines: what a reader must know before upgrading, at a glance (audit G/C-01; `python3 scripts/check_release_tree.py self-test` proves the rule) |
| `Packaged crates were built from the tagged commit` (package job) | a `.crate` whose `.cargo_vcs_info.json` names another commit, or a dirty tree |
| `ci.yml concluded success for this commit` (ci-evidence job) | a tagged commit whose newest `push` or `workflow_dispatch` run of `ci.yml` is missing, unfinished, not `success`, or has a job that failed, was cancelled or timed out (adversarial review N13, 2026-11-13) |
| `Release evidence manifest for the tagged commit` (package job) | a static gate run by `scripts/release_evidence.py` that does not exit 0, or a manifest that does not describe the tagged tree |

What that asks of the process: **write the release notes last.** Anything that
changes packaged source after the `## [X.Y.Z]` section was last edited — a
fix merged during release preparation, a test added to kill a mutant — fails
the second check until the notes are edited again after it. That is the
point: whoever changes shipped code after the notes were written has to open
the notes, which is exactly the step 0.13.0 skipped. Bumping versions and pins
after the notes is allowed, since 0.12.1 was prepared in that order.

Before tagging, run the four tree checks on the commit you intend to tag:

```bash
for c in unreleased prep cadence highlights; do
  python3 scripts/check_release_tree.py "$c" vX.Y.Z HEAD || echo "FAILED: $c"
done
```

`python3 scripts/check_release_tree.py history` runs them over every existing
tag. Measured 2026-09-23: `prep` fails eight of the seventeen tags (`v0.2.0`,
`v0.6.0` to `v0.10.0`, `v0.12.0`, `v0.13.0`), `unreleased` fails `v0.3.0` and
`v0.13.0`, and `cadence` fails `v0.13.0`. None of that is retroactively
fixable; it is the measurement of how often the gap was used.

### 4. Post-release

- Verify each published crate (types, net, server, client, sdk) on [crates.io](https://crates.io): the publish job's log names, per crate, the SHA-256 crates.io holds, which must be the one in the release's `SHA256SUMS`
- Verify docs build on [docs.rs](https://docs.rs)
- Verify the image: `gh attestation verify oci://ghcr.io/tomtom215/a2a-rust/deploy-agent:<version> --repo tomtom215/a2a-rust`. The first time, set the package's visibility to public in the repository's Packages settings (a new GHCR package is private until then), or `kubectl apply` cannot pull it
- Verify the site moved to the release: the Release workflow's success starts
  *Deploy Documentation* (`workflow_run`), after which
  [a2a-rust.com](https://a2a-rust.com) is the new release's book, its version
  selector lists it as latest, and the previous release is under `/vX.Y/`. If
  that run did not start, run *Deploy Documentation* by hand on `main`
- Announce release if appropriate

## Versioning

This project follows [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

The publishable workspace crates (`a2a-protocol-types`, `-net`, `-extensions`,
`-telemetry`, `-server`, `-client`, `-sdk`) share the same version number and
are always released together; `a2a-protocol-discovery` is `publish = false`. The example crates (`hello-agent`, `echo-agent`, `agent-team`,
`multi-lang-team`, `rig-a2a-agent`, `genai-a2a-agent`), the `a2a-book-tests`
crate, and the `a2a-tck-sut` binary are `publish = false` and are never published.

### Retired `a2a-protocol-slimrpc` binding

The out-of-workspace `bindings/a2a-protocol-slimrpc` crate was never published to
crates.io and has been retired from this repository (`agntcy-slim-rpc` 3.5.1/3.5.2
still drops A2A §12.4 wire error details and pulls `curve25519-dalek ^4` under
`RUSTSEC-2026-0620`). Deployments needing SLIMRPC should use the A2A project's
first-party [`a2a-slimrpc`](https://crates.io/crates/a2a-slimrpc) crate in
[`a2aproject/a2a-rs`](https://github.com/a2aproject/a2a-rs).

## Path to 1.0.0

The publishable crates are pre-1.0 despite a multi-release history — they share a
single version, which `release.yml` requires to match across their
manifests, and it is still `0.x`. Read it from the tree rather than from this
sentence, which has rotted before (it said `0.10.0` while the tree held
`0.13.0`):

```sh
grep -n '^version' crates/*/Cargo.toml
```

Nothing below is a promise
about timing — it exists so "are we ready for 1.0" has a checklist instead of
a feeling, and so this is answered before, not during, any external review
(donation, security audit, or otherwise) that asks for it.

### What 1.0.0 commits to

Per [Semantic Versioning](https://semver.org/spec/v2.0.0.html), reaching
1.0.0 is a promise: **no breaking change to public API, wire format, or
documented behavior without a major version bump.** Pre-1.0, this project
already tries to avoid gratuitous breaks (see the deliberate 0.8.0 bump on
`a2a-protocol-server` for a real semver break, rather than folding it into a
patch release) — 1.0.0 is where that stops being best-effort and starts being
the contract.

### Criteria to reach 1.0.0

All of the following, not some:

- **Official TCK: no unresolved MUST-level failures**, and the SKIPPED/NOT
  TESTED gap is understood and documented (not necessarily zero — see
  `docs/official-tck-findings.md` §16 — some of it is a suite limitation,
  not this project's to close). This bar is already met as of this writing;
  keeping it met through 1.0.0 is the requirement, not reaching it.
- **Coverage does not regress** below its current measured floor on
  `crates/*/src` — 94% lines / 94% regions / 92% functions. Those three
  figures are **undated and unverified**: they were written without a
  measurement date and nothing in the repository re-derives them, so
  re-measure before citing them.

  **Nothing enforces that floor.** `codecov.yml`'s `project.default` is
  `target: auto` with `threshold: 1%` — a *relative* check against the base
  commit, which fails only when coverage drops more than one point below
  wherever it already is. There is no absolute floor anywhere in that file,
  so a slow slide below 94% passes every PR status, one point at a time.
  (`patch.default` *is* absolute — `target: 75%`, `threshold: 5%` — but it
  grades the new and changed lines in a diff, not the project floor.) Turning
  this criterion into a gate means replacing `target: auto` with an explicit
  `target:` percentage; that is a decision nobody has taken, and until
  somebody does, this bullet is an aspiration the release process checks by
  hand or not at all.
- **Mutation score**: the weekly full sweep (`mutants.yml`) is clean —
  zero surviving mutants workspace-wide — for at least one full sweep
  immediately before tagging, not just the incremental per-PR gate.
- **No known `P0`/`P1` open issues** against any of the published
  crates.
- **API surface review**: a deliberate pass over every `pub` item in all
  published crates asking "do we want to support this shape forever" — not just
  "does it compile and have a doc comment." This is the one criterion that
  is inherently a judgment call, not a metric; it should be its own PR,
  reviewable on its own.
- **This section itself has been re-read and still describes the actual
  bar** — a 1.0 criteria list nobody revisits is exactly the kind of stale
  claim this project treats as a bug elsewhere (see the correction notices
  in `docs/official-tck-findings.md`).

### Deprecation policy (post-1.0)

Once 1.0.0 ships, removing or changing public API follows this sequence —
this section takes effect at that point, not before (pre-1.0, breaking
changes ship in a minor bump with a CHANGELOG entry, as today):

1. **Mark it.** `#[deprecated(since = "X.Y.0", note = "...")]` on the item,
   pointing at its replacement if one exists. Ship in a minor release.
2. **Document it.** A CHANGELOG entry under `Deprecated`, and a note in the
   relevant book page if the item is covered there.
3. **Keep it working.** A deprecated item must not change behavior or be
   removed for at least **one minor version** after the release that
   deprecated it — long enough that `cargo update` alone does not surface a
   compile error, only a warning.
4. **Remove it in a major bump.** Deletion is a breaking change by
   definition and only ships in the next `X.0.0`.

Security fixes are the one exception: a vulnerability in a deprecated (or
any) API can require immediate removal or behavior change outside this
sequence, per `SECURITY.md`. Being deprecated does not make something
exempt from a security fix, and a security fix is not required to preserve
a deprecated API's old behavior.

## Troubleshooting

### Publish fails mid-way

`scripts/release_publish.py` stops at the first crate it cannot show to hold
its attested bytes, and attempts none after it. Its last `::error::` line says
which crate and why. A version on crates.io cannot be replaced or deleted, and
the script never yanks or unyanks, so what to do depends on that line:

- **The registry did not answer, or the upload did not land** (the crate is
  still absent): re-run the failed publish job of the same workflow run. Crates
  already holding their attested bytes are read and skipped, not written again.
- **A crate holds other bytes than the attested ones, or is yanked**: stop.
  Nothing in this repository decides that case. The maintainer reads what the
  registry holds, decides whether to yank or unyank anything, and, if a fix is
  needed, releases a new version:
  1. Fix the issue
  2. Bump the patch version for all crates
  3. Update CHANGELOG.md
  4. Tag and push the new version

You cannot re-publish the same version to crates.io.

### Version mismatch

The release workflow validates that every publishable crate's version, and the CLI's, match the Git tag.
If they don't match, the workflow fails immediately. Fix the versions and re-tag.
