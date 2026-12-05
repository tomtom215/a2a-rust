<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# Environment

The container, the tools and their recipes, the branches, and the advisory waivers with their removal tests. Moved verbatim from `docs/handoff.md` on 2026-11-29 (FND-10), the text unchanged; `git blame -C -C` and `git log --follow -M10% -C10%` reach the commits that wrote it.

## Environment

- **The live stack of 2026-10-28, rebuilt in minutes.** `dockerd &` starts a
  Docker daemon (the binary is installed; nothing starts it). Then:
  `docker compose -f deploy/observability/docker-compose.yml up -d`;
  PostgreSQL 17 with `docker run -d --name pg --network host -e
  POSTGRES_PASSWORD=a2a -e POSTGRES_USER=a2a -e POSTGRES_DB=a2a postgres:17`;
  llama.cpp with `docker run -d --name llama --network host -v
  /opt/models:/models:ro ghcr.io/ggml-org/llama.cpp:server -m
  /models/<gguf> --port 11434 --host 127.0.0.1 --jinja -c 16384 -np 2 -t 4`
  (its image healthcheck probes 8080 and reports unhealthy; `curl
  localhost:11434/health` is the real one). GGUFs from Hugging Face by
  `curl -L https://huggingface.co/<repo>/resolve/main/<file>` and checked
  against the API's `lfs.oid` (`unsloth/Qwen3.5-2B-GGUF`,
  `ggml-org/gemma-4-E2B-it-GGUF`). Docker Hub answers 429 when busy:
  pull the same digest from `mirror.gcr.io/library/...`. A `docker build`
  that fetches crates needs this sandbox's proxy: `--network host`,
  `--build-arg HTTPS_PROXY=$HTTPS_PROXY`, and the CA from `/root/.ccr`
  through `--build-context` (a scratch Dockerfile; never the repository's).
  GitHub release downloads were refused on 2026-10-28 and worked on 2026-11-03 (the SPIRE
  tarball, see `handoff-history.md`); `go install` through the module proxy works (kind was installed that way). Kubernetes does not run here
  (kind: nested `runc` cannot start a pod sandbox).
- **Live-testing pitfalls met in this sandbox** (2026-10-28): the kernel has
  no IPv6 (no `/proc/net/if_inet6`; an AF_INET6 socket fails with errno 97),
  so nothing IPv6 can be dialled. The sandbox's `NO_PROXY` covers 127.0.0.1
  and curl applies it even to `-x`, so check a local proxy with
  `--noproxy ''`, and start test processes under `env -i` with only the
  variables meant. Squid (`mirror.gcr.io/ubuntu/squid`) cannot write
  `/dev/stdout` as its `proxy` user: log to `/var/log/squid/`. A second
  Collector on host networking collides on its own telemetry port 8888;
  publish ports instead. `docker compose up` does not recreate a container
  whose bind-mounted config changed: `--force-recreate`. A Collector on
  `localhost:4318` makes `tests/otel_pipeline_default_endpoint.rs` fail
  (it needs that port free). A debug build of the whole server suite needs
  about 14 GB of disk; `CARGO_PROFILE_DEV_DEBUG=0` brings it under 4 GB.
- **A model's thinking costs minutes on four CPUs**: Qwen3.5 reasons by
  default, and an uncapped call generated over 5,000 tokens at about 6.5
  tokens/s. Every model-backed example now caps output and turns thinking
  off unless told otherwise; anything new must too.

- **Disk** is a fixed allowance: `CARGO_INCREMENTAL=0`, and delete
  `target/semver-checks` and the incremental directories when space runs
  low. A linker "bus error" (signal 7), or `linking with cc failed`,
  means the disk is full. `bindings/a2a-protocol-slimrpc/target` reaches
  12 GB for its full test suite: run it with `CARGO_PROFILE_DEV_DEBUG=0`
  and delete it afterwards. `cargo test --workspace` fills the allowance
  while linking (2026-10-24: three gates failed with `No space left on
  device`, which a failed test run reports as a compile error): run one
  package at a time and delete the executables in `target/debug/deps` between
  (`find target/debug/deps -maxdepth 1 -type f -perm -u+x ! -name '*.so' !
  -name '*.d' -delete`; 14.7 GB of 20 GB were test executables). When the
  harness prints "Disk full ... 0 MB free", its output is lost: free space
  first, then re-run (a command that prints nothing, not even a trailing
  `echo`, is that symptom). `target/debug/deps` also keeps every build of the
  workspace crates, one per feature set and profile: `cargo clean -p
  a2a-protocol-types -p a2a-protocol-client -p a2a-protocol-server -p
  a2a-protocol-sdk` removed 10.6 GiB of 172 stale builds of the server crate
  alone (2026-10-24) and costs only those crates' recompilation. Do not run
  a script that prunes `target/debug/incremental` while another `cargo` is
  building in the same tree: the build fails with `failed to move dependency
  graph`.
- **`check_file_lengths.sh` counts tracked files only:** run it after
  `git add`, or a new file over 500 lines passes unseen (it did:
  `tests/provenance_signing.rs`, 533 lines, at `69163dec`).
- **`cargo package --workspace` can verify against a stale copy of an unpublished crate** (2026-11-04). Cargo unpacks the crates it has just packaged into `~/.cargo/registry/src/-<hash>/<crate>-<version>` and reuses a directory of that name left by an earlier run, and it treats a registry crate's compiled build as immutable. After the tree changed, gate 84 failed with `no associated function 'new'` for seven constructors (the extracted types crate predated #192) until both were deleted: `rm -rf ~/.cargo/registry/src/-*/a2a-protocol-*-0.16.0`, then the build made from it (`grep -l '/registry/src/-' target/debug/deps/*.d` names it; remove its `deps/` files and its `.fingerprint/` directory). Deleting the source alone left the failure unchanged. CI's runners have neither.
- **PostgreSQL 16** is installed: `pg_ctlcluster 16 main start`, then
  `A2A_TEST_POSTGRES_URL=postgres://postgres:postgres@localhost:5432/postgres`.
  The `postgres` role's password is not always `postgres` in a fresh
  container (scram auth refused it on 2026-10-20): set it with
  `su postgres -c "psql -c \"ALTER USER postgres PASSWORD 'postgres'\""`.
- **llama.cpp, in a fresh container (2026-10-24, none was installed):**
  `git clone --depth 1 https://github.com/ggml-org/llama.cpp`, `cmake -S . -B
  build -G Ninja -DCMAKE_BUILD_TYPE=Release -DLLAMA_CURL=OFF -DGGML_NATIVE=ON
  -DLLAMA_BUILD_EXAMPLES=OFF -DLLAMA_BUILD_TESTS=OFF`, `cmake --build build
  --target llama-server -j2` (about 6 minutes on 4 vCPUs; built at commit
  `3f03b17`). github.com release pages answer 403 through the proxy;
  huggingface.co is reachable, e.g. `unsloth/Qwen3-1.7B-GGUF`
  `Qwen3-1.7B-Q4_K_M.gguf` (1.1 GB, 7 s). The examples default to
  `localhost:11434` and the name `qwen3:1.7b`: start the server with `--port
  11434 --alias qwen3:1.7b --jinja -c 8192`. Earlier: b11836 (`f5027fb`) at `/opt/llama/src/build/bin`, and
  the study's b11751 (`8466395`) at `/opt/llama/old`; GGUFs in
  `/opt/models` (hashes in the study). Use `-c 8192` (the default context
  sized the KV cache to ~4.6 GB and the OOM killer took the server), and
  send one request at a time to a server whose results must replay. A
  replay is host-dependent: the same binary and seed gave different
  answers on a 2.10 GHz and a 2.80 GHz host (`GGML_NATIVE`), which is
  what the study's uptime gap turned out to be.
- **A local OTLP collector breaks one test:**
  `otel_pipeline_default_endpoint` expects its flush to the default
  endpoint to fail, and fails whenever something listens on 4317. Stop the
  `deploy/observability/` stack before running the server suite.
- **The Docker daemon is not running at session start, but `dockerd` starts** (2026-11-03: Docker
  29.9.2); `itk/docker-compose.yml` and `acts` are not run by `preflight_all.py` for the reasons its
  inventory gives.
- `pkill -f` and `pgrep -f` match their own shell's command line, which
  contains the pattern: kill by PID, or put the command in a script file
  (cost a killed shell twice on 2026-10-20 and twice more on 2026-10-24).
- Agents in worktrees that share `target/` race on a crate's `.rlib`
  (`linking with cc failed` while the other build replaced it): re-run the
  step before reading anything into it.
- `cargo test --workspace` stops at the first failing test binary; use
  `--no-fail-fast`, or one package at a time when the disk allowance cannot
  hold every test binary at once.
- `cmd | tail` reports `tail`'s exit status; use `PIPESTATUS` or a file.
- Run `rustup update stable` and nightly clippy before trusting local clippy;
  CI's stable moves.
- Measure performance on one pinned core, medians of six interleaved runs.
- Run `scripts/preflight.sh --full` on the merged tree before pushing a
  release-relevant change, and `scripts/go_sdk_interop.sh` before changing
  HTTP+JSON headers.
- Mutation testing: read the logs, not the counts; reproduce a CI shard with
  the "How to Reproduce Locally" block `mutants.yml` prints.

## Branches

Three kinds matter. The working branch, `claude/affectionate-gauss-5yn4f5` (*Now*, above; the 0.16.0 integration branch `claude/inspiring-mccarthy-rgpntj-rest` merged as #197). The storage branches
(`claude/adk-rust-0.12-patch`, `claude/a2a-rig-held`), both built against 0.12. And the branches of this work's six earlier pull
requests (#191 to #196, all merged: `claude/inspiring-mccarthy-rgpntj`, `-client`, `-client2`, `-server`, `-server2`,
`-wire-structs`). The ten `claude/inspiring-mccarthy-rgpntj-rest-<package>` branches and the two `-live` ones were an agent's or a
probe's worktree in one container and were never pushed; their content is in `main`, so there is nothing of them to
delete on the remote. Every other `claude/*` branch is merged or a pre-0.12 session branch; deleting them is the maintainer's
call. To check one:

```sh
git fetch origin && git merge-base --is-ancestor origin/<branch> origin/main && echo merged
```

Two follow-up branches were pushed on 2026-11-06 for work that was then held out of pull request #197 (the maintainer's instruction: push the branches, open no pull request, since a plain push to a
branch other than `main` starts no workflow): `claude/inspiring-mccarthy-rgpntj-304-merge` (the `304` header merge in the card cache, RFC 9111 section 4.3.4 and 3.2) and
`claude/inspiring-mccarthy-rgpntj-standards-ledger` (the RFC requirements ledger and what it found). The maintainer then asked for both before the tag, so #197's branch carries them (the `304` commit
rebased onto the flaky-test fix, the ledger commits); the two remote branches are redundant and were verified safe to delete, but the delete was refused by the remote (*Waiting on the maintainer*).

This clone is shallow, so a "no" for an old branch is not proof, and `git
blame` stops at the shallow boundary. Never write this branch's own head SHA
into this file: the commit that records it changes it.

## Waivers and their removal tests

No waivers in the root `deny.toml` since 2026-11-26 (its history says why each
went). The root `osv-scanner.toml` keeps RUSTSEC-2026-0543 (`chrono`
unmaintained, no fix): `chrono` is in the workspace lockfile through the
examples, and osv-scanner reads lockfiles as text, while cargo-deny no longer
reports it. Remove it when the examples' path drops the crate (`rmcp`,
`schemars`, `rig-core`). The SLIMRPC binding waives RUSTSEC-2026-0459 for
`libsqlite3-sys` 0.35 through `rusqlite` in the SLIM stack, and RUSTSEC-2026-0543
and -0555 (`chrono`, `chrono-tz`); `benches/sdk-comparison/harness/agent-a2a-rs/osv-scanner.toml`
waives 0543 for the compared SDK's timestamps. The SLIMRPC binding's `deny.toml`
ignored the yanked `mls-rs-crypto-awslc` 0.25.1 until agntcy-slim-mls 0.5.1
accepted 0.26; a plain `cargo update` in the binding then took
agntcy-slim-rpc 3.4.6 and kept rustls at 0.23.46 (its comment has the
history). The root `osv-scanner.toml` dropped RUSTSEC-2023-0071 when sqlx
0.9 removed `rsa` from every lockfile. Before updating the binding, still
read `cargo deny check advisories` after the update, not before.
