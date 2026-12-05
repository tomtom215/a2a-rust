<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# Contributing to a2a-rust

Thank you for contributing! Please read this document before opening a PR.

---

## Developer Certificate of Origin (DCO)

Every contribution to this project must be certified under the
[Developer Certificate of Origin](DCO) version 1.1. The DCO is a short
statement that you wrote the contribution, or otherwise have the right to
submit it under this project's Apache-2.0 licence. It is not a copyright
assignment and it does not require signing a separate agreement — you certify
it per commit, by adding a `Signed-off-by:` line:

```sh
git commit -s -m "your message"
```

which appends:

```
Signed-off-by: Your Name <your.email@example.com>
```

The name and email must be real and must match your git author identity. Set
them once with:

```sh
git config user.name  "Your Name"
git config user.email "your.email@example.com"
```

### Fixing a missing sign-off

```sh
# The most recent commit
git commit --amend -s --no-edit && git push --force-with-lease

# Every commit on your branch
git rebase --signoff origin/main && git push --force-with-lease
```

### AI-assisted contributions

AI assistance is welcome, and this project uses it heavily — see
[`PROVENANCE.md`](PROVENANCE.md) for a full disclosure of how the existing code
was produced.

Two rules apply:

1. **You are the author.** Commit as yourself, not as the assistant. A DCO
   sign-off is an assertion by a person; a commit whose git author is a tool
   identity cannot carry a meaningful one. The commit carries your sign-off
   and no other trailer:

   ```
   Signed-off-by: Your Name <your.email@example.com>
   ```

   Say in the pull request description that an assistant helped; the
   project-level disclosure is [`PROVENANCE.md`](PROVENANCE.md). (Until
   2026-10-15 this section also asked for a `Co-Authored-By` trailer naming
   the assistant; the maintainer's commits never carried one, and the rule
   was changed to match them.)

2. **You are responsible for it.** Signing off means you have reviewed the
   code, you understand what it does, and you have the right to submit it —
   regardless of what typed it.

CI enforces both rules (`.github/workflows/dco.yml`): a pull request fails if
any non-merge commit lacks a matching sign-off, or is authored by a known
assistant identity.

---

## Coding Standards

### Every file starts with the SPDX header

```rust
// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
```

Markdown / TOML / YAML files use the appropriate comment syntax.

### 500-line maximum per file

Source files should generally stay under 500 lines. If your implementation
is growing beyond this limit, consider splitting it into focused sub-modules with
a thin `mod.rs` that only re-exports. Some files exceed this guideline where
splitting would harm cohesion.

**Scope: `.rs`, `.sh` and `.py`.** Until 2026-08-11 the rule and the checker
both said `.rs` only. That was consistent — the scripts were never a carve-out,
just never in scope — but it left this repository's own verification harnesses
unmeasured, and two of them had reached 1111 and 617 lines. Widening was chosen
over splitting them because the measurement that prompted it also turned up two
files nobody had counted (`benches/scripts/extract_benchmark_json.py` at 658 and
`benches/scripts/generate_book_page.sh` at 650). A ratchet catches the next one;
splitting two files catches only those two.

This is enforced as a **ratchet**, not a cliff, by
`scripts/check_file_lengths.sh` (run in CI's Format job). Files already over the
limit are listed in `.file-length-baseline` and stay legal; growing one is
allowed, because the rule is about *crossing* 500, not about standing still. The
list may only shrink:

- a file over 500 lines that is not in the baseline fails the build — split it,
  or run `scripts/check_file_lengths.sh --update` and justify the exemption in
  the PR, which makes it a visible decision rather than a silent one;
- a baselined file that drops to 500 or fewer also fails, until the entry is
  removed. An exemption that no longer describes anything reads as a live
  waiver while waiving nothing.

Until 2026-08-10 this rule had no gate at all, and the count quoted below had
drifted from `46 of 139` to `77 of 310` with nothing to notice.

**What crossing 500 asks for** (reassessed 2026-11-28, at the maintainer's
request). The gate is a prompt to look, not a target. Split a file when it
holds responsibilities that can be named apart (a trait and its unrelated
helpers, two independent test groups, a parser and a renderer); say in the
commit which. A file that is one cohesive unit and a few lines over is recorded
with `--update` and the reason in the commit message, not cut in two to pass:
a split that scatters one concern across files makes the next change harder,
which is what the rule exists to prevent. The improvement worth making is
structural (less coupling, a smaller interface, one owner for an invariant),
and when it shrinks a recorded file below 500 the gate asks for the entry to go,
so the list records only what is still long. No line count is a measure of
quality, and none is added as one.

### Thin `mod.rs` files

`mod.rs` files should primarily contain `mod` declarations and `pub use`
re-exports. Shared types that are tightly coupled to a module's children
(e.g. `DispatchConfig` in `dispatch/mod.rs`) may live in the parent
`mod.rs` when splitting them out would add indirection without value.

### Lint directives on every crate root

Each crate's `lib.rs` must include:

```rust
#![deny(missing_docs)]
#![forbid(unsafe_code)]
#![warn(clippy::all, clippy::pedantic, clippy::nursery)]
#![allow(clippy::module_name_repetitions)]
```

`forbid(unsafe_code)` is a compiler-level guarantee that no `unsafe` block,
`unsafe fn`, or `unsafe impl` can ever be introduced without first removing
this attribute — which would have to appear in a PR diff and be reviewed.

### No `unwrap()` in library code

Use `?`, `map_err`, `ok_or_else`, or explicit `match`. `expect()` is also
forbidden unless the message explains an invariant that is *impossible* to
violate at runtime (documented with `// SAFETY:` style comment).

**Enforced as a ratchet, not as a lint.** Every published crate sets
`#![deny(missing_docs)]`, `#![forbid(unsafe_code)]` and
`#![warn(clippy::all, pedantic, nursery)]`, but **not**
`clippy::unwrap_used` / `clippy::expect_used`. What holds the line instead is
`scripts/check_panic_paths.py`, which runs in `ci.yml` and fails when the set
changes in either direction:

```sh
scripts/check_panic_paths.py            # check
scripts/check_panic_paths.py --update   # after a reviewed change
```

**Do not type the number here — run the script.** Every hand-written count this
section has carried has been wrong, in the same direction, for the same reason.
A grep counts matches inside doc comments, inside string literals, and inside
`#[cfg(test)]` modules; in this repository the test hits outnumber the real ones
more than thirty to one, so a naive grep measures how thoroughly the crate is
tested and reports it as a defect count.

Stripping *in-file* `#[cfg(test)]` blocks is not enough either, which is what
the previous figure in this section got wrong. A file declared by its parent as
`#[cfg(test)] mod tests;` carries no such attribute of its own, and gating is
inherited — so everything that module declares is test code too. Counting
`crates/*/src/**/*.rs` without following that gives a number several times too
high and attributes test assertions to library code.

The script does all of it, and its `--self-test` pins the exclusions on a
synthetic file so the tool is checked before its output is believed. `build.rs`
is reported separately: a panic there fails somebody's build, loudly, at a
moment they are already watching, and lumping it in overstates the runtime
hazard.

The surviving sites are a reviewable set, not a systemic problem, and several
are correct as written — a rustls provider that cannot fail, a loop bound that
makes an `Option` provably `Some`, and a deliberate fail-fast on a poisoned
credentials lock where returning `None` would be a silent auth downgrade.
Turning the lint on remains a live maintainer decision; the ratchet means
nothing is added to the pile while that decision waits.

### `unsafe` blocks

Library crates are under `#![forbid(unsafe_code)]`; introducing an `unsafe`
block in one of the published crates is a compile error. The
`unsafe`-bearing files in the repository are the counting global allocator in
`benches/benches/memory_overhead.rs`, where the `GlobalAlloc` trait cannot
be implemented safely, and the four `build.rs` scripts that point
`prost-build` at the vendored `protoc` through `std::env::set_var`, which
edition 2024 made `unsafe` because a concurrent reader of the environment
is a data race. Any `unsafe` block in those files must be preceded by a
`// SAFETY:` comment explaining exactly why the invariants required by the
unsafe operation are upheld. Do not add `set_var` anywhere else: pass the
value explicitly instead (`init_otlp_pipeline_with_endpoint` exists for
exactly that reason), and construct clients from explicit settings rather
than by seeding the environment they read.

---

## Changing a protocol type

The public types that mirror `a2a.proto` (`Task`, `AgentCard`, `TaskState`
and the rest; ADR 0016 lists which are done) are generated, because spec §1.4
says derived forms **MUST** be regenerated from the proto rather than edited
by hand. Their definitions live in `crates/a2a-protocol-types/src/generated/`,
and every file there says so in its first lines; each file is included
(`include!`) by the module that documents its types, not compiled as a module
of its own (ADR 0016 measures why). A hand-written type under a generated
type's name, anywhere in the repository, fails the same check: use the
generated one, or name yours differently.

- To follow a proto change, update every vendored copy
  (`check_proto_copies.sh` names them), then regenerate.
- To change how a type looks in Rust (a field's type, an alias, a derive, a
  doc note), edit `crates/a2a-protocol-types/codegen.toml`, then regenerate.
  A field whose type or name is not the default translation needs a `why`,
  and so does a Rust-only field (an `extra` entry, such as `AgentCard.url`).
- To add behaviour, write an `impl` block in the type's own module
  (`src/task.rs` for `TaskState`), never in `src/generated/`.

```bash
cargo run --manifest-path tools/a2a-codegen/Cargo.toml -- write
```

CI's static checks run the same command with `--check` and fail when the
checked-in files are not what it generates. The generator refuses a
`codegen.toml` entry for a type, field or value the proto does not have, and
a proto type the file does not mention, so neither side can drift quietly.
`tools/a2a-codegen` is outside the workspace with its own lockfile; it needs
no `protoc`.

---

## Extending a public trait

`a2a-protocol-server` exposes twenty public traits with every feature on
(fifteen with the defaults; counted from the files `cargo doc` writes, which
list only traits reachable from outside), and **none of them are sealed**. That is deliberate: they are the extension points the architecture
depends on. `AgentExecutor` is the whole point of the SDK; `TaskStore`,
`PushConfigStore`, `PushSender`, `TenantResolver` and `AgentCardProducer` let a
deployment substitute its own infrastructure; `Metrics` lets it substitute its
own telemetry; `ServerInterceptor` and `Dispatcher` are how middleware and new
transports attach — `a2a-protocol-slimrpc` exists entirely because those two are
open. Sealing them would make the out-of-workspace binding impossible.

Open traits carry an obligation, so the rules for changing one are:

**Never add a required method.** It breaks every external implementation at
compile time. New methods get a default.

**A default is not free — it is a silent no-op in every existing
implementation.** This is the part that has actually bitten this project.
`on_persistence_error` and `on_push_delivery` were added to `Metrics` with
defaults, wired to every call site, and covered by tests — and the bundled
`OtelMetrics` exporter, written before they existed, inherited the no-ops and
exported neither. The callbacks appeared to exist and reported nothing. No test
caught it, because the exporter's tests run against a noop meter, which a no-op
override satisfies perfectly.

So every new defaulted method needs all three of:

1. **A doc paragraph stating what not overriding it costs.** "Defaults to a
   no-op" is not enough; say what the implementor loses by taking the default.
2. **Every implementation *in this repository* updated in the same commit.** A
   crate that ships both a trait and an implementation of it is asserting that
   implementation is complete.
3. **A gate, where one is expressible.** `scripts/check_otel_metrics_coverage.py`
   is the model: it parses the trait and the bundled exporter and fails when the
   exporter is missing a callback. Cheap to write, and it catches the next
   occurrence rather than the last one.

**Changing a method signature is breaking** even with a default, and belongs in
a major version — or, pre-1.0, a minor with a CHANGELOG entry that says so
plainly.

## Naming a new public item

The public names grew one change at a time, and some of them disagree with
each other and with the specification (audit G-15). Renaming all of them would
cost every adopter a migration for little gain, so the existing names stay
(five were renamed through deprecation in 0.16.0, [ADR 0053](docs/adr/0053-naming-rule-and-renames.md)).
A name added from now on follows these rules:

- **Builder and configuration setters are `with_<field>`**, consuming `self`
  and returning `Self`. The setter that turns a behaviour that is on by default
  off is `without_<field>`. A bare `<field>(value)` is not a setter name; it
  reads as a getter.
- **A `RequestHandler` entry point is `on_` plus the wire method's name in
  `snake_case`**: `SubscribeToTask` is `on_subscribe_to_task`,
  `CreateTaskPushNotificationConfig` is `on_create_push_config` (the
  `TaskPushNotification` part is dropped consistently across the four
  push-config methods). A client method is the same name without `on_`. A name
  from an older revision of the specification (`resubscribe`, `set`) is not
  used for a new item.
- **A duration is a `std::time::Duration`**, never an integer count of seconds
  or milliseconds, in a parameter, a field or a return value.
- **A rename goes through deprecation**, never in place (`STABILITY.md` §3):
  add the new name; put `#[deprecated(since = "X.Y.0", note = "use `new_name`;
  removed no earlier than X.(Y+1).0")]` on the old one and make it call the
  new one; move every caller in the workspace (examples, book, READMEs,
  benches, tests) to the new name; keep one test of the old name, under
  `#[allow(deprecated)]` with the removal version in its comment, as the only
  caller left. A type that is renamed for documentation only can get a type
  alias instead (`RestRouter` for `A2aRouter`), which needs no deprecation.

## Working on the SLIMRPC binding

`bindings/a2a-protocol-slimrpc` is **not a workspace member**, so
`cargo build`, `cargo test` and `cargo clippy` at the repository root do not
touch it. Work on it from inside its own directory.

Budget for it before you start:

| | |
|---|---|
| Transitive dependencies | **387**, against 11 for `a2a-protocol-types` (normal edges, 2026-10-25) |
| Native builds | `aws-lc-sys` — needs a C toolchain and `cmake` |
| Cold build | Several minutes |
| Disk | Roughly **16 GB** of `target/`, on top of the workspace's own |

That last row is the one that surprises people: a full workspace `target/` plus
this binding's will exhaust a modest disk, and the failure arrives as
`No space left on device` in the middle of a link step. `cargo clean` at the
root frees the larger of the two.

```sh
cd bindings/a2a-protocol-slimrpc
cargo test -- --test-threads=1        # single-threaded: binds loopback ports
cargo clippy --all-targets -- -D warnings
```

The SPIFFE suites are `#[ignore]`d because they need a real `spire-server` and
`spire-agent` on `PATH`. CI installs SPIRE and asks for them by name; locally
they are skipped unless you do the same:

```sh
cargo test --test spiffe --test spiffe_federation --test spiffe_rotation \
  -- --ignored --test-threads=1
```

The isolation is deliberate — see the crate's README — but its cost is real, and
it is better stated here than discovered halfway through a build.

## Dependency Policy

Before adding a dependency:

1. Check `deny.toml`, section `[bans]`, for what is banned and under which wrappers (`reqwest` is, outside two
   example-only dependencies). Read the file, not this line: the list has changed before.
2. Verify the license is in the allowlist (`allow` under `[licenses]` in `deny.toml`).
3. Ask what the job is. A **small, plain** one (a few lines, nothing security-sensitive, nothing
   easy to get subtly wrong) is done in-tree in pure Rust, to production grade, because every
   dependency adds compile time, supply-chain surface and constraints on downstream builds. A job
   that is **security-sensitive or intricate** (constant-time comparison, cryptography, a
   standards-defined parser) uses the audited crate rather than a copy of our own: reinventing it
   is the riskier choice, and "no new dependency" is not a reason to write it again. The rule is
   to avoid a dependency when pure Rust can do the job properly, not to avoid dependencies. (The
   maintainer's statement, 2026-11-01.) Prefer a crate already in `Cargo.lock`, and say in the
   pull request what the change adds to the graph.
4. Use bounded version ranges: `>= x.y, < z` — no open-ended `>=`.

---

## Testing

### Writing reliable async tests

Fixed sleeps as synchronization are not accepted — they trade flakiness
under CI load for dead time on every run. In order of preference:

1. **Handshakes**: signal the state change itself (`tokio::sync::Notify`
   fired after the write, a flag flipped by the executor) and wait on the
   signal. See `NotifyOnSaveStore` / `wait_for_signalled` in
   `crates/a2a-protocol-server/tests/event_processing_tests/main.rs`.
2. **Deadline polls**: when no hook exists, poll the observable condition
   with a generous deadline (~10s) and a tight step (~2ms) — returns the
   moment the state lands, and only a genuine hang outlasts the deadline.
   See `wait_for` in `tests/stress_tests.rs`.
3. Fixed sleeps are acceptable only where the sleep itself is the test
   subject (TTL expiry uses `sleep`'s minimum-duration guarantee with the
   sleep strictly longer than the TTL), as simulated work inside test
   executors, or as outer timeout guards in `select!`.

Never assert an asynchronous counter or store state immediately after a
fixed sleep — that is the flaky-test signature this policy exists to
prevent.

### Test Categories

| Category | Location | Command |
|---|---|---|
| Unit tests | `#[cfg(test)]` modules in source files | `cargo test --workspace` |
| Integration tests | `crates/*/tests/` | included in workspace test |
| TCK conformance | `crates/a2a-protocol-types/tests/tck_wire_format.rs` | `cargo test -p a2a-protocol-types --test tck_wire_format` |
| Property-based tests | `crates/a2a-protocol-types/tests/proptest_types.rs` | `cargo test -p a2a-protocol-types --test proptest_types` |
| Corpus-based JSON tests | `crates/a2a-protocol-types/tests/corpus_json.rs` | `cargo test -p a2a-protocol-types --test corpus_json` |
| Mutation tests | `.github/workflows/mutants.yml` + `.config/nextest.toml` (no cargo-mutants config file — see below) | `cargo mutants -p <crate> --test-tool=nextest --all-features` |
| End-to-end examples | `examples/echo-agent`, `examples/agent-team`, `examples/multi-lang-team`, `examples/rig-agent`, `examples/genai-agent`, `examples/incident-response` | `cargo run -p echo-agent` |
| Benchmarks | `crates/*/benches/` | `cargo bench` |

### Running Tests

```bash
# Run all tests (`cargo test` runs the doctests too)
cargo test --workspace

# What CI's test matrix runs: each test in its own process, a hung test
# killed and named at two minutes (.config/nextest.toml, profile `ci`), then
# the doctests, which nextest does not run.
cargo install --locked cargo-nextest --version "$(sed -n 's/^CARGO_NEXTEST_VERSION=//p' scripts/install_cargo_mutants.sh)"
cargo nextest run --profile ci --workspace --all-features
cargo test --doc --workspace --all-features

# Run all tests including feature-gated code (sqlite, otel, axum, etc.)
cargo test --workspace --features "a2a-protocol-server/axum"

# Run tests for a specific crate
cargo test -p a2a-protocol-types
cargo test -p a2a-protocol-client
cargo test -p a2a-protocol-server
cargo test -p a2a-protocol-sdk

# Run tests with signing feature
cargo test --workspace --features a2a-protocol-sdk/signing

# Run a specific test
cargo test -p a2a-protocol-types task_state_roundtrip

# Run benchmarks
cargo bench -p a2a-protocol-types
cargo bench -p a2a-protocol-client
cargo bench -p a2a-protocol-server
```

### Mutation Testing

Mutation testing verifies that your tests actually detect code changes. A mutant
is a small, deliberate modification to the source (e.g., replacing `+` with `-`,
flipping a boolean, returning a default value). If a mutant compiles and all
tests still pass, the test suite has a gap.

```bash
# Install the pinned, patched cargo-mutants and cargo-nextest CI runs; the
# script says why a patched build
scripts/install_cargo_mutants.sh

# A live database, or every Postgres mutant survives for want of one
export A2A_TEST_POSTGRES_URL=postgres://postgres:postgres@localhost:5432/postgres

# What CI runs, per crate. Match it before drawing conclusions —
# a narrower invocation measures a smaller feature set. Which tests a mutant
# is run against is the nextest profile `mutation` in .config/nextest.toml,
# its one copy (FND-08); `--profile=mutants` is cargo-mutants' build profile.
cargo mutants -p a2a-protocol-server --test-tool=nextest --profile=mutants \
  --all-features -- --profile mutation --run-ignored all

# Run on a specific file
cargo mutants --file crates/a2a-protocol-types/src/task.rs \
  --test-tool=nextest --all-features

# List mutants without running (dry-run)
cargo mutants --list --workspace
```

`--all-features` belongs to `cargo mutants`, before any `--`. After the `--`
it reaches only the test command, so each mutant is *built* without the
features; a mutant in feature-gated code that does not compile then fails in
the test step, and cargo-mutants scores that as caught. Measured 2026-09-23:
8 of one diff's 14 "caught" mutants were compile failures (audit N8).

`--test-tool=nextest` is not optional. It is what makes `.config/nextest.toml`
apply, and that file kills any single test at 45 seconds — without it a mutant
that makes a test *hang* rather than fail is reported `TIMEOUT`, which the
score counts in neither the numerator nor the denominator.

**What configures a sweep** is the command line in
`.github/workflows/mutants.yml`, which passes `--no-config` so no
`.cargo/mutants.toml` can change it, plus `.config/nextest.toml` (the per-test
kill and the `mutation` profile's test filter). There is no cargo-mutants config
file: generated protobuf code is mutated like any other source, and the
per-mutant timeout is the tool's default 5x baseline with no cap. The root
`mutants.toml` that was never read was retired 2026-11-28; its history is in
`book/src/reference/mutation-history/gate-defects.md`.

**Zero surviving mutants is the standard**, enforced at two different
scopes. Know which one applies to you:

| Gate | Scope | When | Blocking? |
|---|---|---|---|
| `Mutation Testing (incremental)` | mutants in the lines your PR changed (`--in-diff`) | opt-in (the maintainer's decision of 2026-12-05): a pull request without the `mutation-test` label skips it, which is not a pass; the label plans the run and quotes its runner cost, and the mutants run only from a dispatch, on the pull request's branch at its head, naming that plan's token (`scripts/mutants/allowance.py`: at most 4 jobs at once and 16 runner-hours). A plan over that runs in the parts the plan prints, one dispatch and token each, each later one naming the earlier parts' runs (`earlier_runs`); `scripts/mutants/resume.py` puts their reports together by the plan's digest, and the check fails until every planned mutant is graded | when requested; the repository's settings do not enforce it (below) |
| `Mutants Summary` | the whole workspace | weekly, and on `workflow_dispatch` | no — it reports |

**What a contributor is accountable for is the first row.** Your PR must add no
surviving mutants to the code it touches. That check is the gate, but no branch
rule requires it: read through the REST API on 2026-12-04, `main` is not protected
and its one ruleset, `protect-main`, is disabled and has no status-check rule.
Requiring `Mutation Testing (incremental)` is the maintainer's settings decision
(register `X4-14`).

"The lines your PR changed" includes what a change can weaken without adding a
line (R-035, `scripts/mutants/impact.py`): a hunk that only deletes, or that
touches an inline test or an assertion, re-examines its whole file; a changed
test module, its module under test; a fixture, a `[features]` entry or a
dependency, the files that use it. A change no rule maps (a build script, the
toolchain, `.cargo/`, `.config/nextest.toml`, the mutation gate itself, a
dependency nothing names) fails the plan, and the job summary names it and
prints the plan's scope digest. If those paths truly need no mutants, the
maintainer dispatches the plan with that digest as `scope_authorize`; the plan
records it as the justification. The digest covers the head, the base, the diff
and the unexamined paths, so it authorizes no later push (X4-35). No label
authorizes a scope exception.

The workspace sweep is a different matter, and honesty about it belongs here
rather than in a footnote. **It is currently red: 55 surviving mutants,
97% caught**, measured 2026-09-07 (run 34078555778 at `d3ebb72`; the figure
was 125 / 94% on 2026-08-10 and 4 / 99% on 2026-08-14). Twenty-six of the 55
are one function, `parse_numeric_ipv4`, merged on 2026-08-27 while the
incremental gate was passing over a failed baseline — the defect fixed in
`db795c2` three days later, and the reason "the gate prevents the count from
growing" is a claim with a dated exception. The rest are boundary mutants in
code whose tests covered the behaviour but not the exact comparison. It is
being burned down rather than suppressed — there is deliberately no baseline
file — and the ledger below records each sweep, including the two that
reported a score over work they had not done. As of 2026-09-09 all but three
of the 55 are killed (measured over their functions with the sweep's own
command line: 133 mutants, 3 missed); the three that remain are equivalents
by construction, named in `ROADMAP.md`, and since 2026-09-10 carry
`#[mutants::skip]` in source (ADR 0006 records the dependency decision), so
the same measurement over their two files now reads 38 mutants, 0 missed.

The score and its history are in
[`book/src/reference/mutation-history.md`](book/src/reference/mutation-history.md),
which also records why the ledger was empty until 2026-08-07: both gates were
structurally incapable of failing, and reported `100%` over reports they were
never reading. Treat a green mutation check as meaningful only from that date
on.

When a mutant survives, the output shows the exact mutation and the file/line.
Add or strengthen tests to cover the gap, then re-run to confirm the mutant is
caught. If you believe a mutant is genuinely *equivalent* — semantically
identical to the original, so no test can distinguish it — see
[ADR 0006](docs/adr/0006-mutation-testing.md#equivalent-mutants) before
reaching for an exemption. The bar is "no test can distinguish it", not "I
could not think of one", and the mechanism has a dependency prerequisite the
workspace does not yet carry — so raise it rather than adding it in passing.

### Test Naming Convention

Tests follow the pattern: `{component}_{scenario}_{expected_outcome}`

Examples:
- `task_state_completed_is_terminal`
- `text_part_roundtrip_preserves_metadata`
- `jsonrpc_send_message_returns_task`

### Property-Based Tests (`proptest`)

Located in `crates/a2a-protocol-types/tests/proptest_types.rs`. These verify invariants
that must hold for all possible inputs:

- **TaskState** — round-trip, terminal classification, wire format prefix
- **Part** — serialization fidelity across text/raw/url variants
- **ID types** — Display consistency, equality contracts

### Corpus-Based JSON Tests

Located in `crates/a2a-protocol-types/tests/corpus_json.rs`. Each test deserializes a
representative JSON sample matching the A2A v1.0 wire format and verifies
`deserialize → serialize → deserialize` round-trip fidelity. Covers:

- Tasks (submitted, working, completed, failed)
- Messages (user, agent, multi-part)
- Parts (text, file, data)
- Agent cards (minimal, with security)
- JSON-RPC requests and responses
- Stream events (status update, artifact update)

### Benchmarks (`criterion`)

| Benchmark | Crate | What it measures |
|---|---|---|
| `json_serde` | `a2a-protocol-types` | Serialize/deserialize AgentCard, Task, Message |
| `sse_parse` | `a2a-protocol-client` | SSE frame parsing (single, batch, fragmented) |
| `handler_bench` | `a2a-protocol-server` | Request handler throughput |
| `protocol_overhead` | `a2a-benchmarks` | JSON-RPC envelope serialization/deserialization; `protocol/payload_scaling` isolation benchmarks (64B-1MB, `to_vec` vs `SerBuffer`, `from_slice` vs `from_str`) |
| `cross_language` | `a2a-benchmarks` | Standardized workloads for cross-SDK comparison |
| `transport_throughput` | `a2a-benchmarks` | End-to-end HTTP round-trip latency |
| `concurrent_agents` | `a2a-benchmarks` | Scaling behavior under parallel load |
| `realistic_workloads` | `a2a-benchmarks` | Production-like usage patterns |
| `error_paths` | `a2a-benchmarks` | Error handling performance |
| `backpressure` | `a2a-benchmarks` | Stream throughput under varying loads |
| `data_volume` | `a2a-benchmarks` | Store performance at scale (1K–100K tasks) |
| `memory_overhead` | `a2a-benchmarks` | Heap allocation counts per operation |
| `task_lifecycle` | `a2a-benchmarks` | TaskStore and EventQueue operations |
| `enterprise_scenarios` | `a2a-benchmarks` | Multi-tenant, push config, eviction, rate limiting, CORS |
| `production_scenarios` | `a2a-benchmarks` | Full E2E production workflows and race conditions |
| `advanced_scenarios` | `a2a-benchmarks` | Tenant resolver, agent card discovery, fan-out, artifact accumulation |

Run with `cargo bench -p a2a-protocol-types`, `cargo bench -p a2a-protocol-client`, `cargo bench -p a2a-protocol-server`, or `cargo bench -p a2a-benchmarks`.

> **Note:** The `grpc` feature requires `protoc` to be installed. See the [Installation](book/src/getting-started/installation.md) page for details.

---

## Test Requirements

| Layer | Tool | Minimum |
|---|---|---|
| Unit | `#[test]` | Every public function |
| Async unit | `#[tokio::test]` | Every async function |
| Integration | `tests/` directory | Each crate |
| Property | `proptest` | Serde round-trips for all types |
| Mutation | `cargo-mutants` | Zero surviving mutants in the lines a PR changes (enforced); zero across the workspace is the standing target — see [Mutation Testing](#mutation-testing) |
| E2E | real HTTP | Client ↔ server interaction |

---

## Quality Gates

Run them with one command rather than by hand:

```bash
scripts/preflight.sh          # fmt + clippy (default and all-features) + tests (all and no default features)
scripts/preflight.sh --full   # every gate ci.yml runs
scripts/preflight.sh --list   # the gate inventory, and what each tier covers
```

Every tier runs under the toolchain CI lints with, which
[`.github/ci-stable.txt`](.github/ci-stable.txt) names (`ci.yml`'s rustfmt and
clippy jobs install that version, not the day's `stable`). With
`RUSTUP_TOOLCHAIN` unset, the script selects that toolchain through rustup, read
from the tree it checks (the pre-commit hook's snapshot of the index, not the
working tree). It installs nothing: when the toolchain or a component the tier
runs is missing, it stops and prints the command that installs it (`rustup
toolchain install $(cat .github/ci-stable.txt) --profile minimal -c clippy -c
rustfmt`). A `RUSTUP_TOOLCHAIN` set to another version is refused, naming both,
unless `PREFLIGHT_ANY_TOOLCHAIN=1`. That run's verdict records it as off the pin
(`"toolchain": {"pinned": false}`), because a lint verdict may then differ from
CI's. Moving the pin is a change to that file, in its own pull request.

`--full` means it: it includes the gates with external prerequisites, and those
fail without them rather than being quietly skipped. A live PostgreSQL at
`A2A_TEST_POSTGRES_URL` for the two postgres suites, and `spire-server` /
`spire-agent` on `PATH` with `SPIRE_BIN_DIR` set for the SPIFFE suites, and a
Go toolchain (the version `itk/agents/go-sdk/go.mod` names, or
`GOTOOLCHAIN=auto`) for `scripts/go_sdk_interop.sh`, which builds a2a-go's
client and server and runs them against this SDK — the same things CI stands
up as a service, an install step and `actions/setup-go`. The default tier
needs none of them.

One step is deliberately not run locally: `Install SPIRE` hands its download
path to the next step through `$GITHUB_ENV`, which is inter-step state only
GitHub implements. `preflight.sh` names it on every run rather than omitting it
silently; see `SKIP_STEPS` in that script.

Every gate runs even after one fails, so a single run tells you everything that
is broken rather than only the first thing.

`preflight.sh` reads `ci.yml` only; the other workflows (`ls .github/workflows`) carry jobs that block
a merge too. One command runs both and prints each gate's own exit code:

```bash
scripts/preflight_all.py          # every ci.yml gate, then the other workflows' jobs this machine can run
scripts/preflight_all.py --list   # what it would run, and the jobs only CI can run, each with its reason
```

A job it cannot fully run (an action it has no way to execute, an expression it
cannot evaluate, a service that is not up) is reported `INCOMPLETE` and the
command exits 3; it is never a pass. `scripts/lib/workflow_inventory.py` files
every job of every workflow under one heading, and `preflight_all.py` refuses to
run while a job is filed under none. That check runs on a developer's machine,
not in CI.

This used to be a numbered list of commands in this document. It was wrong in
two ways at once — it named nine gates where CI runs twenty-seven, and its
feature flags (`--features a2a-protocol-sdk/signing`) were not the ones CI
passes (`--features signing`) — and in August 2026 two commits landed with
unformatted test modules because the list was read and only partly run, leaving
CI's Format job red across two pushes. `preflight.sh` therefore **reads its gate
list from `.github/workflows/ci.yml`** rather than restating it, and refuses to
run if a gate it names has changed there. This section cannot silently drift out
of step with what CI enforces.

It exports CI's top-level `env:` block from that same file, because matching the
commands without the environment is not parity: `RUSTFLAGS: "-D warnings"` is
what makes a warning fatal, and `CARGO_PROFILE_DEV_DEBUG: 0` is what stops the
all-features link running the machine out of memory. Both are part of cargo's
fingerprint, so the first `preflight.sh` on a workspace built without them
rebuilds it.

Have git run it for you, once per clone:

```bash
git config core.hooksPath .githooks
```

`pre-push` then blocks a push whose tree fails a gate of the quick tier
(`scripts/preflight.sh --quick`): formatting, both ledger checkers, the
compliance map, file lengths, panic paths, doc versions, feature tables and
lockfiles, the gates that fail on a file other than the one edited. None
compiles Rust; it takes seconds and makes no `target/`. Run it yourself before
each commit, after the last `CHANGELOG.md` edit. `PREFLIGHT_TIER=fmt` narrows
the hook to formatting, `=default` or `=full` widens it; `SKIP_PREFLIGHT=1 git
push` is the escape hatch when you need one.

### Mutation testing

Deliberately not part of `preflight.sh`: a workspace sweep takes hours. For the
files a change touches:

```bash
cargo mutants -p <crate> --file <path> --all-features -- --run-ignored all
```

Read the **exit code**, not only the counts — `0` all caught, `2` surviving
mutants, `3` timeout, `4` the baseline build failed so nothing was tested. A
baseline failure prints `caught=0 missed=0`, which is indistinguishable from a
clean file if you go by the numbers alone.

---

## Proving the gates can fail

Running a gate and watching it pass says nothing about whether it *could*
have failed. This repository has had three gates that could not: a mutation
workflow that printed `COMBINED MUTATION SCORE: 100%` from empty result
files, a conformance job that exited green on a report with zero graded
requirements, and a preflight script that had never been told two of its
jobs existed. Each ran, went green, and measured nothing.

`scripts/prove_gates_fail.sh` asserts the other half. For every gate in
ci.yml it injects a defect that gate is responsible for, confirms the gate
goes red *citing that defect*, and restores the tree. Feature-gated
injections go inside code compiled only under that feature, so
`cargo test --features sqlite` failing on always-compiled code cannot pass
for the sqlite gate.

"Every gate" means every gate with a `run:` line. The `deny` and `semver` jobs
are a marketplace action and nothing else, so there is no command to copy and
neither script can reach them; they are listed in `NON_GATE_JOBS` with that
reason rather than in `GATE_JOBS`, where they sat until 2026-08-18 contributing
nothing while being counted as covered. `require_nonempty_gate_jobs` in
`preflight.sh` now refuses to run if a job in `GATE_JOBS` yields no gate, so
that particular way of overstating coverage cannot come back quietly.

```bash
scripts/prove_gates_fail.sh --list      # the gate/injection pairing
scripts/prove_gates_fail.sh --only fmt  # one gate
scripts/prove_gates_fail.sh             # all of them (~15 min)
```

Adding a gate to ci.yml without adding an injection is a hard error: a gate
nobody has tried to break is a gate nobody knows works.

**Correction, 2026-08-11.** Two sweeps that day reported "39 of 39 proven"
(at `0a3aeeb` and `e434d88`). Both over-counted by one. The `doc` gate was
failing the whole time on a broken intra-doc link, and the script had no way to
notice: it injected a defect, ran the gate once, and scored PROVEN on a non-zero
exit whose log mentioned the marker. The injected link simply added an error to
a log that already had two. A gate that could not pass at all was recorded as
proven able to fail.

The honest reading of those runs is **38 proven, 1 gate whose verdict was not
supported by the evidence**. `PRE-BROKEN` (added at `a1b6e56`, with the baseline
run that detects it) now catches that case, and the broken links were fixed at
`70017c7`. The figure below is from the first sweep where a green baseline was
actually confirmed.

Last full run — 2026-08-12, **39 of 39 proven, 0 unproven, 0 inconclusive,
0 pre-broken** (exit 0), at `1cc2024`. This is the first sweep in which every
gate was confirmed green before its defect was injected, so it is the first
whose count means what it says. The previous complete sweep was 2026-08-10 at
32 of 32; the count grew to 39 in three steps on 2026-08-11, each proven
individually as it landed:

| Added | Gates | Injection | Proven |
|---|---|---|---|
| `dogfood` — runs `examples/agent-team`, which no workflow had ever executed | +1 | Claim-table drift, deliberately *not* a failing assertion: `if failed > 0 { exit(1) }` was never the broken part; the summary table that printed `[x]` regardless of results was | **PROVEN, exit 1** (290s) |
| `example-surface` — six method × binding sweeps, one per example, sharing one injection | +5 | Drop one method's recording from the shared harness: every call still succeeds and the run must still go red | **PROVEN, exit 2** (77–229s per leg) |
| `example-surface`'s hardening step — `incident-response -- harden` | +1 | Remove the tenant resolver, so `params.tenant` alone selects the partition: every request still succeeds and only the isolation check notices | **PROVEN, exit 3** (96s at 8 checks, 194s at 16) |

32 rather than 31 in the earlier sweep because the workflow-gate prover below
is itself a gate, and so needs its own injection.

### When a gate fails for the wrong reason

The script distinguishes three ways a gate can fail to be proven:

| Verdict | Meaning |
|---|---|
| `UNPROVEN` | It stayed green through its own injected defect |
| `INCONCLUSIVE` | It went red, but its output never mentions the defect — it died of something else |
| `PRE-BROKEN` | It was already failing before anything was injected |

All three look like pedantry until they fire. Two of them did, on the same day.

On 2026-08-11 a sweep reported gate 29,
`cargo test --workspace --no-default-features`, as:

```
INCONCLUSIVE  gate exited 101 but its output never mentions
              the injected defect (gate probe: injected failure) — it failed
              for some other reason, which proves nothing
```

The real cause was a compile error on the branch: an enum variant constructed
only by a feature-gated check became dead code with features off, and
`-D warnings` made that an error. Scored on exit status alone the gate would
have read **PROVEN** — red is red — and a genuine build break would have been
recorded as a successful proof of the very gate that was failing to run.

**PRE-BROKEN, and why a red gate is not evidence either.** The same day, the
`doc` gate was reported PROVEN while it had been failing for hours on a broken
intra-doc link — the injected link added a third error to a log that already
had two, so the marker matched. Scoring a gate on "went red citing the marker"
is not enough when it was red to begin with; the script now runs each gate
untouched first and requires it to pass. That doubles the sweep's runtime,
which is what the guarantee costs.

Writing that check reproduced, one level up, the exact defect `run_quiet`
documents: `baseline_status=$?` after `if ! run_quiet ...` always reads 0,
because bash consumes the status before the branch is entered. The first
PRE-BROKEN verdict duly announced "gate exited 0 with nothing injected". Read
the verdict, do not trust it.

**What the baseline check found on its first real run.** Three gates it had
never actually reproduced, none of them a code defect and all three invisible
until a green baseline was required:

| Gate | Symptom | Cause |
|---|---|---|
| `postgres_store_tests --ignored` | PRE-BROKEN, 15 of 15 failed | `A2A_TEST_POSTGRES_URL` unset |
| `cargo run -p incident-response --release` | **hung the sweep for an hour** | `INCIDENT_EXIT_WHEN_DONE` unset, so the demo finished and parked on Ctrl+C |
| `cargo package --workspace` | PRE-BROKEN, `no hash listed` | stale `target/package/tmp-registry` from a killed sweep |

The first two are one bug: this script parses `run:` lines and ignored every
`env:` block, exactly as `preflight.sh` did — two copies of the same parser,
each missing the same thing. Both now apply the job-level then step-level
environment. Note the shape of the hang: only the *injected* run had ever
happened, and it exits on the injected defect long before the demo reaches its
park, so a gate that could not complete un-injected had been scoring PROVEN.

Four lessons, all worth more than the fixes:

- A gate's exit status is not evidence on its own. What makes it evidence is
  that the output names the defect that was injected **and** that the gate
  passed without it.
- A local harness that does not reproduce the CI command is not a weaker
  check, it is a different one. Both harnesses here ran commands CI runs, with
  environments CI does not have, and reported on the result as though it were
  the same thing.
- The break reached the branch because local verification ran fmt, clippy at
  default and `--all-features`, and `cargo test --workspace --all-features` —
  a hand-picked subset that never compiles the workspace with features *off*.
  `scripts/preflight.sh --full` runs every `ci.yml` gate, including that one.
  Use it before claiming a change is verified; a subset you chose yourself
  tends to omit exactly the case you did not think of.

Injections outside `ci.yml`'s gates are worth proving too, and the same
discipline applies. `examples/incident-response`'s **sixteen** hardening checks
were each proven by removing the capability they cover. Two rounds of that
found defects in the checks rather than the SDK, which is the process working:

- Three checks that assert a call must be *refused* accepted any error as
  proof, so a dead server satisfied them. They now require a server refusal,
  proven by pointing the client at a closed port — before the fix all three
  injections passed.
- A check whose external service is absent used to be indistinguishable from
  one that passed. `[NOT RUN]` is now its own state, and
  `INCIDENT_REQUIRE_ALL=1` (set in CI, alongside the PostgreSQL service that
  makes it satisfiable) turns it into exit `4`.

A gate that can only go green when someone remembers to provision something is
a gate that decays quietly. Wiring the service *and* failing without it is what
makes the check permanent.

### The other ten workflows

`prove_gates_fail.sh` covers `ci.yml` only. Its gates are compile-and-test
gates, and the injection mechanism — break tracked source, run cargo — suits
them. The other ten workflows gate on *data*: a conformance report, a
directory of mutation artifacts, a git range, a tag name.

`scripts/prove_workflow_gates_fail.py` covers those. It runs each step's real
body from the real workflow file against synthetic healthy and defective
inputs, and asserts the verdict moves in both directions.

```bash
scripts/prove_workflow_gates_fail.py --list     # gate/probe pairing
scripts/prove_workflow_gates_fail.py --only tck # substring filter
scripts/prove_workflow_gates_fail.py            # all of them (~7s)
```

It runs in CI on every PR, in the `fmt` job. Current state, measured
2026-09-23: **25 proven, 20 exempt with reasons, 0 unproven** (this line said
17 and 11 until then; it had not been re-run as probes were added; the two
newest exemptions are the mutation jobs' tool installs). Drift is a hard error in both directions —
a step that can fail with no registry entry, and a registry entry naming a
step that no longer exists, both exit 2.

It exists because it found one. Until 2026-08-10 the step `official-tck.yml`
calls "THE GATE" ended `| tee`, and GitHub's default shell for a `run:` step
with no `shell:` key is `bash -e {0}` — `-e` but not `-o pipefail`. The step's
exit status was tee's. Against an all-SKIPPED report the checker exited 1,
printed `UNDER-MEASURED`, and the step went green; against an injected MUST
failure it printed `REGRESSION` and went green. Three lessons are baked into
the script and are worth repeating before you extend it:

- **Run the step body, not a paraphrase of it.** Re-invoking
  `check_conformance.py` directly proves the checker works. It did. The step
  threw the answer away.
- **Reproduce the shell CI actually uses.** `bash -e` and `bash -eo pipefail`
  disagree about precisely this bug.
- **Check the healthy case too.** A gate that fails unconditionally scores as
  proven while blocking every legitimate run — the same "measures nothing"
  failure with the sign flipped.

Two rules while it runs, both learned the expensive way:

- **Do not commit from the same working tree.** A `git add` that catches an
  injected defect stages it, and probe code reached three commits that way.
  The script refuses to start in a dirty tree and asserts the tree is clean
  at exit, but it cannot stop a commit made mid-run.
- **A non-zero exit is not proof.** The first full run reported 31/31 while
  the disk filled and nine gates died on ENOSPC. The script now requires the
  gate's own output to name the injected defect, and reports anything else
  as `INCONCLUSIVE`.

## PR Checklist

- [ ] Every commit signed off (`git commit -s`) by a human author — see [DCO](#developer-certificate-of-origin-dco)
- [ ] SPDX header on every new file
- [ ] `scripts/check_file_lengths.sh` passes — no **new** file exceeds 500
      lines and no file you touched crosses it, or the PR says why splitting
      would harm cohesion (see
      [500-line maximum](#500-line-maximum-per-file); the tracked
      `.rs`/`.sh`/`.py` sources that already exceed it are listed in
      `.file-length-baseline`, so this is a rule for new work, not a claim
      about the tree)
- [ ] `cargo fmt --all` passes
- [ ] `cargo clippy --workspace --all-targets -- -D warnings` passes
- [ ] `cargo test --workspace` passes
- [ ] `cargo doc --workspace --no-deps` passes without warnings
- [ ] New public types/functions have doc comments
- [ ] New code has tests
- [ ] If you added or changed a CI gate, `scripts/prove_gates_fail.sh` still
      passes — a new gate needs an injection proving it can fail
- [ ] If you added or changed a verdict-bearing step in any workflow other
      than `ci.yml`, `scripts/prove_workflow_gates_fail.py` still passes — a
      new one needs a probe, or an exemption with a reason
- [ ] `cargo mutants --in-diff` shows zero surviving mutants for the lines
      this PR changes (this is the blocking gate; the workspace sweep is
      pre-existing debt and not yours to clear)
- [ ] `book/src/reference/pitfalls.md` updated if a non-obvious pitfall was encountered
- [ ] ADR created or updated if an architectural decision was made or revised

---

## License

By contributing, you agree that your contributions will be licensed under the
Apache-2.0 license, and you certify the [Developer Certificate of Origin](DCO)
for each commit via its `Signed-off-by:` trailer.
