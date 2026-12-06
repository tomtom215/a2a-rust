<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# Decisions

What the maintainer decided, and what waits on the maintainer: a dated log. Moved verbatim from `docs/handoff.md` on 2026-11-29 (FND-10), the text unchanged; `git blame -C -C` and `git log --follow -M10% -C10%` reach the commits that wrote it.

## Waiting on the maintainer

- **v0.17.0, after the maintainer's decisions of 2026-12-05 (recorded under *Decisions the maintainer made*), what still
  waits on you.** Nothing is merged, tagged, published or changed in settings; the session can do none of it.
  - *D4, the settings to apply (REL-3, REL-5).* Read on 2026-12-05 through the API: the one ruleset, `protect-main`
    (id 13934282), is **disabled**, targets `~DEFAULT_BRANCH` and `refs/heads/v*` (branches, not tags) with `deletion`
    and `non_fast_forward` and no bypass actors, and `main` has no effective rule. Environments, collaborators and
    branch protection are 403 to the session, so the crates-io environment's reviewers are unread. Proposed:
    1. **`protect-main`**: enforcement *Active*; keep `deletion` and `non_fast_forward`; add *Require a pull request
       before merging* with 0 required approvals (a sole maintainer cannot approve their own pull request; the review
       is the maintainer's merge) and allowed merge methods **merge commit only** (a squash or rebase rewrites the
       candidate's SHA, which `release.yml` requires to be an ancestor of `main` and to have its own green `ci.yml`
       run); add *Require status checks to pass* without *require branches to be up to date* (that would force a merge
       from `main` and a new SHA to re-qualify), with these checks, the non-informational jobs of `ci.yml` as named at
       H and `dco.yml`'s: `Static checks (formatting, sources, docs, gate inventory)`, `Clippy (stable, ubuntu-latest)`, `Clippy (stable, macos-latest)`, `Clippy (stable, windows-latest)`, `Feature matrix (cargo-hack, each feature)`, `Test (stable, ubuntu-latest)`, `Test (stable, macos-latest)`, `Test (stable, windows-latest)`, `Test (1.94, ubuntu-latest)`, `Test (postgres integration, PostgreSQL 16)`, `Test (postgres integration, PostgreSQL 18)`, `Test (postgres integration, PostgreSQL 19)`, `Documentation`, `cargo-deny`, `cargo-semver-checks`, `Package validation`, `SDK dogfood (agent-team, all features)`, `SLIMRPC binding (out-of-workspace)`, `Example surface coverage (all methods x all bindings)`, `Example surface coverage (durability, scaling, swarm)`, `Go SDK interop (both directions, three bindings)`, `Sign-off and authorship`. Not
       required: `Nightly (informational)`, every `mutants.yml` job (opt-in, per the 2026-12-05 decision), CodeQL and
       the scheduled workflows. No bypass actor; a failing required check is fixed, not merged past (the maintainer,
       2026-12-06: no recommendation to disable protection for that).
    2. **A tag ruleset, `protect-release-tags`**: target tags, include `refs/tags/v*`, enforcement *Active*, rules
       *Restrict creations*, *Restrict updates*, *Restrict deletions* and *Block force pushes*; bypass actor the
       *Repository admin* role, mode *always*. Confirm in *Collaborators* that you are the only admin. No workflow
       creates or moves a `v*` tag (`git grep` of `.github/workflows`: the only tag commands are the instructions
       `release.yml` prints for you).
    3. **The `crates-io` environment**: *Required reviewers* you; *Prevent self-review* **off** (on, a sole reviewer
       could never approve); *Allow administrators to bypass configured protection rules* **off**; *Deployment branches
       and tags* *Selected*, the tag pattern `v*` and no branch. Delete the `CARGO_REGISTRY_TOKEN` secret once every
       crate, `a2a-protocol-net` included after its manual first publication, has its trusted publisher. Compensating
       control for self-approval: the approval is a second, separate act after the signed tag, taken after reading the
       GitHub release, the attestations and `SHA256SUMS`; and the job sends only the attested bytes (REL-2).
    4. **The benchmark bot's pushes to `main` (REL-5).** `benchmarks.yml` pushes the regenerated benchmark pages to `main`
       with `GITHUB_TOKEN`, which item 1 refuses. It already suspends itself during a release: it pushes only when the
       in-tree version is tagged, so from the 0.17.0 version bump until `v0.17.0` exists it writes nothing. No bypass is
       proposed for `github-actions` (every workflow with `contents: write` would share it), and no new privileged
       credential (the maintainer, 2026-12-06). After the tag, its next push will be refused; REL-5 is a follow-up, and
       until it is decided the benchmark pages are not updated, which is not a benchmark failure.
    5. **The `deploy-agent` image and the CLI binaries are excluded from 0.17.0** (the maintainer, 2026-12-06). The tag
       pushes the image to GHCR (`release.yml` job `deploy-agent-image`) unless the repository variable
       `PUBLISH_DEPLOY_AGENT_IMAGE` is `false`, and builds the CLI binaries (`cli-binaries`) only when
       `PUBLISH_CLI_BINARIES` is `true`. The maintainer confirms before tagging that the first is `false` and the second
       is not `true`.
  - *D6, CodeQL #237 and #238.* Yours to inspect; X4-38's `remains` holds the corrected analysis (the #238 rationale, the
    read timeout versus CPU time, and the routes the probe covered). Both stay open; G08 stays unresolved until then.
  - *Dependabot pull requests 235, 237, 238, 239, 240, 242 and 243.* None is merged; what each proposed was included,
    deferred or rejected in this branch (REL-6), and they are yours to close. Two calls REL-6 leaves to you: an
    `expiry` on the SLIMRPC binding's RUSTSEC-2026-0620 cargo-deny entry, and taking `codeql-action` 4.39.5 (CodeQL
    2.27.6) once you have dispositioned CodeQL #237 and #238.
  - *D8, merge, tag and publication.* Not authorized (reaffirmed 2026-12-06). Merge is a merge commit only, after you
    confirm the protection and security dispositions. After it, the real merge commit on `main`, its tree and its
    hosted results are reconciled, both X4-16 obligations are verified against it (G10), and tag approval is asked only
    with the provenance manifest, the signer configuration, registry availability, the effective release controls and
    item 5's exclusions established; the tag-built archives' identities and checksums are verified before you are asked
    to publish `a2a-protocol-net`.
- **The branch `claude/nifty-gauss-acarbw` (2026-11-11), your calls:** the pull request for its 44 commits is open (merge it when its CI is green); whether the throughput gap to a2a-rs
  and to 0.14.1 (see *Now*) is to be closed before the tag, and which of its leads first; whether `itk.yml` should pin `A2A_ITK_REVISION` as `acts.yml` does (it floats `main`); the SLIMRPC
  binding's and the CLI's publication (review rows X-16, X-17, unchanged). The commits are authored as you with one sign-off, as `dco.yml` requires.

- **Pull request #203 (2026-11-09), your calls:** marking it ready (CI and the mutation shards are green on `432c0d02` except one flaky test, fixed in `d3269f4f`, whose push restarts
  both); the commits' Unverified status (above); the stale comment above the incremental shard job in `mutants.yml` (75 minutes against a `timeout-minutes` of 180). Done on 2026-11-08: the
  `mutation-test` label was added, and CodeQL alert 205 (`06-manifest-lint.py:73`, which prints a Secret reference's name and key, not a secret) was dismissed. A push to the branch
  cancels a running CI run (`cancel-in-progress` on non-main refs) and restarts the shards, so push once per full run.
- **Added to 0.16.0 on 2026-11-07, the choices made for you (each open to a veto; reasons in the ADR or the commit):**
  - *Skills' YAML is read in-tree, not by a crate* (ADR 0035 decision 9): reads CONTRIBUTING's dependency rule ("a standards-defined parser
    uses the audited crate") against its letter; the way back is `saphyr-parser` behind the same interface.
  - *Steering* (ADR 0036): off by default; an inbox of 16 messages of at most 64 KiB; the response is the task and a receipt, never an
    executor acknowledgement; `NOTIFY` opt-in; a steering message is **not** written to `Task.history` (the running turn saves the task
    whole and would overwrite it; the audit record says who steered what), which departs from the first draft of the ADR; a message
    handed to a replica that has just died is accepted and never read until its claim's time to live runs out.
  - *Parked tasks may expire only by opt-in and are deleted, not cancelled* (ADR 0056, ADR 0011 amended): a store-level purge cannot
    write the event, the push, the audit record or the executor's cancel hook.
  - *The event-log wake is opt-in and changes latency, not idle load*; the separate read pool was measured and not built (ADR 0057).
  - *`with_blocking_over_stream` answers with `GetTask`'s stored task, not a fold of the events*, and is off by default.
  - *A rate-limit counter row now records its window width* (a table from 0.15 gains a column at start-up; rows with no width are removed
    by the first sweep, which forgets a window or two of counts once).
  - *Three bounds in the tool loop, each with a default you may change or veto* (`17e124fb`): 64 tool calls per model reply (`with_max_calls_per_turn`), a
    16 KiB trace line (`TRACE_LINE_LIMIT`, not configurable), and the trace of a failed run sent before the failure.
  - *A NUL character is refused in every field of a `SendMessage`, on every store* (`InvalidParams`), where the in-memory and SQLite stores accepted it and
    PostgreSQL failed `-32603`; the alternative was refusing it only in the PostgreSQL stores, which leaves the stores disagreeing about what a client may send.
  - *Built on 2026-11-08*: M-1 (an empty final reply fails the task; a cut-off one completes it, marked) and `ListTasks` with a page token no store
    issued is `InvalidParams` (Google AIP-158), where it was an empty page. Both change behaviour for a caller that relied on the old answer.

- **The two follow-up branches on the remote are redundant and safe to delete; this session could not delete them.** Your instruction was to delete them only if safe. Checked on 2026-11-06 against
  `origin/claude/inspiring-mccarthy-rgpntj-rest` at `a672ff8e`: no pull request, in any state, has either as its head; no scheduled task is enabled; no workflow, script or config names them (only this file);
  and every line they add is in #197's branch or was replaced by a later edit of the same text. `claude/inspiring-mccarthy-rgpntj-304-merge` (`a47f4800`, one commit): 443 added lines, 21 absent, all moved
  citation numbers in the spec ledger, the old handoff text and one comment line. `claude/inspiring-mccarthy-rgpntj-standards-ledger` (`9814b4d2`, three commits, two with a patch-equivalent in #197): 925
  added lines, 217 absent, which are citation line numbers (173 of 175 in the RFC ledger), ledger counts, the old handoff text and the `crit` design `Option<Value>` with its `present` deserializer, which
  `crit: bool` replaced on purpose. The delete was refused by the remote (`git push origin --delete ...` returned HTTP 403, as the force-push of `-304-merge` was earlier), so both are still there. Delete them
  from a clone with the right: `git push origin --delete claude/inspiring-mccarthy-rgpntj-304-merge claude/inspiring-mccarthy-rgpntj-standards-ledger`, or in the branch list. Their commits would be
  `a47f4800`, and `9814b4d2` with its parents `dde3c9c7` and `19c3a671`; GitHub keeps an unreferenced commit fetchable by hash for a while, not for ever.
- **What the RFC ledger left open** (no decision needed; the ledger's severities, and the ledger is a reviewer's reading, re-read by me for the consequential rows): 152 rows for RFC 7515, 7519 and 8725 (21
  `TESTED`, 45 `IMPLEMENTED_UNTESTED`, 3 `GAP`, 8 `PARTIAL`, 1 `DEVIATION`, 7 `APPLICATION`, 45 `NOT_APPLICABLE`, 16 `NOT_SUPPORTED`, 6 `SUPPORTED`; 85 are security rows and a security row is `TESTED` only
  with a recorded mutant a test of the row killed: 11 are). Open: four high-severity rows that are implemented and untested, all RFC 8725 (lines 289, 342 to 343, 397, 422 to 424: the algorithm named by the
  header is the one used, all cryptographic operations validated, the keys belong to the issuer, the audience checked); GAP: RFC 7515 5.2 and 7.2.1 (the card verifier does not refuse a header name present
  in both the protected and the unprotected header), RFC 8725 3.2 (ES256 card signing is hedged with a random nonce, not RFC 6979); PARTIAL (8): RFC 7519 4.1.4 and 4.1.5 (`exp` and `nbf` are `u64`, so a fractional NumericDate is refused, which fails closed) and 7.2;
  RFC 8725 3.1 (lines 287 to 288), 3.2 (307), 3.5 (371 and 372: the SDK's own example and the docs were fixed, the runtime was not) and 3.8 (394); each row's notes say what is missing. New from the JWKS fix: the card verifier does not read a JWK's `key_ops` (RFC 7517 4.3; the types crate's `Jwk` has no such member), so a card key set that marks a
  public key sign-only is still used to verify (low; RFC 7517 is not in the ledger yet). RFC 7519 section 8's `none` is a `DEVIATION` naming ADR 0010. Not started: RFC 7518, 7517 and 8785, then 6750, 9068
  and 6749, and a ledger for RFC 9111 and 5861 (the card cache, where the stale-if-error bug was).
- **0.16.0: the choices made for you, each open to a veto.** You told the work to take the best engineering option for every open item
  and record why. The reasoning is in the register row, the ADR or the commit; this list is only the ones a deployer or you may
  want to overrule. Whether to tag and publish is yours: you said you cannot promise to deploy after this pull request, and nothing
  here assumes it.
  - *Defaults that change a running deployment* (the CHANGELOG's `### Behaviour Changes` and `### Breaking Changes` have the rest):
    the gRPC listener sends HTTP/2 keep-alive pings (60 s, closing after 20 s) and the WebSocket listener has an idle bound (75 s,
    a Ping at half) by default (D-20, ADR 0042; `without_http2_keepalive()` and `without_idle_timeout()` opt out); the server's
    outbound HTTP follows the proxy and CA variables; loopback is never sent to a proxy; every card declares the lineage
    extension URI, so replicas of one fleet upgrade together, and a malformed lineage is `InvalidParams` (ADR 0034).
  - *A bug fixed against the spec, your instruction applied:* a card with no `ETag`, no `Last-Modified` and no lifetime was not kept, so neither its own
    `stale-if-error` nor `with_stale_if_error` applied to it. It is now kept when a window can apply (RFC 5861 §4: "regardless of other freshness
    information"; RFC 9111 §4.2.4: serving stale by origin directive or "configuration in accordance with an out-of-band contract"), still never when it is
    `no-store`, `must-revalidate` or `no-cache`, and still opt-in (no default window). ADR 0051 has a dated amendment. A card with no validator and no lifetime
    is a full fetch on every resolve; the window counts from its arrival.
  - *Stricter verifiers, found by the RFC ledger (CHANGELOG, Fixed):* all four JWS verifiers refuse any `crit` member, whatever it holds (`verify_content` and `verify_checkpoint` ignored it and the
    JWT validator read `"crit":null` as no member; only the key holder can add the member, so this was a verifier more lenient than its documentation, not a forgery); the server's JWKS parser skips a key
    whose `use` is not `sig` or whose `key_ops` lacks `verify`, and a key that names an `alg` verifies only that one, so a key set that declares an `alg` other than `RS256` (RSA) or `ES256` (P-256) for a key
    its issuer signs with the accepted algorithm stops verifying until the set says what the issuer does (a set that names no `alg` is unaffected). `algorithm_confusion_rejected`, which `control-map.md` and
    `controls.toml` cite, never built the confusion token; it does now, and `jwt/tests/algorithms.rs` runs the attack (the validator was not wrong).
  - *Designs with a stated cost:* the push outbox row is reserved before the event is stored and armed after, not written in its transaction (H14, the ADR 0037 amendment of 2026-11-11, which lists
    what it does not cover); SEC-14 is closed in part (ADR 0043); there is no `fips` feature (B-29) and no DNS cache
    in the client (B-28); the same-origin check on the WebSocket upgrade does not defend against DNS rebinding, the `Host` check does
    (B-25, ADR 0055); H7 and H9 are opt-in; the load signal's ORCA header was not checked against Envoy; the memory effect of A26 was
    not measured; D-21's hand-off covers a graceful shutdown with claims only.
  - *New public surface you may want named differently:* a 429 from `OpenAiChatModel` is `ModelError::RateLimited` (H17); the HTTP+JSON
    error `ErrorInfo` adds the standard `a2a-protocol.org` reasons; `complete_with` writes its artifact under a fresh UUID; `serve_with_addr`
    is deprecated although most tests used it; a gRPC listener does not apply `ServeConfig`'s `idle_timeout` or `header_read_timeout`
    (ADR 0052); this repository has no gate that deprecation notes carry a removal version (ADR 0053).
  - *Exceptions to the rules, each documented where it stands:* 25 added `#[allow(deprecated)]` (4 from the observability package for
    C-12, 21 on the tests of the names the API-shape package deprecated, each with its removal version in a comment), and one new `unsafe` in that change (not in the tree: *Now* has the whole count)
    (`remove_var` in the one-test binary `tests/pinned_endpoints.rs`, with its SAFETY note); one `#[mutants::skip]` (`PlainConnector::poll_ready`, an
    equivalent mutant with its proof in the comment, ADR 0006); eight `#[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]` (the live-PostgreSQL tests). Gate 39's allowlist
    (`scripts/inert_bounds_allowlist.txt`, the transports that do not read a config field): 16 entries gained the two new wrapper
    transports, `BalancedTransport` and `OriginTransport`, and `max_ejected_percent` is a new entry. My decision, reasoned in the commit.
  - *Small, left as found:* the five `examples/*/src/card_url.rs` are identical copies with no check that they stay so; the process
    metrics count the descriptor directory's own entry in `/proc/self/fd` (+1) and assume `USER_HZ` is 100.
- **Code-scanning alerts 183 to 186 on `main`** (OSV-Scanner, `itk/agents/go-sdk` and `itk/interop/go-sdk-client`, read from a screenshot
  on 2026-11-05): `golang.org/x/net` 0.61.0, GO-2026-6860 (CVE-2026-78661) and GO-2026-6866 (CVE-2026-97045), both fixed in 0.62.0
  (osv.dev). The branch bumps both modules (`go get`, `go mod tidy`, `go build`, `go vet` and `go mod verify` exit 0 with Go 1.26.10;
  the interop runs themselves did not run). The alerts close when this reaches `main` and OSV-Scanner has run again. `osv.yml` reports the
  Go peers without failing the build, so they were never blocking.
- **ADR 0028: whether Tokio stays mandatory on `wasm32-unknown-unknown`.**
  Proposed, not accepted. It asks you to qualify ADR 0003 (Tokio is mandatory
  on native targets; on wasm32 the crates assume no Tokio runtime) so that a
  runtime seam can be landed as phase 1, behaviour-neutral on native and
  proven so by the lib suite, with a wasm32 `cargo check` and a lint on the
  trap APIs in CI. Phases 2 to 4 (a dispatch entry point that does not take
  `hyper::Request<Incoming>`, the client over `fetch`, Durable Object or D1
  stores) are unbuilt. Not measured: anything on Cloudflare's network, the
  1-second startup limit, durable state, a fan-out Worker. If you decline, the
  Worker-in-front-of-a-native-agent deployment needs no change here.
- **File GHSA-hr9h-6jvf-wvg6 with RustSec** (found 2026-10-21 by the CRA
  review). The project's own advisory (fixed in 0.14.1) is on GitHub only:
  the RustSec database and OSV have no entry (OSV queried 2026-10-21), so
  `cargo audit`, `cargo deny` and OSV-Scanner on an integrator's lockfile do
  not flag `a2a-protocol-server` or `a2a-protocol-sdk` below 0.14.1. CRA rows
  CRA-AI-I-2a, CRA-AI-II-2-4-8 and CRA-14 carry it as a gap. Filing is an
  upstream action, so it waits for the maintainer. The entry is drafted in
  `docs/upstream/rustsec-ghsa-hr9h-6jvf-wvg6.md` (file, front matter, the
  three decisions it leaves to you, and what was and was not checked).
- **Turn claims, built 2026-10-28 instead of compare-and-set writes.** The
  maintainer asked (2026-10-28) for replicas to work, superseding the
  2026-10-24 decision below. Built: a claim row per turn in the store's own
  database (`store::claim`, `handler::claims`), fencing every write of a turn
  by its token, cross-replica cancel through the claim, crash takeover after
  the time to live. It closes the lost update the compare-and-set design was
  for (the continuation waits for the claim and reads the task again) and the
  concurrent turns that design did not, without a `version` column or a
  change to any existing `TaskStore` method; the one addition is the provided
  `turn_claims` (default `None`). One decision for the maintainer: the
  release number (it adds public API and changes which sends are refused,
  so the book's definition of a patch does not fit it). The quorum gate's
  save, the other open question, now runs under the claim (reproduced as a
  lost approval first, then fixed).
- **A `v*` tag ruleset** is unset (a repository setting; `ROADMAP.md` tracks
  it). Without it, a tag on an unreviewed commit whose workflow has been
  edited is what `release.yml`'s validation cannot stop, because the workflow
  runs from the tagged tree (`.github/release-signers/README.md`).
- **Code-scanning alerts on `main` (2026-10-25: six open, read from a
  screenshot; the alerts API is not readable from a session).** Two are
  OSV-Scanner's `idna` (CVE-2026-45409, fixed in 3.15): the peers job scans
  `itk/agents/python/requirements.txt` as written, which had no `idna` floor
  and resolved to 3.9.0, while the image installs `requirements.lock`, which
  pins 3.20. The floor is added and Scorecard's Vulnerabilities alert should
  close with them once this reaches `main` and the scans rerun. Afterwards a
  recursive `osv-scanner scan source -r .` (nine `Cargo.lock` files, the Go,
  Java, JavaScript and Python peers, the CI requirement files) reports no
  issues, against the OSV data of 2026-10-25. The other three are Scorecard
  process findings that no code change closes. Branch-Protection: `main` has
  no active rule; the `protect-main` ruleset (created 2026-03-16) is
  `disabled` and holds only `deletion` and `non_fast_forward`. A rule that
  requires pull requests or checks would also need `github-actions` as a
  bypass actor, because the benchmark workflow pushes to `main` directly.
  Code-Review: Scorecard wants an approval from someone other than the
  author, and there is one maintainer. CII-Best-Practices: the badge is registered at the passing level (project
  15899); Scorecard's documentation scores passing 5 of 10, so the alert may
  stay open, and the next scan of `main` will show.
- **Upstream drafts to send**, all in `docs/upstream/` (its README lists
  each with its status), held on 2026-10-15 for re-verification. The a2a-go
  draft for R19 is deliberately not committed: it was never checked against
  a2a-go's source. Nothing is filed upstream without asking.
- **A private advisory to a2a-python** (GHSA, filed by the maintainer; see
  `handoff-history.md`, `claude/nifty-fermat-roj04f`). Do not file anything
  public about it while it is open.
- **§3.1.2, decided (2026-10-23):** the maintainer chose the spec's
  reading that a follow-up to an existing task has no direct reply (§3.1.2
  "no task tracking", §3.7 "Status Messages"): a turn that continues a task
  folds every `Message`, its first included (`create::continues`,
  `message_fold`), so the follow-up's stream and every subscriber's carry
  the same status update; one answered with messages alone and no state is
  re-parked where it waited (`TerminalTracking::repark_if_silent`; the
  review found the task otherwise left `Submitted`, which the SDK's client
  read as an incomplete stream and `Delegation` as `Lost`). Ledger 206 is
  TESTED. Left by design: a client
  that found a brand-new task's id and subscribed before its first-event
  `Message` (a direct reply, as §3.1.2 allows) receives it bare. Also
  decided in the fold and open to revisiting: a message written while the
  task is parked (`input-required`, `auth-required`) replaces the stored
  status message (the prompt, or §7.6.1's explanation) as a client applying
  the update would; the size limit applies to the status update, about 150
  bytes more than the bare message; the fold uses the state the executor
  last wrote, so after a status the processor refused (task stored
  `Failed`) a later message still streams in the refused state.
- **SLIMRPC `otlp` is on by default** (2026-10-23). The two conflicts that
  kept it opt-in are fixed: the server's OTLP/gRPC dials TLS through its own
  rustls connector, so tonic's TLS is not linked for it (with it linked,
  tonic refused SLIM's `https://` dial and `remote_node_tls` hung, re-measured
  with a 300 s bound); and the binding's builders install SLIM's rustls
  provider when the process has none (`install_crypto_provider`). The
  SLIMRPC error-details draft (`docs/upstream/agntcy-slim-rpc-error-details.md`,
  every citation re-read against agntcy-slim-rpc 3.4.6) is ready for the
  maintainer to file.
- **Publishing:** the SLIMRPC binding has never been published (0.7.0).
  `tck/sut` and `examples/mcp-bridge` are `publish = false`; CLI binaries
  wait on `vars.PUBLISH_CLI_BINARIES` (`packaging/README.md`).

## Decisions the maintainer made

Kept under this heading because `release.yml` and `packaging/README.md` cite
it.

- **2026-12-06, the maintainer: final dependency qualification before v0.17.0.** Quoted as given; the dispositions,
  with the review's cutoff, are REL-6. "This is an additional release-readiness obligation, not authorization for an
  unrestricted dependency modernization campaign." Of the rand and hashbrown pull requests: "Do not accept these
  mechanically." "Preserve the intentional anyhow floor." "Do not widen version requirements, remove security
  constraints, introduce duplicate-version exceptions or weaken advisory policy merely to obtain green CI." "Do not
  merge the Dependabot PRs independently into main." "Preserve the SLIMRPC publication exclusion and its approved
  advisory mitigations." "Record a finite dependency review cutoff. Updates appearing after that cutoff are deferred
  unless they establish a genuine security, correctness or release blocker." "No repository merge, tag, publication,
  alert dismissal or settings change is authorized."
- **2026-12-06, the maintainer: final decisions for v0.17.0 convergence.** Quoted as given; what was done with each is
  the cited row's `remains`, the CHANGELOG, or *Waiting on the maintainer*.
  - **D3:** accepted as implemented: `scripts/release_publish.py`, `scripts/release_archive.py`, the self-test and no
    automatic yank or unyank; "Do not redesign this publication mechanism further without a confirmed defect."
  - **G10:** "Do not change either script merely to make the current head report VERIFIED." The 5f9d236f records are
    evidence for that synthetic merge subject only; the identity mismatch is recorded in X4-16; both obligations are
    verified against the real merge commit on `main` before tagging.
  - **G08:** "Do not modify parsing code, suppress queries or repeat the previous investigation without contradictory
    new evidence." Both alerts stay open; G08 stays unresolved.
  - **D4:** the maintainer applies the settings; "Do not introduce a general GitHub Actions bypass or a new privileged
    credential merely to permit automated benchmark-page commits." "For this release, exclude optional CLI binaries
    and the deploy-agent GHCR image. I will confirm the appropriate repository variables before tagging."
  - **D5 (release notes):** the webhook-delivery and idempotency-key claims corrected and the RustSec statement scoped
    to the verified dependency and feature configurations; no exactly-once claim; the dates stay 2026-12-05.
  - **G07:** one bounded offline rehearsal with the real 0.16.0 and the prepared 0.17.0, on SQLite and one PostgreSQL
    version of the CI matrix. "Never run old writers against the migrated database." "Do not build a new migration
    framework or initiate a mixed-version qualification campaign."
  - "Merge is not authorized by this instruction." "No tag or publication is authorized." "Do not substitute the
    synthetic PR merge SHA for the real integration commit." "Stop at that authorization boundary."
- **2026-12-05, the maintainer: v0.17.0 release convergence (D1 to D8).** Quoted as given; what was done with each is
  the cited row's `remains` or the commit that carries it. "This is authorization for bounded implementation, release
  preparation and normal hosted qualification, not authorization to release."
  - **D1:** "APPROVED: v0.17.0." "Review actual behavioural changes since v0.16.0, rather than classifying compatibility
    solely through cargo-semver-checks." "Explicitly state that mixed-version durable-writer fleets and rolling upgrades
    across unqualified persistence versions are unsupported." "Document a supported offline upgrade procedure: draining
    or stopping old writers, backup, migration, validation, and the limitations of rollback." "Do not introduce a
    cadence exception."
  - **D2 (`a2a-protocol-net`):** "APPROVED IN PRINCIPLE, subject to D3." "Maintainer-controlled, token-authenticated
    publication of the actual v0.17.0 release artifact." "Do not publish a placeholder version merely to claim the
    crate name." "No publication is authorized by this decision."
  - **D3:** "APPROVED: retain strict option (a)." "Ensure the archive submitted to the registry is the exact previously
    qualified and attested archive." "Exercise the actual outgoing payload in a test. A mocked cargo command returning
    success is insufficient evidence for this invariant." "No genuine crates.io upload may be performed as part of this
    verification. Do not automatically switch to option (b)". Done in `cb7afeba` (REL-2).
  - **D4:** "APPROVED: proportionate protection." "Do not make full mutation testing a mandatory PR requirement."
    "Do not grant a broad bypass merely to preserve it; prefer a narrowly constrained solution, or suspend those writes
    during release-candidate freezing." "Do not change repository settings yourself." The proposal is under *Waiting on
    the maintainer*.
  - **D5:** "APPROVED: exclude SLIMRPC from the v0.17.0 public publication scope." "Preserve the build-time mitigation
    for RUSTSEC-2026-0620, its exact dependency pin and its regression tests." "Keep its separate release and security
    qualification obligations open in the canonical register." (X-16.)
  - **D6:** "keep both alerts open for now." "Correct the #238 rationale: a typed deserialization Data error does not
    establish that the entire input has already been validated as well-formed JSON." "Distinguish the request-body read
    timeout from a CPU-time limit on synchronous deserialization." "Do not alter normal parsing solely to silence
    CodeQL. Do not suppress the query or dismiss either alert." (X4-38.)
  - **D7:** "APPROVED: one consolidated release-preparation and qualification PR." "Do not dispatch redundant CI
    workflows when the PR triggers the necessary checks." "G14 remains DEFERRED; no mutation-test label, expensive
    hosted mutation dispatch or expanded mutation campaign."
  - **D8:** "NOT YET AUTHORIZED: merge, tag or publication." "A tag push is a release authorization under the existing
    workflow." "Wait for explicit authorization before merging or any public release action."
  - **Deferred:** "REL-4 remains a non-blocking backlog item unless evidence shows its adopter script is required for an
    actual release gate." "Do not remove the intentional anyhow advisory floor merely because Cargo reports it as
    unused."
- **2026-12-05, the maintainer: close and merge PR 241.** Quoted as given; it supersedes the earlier instructions
  on integration and mutation qualification. What was done with each is the row's `remains`.
  - **Mutation (X4-14/X4-35):** "Stop at the completed bounded pilots. No further hosted mutation shards are
    authorized. Full mutation qualification remains incomplete and is explicitly deferred." "I approve changing the
    pre-merge mutation policy to explicit opt-in qualification." "This is an intentional maintainer policy decision,
    not a claim that the mutation campaign passed."
  - **X4-13:** "preserve existing unkeyed-send compatibility. Do not make keys mandatory under existing profiles in
    this PR." **X4-18:** "keep status.json and the canonical register separate." **X4-37:** "retain the accepted
    recoverable reservation architecture and its explicitly qualified guarantees." **X4-26:** "defer publication,
    including any new crate publication and version decisions."
  - **Branch protection:** "do not introduce a mandatory full mutation requirement for every PR during this
    integration."
  - **Qualification:** "Accept the existing hosted static checks and PostgreSQL 16, 18 and 19 results at the
    candidate head as qualification evidence." "All remaining non-blocking obligations are deferred to the existing
    backlog. Preserve their actual status."
  - **CodeQL (X4-38):** "If those paths confirm the existing documented technical analysis, prepare the individual
    false-positive dismissal rationale for my approval."
- **2026-12-05, the maintainer: final stabilization and convergence.** Quoted as given; it governs what follows it.
  - "Beyond those, change code only when necessary to resolve: A confirmed correctness, security or durability
    defect. A regression introduced by this branch. A genuine blocker to the agreed integration acceptance criteria."
    Other improvements go to the register, not the tree.
  - "No further hosted mutation shards are authorized without a separate decision." "PR #241 remains a draft until I
    explicitly decide otherwise. No merge, tag, publication, history rewrite, security suppression or additional
    hosted mutation execution is authorized."
- **2026-12-05, the maintainer, after the bounded pilot at dc076abd.** Quoted as given; what was done with each is the
  row's `remains`.
  - **X4-14/X4-35:** "The second bounded mutation pilot is accepted as infrastructure qualification [...]. The full
    remaining campaign is NOT authorized." "Keep the performance claims precise: the observed server worker-seconds
    per mutant improved from 347 to 314, and runner-seconds per examined mutant from approximately 98.4 to 92.1.
    Different mutant populations and the earlier cancellation mean this is not a controlled benchmark."
  - **The timed-out mutant:** "Resolve the timed-out try_save_status_delta mutant with focused semantic verification.
    [...] Prefer a direct regression assertion over increasing the mutation timeout."
  - **The macOS proxy test:** "Do not mix automatically advancing virtual time with real socket I/O. Strengthen the
    negative control [...]. Preserve the existing two-binding coverage."
  - **X4-14/X4-15/X4-34:** "Do not reduce test selection or weaken mutation accounting merely to make the campaign
    cheaper. Do not introduce another orchestration framework."
  - **X4-38:** "The CodeQL alerts remain open under the existing decision."
- **2026-12-05, the maintainer, at a6891a35: the bounded pilot and CodeQL.** Quoted as given; what was done with each
  is the row's `remains`.
  - **X4-14/X4-35:** "The measured-cost shard sizing and incremental compilation changes are accepted for bounded
    hosted qualification. The reviewed 39-entry scope inventory remains accepted [...]. The full 246-shard, 50-part
    campaign is NOT authorized. [...] Authorize only one server shard and then one client shard, with the second
    consuming the first's evidence through earlier_runs. Combined shard execution ceiling: six runner-hours, plus
    bounded planning and aggregation overhead. No automatic retries or other shards. [...] Do not extrapolate the
    local incremental-compilation improvements as verified hosted savings. Do not mark within-shard resumption as
    implemented."
  - **X4-38 (CodeQL #237, #238):** "Keep both rust/unsafe-deserialization alerts open. [...] Do not disable the
    query, introduce suppression annotations, or change ordinary parsing code merely to obtain a green check. Obtain
    the two complete alert paths for maintainer inspection and establish the actual deserialization types, input
    bounds, custom deserialization behavior and validation boundary. Record a specific disposition for each alert."
- **2026-12-05, the maintainer, on the mutation pilot and ENG-07 step 4.** Quoted as given; what was done with each
  is the row's `remains`.
  - **X4-14/X4-35:** "APPROVED — the revised resume.py and incremental.py entries remain legitimate members of the
    previously reviewed 39-entry mutation-scope inventory. [...] However, no further mutation shards are authorized.
    Do not execute the existing oversized plan. [...] Resolve this existing X4-14/X4-15 engineering obligation using
    the measured pilot evidence. Address the actual rebuild costs, safe tool/build reuse, workload sizing and
    preservation of valid completed work. Do not merely raise timeouts, increase fan-out, reduce test coverage or
    repeat an expensive incomplete shard. Reuse the existing planning and accounting infrastructure rather than
    creating another framework. Any revised plan must preserve complete mutation identity accounting, fail-closed
    verdicts, exact execution provenance and the existing owner-controlled resource limits. Qualify changes locally,
    then present the revised planning-only result for approval. Scope approval is not execution approval."
  - **X4-37:** "ACCEPTED — the recoverable reservation protocol may satisfy the alternative durability architecture
    in place of a shared-database transaction, for the configurations whose recovery prerequisites are enforced and
    whose behavior has been qualified. Do not implement a cross-store transaction API merely for structural
    uniformity. Preserve the outstanding standalone PostgreSQL claims and mixed-version qualification obligations,
    and the explicit at-least-once delivery semantics."
- **2026-12-03, the maintainer, on the outside review of 2026-12-03 (R-001 to R-037, register rows `X4-N`).**
  Quoted as given. What each decision's implementation reached is the row's `note` and `remains`
  (`python3 scripts/check_backlog.py --show X4-N`), not this log. Decisions given for X4-4, X4-5, X4-11,
  X4-14 and X4-32 are recorded in those rows' notes.
  - **X4-26:** "approve the shared a2a-protocol-net crate architecture and publication preparation. Verify
    standalone packaged builds, supported features, SemVer and advisory compatibility, Linux/macOS/Windows and
    coordinated publication order. Actual publication remains mine. Keep the existing proxy limitation explicit;
    prepare separately qualified strict-profile destination enforcement or trusted-proxy requirements."
  - **X4-13:** "approve immutable semantic request fingerprints for idempotency keys, with public-trait
    compatibility and SQLite/PostgreSQL migration. Enforce equivalence in both the early replay lookup and atomic
    claim. Bind execution-relevant fields and authorization scope. Preserve deadline and budget invariants. Legacy
    records without fingerprints require an explicit compatibility policy, not automatic rebinding."
  - **X4-35:** "approve incremental mutation on the PR head, with separate final integration verification on the
    merge-test tree. Scope exceptions require authorization tied to the exact head, base, diff and plan. A
    persistent label must not authorize later changed heads. Fail closed on unmapped dependencies rather than
    silently truncate scope."
  - **X4-16:** "approve the explicit non-gate classifications for measurements and live-model experiments in
    EXCLUDED. Keep named soak and third-party-peer obligations separately verifiable. Prove actual execution and
    identities; do not treat a workflow reference as evidence of completion."
  - **X4-18:** "approve consolidation of duplicated assurance authorities. Retain the external review packet once
    as immutable historical evidence, privately if required. The canonical register carries current status; do not
    create a second mutable tracker. Inventory replacements and prove preserved guarantees before retiring gates."

- **2026-11-29, the maintainer, on this branch's round of 2026-11-29:**
  - **ENG07-D8 approved:** a per-grant lease generation, with the SQLite and PostgreSQL schema migrations.
    A stale owner must not release, expire or otherwise change a newer grant, enforced atomically by the
    store; not by notification timing, an ownership flag, or a check followed by an unconditional write.
    Existing data, an interrupted migration, mixed versions and rollback are to be qualified on the real
    stores, with deterministic takeover races.
  - **X3-9 approved:** a delivery sent from memory keeps its row's delivery identity; the assertion that it
    carried none was not a guarantee. Stable identity is not durability: an outbox failure must not
    silently drop a durability obligation a production profile promises. Recovery of one event keeps its
    identity; distinct events must not collide.
  - **ENG07-D6 approved:** `CancelTask` may answer before the webhook is told. Ordered delivery through the
    task's lane is kept; bounded waiting, saturation, shutdown and the recovery of a terminal delivery are
    to be verified, and the timing change documented.
  - **DVX-01 approved** with `io::Result<()>`; the full `ServeReport` stays available to a caller that needs
    it. **DVX-06 approved**, the JSON-RPC probes and their shared semantics kept. **DVX-10 approved subject
    to verification:** inheriting metrics must not overwrite explicit configuration or move instrumentation
    when a store is shared by handlers, and `with_bearer_auth` must not weaken an existing requirement.
  - **D-3 (triage §8a) decided as (a):** the SDK's scope exclusions stay; no general-purpose distributed
    execution runtime. **D-4 as (a):** measurement first; an unmeasured threshold is not a release
    blocker (DEC-03 stands). **D-5 as (a):** no second release-gate taxonomy; the existing release and
    readiness mechanisms are strengthened. **D-6 as (a):** N-2 (compare-and-set on the stale save) and N-3
    (transitive advisory floors) proceed; the security and recovery guarantees already promised are
    completed; unrelated runtime expansion is not admitted on an outside review's proposal.
  - ENG-07 is not complete with its trace's findings closed: its steps 2 to 6 proceed. The maintainer
    keeps push authorization, review, DCO certification and signing; history is not rewritten.
- **2026-11-28, later, the maintainer:** X2-23 approved (retryability is not proof of non-acceptance; keep the
  stricter rule; keep the public error variants; NOT_ACCEPTED a trusted assertion under a documented peer contract,
  tested at its edges and across bindings). X2-25 approved in principle: the live-peer test leaves the mutation
  profile provided it runs with its peer elsewhere, accounted for. D-3 to D-6 stayed open (decided 2026-11-29, above). The maintainer keeps push,
  DCO certification and signing; history is not rewritten for a hook.
- **2026-11-28, relayed by the maintainer from an outside review of this branch.** Three behaviour changes
  are accepted, each subject to its regression test and a compatibility note: (1) a renewal-only operation
  does not report success when it renewed nothing (register X2-21); (2) a message the client finds invalid
  may be refused before a journal record is written, budget and journal staying consistent (X2-19,
  `tests/delegation_journal/records.rs`); (3) `TooManyPendingRequests` may be retried for a call that is not
  idempotent only where it was refused before any frame was queued, within the retry budget and backoff
  (`retry/limits_tests.rs`, the cap's two tests). D-3 to D-6 stayed open then (decided 2026-11-29); their content, options and
  implications are in triage §8a. The review also asked whether a `429`, a `503` with `Retry-After` or a
  `RetryInfo` proves a send was not accepted: it does not, and X2-23 narrows the proof to this SDK's typed
  mark. That is the conservative reading of the maintainer's own D-1 rule ("a refusal must prove the work
  was not accepted"); it is a behaviour change for peers that are not this SDK, and the maintainer may
  reverse it. The same day the maintainer decided D-1's revision and D-2 (as ENG-02b/02c; triage §8).
- **2026-11-25, the plan of record and its fourteen decisions** (`docs/program/README.md` §4 has each with
  its reason; `docs/program/status.json` carries them for `plan_check.py`). The maintainer approved the plan
  and accepted every recommendation:
  - **DEC-01, the swarm layer:** three client-side layers in the existing crates (a turn-scoped delegate,
    ADR 0033's group, a recovery driver), with no wire change and no registry, scheduler or DSL. ADR 0033
    is to be accepted; ADR 0030's "not built: a recovery driver" is reversed. The earlier "what not to
    chase" line stands for everything beyond those layers.
  - **DEC-02, A2A 1.1:** track it now. A delta ledger and the forward-compatible changes at once; 1.1 types
    behind an off-by-default unstable feature; live messaging, `timeline_length`, timestamps and list
    re-ordering held until upstream tags a release that is not a candidate. This answers ROADMAP's
    conformance item 8.
  - **DEC-03, the target sheet:** the quantities and procedures are approved; every threshold stays
    PROPOSED until its first measurement.
  - **DEC-04, commits:** authored as Tom F. with one `Signed-off-by` and no other trailer (the 2026-10-08
    decision, reaffirmed). `CLAUDE.md` at the root states it for a session.
  - **DEC-05:** pin the toolchain a session and CI lint with, in a file CI writes and `preflight.sh` reads
    (ROADMAP release item 8).
  - **DEC-06:** send the two upstream drafts, lineage and halt, and deadline and budget (ROADMAP
    conformance item 7). A session makes them ready; sending is the maintainer's act.
  - **DEC-07:** split `CHANGELOG.md` by release, keeping `[Unreleased]`, the newest release and an index
    (ROADMAP book item 4).
  - **DEC-08:** a delegation always carries an idempotency key.
  - **DEC-09:** lineage is attached automatically inside the turn-scoped delegate only.
  - **DEC-10:** an opt-in authenticated halt route, off by default, refused under the production profile
    without an authenticating interceptor.
  - **DEC-11:** `JsonRpcDispatcher` serves `/health` and `/ready`.
  - **DEC-12:** publish the CLI first; publishing is the maintainer's act.
  - **DEC-13:** a group does not retry; it reports which members are retryable (ADR 0033 as written).
  - **DEC-14:** depth 16 stays the loop bound, with a width limit added; no agent path in lineage.
  - **Also that day:** the first middleware for another SDK targets a2a-rs, then Go (ECO-04); a Goose A2A
    agent joins the interop runs once Goose serves A2A (ECO-07); the cross-language work follows the
    delegation defects directly; packages SWM-13, SWM-14, SWM-15 and ECO-06 were added; a pull request may
    carry several independent packages; and no plan document states an estimate, a quota or a limit on what
    one session takes on.
  - **Not decided, and not asked:** the evidence gate against the nightly job (ROADMAP release item 1), the
    spec-added field rule (conformance item 6) and the fleet inference quota S3.

- **2026-11-06, answers to the decision sheet on the official TCK, the dependency-source skips, stale-if-error, the gate injections and the ledgers** (all done in this branch unless stated):
  - **TCK: option D.** Pull requests, pushes and manual runs grade against a pinned `a2a-tck` commit (`70f6f73`); the nightly run floats on upstream `main` as a drift alarm that gates no pull request.
    The suite was measured at the pin in the first CI run there and the baseline and floors follow that measurement (`docs/official-tck-findings.md` section 26).
  - **The two dependency-source skips: accepted.** Each carries its argument beside the code.
  - **The stale-if-error change: kept** (RFC 5861 section 4; the default window is still none; `no-store`, `must-revalidate` and `no-cache` cards are never served stale).
  - **The four missing `prove_gates_fail.sh` injections: added before the tag**, so every gate of this release can be proved able to fail.
  - **Before the tag:** the `304` header merge (RFC 9111 section 4.3.4), the standards ledger with its CI step and the stricter `crit` handling, and (a) the server's JWKS parser honouring a key's own
    `alg`, `key_ops` and `use`.
  - **(c) The HS256 key as raw bytes: option (1), decided** (reply "c: fix", to my question whether the "a" of "a: agree, d: agree" meant (c)). `examples/genai-agent` reads `A2A_JWT_HS256_SECRET` as a key in
    base64 (`auth_card::hs256_key`; `openssl rand -base64 32`), so a typed passphrase is refused at startup; the book's samples, the validator's rustdoc and the authentication page say a key is random bytes;
    `probe_auth.py --secret` takes the same base64 key. The runtime is unchanged: `with_hs256_secret` still checks the length only, and RFC 8725 section 3.5's two rows stay `PARTIAL` with notes saying so.
    Hand mutants of `hs256_key`, baseline first and the file restored byte for byte: 5 of 5 (baseline 9 passed). The wiring in `main.rs` has no unit test: the example was run under `probe_auth.py` (27 of 27
    cases, 0 bypasses), and with `main.rs` reading the variable as text again the probe's valid-token controls (C1, C2, gRPC, WebSocket) were rejected and its exit status was 1.
  - **The RFC ledger ships before the tag: confirmed** (reply "ship before the tag, deleted only if it is safe", to my question whether `standards-ledger` meant before or after). The ledger, its CI step and the
    `crit` refusals stay in #197. The redundant branches: see *Waiting on the maintainer*.
  - **(d) `fetch_jwks` sends none of the card fetch's headers: option (1), decided** (reply "a: agree, d: agree"; I read "d" as this). The key-set fetch sends `Accept` and only the headers set
    with the new `CardFetchOptions::with_jwks_header` (read back with `jwks_headers()`; `Debug` prints names only). `a2a card verify` sets `--header` for the key fetch exactly when it already
    decided to send it there. CHANGELOG `### Behaviour Changes`, the 0.15 to 0.16 upgrade guide and `book/src/deployment/provenance.md` say so; RFC 8725 section 3.10's row keeps `IMPLEMENTED_UNTESTED`
    (the URL allow-list half is the caller's, and no test sets `jku`, `x5u` or a header `jwk`). Hand mutants, baseline first and each file restored byte for byte: the fetch and the option, 7 of 7
    (baseline 8 passed in `jwks_fetch_tests`); `connect.rs`, 2 of 2 (baseline 8 passed in `card_origin`).
  - **CodeQL alerts 191 to 204 ("Log entry depends on a user-provided value", `otel/telemetry/prometheus/tests.rs`): dismissed as `Used in tests`** (option A). The maintainer ran the dismissal; the only check
    this session could make is that the 14 review threads read resolved. Comment used: "Test-only: this assertion message prints a local test exporter scrape. No production path and no external input."
- **2026-11-01, answers to `docs/audits/2026-11-01-triage/DECISIONS.md`** (all built or recorded as
  below; the forks are described there):
  - **F1, 0.16.0 breaks: all five.** `#[non_exhaustive]` on the generated wire structs (G-10),
    `tls-rustls` as a default feature of the server crate (G-06), `RequestContext.context_id` becomes
    `ContextId` (G-18), `AgentCard::new` defaults `streaming` to true (G-07), and `sign_agent_card` is
    removed (NEW-g-api-4). Each under Breaking Changes with a migration. No `**Cadence exception:**` line
    is needed for a 0.16.0 dated in November or later (0.15.0 is dated in October; the check compares
    calendar months, and this file said otherwise until 2026-11-02).
  - **F2, loopback and proxies: exempt loopback by default**, `A2A_PROXY_LOOPBACK=1` to opt back in, and
    Go's `NO_PROXY` dialect (B-23).
  - **F3, bad `OTEL_*` values: warn and fall back**; only an unusable endpoint URL still fails.
  - **F4, Production profile: refuse** a process-local halt, lease, push-config or audit store when the
    task store hands out claims, with an explicit opt-out (amends ADR 0025).
  - **F5, delegation on shutdown: detach and resume.** With a journal attached, shutdown detaches; the
    resume streak resets on any event; stream keep-alive for gRPC and WebSocket; a journaled
    delegation can be leased and budgeted.
  - **F7, one HTTP pool: build ADR 0032's opt-in `HttpPool` now** (not the "document the `Arc` pattern"
    position the triage recommended).
  - **F8, container image: publish a signed image to GHCR from `release.yml`** with provenance (written
    here, cannot be exercised here), beside fixing the README and manifest.
  - **F9, Agent Skills: an ADR now, a feature-gated module in 0.17.0**, no script execution.
  - **F10, steering a running agent: an ADR and the extension URI now, the build after the audit PR.**
  - **F12, swarm designs: only the four fixes** (H16, NEW-h-designs-1, -4, -7) in this PR; each design is
    its own ADR and later PR.
  - **F11, changelog: a highlights block (at most 15 lines) checked by `check_release_tree.py`, and
    `### Internal` moved out to `docs/changelog-internal/`**, as its own commit at the end.
  - **F6, patch behaviour policy: no work.** The maintainer's answer: "we are planning to release
    v0.16.0, v0.15.1 was never released." Read as: the `[0.15.1]` changelog section (dated 2026-10-26,
    never tagged) is not a release and its entries belong to 0.16.0's notes; no patch gate is built.
    That folding is not done yet (group P); say so to the maintainer if it was not what they meant.
  - **F13 to F15 were not asked;** the positions in `DECISIONS.md` stand until told otherwise (F13
    accept and document the window, F14 a bounded wait in the stream reader, F15 certificate reload
    after 0.16.0 and deprecate `tls_config_with_extra_roots` now).

- **2026-10-28:** replicas must work without session affinity, and the
  release is not ready until they do and the observability stack works out of
  the box; every check is to be run live (llama.cpp with current small Qwen
  and Gemma models, a real Collector, Prometheus, Grafana, trace and log
  backends). Supersedes the next entry.
- **2026-10-24 (superseded 2026-10-28):** multi-replica high availability is
  not a requirement for 0.15.0. It shipped as a documented limitation
  (CHANGELOG "Known Limitations", the book's horizontal-scaling page).
- **2026-10-08:** commits are authored as Tom F. with sign-off; release tags
  are signed with the maintainer's own SSH or GPG key and CI verifies them;
  new distribution channels (the CLI, Homebrew, winget) are drafted in-repo
  only, and the maintainer publishes. The Langfuse preset and every page
  default to a self-hosted Langfuse and lead with self-hosting; Cloud is an
  alternative only.
- **2026-10-14:** every audit-register recommendation approved as written;
  R49, the types generated from the proto (ADR 0016); R12 as a one-shot
  migration per store (`migrate_caller_keys`), not reading old keys for a
  release; R67 option (b) with 0.15.0 as the next release; OpenTelemetry as
  in Step 4; R68, follow the text.
- **2026-10-15:** R69 option (a), the store reports the log position a saved
  task reflects. Later the same day, for the next session's plan:
  `subscribe_max_idle` off by default, kept as an opt-in (§3.1.6); lag
  catch-up paging, so `streamLagged` remains only where the log no longer
  holds the events (§3.5.2); `application/a2a+json` for a request that states
  no preference, gated on `scripts/go_sdk_interop.sh` (§11.1); the card
  resolver honours `max-age` with an always-revalidate option and an opt-in
  default lifetime (§8.6, §8.6.2); the §5.7 and SLIMRPC error-mapping drafts
  re-verified and held; for 0.15.0, UCUM units, `a2a.server.latency` renamed
  `a2a.server.request.duration` with the old name removed, and
  `init_otlp_pipeline` taking an optional service name — not the single
  outcome counter; commits carry `Signed-off-by` only, and
  `CONTRIBUTING.md` follows. After the a2a-go check failed (its streaming
  calls name no JSON type and it reads only `application/json` errors), the
  narrowed §11.1 rule: a request asking only for an event stream keeps
  `application/json` errors. A part-level at-rest cipher hook (AES-256-GCM
  on message and artifact part payloads, structure left plaintext) for
  GDPR-25-1 and GDPR-32-1a.
- **2026-10-16:** the audit trail protects who and what its records name,
  with per-person keys that can be destroyed (crypto-shredding), amending
  ADR 0015 — chosen over keyed digests alone and over deferring it.
- **2026-10-18:** the OTLP exporter stays in `a2a-protocol-sdk` only; the
  WebSocket listener gets an opt-in `Origin` allowlist (built,
  `with_allowed_origins`); an unidentified caller is rate-limited by its
  peer address (built); a total-task cap across tenant partitions is an
  option (built, `TenantStoreConfig::with_max_total_tasks`), and the
  approval-gate refusal under caller isolation stays.
- **2026-10-20:** §3.5.2: build a per-task watermark so the in-memory event
  log never trims what an attached stream still owes (bounded by a hard
  ceiling), with an independent review. §12.4: SLIMRPC stays PARTIAL until
  agntcy-slim-rpc carries error details; no details in the message text.
  Tool calling moves into the SDK as a feature-gated module (ADR 0022),
  superseding the earlier examples-only decision below.
- **2026-10-21:** production-grade safety work for delegation at scale,
  each built with an ADR, tests that fail without it, and an independent
  review where it touches the store/stream contract. Provenance: receivers
  verify present signatures by default and refuse altered content, signing
  turns on when a key is configured, unsigned peers still interoperate
  (marked unverified), and the production profile requires a key.
  Deadlines and budgets: an extension carrying an absolute deadline and
  named meters (tokens, tool calls, cost in a named currency), decremented
  per hop, with the remainder visible before expensive work. Production
  profile: builder presets (`RequestHandlerBuilder::production()`,
  `ServeConfig::production()`) that refuse to start on plaintext off
  loopback, an undeclared binding, no authenticating interceptor, or
  delegation without leases and a halt store; defaults unchanged. Instant
  halt: the Postgres halt store pushes halts and cross-replica cancels
  with LISTEN/NOTIFY; SQLite and in-memory keep polling. Also: narrower
  credentials per hop through RFC 8693/8707, idempotency keys for tool
  side effects by default, a multi-agent prompt-injection harness, the
  tool-calling study published, kill-switch conformance tests, upstream
  drafts for deadline propagation and provenance (not filed without the
  maintainer), the three encryption verifications, and the removal of the
  0.10/0.12 deprecations in 0.15.0. Built differently from this record in
  two respects: ADR 0023's deadline is relative (`remainingMs`, as gRPC's
  `grpc-timeout`), not absolute, so clock skew between agents does not
  move it; each hop's remainder is what its parent reserved. And the
  handler preset is `with_profile(Profile::Production)`, not
  `RequestHandlerBuilder::production()`, because profiles are how the
  builder already applies presets (ADR 0025).
- **Earlier, still standing:** ~~tool calling stays in the examples, not the
  crates (`examples/rig-agent`)~~ (superseded 2026-10-20, above); the rig integration crate is held
  unpublished; the cargo-mutants patch is kept in-repo, not proposed
  upstream (`scripts/cargo-mutants/README.md`); a store that cannot isolate
  refuses a request naming a tenant (G3 option 2); caller isolation is on by
  default with an authenticating interceptor (2026-10-12); the store cap and
  the terminal gate were kept as they are (2026-10-03, G4 in
  `docs/swarm-orchestration.md`); `deploy-agent` runs on jemalloc.
- **Rejected designs worth not re-proposing:** the halt writing `Canceled`
  itself, and re-checking the halt after the row is written (both
  2026-10-09); for §13.1, a composite tenant string, a nested future per
  method and a general `TaskAuthorizer` hook. The reasons are in
  `handoff-history.md` under each date.
