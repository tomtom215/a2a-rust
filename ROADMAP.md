<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# Roadmap

Current release: **0.17.0**, prepared and dated 2026-12-05; until the maintainer tags and publishes it, the published release is **0.16.0** (2026-11-19). It is the first to publish `a2a-protocol-net`; the SLIMRPC binding stays unpublished (the maintainer's D5 of 2026-12-05). **0.15.0** was published 2026-10-25; a `0.15.1` was prepared on 2026-10-26 and never tagged or published, and what it held ships in 0.16.0. MSRV **1.94** (raised from 1.88 for sqlx 0.9 on 2026-10-23; edition 2024).

## What this file is

Every item below is derived from something already committed to this
repository — a `#[deprecated]` attribute, a documented removal, a measured
gap, a workflow that does not yet do what it claims. Nothing here is an
invented milestone, and no dates are asserted, because sequencing and
priority are the maintainer's call, not a thing to infer from the tree.

Items are grouped by whether the work is *already decided*, *decided but
unscheduled*, or *open questions*
that need a maintainer decision before any work starts.

## After 0.16.0

**Status lives in [`docs/backlog/register.json`](docs/backlog/register.json)** (since 2026-11-29, FND-05),
checked by `scripts/check_backlog.py` in CI. What is not done, from it:

<!-- backlog-register:begin -->

Generated from [`docs/backlog/register.json`](docs/backlog/register.json) by `scripts/check_backlog.py --write`; do not edit between the markers. 347 rows: 80 open, 106 partial, 20 decision, 12 maintainer-action, 6 waiting-upstream, 3 accepted, 119 fixed, 1 stale. The 224 not done, by area:

- **adopter-audit-2026-09-22**
  - `AA22-C12` (partial): Agent-card interface URLs used unchecked (SSRF, https-to-http token leak)
  - `AA22-C17` (partial): CachingCardResolver: no TTL, stampede, no stale-on-error, new client per fetch, etc.
  - `AA22-C18` (partial): A2aClient not Clone; EventStream not a Stream; cancel_task rejects TaskId; no per-call headers
  - `AA22-C21` (open): Default accepted_output_modes injected; HttpClient(String) drops the error chain
  - `AA22-C7` (partial): Blocking send_message limited by 30 s request_timeout; retry off by default
  - `AA22-K2` (partial): Prelude lacks what a server or coordinator needs
  - `AA22-K3` (partial): SDK README feature table; conformance and proto not forwarded; no root example
  - `AA22-K4` (partial): slimrpc docs contradict the README and name A2aClientBuilder
  - `AA22-O12` (partial): OTLP setup covers only part of OTEL_* configuration
  - `AA22-O14` (partial): Health endpoints inconsistent across bindings
  - `AA22-O16` (partial): INFO logging: two lines per request, method name and endpoint URLs
  - `AA22-O6` (partial): Streaming latency measures only stream setup; no stream metrics
  - `AA22-O7` (partial): Metrics built before the global MeterProvider are silently no-op
  - `AA22-O8` (partial): Client has no spans, metrics hook or retry counter; after() skipped on error
  - `AA22-S10` (partial): EventEmitter::status cannot carry a message; context_id is a String
  - `AA22-S11` (decision): README one-line serve() is unhardened; no top-level task cap
  - `AA22-S14` (partial): -32009 refusal has id null; no v0.3 compatibility layer
  - `AA22-S5` (partial): No delegation helpers
  - `AA22-T11` (partial): Core structs not #[non_exhaustive]; TaskState::ALL exposes the count
  - `AA22-T12` (partial): Part::data(Null) rejected by Go; Part::file empty gives raw(""); no message id generator
  - `AA22-T4` (partial): ES formatter ties; crit unchecked; bad signature is -32603
  - `AA22-T6` (partial): JSON-accepted values not convertible to proto give INTERNAL; has_valid_timestamp too lax
  - `AA22-T7` (partial): JSON requires contextId on Task; large numbers rounded; 1e400 rejects the message
- **devex**
  - `A15` (partial): Pool size is now settable (DATABASE_POOL_SIZE, `new_with_pool_size`) and the push pool is a fixed 2, so a replica opens size+2 rather than 20. Readiness still checks only
  - `A26` (partial): On a many-core node the pod runs one tokio worker per node CPU and jemalloc sizes its arenas from the node's CPUs (and would even under a CPU limit), against a 256 Mi mem
  - `AA22-N2` (open): An OAuth2 token endpoint's 429 or 5xx is classed permanent
  - `B-15` (partial): The CLI still has no TLS or proxy flags, but it now picks up SSL_CERT_FILE/SSL_CERT_DIR and the proxy variables, which covers private-CA and self-signed agents on JSON-RP
  - `BL-011` (open): Remove the names deprecated in 0.15.0 and 0.16.0 that STABILITY.md section 3 now allows removing
  - `BL-025` (open): File-length debt: .file-length-baseline holds 82 files over 500 lines (shrink-only ratchet)
  - `BL-050` (partial): Small, left as found: five identical examples/*/src/card_url.rs with no sync check; process metrics count their own fd (+1) and assume USER_HZ is 100
  - `BL-054` (open): ADR 0031 discovery beyond one link: Proposed, nothing built
  - `G-06` (partial): Both directions still hold: the SDK's defaults compile the OTLP exporter and tonic for hello-agent (deliberately), and the server crate alone cannot reach any https:// we
  - `G-07` (partial): All three sub-claims hold: new() yields a card build() refuses, validate() names no index, and streaming is opt-in, so the flagship example cannot stream; AgentCard's rus
  - `G-09` (open): ServeConfig (idle_timeout, header_read_timeout, allowed_hosts) is not applied to a gRPC or a WebSocket listener
  - `G/D-10` (partial): The example is ~106 lines (52 of code) above its tests, a third of main() is telemetry the README does not mention, and it relies on the SDK's default `otlp` feature, so
  - `G/D-11` (partial): Both the prelude rustdoc and the SDK README's 'Prelude Contents' list a subset of what the prelude exports, and `ServeConfig` is not in the prelude although `Server` is.
  - `NEW-a-l-1` (partial): deploy-agent never purges terminal tasks. With DATABASE_URL set, retention silently changes from the in-memory default (10,000 tasks, 1 h TTL) to forever: `tasks`, `task_
  - `NEW-g-api-4` (partial): STABILITY.md section 1 says the crates are at 0.15.0, 'the newest release' (0.15.1 shipped 2026-10-26), and promises that sign_agent_card 'is removed in 0.16.0'. It is st
  - `NEW-g-docs-1` (open): `without_tls()` is documented as 'plain HTTP only', but only `build()` honours it. `build_grpc()` ignores `config.tls`: an `https://` endpoint gets TLS from transport/grp
  - `NEW-g-docs-5` (partial): The shrink-only ratchet on ignored book blocks matches only fences at column 0. An indented fence (inside a list item, which rustdoc still treats as a code block) escapes
  - `WT-D-10` (open): CLI: a 401 or 429 prints status and body only (no WWW-Authenticate, Retry-After or --header-env hint)
  - `WT-D-11` (open): CLI: a message is one argument (128 KiB at most); `a2a send URL -` sends the text "-"
  - `WT-D-12` (open): CLI: no flag bounds a stream that has started (library's 300 s)
  - `WT-D-13` (open): CLI: after a stream idle timeout the "card named another URL" hint is wrong
  - `WT-D-17` (open): REST dispatcher: OPTIONS with no CORS configured is 200 {"status":"ok"}; JSON-RPC answers 204
  - `WT-D-18` (open): genai-agent logs three WARNs about its own card at startup
  - `WT-D-9` (open): CLI: a URL without a scheme exits 1 though the table puts unparseable values under exit 2
- **docs-book**
  - `BL-012` (open): One book page that lists the Known Limitations by id, linked from the changelog
  - `BL-013` (open): Three documents repeat a sentence the code has outgrown: ADR 0057, ADR 0035, the doc comment of dispatch/websocket/serve_config.rs
  - `BL-021` (open): docs/readiness-bar.md says "F1 is measured" in one section and lists F1 as not measured in two others: make them agree
  - `BL-022` (open): Antipattern classes to remove: present-tense moments, underived counts in prose, multi-id status rows, registers with no status field, limitation restated in three places
  - `BL-026` (open): Book ignore debt: .book-ignore-baseline holds 1 entry (book/src/bindings/slimrpc.md, 4 ignored blocks)
  - `DOC-02` (partial): docs/lf-readiness-review.md section 4 item 1 says there is no dependency-update automation
  - `DOC-05` (partial): docs/swarm-scale-findings.md Finding 8 ("the single-writer refusal does not cross replicas") is superseded by turn claims
  - `DOC-06` (partial): docs/handoff.md is behind HEAD: "Now" describes #220 and #222 as open branches; "Next, in order" 6 and line 796 say the benchmark harness pins =0.14.1
  - `G/C-01` (decision): The CHANGELOG is 806 KB and growing; [Unreleased] alone is 74 KB with ~100-word bullets, internal notes and lab measurements, and no release has a one-screen summary.
  - `G/C-02` (decision): Nothing stops a breaking behaviour change in a patch: semver-checks sees only API, and the release gate keys on the words '### Breaking Changes', which 0.15.1 avoided by
  - `G/C-03` (partial): Book coverage is near-total, but 14 rustdoc examples (EventEmitter's among them), the slimrpc README's five blocks and three example-README blocks are compiled by nothing
  - `G/D-07` (partial): The hidden card on the Axum, REST, gRPC and WebSocket dispatcher pages advertises only JSON-RPC while the page serves another binding; a reader who expands and copies it
  - `NEW-g-docs-6` (partial): 'TLS verification is the library's, against its bundled roots, with no way to turn it off here.' Since 57f034e the library's default (crates/a2a-protocol-client/src/tls.r
  - `NEW-g-docs-7` (partial): When a release section exceeds 120,000 characters the GitHub release body keeps only '### (Known Limitations|Breaking Changes|Deprecated|Security)' and drops the preamble
  - `WT-D-16` (open): Dead anchors and links in design records (plan.md 11, spec/slimrpc_v1 1, vendored spec 10)
  - `WT-D-6` (open): Server and SDK crate READMEs: hidden "# " lines show on crates.io; SDK Quick Start has no dependency line or fn main
- **eng07-lifecycle**
  - `ENG07-D13` (partial): Under DurableProduction an event whose push rows the outbox refused at reservation, or whose configs could not be read, was stored anyway: its deliveries were left to one attempt from memory or given up, and a stopped replica left a stored event no row owed
  - `ENG07-D16` (partial): A lease grant was not fenced by the granting send's turn claim: a send that stalled past its claim's time to live after reading its task replaced the lease of the send that took the claim over
  - `ENG07-D17` (partial): Under DurableProduction the push bound dropped deliveries owed: at push_queue_capacity a lane dropped a recording job of a stored event and the outbox dropped a waiting row (or the new one) and answered Ok(dropped), which the lanes counted durable
- **fleet-correctness**
  - `B-10` (partial): Quiet WebSocket and gRPC streams still carry no traffic by default on either side, so an L7 load balancer's idle timeout (often 60 s) closes them. Turning keepalive on by
  - `B-12` (partial): The direct WebSocket dial is still tokio's sequential connect with no happy eyeballs and no TCP keepalive.
  - `BL-028` (open): SLIMRPC known limits: federation by manual bundle exchange, rotation covers JWT-SVIDs only, single-machine tests, static-token identity untested; agent cannot see a client abandon a stream
  - `BL-047` (open): Cross-replica: a cancel reaches another replica's executor at the owner's next renewal (1 s) unless a halt store pushes it; subscribe on a non-owning replica polls the event log
  - `BL-055` (open): ADR 0033 group delegation (fan-out): Proposed, nothing built
  - `D-09` (partial): The connect timeout and protocol-level handshake failures are still non-retryable Transport errors and a 503 handshake's Retry-After is dropped; TLS failures are not affe
  - `D-11` (partial): Plain EventStream and follow_task still never resume a cut stream and retries are still off by default; only the Delegation API resumes now.
  - `D-18` (open): Parked-task expiry: the stream that ends without a terminal state; the continuation that races the sweep
  - `D-21` (partial): A rolling deploy no longer cancels tasks; it fails every turn still running after 5 s as transient and refuses new sends retryably, but the work is still lost and has to
  - `E-F12` (partial): max_concurrent_tasks is enforced per process, so a fleet of N admits N times the limit, and the docs do not say so.
  - `G-20` (partial): The blocking-send half is fixed for JSON-RPC, HTTP+JSON and WebSocket with tests; other timeouts still say only 'timed out', and the gRPC blocking send is still capped at
  - `KL-01` (open): Steering: a message handed to a replica that just died is accepted and unread until the claim expires; no gRPC/WebSocket tests; two-process proof not in CI
  - `KL-13` (open): Load and admission across a fleet: ORCA over gRPC trailers, queue-cap gauge, priority, preemption, fleet-wide admission and limits (H7, H9, H17)
  - `R3` (partial): Push outbox: a writer whose process dies mid-write is settled only after the hold; rest of R3 and the ADR 0037 not-covered cases
  - `S3` (open): Fleet-wide inference quota and cost reservation with a declared overshoot bound
  - `SEC-14` (partial): Outbound webhook concurrency is now bounded per destination and overall, in front of any sender. There is still no per-caller quota, no per-destination rate, no URL verif
  - `W2-hostile-3` (partial): A finished task whose owner died is completed only after about three claim lifetimes
- **governance**
  - `BL-004` (decision): Decide: is a field a specification revision adds a minor or a patch addition
  - `BL-032` (maintainer-action): Register a2a-rust.dev so conduct@ and security@ addresses can be restored
  - `BL-051` (decision): Decide ADR 0028: whether Tokio stays mandatory on wasm32-unknown-unknown (qualify ADR 0003 so a runtime seam can land as phase 1)
  - `BL-052` (decision): ADR 0029 local network discovery: built and tested, crate not published; whether and under what name is undecided
  - `BL-053` (open): ADR 0030 delegation resume and journal: still "Proposed" though built (resume, reattach, in-memory, PostgreSQL and SQLite journals)
  - `BL-059` (maintainer-action): Delete two redundant remote branches (claude/inspiring-mccarthy-rgpntj-304-merge, -standards-ledger)
  - `BL-064` (decision): Handoff "First, next" 2: Phase 2 target sheet (scale, failure detection and recovery, latency, memory, cold start, telemetry cardinality) and a plan, for approval before building
  - `BL-065` (open): STABILITY section 7: 1.0 needs two consecutive minors with no break; 0.13-0.16 each broke, so the count is zero
  - `E6` (maintainer-action): Three Scorecard alerts remain: Code-Review #126, Branch-Protection #93 (need G1), Vulnerabilities #125 (RUSTSEC-2026-0459 waiver)
  - `G1` (maintainer-action): main is unprotected; the protect-main ruleset is disabled
  - `X-13` (decision): MSRV 1.94 against 1.85 (a2a-rs)
- **observability**
  - `BL-010` (open): Remove init_otlp_pipeline and init_otlp_pipeline_with_endpoint (deprecated 0.16.0, removable no earlier than 0.17.0)
  - `BL-041` (open): OpenTelemetry wiring audit, still open: H3 (SLIMRPC multicast span), M6 (WebSocket upgrade refusals not metered), M7, M8, M10 (client retries invisible), M11 (no DB span on push-config, audit, halt, lease, retention stores), M12, M15 (axum A2aRouter, SLIMRPC), L1, L3-L12; SQLSTATE in error.type
  - `C-05` (waiting-upstream): The SDK cannot emit exemplars (upstream opentelemetry_sdk 0.33.1 hard-codes none and ignores OTEL_METRICS_EXEMPLAR_FILTER), and the shipped stack neither stores exemplars
  - `NEW-c-5` (open): OTEL_SDK_DISABLED accepts only case-insensitive 'true'; '1', 'yes' or 'on' are silently false. The spec's boolean rule says any value other than true, false or empty SHOU
  - `S4` (open): Independent visibility of a failed telemetry export; collector-outage and cardinality qualification
- **performance**
  - `E-F18` (partial): One optimistic append point per tenant chain for the whole fleet: each append is at least 2 round trips and every success invalidates the other replicas' reads. Back of t
  - `H13` (partial): All four sub-claims hold: count-bounded queues with no byte budget, base64 payloads inside the task row, SQL sends still O(history) twice, and an event log that grows wit
  - `H5` (partial): Unchanged since the audit: per-child renewal tasks doing a full GetTask every ttl/3, a per-turn watcher reading the lease store every second, and unbounded, unthrottled 2
  - `X-14` (open): Throughput gap to 0.14.1 and to a2a-rs: cheaper header-read bound, the timeout around the watch receiver in streaming
- **release-2026-12-05**
  - `REL-3` (maintainer-action): main and v* tags have no enforced protection visible from the repository; the publish environment's reviewers could not be read
  - `REL-4` (open): scripts/live/adopter/01-package.sh packages four crates, without a2a-protocol-net, and clears a 0.16.0 cache path
  - `REL-5` (maintainer-action): benchmarks.yml pushes generated pages to main with GITHUB_TOKEN, which a PR-only main ruleset (D4) refuses
  - `REL-6` (partial): Dependency qualification for v0.17.0: Dependabot PRs 235-243, the advisory floors, scanners, actions, images and toolchain, reviewed to a cutoff of 2026-12-06T11:58:41Z
- **release-eng**
  - `BL-014` (decision): ci_evidence.py refuses a release when any ci.yml job failed, and Nightly (informational) is continue-on-error on a floating toolchain
  - `BL-015` (open): spec-ledger.json cites CHANGELOG.md by line number, so every release preparation breaks check_spec_ledger.py: cite the heading
  - `BL-016` (open): check_provenance_manifest.py gave a wrong answer once (pass/nosignoff off by one): find the cause
  - `BL-017` (decision): Decide: an absolute coverage floor in codecov.yml
  - `BL-018` (decision): Decide: pin the toolchain a session and CI lint with (session image 1.97.0 vs CI 1.100.0; their clippy disagreed)
  - `BL-019` (open): release.yml's ci job is a reduced copy of ci.yml and nothing compares the two
  - `BL-033` (maintainer-action): A v* tag ruleset in the repository settings is unset
  - `S6` (partial): Release evidence manifest runs no test suite and is not signed on its own
  - `X-16` (decision): Publish the SLIMRPC binding (first publish) and build it on its declared MSRV
  - `X-17` (decision): Whether and how to distribute the a2a CLI (crates.io, release binaries, Homebrew, winget)
- **security-compliance**
  - `A3` (partial): Required audit: the spool of refused records is in memory; no result record after a tool ran
  - `B-18` (partial): A strict PEM constructor exists and is tested, but the old DER helper still drops a bad CA silently, and an SSL_CERT_FILE that holds no usable certificate is invisible at
  - `B-20` (partial): Trust still differs by path and has got wider: SSL_CERT_FILE reaches every HTTP path and WebSocket but not the gRPC client or OTLP, and gRPC needs its own tonic config ty
  - `B-23` (partial): Unchanged and now shared by every outbound path: NO_PROXY host:port and *.domain entries never match, upper case wins, loopback is not exempt, and SOCKS/HTTPS proxies are
  - `B-27` (partial): All four IPv6 edge cases are unchanged.
  - `B-28` (partial): Unchanged: no DNS caching or bound on client transports, an unpooled client per card fetch, and no ndots guidance.
  - `B-29` (partial): Unchanged: ring only on default paths, TLS 1.2+ AEAD suites, no FIPS, CRL or OCSP, and no insecure mode. A custom ClientConfig is the escape hatch everywhere except the t
  - `BL-007` (waiting-upstream): Remove the RUSTSEC-2026-0459 waiver when sqlx allows libsqlite3-sys >= 0.39
  - `BL-008` (waiting-upstream): Waivers RUSTSEC-2026-0543 (chrono) and -0555 (chrono-tz): remove each when its path drops the crate
  - `BL-031` (maintainer-action): PGP key for security reports: none published
  - `BL-035` (open): RFC ledger: 4 high-severity RFC 8725 rows implemented and untested (3.1 alg used, 3.3 all crypto validated, 3.8 keys belong to issuer, 3.9 audience)
  - `BL-036` (open): RFC ledger GAP: RFC 7515 5.2 and 7.2.1, the card verifier does not refuse a header name present in both protected and unprotected headers
  - `BL-037` (open): RFC ledger GAP: RFC 8725 3.2, ES256 card signing is hedged with a random nonce, not RFC 6979 deterministic
  - `BL-038` (partial): RFC ledger PARTIAL (8 rows): RFC 7519 4.1.4, 4.1.5, 7.2; RFC 8725 3.1, 3.2, 3.5 (two rows, one medium: HS256 runtime checks length only), 3.8
  - `BL-039` (open): The card verifier does not read a JWK's key_ops (RFC 7517 4.3): a sign-only public key is still used to verify
  - `BL-040` (open): Standards ledgers not started: RFC 7518, 7517, 8785, then 6750, 9068, 6749; a ledger for RFC 9111 and 5861 (the card cache)
  - `BL-045` (open): AES-GCM nonce budget is per process: R replicas can seal R x 2^32 under one key; proposed HKDF-derived per-value key is a format change with a two-step rollout
  - `BL-046` (open): Privacy residue: erased persons' audit records stay linkable; erase_caller leaves a tenant's shared partition; EncryptedTaskStore leaves ids, states, timestamps, metadata in the clear
  - `BL-057` (maintainer-action): File GHSA-hr9h-6jvf-wvg6 with RustSec (draft ready; three decisions left to the maintainer)
  - `BL-060` (maintainer-action): Code-scanning alerts on main: OSV alerts 183-186 (golang.org/x/net in ITK Go peers) and the six alerts of 2026-10-25
  - `BL-063` (open): RUSTSEC-2026-0592 (url <= 2.5.8): whether sqlx calls Url::origin() on untrusted input was not checked, so 0.16.0 users' exposure is not known
  - `E1` (decision): Profile::RegulatedData does not check the tool loop step journal; declared controls reported as declared, not verified
  - `H2` (partial): On main a private CA and mTLS work on JSON-RPC and HTTP+JSON (ClientBuilder::with_tls_config), WebSocket (WebSocketTransportConfig::with_tls_config), gRPC (with_grpc_tls_
  - `KL-16` (open): Network: Host check for non-loopback listeners, Origin check on HTTP, DNS cache, fips feature, CRL and OCSP (B-25, B-28, B-29)
  - `NEW-f-4` (partial): The deny-list approach cannot see an operator's own address plan. Multi-label names resolved through Kubernetes search domains (ndots:5: kubernetes.default, redis.prod, s
  - `S2` (open): Skill content pinning: manifests over bodies and resources, deployment pins, hashes in audit evidence, revocation
  - `SEC-13` (decision): Unchanged: https webhooks are validated by one lookup and connected by another, so a rebinding name still gets a TCP connection and ClientHello to an internal address:por
  - `SEC-17` (decision): A custom PushSender (e.g. reqwest, which follows redirects and re-resolves) still gets only the creation-time static check; the requirement is in the book but not on the
  - `W2-LIVE-11` (open): A trusted project skill can take an operator skill's name with a look-alike character
  - `X-07` (open): SSRF corpus never run against both SDKs
  - `X-18` (open): The CLI does not say whether it sends usage telemetry or that it redacts credentials
  - `X-19` (open): Regulated use: crash-time audit consistency, cross-replica erasure, metadata encryption, onward propagation
- **spec-conformance**
  - `AA22-OW1` (open): a2a-go cannot read this SDK's securityRequirements (T1, write side)
  - `BL-001` (decision): Spec ledger: the 4 PARTIAL rows (3.5.2, 5.7, 7.6.1, 12.4): a test for each, or the reason it stays partial
  - `BL-002` (open): The 7 MUSTs the official TCK marks manual and the 16 it marks not tested: cite a test of this repository for each, or say there is none
  - `BL-003` (open): A conformance run for the WebSocket binding, which is outside both external suites
  - `BL-005` (decision): Decide: A2A v1.1 (v1.1.0-rc tagged upstream 2026-10-29): diff it against the spec ledger now, or wait for a release
  - `BL-042` (open): ADR 0025 plaintext refusal and warning were not checked on CombinedDispatcher and SLIMRPC
  - `BL-043` (open): Spec ledger: MAY entries relabelled SUPPORTED are not started
  - `BL-048` (open): Interop: card_signature_interop.py checks Python only
  - `X-22` (decision): Decide whether itk.yml pins A2A_ITK_REVISION as acts.yml does; record this repository's own ACTS counts per binding
- **testing-verification**
  - `AA22-OW11` (open): The coordinator end-to-end test against a2a-go that phase 1 promised and did not build
  - `BL-006` (open): Qualify what the qualification matrix lists as not covered: multi-host network, SQLite under faults, disk full, OOM kills, clock skew, slow database, 60 replicas, a provider other than llama.cpp
  - `BL-020` (open): statement_count.rs counts 0 statements when PostgreSQL has SSL on: refuse a server that accepts the SSLRequest
  - `BL-023` (open): mutants.toml is not read by cargo-mutants (it looks for .cargo/mutants.toml): generated proto code is mutated and the full sweep has no timeout cap
  - `BL-024` (open): Raise coverage on the weak files: handler/event_processing/background/mod.rs (54.2%), serve.rs (67.5%), background/push_delivery.rs (72.8%)
  - `BL-027` (partial): Soak: sustained traffic over hours (rotation under load, RSS and queue growth, store eviction at steady state)
  - `BL-029` (open): examples/resilient-agent is not run in CI with a database (example-surface runs the older examples only)
  - `BL-030` (open): prove_gates_fail.sh: no complete sweep has been run against the current gate set
  - `BL-044` (open): Mutation testing: read the next scheduled full sweep's logs; whether the incremental run at b1c4a84d was clean was not known
  - `BL-049` (open): Gates: a mutation shard that starts after its PR merges grades nothing; the Windows stress-test connect failure has no known cause; tck-self-test's a2a-inspector step exits 1 under continue-on-error, not investigated
  - `CI1` (open): Two macOS mDNS discovery tests failed on main once; not reproduced, not root-caused
  - `CI2` (open): blocking_over_stream_e2e a_send_carried_over_a_stream_crosses_the_same_proxy tolerates only a 500 ms machine pause
  - `E-F26` (partial): SQLite claims use the host wall clock, so a forward step past the TTL (NTP step, VM resume) makes live claims look expired until the next renewal, during which a continua
  - `N14` (partial): Migration rehearsal incomplete: PostgreSQL 0.15->0.16 for audit and push-config stores, PostgreSQL rollback, rolling two-version deployment
  - `S5` (partial): Measure the unmeasured readiness-bar rows (R5-R7, F1-F5, L2, L5), a second replica, PostgreSQL/SQLite, other bindings
  - `X-15` (open): the production-readiness measurement matrix is incomplete
- **tool-loop**
  - `BL-009` (open): Run the live tool-loop files against a provider other than llama.cpp with Qwen3-1.7B
  - `KL-08` (open): Agent Skills: no hot reload; not run on Windows or macOS; hard-link and FIFO cases
  - `S1` (partial): Durable step journal: nothing begins an orphaned task again, no compensation, no two-replica test
  - `W2-LIVE-12` (open): finish_reason content_filter with partial text completes the task unmarked (only length is marked)
  - `W2-LIVE-13` (open): A tool call cut at max_tokens surfaces as the provider's HTTP 500 and fails the task internal
  - `W2-LIVE-8` (open): A provider error body reaches the invoke_agent span events and the log, where the book says spans carry no content: redact it or correct the book
- **upstream**
  - `AA22-OW13` (waiting-upstream): a2a-go's client loses JSON-RPC streaming pre-stream errors (S2)
  - `BL-034` (waiting-upstream): Listing on the ITK dashboard waits on upstream changes (draft not sent)
  - `BL-058` (maintainer-action): Upstream drafts not sent (13) and held (3): see docs/upstream/README.md
  - `BL-061` (waiting-upstream): Private advisory to a2a-python is open: file nothing public about it
  - `BL-062` (open): In flight outside this repository: adk-rust patch needs porting from 0.12 to 0.15+; rig #391 comment drafted, not posted; AutoAgents #52 unanswered; a2a-rig-held crate unpublished
  - `H19` (decision): Trace context crosses non-Rust hops by standard headers; lease, budget, idempotency, failure class and approval are ignored by non-Rust peers; halts never cross a process
- **x2-review-2026-11**
  - `X2-2` (open): A continuation's save can overwrite an event another replica's still-running turn folded; only a compare-and-set write would refuse the stale save
  - `X2-3` (open): rpc.client.call.duration's error.type and rpc.status_code take a code the peer chose (JSON-RPC's as_i32), so a hostile peer can grow the series count
- **x4-review-2026-12-03**
  - `X4-1` (open): Unverified integration and release-candidate provenance
  - `X4-11` (partial): Cancel token is signaled before application cancellation hook can reject
  - `X4-12` (partial): Non-acceptance is a trusted peer assertion, not a universal proof
  - `X4-13` (partial): Idempotency key and message ID do not establish immutable request equivalence
  - `X4-14` (partial): Scheduled mutation workflow consumes extreme runner capacity and fails
  - `X4-15` (partial): Repeated CI feature-matrix execution has measurable residual cost
  - `X4-16` (partial): Self-referential test selection verifies execution, not required coverage
  - `X4-17` (partial): Tests encode faulty contracts and test-count optimization is misleading
  - `X4-18` (partial): Assurance/governance complexity is a maintenance and context cost
  - `X4-19` (partial): SSE frame-count limit is not a practical byte cap; zero capacity cannot progress
  - `X4-2` (partial): SSE event-size accounting fails on empty data lines
  - `X4-20` (partial): Preflight source fingerprint hashes untracked names, not contents
  - `X4-21` (partial): Local nextest verifier can accept 0 of 0 selected tests
  - `X4-22` (partial): Leg report validation ignores recorded OS and toolchain
  - `X4-23` (partial): Mutation evidence accepts generic cargo errors and collapses duplicate planned identities
  - `X4-24` (partial): Mutation disk monitor watches output filesystem and kills only parent PID
  - `X4-25` (partial): Local preflight repeats listing work already performed by leg.sh
  - `X4-26` (partial): 18 duplicated network functions are held together by a brittle text-copy gate
  - `X4-27` (partial): Exact duplicate example tests and helper implementations
  - `X4-28` (partial): Dropped-ServeReport gate accepts explicit discard and does not prove observation
  - `X4-3` (partial): SSE backlog draining copies the full remaining suffix per frame
  - `X4-30` (partial): Stream public documentation contradicts actual error and buffering behavior
  - `X4-31` (partial): Transitive advisory-floor check combines independent consumers and can miss allowed vulnerable versions
  - `X4-32` (partial): Lease generation fencing is incomplete for expiry and stale reaper cleanup
  - `X4-33` (partial): PostgreSQL coverage discovery can succeed with an empty plan or only one case per module
  - `X4-34` (partial): Mutation shards repeatedly compile nextest despite pinned archive installer
  - `X4-35` (partial): Incremental mutation scope ignores deletions/test-only and configuration-only changes
  - `X4-36` (partial): Register and plan carry stale duplicate status/evidence
  - `X4-37` (partial): Complexity hotspots remain across lifecycle and transport despite local length ratchets
  - `X4-38` (maintainer-action): CodeQL rust/unsafe-deserialization #237 and #238 on params_from_slice (open on main; reported in PR 241 because the file changed)
  - `X4-4` (partial): Push-lane and outbox capacity is a soft bound with unbounded terminal exception
  - `X4-5` (partial): DurableProduction can lose queued or refused delivery obligations
  - `X4-6` (partial): Typed streaming events round-trip through synthetic JSON-RPC/SSE
  - `X4-7` (partial): Unknown delegated spending restores the original grant
  - `X4-8` (partial): Cancellation debt acquisition conflates contention, failure and ambiguous commit
  - `X4-9` (partial): Local mutation source-fingerprint mismatch still reaches a passing aggregation

<!-- backlog-register:end -->

**Frozen on 2026-11-29: everything below in this section is the list as written on 2026-11-18; status now
lives in the register under the same ids.**

**Since 2026-11-25 the plan for this work is [`docs/program/README.md`](docs/program/README.md)**, approved
by the maintainer that day with the decisions it needed (`docs/handoff.md`, *Decisions the maintainer
made*). It carries every item below that is still open as a work package with its evidence and acceptance
checks, plus the work the items below did not name; `docs/program/status.json` holds the status. The list
below is kept as written on 2026-11-18; where it says `[decision]` and the handoff records the decision,
the decision is made.

The backlog for 0.16.x and 0.17, written on 2026-11-18 from
[`docs/audits/0.16.0-release/findings.json`](docs/audits/0.16.0-release/findings.json):
every register row that was open when 0.16.0 was prepared, and the release's
Known Limitations, each judged not to block the release. **Nothing in this
section is done.** Within a group the items are in the order to take them.

`[0.16.x]` is a fix, a test, a measurement or a document that a patch can
carry (STABILITY.md §3: a patch has no breaking change). `[0.17]` is a feature
or a break. `[decision]` needs the maintainer's decision before any work. The
ids are register rows; the register says where each one's evidence is.

### A2A v1.0.1 conformance gaps found by the TCK and ITK

1. **Done 2026-11-22, upstream.** The two baselined MUST failures of the
   official TCK, `CORE-SEND-003` (three bindings) and `HTTP_JSON-ERR-001`,
   were corrected in the suite (a2aproject/a2a-tck#276); the pin moved to
   `5e6f37c` and the baseline is empty (`docs/official-tck-findings.md` §27).
2. `[0.16.x]` The 4 `PARTIAL` rows of the spec ledger
   (`python3 scripts/check_spec_ledger.py`): a test for each, or the reason it
   stays partial.
3. `[0.16.x]` The 7 MUSTs the official suite marks manual and the 16 it marks
   not tested: for each, the ledger cites a test of this repository or says
   there is none.
4. `[0.16.x]` Run ACTS per binding and record this repository's own counts;
   the conformance statement quotes a reviewer's. Decide whether `itk.yml`
   pins a revision (X-22).
5. `[0.17]` A conformance run for the WebSocket binding, which is outside both
   external suites.
6. `[decision]` Whether a field a specification revision adds is a minor or a
   patch addition: `book/src/reference/upgrading/0.15-to-0.16.md` says minor,
   `STABILITY.md` §4 and `README.md` say patch.
7. `[decision]` Send the two upstream drafts in `docs/upstream/` (H19).
8. `[decision]` A2A v1.1: upstream tagged `v1.1.0-rc` on 2026-10-29 (on its
   `dev-1.1` line). Its proto adds a bidirectional `SendLiveMessage`, a task
   timeline with `generation` counters and `TaskMessageUpdateEvent`, and
   deprecates `history_length` and `history` (`docs/handoff.md`, *Now*).
   Whether to diff it against the spec ledger now or wait for a release;
   nothing is built against a release candidate without that decision.

### Fleet and failure correctness

The qualification matrix's "Not covered" list is item 4.

1. `[0.16.x]` A store outage longer than `store_write_retry` loses the event
   being written and can leave a task unfinished (X-10). Until it is fixed it
   is a Known Limitation of 0.16.0. (Done 2026-11-26, COR-01: a task's ending
   the store did not take is written again until it does, and a breaker keeps
   an outage from costing every queued event the whole budget; an ordinary
   event is still lost to an outage longer than the budget, by design.)
2. `[0.16.x]` A `CancelTask` of a parked task writes a status with no event;
   announce it from `CancelTask` (E-F25, X-11; ADR 0057 names the step).
3. `[0.16.x]` `CI1`, the two macOS discovery tests that failed on `main` once:
   find the cause, or close the row with the count of green macOS runs.
4. `[0.16.x]` Qualify what `book/src/reference/qualification-matrix.md` lists
   as not covered: more than one host, so a network between replicas; SQLite
   under the same faults; a PostgreSQL rollback from 0.16 to 0.15, and the
   audit and push-config stores across the upgrade (N14); disk full,
   out-of-memory kills and clock skew (E-F26); 60 replicas at once; a model
   provider other than llama.cpp.
5. `[0.16.x]` Measure the rows of `docs/readiness-bar.md` that are not
   measured, and measure on two replicas and on PostgreSQL (S5, X-15).
6. `[decision]` Event positions after a takeover (E-F8, F13): accepted on
   2026-11-03 and documented. Reopen it only with a reproduction.
7. `[0.17]` A finished task whose owner died is completed sooner than three
   claim lifetimes (W2-hostile-3, X-09).
8. `[0.17]` Steering: the dead-replica window, tests over gRPC and WebSocket,
   and the two-process proof in CI (ADR 0036).
9. `[0.17]` Hand-off on shutdown for a crashed replica, a handler without
   claims and a reattached delegation (D-21, ADR 0054).
10. `[0.17]` Parked-task expiry: the stream that ends without a terminal state
    and the continuation that races the sweep (D-18, ADR 0056).
11. `[0.17]` Push: the rest of R3, the outbox cases ADR 0037 lists as not
    covered, per-destination rate limits, the verification handshake and a
    per-caller configuration quota (D-05, SEC-14, ADR 0043).
12. `[0.17]` Load and admission across a fleet: ORCA, a queue-cap gauge,
    priority, preemption, fleet-wide admission and limits (H7, H9, H17, E-F12;
    ADRs 0045 to 0048). S3, a fleet-wide inference quota, needs a decision
    first.
13. `[0.17]` WebSocket and client liveness that is only part fixed: D-07,
    D-08, NEW-d-2, D-09 to D-12, B-10, B-12, G-04, G-20.
14. `[0.17]` Middleware and bindings for the swarm extensions in other SDKs
    (H19, ADR 0049).

### Security, multi-tenancy, GDPR and EU AI Act controls

1. `[0.16.x]` Remove the RUSTSEC-2026-0459 waiver when `sqlx` allows
   `libsqlite3-sys` 0.39 or newer. (Done 2026-11-26: `sqlx` 0.9.1 allows 0.40;
   the waiver is gone from `deny.toml` and every `osv-scanner.toml` whose
   lockfile no longer records an affected version, and the server's `sqlite`
   feature floors `libsqlite3-sys` at 0.39.)
2. `[0.17]` Regulated use (X-19, A3, E1): a durable audit spool; a coverage
   check of the audit chain against the event log, which X-19 names as the
   cheapest first step; what `EncryptedTaskStore` leaves in the clear;
   `Profile::RegulatedData` checking the step journal (a decision first).
3. `[0.17]` Push SSRF: no pin behind a proxy (SEC-13, D-13, fork F16), a
   deny-list that cannot see an operator's address plan (NEW-f-4), a
   delivery-time guard for a custom `PushSender` (SEC-17), proxy-only egress
   (NEW-f-3).
4. `[0.16.x]` Run the SSRF corpus against both SDKs (X-07).
5. `[0.17]` Network: a `Host` check for listeners that are not on loopback and
   an `Origin` check on HTTP, a DNS cache, a `fips` feature, CRL and OCSP
   (B-25, B-28, B-29, ADR 0041).
6. `[0.17]` One set of trust roots on every client path (B-20, B-03, H2).
   (Corrected 2026-11-25: this said the gRPC client ignores `SSL_CERT_FILE`,
   NEW-h-s0-7. It reads it and `SSL_CERT_DIR` since `6d746ddf`:
   `default_client_tls` in `crates/a2a-protocol-client/src/transport/grpc.rs`,
   tested by `crates/a2a-protocol-client/tests/grpc_env_roots_tests.rs`.)
7. `[0.17]` Skill content pinning (S2), and skill names that differ only by
   look-alike characters (W2-LIVE-11).
8. `[0.16.x]` The CLI says whether it sends telemetry and that it redacts
   credentials (X-18).
9. `[decision]` Protect `main` with reviews (G1, E6; Scorecard alerts #93 and
   #126). A repository setting, the maintainer's.
10. Recorded, not planned: authentication runs after method dispatch
    (W2-hostile-5), a design decision.

### Tool use and parameterization

1. `[0.16.x]` A provider's error body reaches the `invoke_agent` span's events
   and the log, where the book says spans carry no content (W2-LIVE-8): redact
   it, or correct the book.
2. `[0.17]` Mark `finish_reason: content_filter` as `length` is marked
   (W2-LIVE-12); classify a tool call cut at `max_tokens` (W2-LIVE-13).
3. `[0.17]` Agent Skills: hot reload, runs on Windows and macOS, the hard-link
   and FIFO cases (ADR 0035).
4. `[0.17]` The rest of the durable step journal (S1).
5. `[0.16.x]` Run the live tool-loop files against a provider other than
   llama.cpp with Qwen3-1.7B.

### OpenTelemetry

1. `[0.16.x]` Independent visibility of a failed telemetry export, and a
   collector-outage and cardinality qualification (S4; not examined yet).
2. `[0.16.x]` The `OTEL_*` remainder: C-08, NEW-c-5 (`OTEL_SDK_DISABLED`
   accepts only `true`), C-17, NEW-c-2.
3. `[0.17]` Remove `init_otlp_pipeline*`, deprecated in 0.16.0 and removable
   no earlier than 0.17.0.
4. Exemplars wait on `opentelemetry_sdk` (C-05; *Waiting on upstream*).

### Performance

1. `[0.16.x]` The throughput gap to 0.14.1 and to a2a-rs (X-14): a cheaper
   bound on a header read, and the `timeout` around the `watch` receiver in
   streaming (`docs/sdk-comparison-2026-11-11.md`).
2. `[0.16.x]` Measure audit appends at several replicas (E-F18).
3. `[0.17]` Lease groups, after a measurement at 10^4 to 10^5 leased tasks per
   replica (H5, ADR 0044).
4. `[0.17]` Blob offload, holds on the SQL stores and the SQL
   `save_appending_history` overrides (H13, ADR 0047).

### Developer experience and defaults

1. `[0.16.x]` The documentation and CLI rows the 2026-11-01 triage left part
   fixed or open: G/D-03 to G/D-11, NEW-g-docs-1, NEW-g-docs-5, B-15, B-19.
   (NEW-g-docs-2 was dropped from this list on 2026-11-25: `a2a card` sends
   `--header` and is bounded by `--timeout` since `78fcd2cf`,
   `tools/a2a-cli/src/commands.rs` `card`, tested by
   `the_card_command_carries_the_header_and_honours_the_timeout`.)
2. `[0.16.x]` deploy-agent: readiness that checks every pool (A15), the effect
   of A26 on memory, and A13, A27, NEW-a-l-1, NEW-a-l-3, NEW-a-l-4b.
3. `[0.17]` `ServeConfig` applied to a gRPC and a WebSocket listener (G-09).
4. `[0.17]` Remove the names deprecated in 0.15.0 and 0.16.0 that
   STABILITY.md §3 now allows removing.
5. `[0.17]` Defaults and ergonomics the triage left part fixed: G-06, G-07,
   NEW-g-api-2.
6. `[decision]` MSRV 1.94 against 1.85 (X-13); publishing the SLIMRPC binding
   (X-16) and the CLI (X-17). (2026-11-25: publishing is decided, DEC-12 in
   `docs/program/README.md` §4: the CLI first, each crate the maintainer's
   act; the work is package ECO-01, which also carries item 5 of *Release
   engineering* below. The MSRV is still a decision.)

### The book's structure

1. `[0.16.x]` One page that lists the Known Limitations by id, which the
   changelog links to, so a limitation is corrected in one place. On
   2026-11-18 five of the 19 entries carried a stale claim and one named a
   ROADMAP row.
2. Done 2026-11-29 (`59c553fe`): ADR 0057's "the reaper writes no event" is
   corrected by an amendment, and the stale sentence about the `Origin` check
   was `dispatch/websocket/origin.rs`'s "default: any", now corrected.
   `serve_config.rs`'s comment and ADR 0035's "not run" against a live model
   were checked and still hold.
3. `[0.16.x]` The dispatcher pages' hidden cards and return types (G/D-06,
   G/D-07), and doctest coverage (G/C-03).
4. `[decision]` The size of a release's changelog section (G/C-01): 0.16.0's
   is about 290,000 characters, so the GitHub release carries six of its sections
   and a link.

### Release engineering

1. `[decision]` `scripts/ci_evidence.py` refuses a release when any job of
   `ci.yml` failed, and `Nightly (informational)` is `continue-on-error` on a
   floating toolchain. It failed on `main` at `7ac5b74e`, and would have
   refused the tag. Either the gate skips jobs `ci.yml` marks
   `continue-on-error`, or the nightly job stops being able to fail.
2. `[0.16.x]` `docs/compliance/spec-ledger.json` cites `CHANGELOG.md` by line
   number, so every release preparation breaks `check_spec_ledger.py`. Cite
   the heading. (Done 2026-11-26, FND-02: a Markdown citation may name a
   fragment with no line, `CHANGELOG.md "## [0.5.0] - 2026-04-02"`, resolved
   when the check runs and refused when absent or on more than one line.)
3. `[0.16.x]` `scripts/check_provenance_manifest.py`, which `release.yml`
   runs once per tag, gave a wrong answer once on 2026-11-18: of 17
   measurements of one commit (`df6852d7`), one counted 2130 passing commits
   and 17 without a sign-off where the other 16 counted 2131 and 16. Other
   jobs were running on the machine; 4,500 runs of the classifier's pipeline
   on single commits reproduced nothing. Suspected, not shown: `classify` in
   `scripts/provenance_manifest.sh` pipes `git log` into `grep -q` under
   `pipefail`, so a `git log` cut off by the closed pipe reads as no
   sign-off. Find the cause. Until then, a failure at the tag that is off by
   one in `pass` and `nosignoff` is this, and re-running the job is the
   remedy. (Done 2026-11-26, FND-09 step 5: that was the cause. `0b9f710e`'s
   message is written in two parts with its sign-off inside the first, so a
   `grep -q` that matched and exited first made `git` die of SIGPIPE, read as
   no sign-off. `scripts/check_dco.sh` had the same pipe. Both read the
   message whole now; the self-test reproduces the race.)
4. `[0.16.x]` `blocking_over_stream_e2e`'s
   `a_send_carried_over_a_stream_crosses_the_same_proxy` failed on `main` at
   `7ac5b74e` (`ci.yml` run 44190122806, `Test (stable, ubuntu-latest)`, step
   *Test (no default features)*) and passed its 15 other runs in that CI run.
   The job's log shows the runner completing no test for about six seconds
   (23:46:05 to 23:46:11 UTC). The test's proxy cuts a connection that is
   silent for 600 ms while keep-alive comments come every 100 ms, so it
   tolerates a pause of 500 ms. Make the test independent of a pause of the
   machine, without widening the window or retrying it (`CI2` in
   `docs/audits/0.16.0-release/findings.json`).
   (Done 2026-11-26, FND-09 step 4: the test and its "cut" twin run on
   tokio's paused clock, which a stopped process does not advance; 200 of
   200 runs passed with a 1 s SIGSTOP landing in 190 of them, where 40 of 40
   failed before.)
5. `[0.16.x]` The first publish of `a2a-protocol-slimrpc`, and a build of it
   on its declared MSRV (`RELEASING.md`).
6. `[decision]` An absolute coverage floor in `codecov.yml`
   (`RELEASING.md`, *Path to 1.0.0*).
7. `[0.16.x]` The evidence manifest runs no test suite and is not signed on
   its own (S6).
8. `[decision]` Pin the toolchain a session and CI lint with. On 2026-11-18
   the session image's `stable` was 1.97.0 and CI's 1.100.0, and their clippy
   disagreed. (Done 2026-11-26, FND-06: `.github/ci-stable.txt` names it;
   `ci.yml`'s three lint jobs install it and `scripts/preflight.sh` refuses
   another `rustc` unless `PREFLIGHT_ANY_TOOLCHAIN=1`. The tests still run on
   `stable`.)
9. **Taken in 2026-11-22** (branch `claude/admiring-sagan-2yed5v-deps`):
   Dependabot pull requests #213, #216 and #217, with #216's Alertmanager pin
   moved in `install_tools.sh` as well.
10. `[0.16.x]` `release.yml`'s `ci` job is a reduced copy of `ci.yml`, and
    nothing compares the two. It lacked `ci.yml`'s
    `CARGO_PROFILE_DEV_DEBUG: 0`, so the first two release runs of v0.16.0
    (44400079339, attempts 1 and 2) ran out of disk in `CI / test · Linux`
    and the tag had to be re-created on a commit with the line. Check that
    the build environment of the two files agrees, or have the release call
    `ci.yml`'s test job. The jobs after `ci` (package, publish dry run,
    GitHub release, CLI binaries, the image) run only on a tag, so a tag is
    where a defect in them is first seen. (The environment half done
    2026-11-26, FND-09 step 2: `scripts/check_release_ci_env.py`, in
    `static-checks`, fails when the two files' `RUSTFLAGS`, `RUSTDOCFLAGS` or
    `CARGO_*` differ. The jobs after `ci` are still first run at a tag.)
11. `[0.16.x]` `crates/a2a-protocol-server/tests/statement_count.rs` counts
    0 statements when the server has SSL on (sqlx's `sslmode=prefer`
    encrypts what its counting proxy reads), and its message then says to
    lower the constants. Refuse a server that accepts the SSLRequest. Found
    2026-11-22 on a local PostgreSQL 16 with `ssl = on` (`docs/handoff.md`).
    (Done 2026-11-26, FND-09 step 3: the proxy reads the server's answer to
    the SSLRequest, and an `S` fails the test saying to turn TLS off.)
12. **Done 2026-11-25.** `docs/readiness-bar.md` said "F1 is measured" in its
    2026-11-11 section, while its 2026-11-12 section and its
    machine-readable block list F1 as not measured. The 2026-11-11 section
    now says what was measured: the first half of F1 ("the send path is not
    delayed"); the row stays under `not_measured` until both halves are.

### Antipatterns

Seen while preparing 0.16.0; each is a class to remove, not one site.

1. A citation by line number into a file every release rewrites (item 2 of
   *Release engineering*).
2. A sentence that states a moment as the present: "in preparation", "has not
   run anywhere yet", "at the time of writing CI is red". Eleven were corrected
   on 2026-11-18. Date the sentence, or derive it.
3. A count in prose that nothing derives: "six runnable agents", "ten
   architecture decision records", "26 checks", "88 MUST-level requirements".
4. An informational job that a gate reads as a failure (item 1 of *Release
   engineering*).
5. A status that covers several ids in one table row (section O of
   `docs/audits/2026-10-29/README.md`), and a register with no status field
   (`docs/audits/2026-11-01-triage/*.json`): neither can be counted per id.
6. A limitation restated in an ADR, a doc comment and the changelog, so a fix
   corrects one and leaves two.
7. A write that is retried, then logged and dropped, when what it carried was
   a task's ending (X-10). (Done 2026-11-26: see *Fleet and failure correctness*
   item 1.)

## 0.8 — removals this repository committed to — **DONE 2026-08-13**

All three landed in the 0.8.0 preparation commit, and all four crates were
reconciled to 0.8.0 at the same time. Kept here as the record of what was
promised against what shipped, rather than deleted.

| Item | Status |
|---|---|
| Remove the `grpc-legacy-json` feature and the pre-0.7 JSON-tunnel gRPC service it serves | **Done** — feature dropped from both `a2a-protocol-server` and `a2a-protocol-sdk`; `dispatch/grpc/service.rs`, the `a2a.v1` protos, the build-script step, the JSON codec helpers, `into_legacy_service`, the `Legacy*` re-exports and the coexistence test all deleted |
| Remove `with_event_queue_write_timeout` — a deprecated no-op | **Done** — that setter and `EventQueueManager::with_write_timeout` both removed, with the builder field, its `build()` plumbing, its `Debug` field and both tests |
| Stop sending the legacy bare `a2a-notification-token` header | **Done** — two sites, not one: `HttpPushSender` no longer *sends* it (the row's actual wording), and it is dropped from the default CORS `allow_headers`. Canonical `x-a2a-notification-token` retained, and the `push_sender_https_e2e` assertion inverted to pin the header's absence rather than deleted. **Reversed for the sender on 2026-09-22:** the "bare" name is a2a-go v2.5.0's `A2A-Notification-Token` (`a2asrv/push/sender.go`), so a Go webhook read no token from this sender; `HttpPushSender` now sends both spellings and `push::webhook::notification_token` reads either. The CORS default is unchanged |

`dispatch/grpc/service.rs` is gone. Deleting it was expected to retire the 9
surviving mutants the 2026-08-10 sweep recorded against it — the reason the
file was worth sequencing ahead of any mutation work on it. **The 2026-08-13
re-run (run 31681284244, at `6ebf821`) measures 0 survivors in that file**, so
those 9 had already been killed by tests landed in between and the deletion
retires none of them. Kept visible rather than quietly corrected: the estimate
was sound reasoning over a stale number, and the number moved.

### Mutants no test can kill — proved, not assumed

ADR 0006 sets the target at zero surviving mutants "with the single
documented exception" of mutants that no test can kill, and requires that an
equivalence claim be *proved* rather than asserted. Three came up while
burning down the 2026-08-13 sweep. Until 2026-09-10 they were recorded here
rather than skipped in source, because the `#[mutants::skip]` attribute needs
the `mutants` crate as a **runtime** dependency of published crates — a
supply-chain decision the ADR says must be raised on its own terms, not
settled inside a test PR. Decision taken 2026-08-14: keep them documented, add
no dependency. **Reversed 2026-09-10**, once every other survivor was killed
and these three were the whole gap between the sweep and zero:
`a2a-protocol-server` now depends on `mutants` (0.0.4, MIT, zero
dependencies) and the three carry `#[mutants::skip]` with the argument below
as the comment. ADR 0006 records the review.

| Mutant | Why no test can kill it |
|---|---|
| `tenant_config.rs` — `TenantLimits::builder` → `Default::default()` | The body *is* `TenantLimitsBuilder::default()`. In a function returning `TenantLimitsBuilder`, `Default::default()` resolves to `<TenantLimitsBuilder as Default>::default()` — the same call. |
| `tenant_config.rs` — `PerTenantConfig::builder` → `Default::default()` | Identical argument for `PerTenantConfigBuilder`. |
| `streaming/sse.rs` — `SseBodyWriter::close` → `()` | The body is `drop(self)` and the receiver is `self` by value. With or without the explicit `drop`, `self` is dropped when the function returns, and nothing follows it. |
| `handler/messaging/terminal.rs` — `TerminalTracking::close` → a future of `Ok(())` (2026-09-22) | The body forwards to `InMemoryQueueWriter::close`, itself a no-op returning `Ok(())`: the channel closes when the writer drops. |
| `interceptor/mod.rs` — the default `ServerInterceptor::on_complete` → `Box::pin(async move { () })` (2026-09-26) | The body is an empty future, and so is the mutant. |
| `dispatch/grpc/well_known.rs` — `WellKnownCard::poll_ready` → `Poll::from(Ok(()))` (2026-10-14) | The body is `Poll::Ready(Ok(()))`, and `Poll::from(t)` is `Poll::Ready(t)`; `Result<(), Infallible>` has no other value to return. |
| `otel/telemetry/proxy.rs` — `ProxyConnector::poll_ready` → `Poll::from(Ok(()))` (2026-10-26) | The body is `Poll::Ready(Ok(()))`, and `Poll::from(t)` is `Poll::Ready(t)`: the mutant is the same value. Found by the first incremental run with the `mutation-test` label on the 0.15.1 pull request. |
| `net/plain.rs` — `PlainConnector::poll_ready` → `Poll::from(Ok(()))` (2026-11-05) | The body is `Poll::Ready(Ok(()))`, and `Poll::from(t)` is `Poll::Ready(t)`: the mutant is the same value. The plaintext build's push connector (audit NEW-b-3, ADR 0043). |
| `otel/telemetry/console.rs` — `Console::force_flush` and `Console::shutdown_with_timeout` (`PushMetricExporter`) → `Ok(Default::default())`, and `Console::temporality` → `Default::default()` (2026-10-26) | The first two bodies are `Ok(())`; `OTelSdkResult` is `Result<(), OTelSdkError>`, and `Default::default()` for `()` is `()`. The third is `Temporality::Cumulative`, which is `Temporality`'s `#[default]` in opentelemetry_sdk 0.33; a test asserts that default, so an SDK that changes it fails there. Found by the second incremental run with the `mutation-test` label on the 0.15.1 pull request. |
| `provenance.rs` — `Inbound::check` without `signing` → `Ok(Default::default())` (2026-10-22) | The body is `Ok(ContentCheck::NotChecked)`, and `NotChecked` is `ContentCheck`'s `#[default]`. The gate also builds with every feature, where this function is compiled out. |
| `store/halt/mod.rs` — the default `HaltStore::publish_cancel` → `Box::pin(async move { Ok(()) })` (2026-10-23) | The default body is an empty future answering `Ok(())`, and so is the mutant. |
| `store/task_store/mod.rs` — the default `TaskStore::idempotency_holder` → `Box::pin(async move { Ok(None) })` (2026-11-04) | The default body is a future that is ready with `Ok(None)` after discarding a `&str`, and so is the mutant. Found by the first labelled mutation run of the second server batch, which graded this one mutant missed and the other seven of its shard caught or unviable. Every store this crate ships overrides the method. |
| `store/lease/mod.rs` — the default `LeaseStore::lapsed_leases` → `Box::pin(async move { Ok(Default::default()) })` (2026-11-27) | The default body is a future that is ready with `Ok(Vec::new())`, and `Default::default()` for a `Vec` is `Vec::new()`: the mutant is the same future. Found by a local mutation run over COR-09 and COR-08's diff, which graded it the one survivor of 38 (35 caught, 2 unviable). Every store this crate ships overrides the method. |
| `rpc_span/tool.rs` — `AgentRun::start` without `otel` → `Default::default()` (2026-10-24) | Not an equivalence the tests could see either way: the stub is `#[cfg(not(feature = "otel"))]` and the gate builds `--all-features`, so it is not compiled, and every mutant of it builds and passes unchanged. `AgentRun` there is a unit struct with nothing to record. |
| `auth/jwt.rs` — `build_jwks_client` → `Default::default()` | Not an equivalence: the mutated variant is `#[cfg(not(feature = "tls-rustls"))]` and the sweep builds `--all-features`, so it is not compiled at all. See below. |

All but the last are equivalences of *form*: the mutated expression compiles to
the same observable behaviour, so a test written against it could not fail.

**The last is a different category, and ADR 0006 does not yet name it.**
`build_jwks_client` has two `#[cfg]` variants — one for `tls-rustls`, one for
its absence. cargo-mutants parses the source, sees both, and generates a
mutant for each; the sweep then builds with `--all-features`, which *enables*
`tls-rustls`, so the `#[cfg(not(...))]` variant is never compiled. Mutating a
body that is not in the binary changes nothing, the suite passes, and the
result is reported as `MISSED` rather than `unviable`. It is not a test gap
and not a semantic equivalence: it is a mutant in code the build excludes.

Proved in two directions rather than argued:

1. Line 790 at `7469fd5` — the commit the sweep measured — is inside the
   `#[cfg(not(feature = "tls-rustls"))]` variant. Verified with
   `git show 7469fd5:crates/a2a-protocol-server/src/auth/jwt.rs`.
2. The *other* variant's return type does not implement `Default`: a
   compile probe of `let _: JwksHttpClient = Default::default();` under
   `--all-features` fails with `the trait bound Client<HttpsConnector<
   HttpConnector>, Full<Bytes>>: Default is not satisfied`. So a mutant on
   the TLS variant would be `unviable`, not `MISSED` — the reported one has
   to be the cfg-excluded variant.

Worth knowing generally: any `#[cfg]`-gated function that is not part of the
sweep's feature set will produce mutants of this kind, and they will look
exactly like test gaps in the report.

**Everything else in the sweep was killable.** Of the 57 survivors measured at
`7469fd5`, **53 fell to tests**; these four are the remainder.

**Confirmed by measurement, not by the claim.** Run
[31814679306](https://github.com/tomtom215/a2a-rust/actions/runs/31814679306) at
`1d51be0`, full CI configuration, 21/21 shards with `COMPLETED` markers:
**2262 caught / 4 missed / 1 timeout / 1293 unviable — 99%** (99.82% exact). The
four `missed.txt` lines across all 21 artifacts are exactly the four above and
nothing else. Every count was re-derived from the raw artifacts rather than read
off the summary, and the arithmetic closes: 2262 + 4 + 1 + 1293 = 3560, which is
the total number of entries in the shards' `mutants.json` files.

**That is a 2026-08-14 figure about `1d51be0`, and it is not the current
score.** The latest *recorded* scheduled sweep is the 2026-09-07 row of
[`mutation-history.md`](book/src/reference/mutation-history.md) — at
[`d3ebb72`](https://github.com/tomtom215/a2a-rust/commit/d3ebb72), run
34078555778, scheduled, on `main`: **97%, 2609 caught / 55 missed / 0 timeout
/ 1397 unviable**. Those 55 were burned down afterwards by targeted local
runs, which is not the same as a clean sweep. **No full-workspace sweep has
been run on the 0.13.0 code at all** — `mutation-history.md` has no row at or
after the 0.13.0 work — so there is no 0.13.0 mutation score, and none should
be quoted until a scheduled sweep produces one.

**Three of those 53 were claimed before they were true, and the confirming
sweep caught all three.** Recorded here because the burn-down's credibility
rests on the claims being checkable, and these were not:

* `state_machine.rs:143` was reported killed in `8e3f321`. The test written
  for it exercised the parts-cap branch, which `return`s at line 112 — the
  mutant lives in the store-save-failure revert further down, and the test
  never reached it. It passed, on a different code path. The underlying error
  was skipping mutation verification for that file and asserting a kill from a
  green test, which is the one thing this whole exercise shows does not follow.
* `rest/mod.rs:255` was called run-to-run variance in `11f4456` when it
  appeared in the `6ebf821` sweep and not the `7469fd5` one. It had never been
  killed. The REST binding accepts two cancel spellings, and three existing
  tests exercise the colon form (`/tasks/{id}:cancel`) while the slash form had
  no coverage at all. A survivor that disappears with no test change is a
  question, not noise.
* `manager.rs:385` — `replace EventQueueManager::destroy with ()` was reported
  resolved in `90bf065`, which said the three timeouts were "bounded in
  `1d51be0` — re-verified as 26 caught / 0 timeouts". The only run matching that
  "26 caught" printed:

  ```text
  TIMEOUT  crates/…/manager.rs:385:9: replace EventQueueManager::destroy with ()
  76 mutants tested in 22m: 26 caught, 49 unviable, 1 timeouts
  ```

  and it finished 2026-08-13 17:51 UTC — **21 hours before `1d51be0` was
  authored**, so it could not have verified anything about it. There was also no
  local-versus-CI disagreement to reconcile: the CI sweep and this run said the
  same thing, and "0 missed" was read off the summary as "0 timeouts". The
  *diagnosis* was wrong as well as the reading: `destroy` is what closes a
  task's event queue (the blocking send path calls it from
  `CleanupGuard::drop`), so a no-op `destroy` hangs every test that drains a
  task stream to EOF — applying the mutation by hand stops tests returning
  across `dispatch::grpc::native`, `handler::messaging`, `event_processing_tests`,
  `handler_tests`, `audit_tests` and `auth_jwt_e2e` — while the tests that catch
  it head-on (`manager_destroy_removes_queue`,
  `active_count_decrements_on_destroy`) fail in milliseconds and never get to
  report, because the process never exits. Bounding the one unbounded receive in
  `1d51be0` could not have fixed that, and did not.

The first two are fixed in `2607280` and verified (96 mutants, 42 caught, 0
missed). The third is fixed at the harness rather than in a test: a 45s
per-test kill in `.config/nextest.toml` terminates the hangs and names them, so
the run exits non-zero and the mutant is scored. Verified under the sweep's own
configuration — `cargo mutants -p a2a-protocol-server --test-tool=nextest
--profile=mutants -f …/manager.rs -F 'destroy with \(\)' -- --all-features
--run-ignored all` against a live PostgreSQL 16.13 — **1 mutant tested, 1
caught, empty `timeout.txt`**. Then the same command again with the file moved
out of the tree, as a control:

```text
without  TIMEOUT  …manager.rs:385:9: replace EventQueueManager::destroy with ()
                  in 8s build + 334s test
         1 mutant tested in 8m: 1 timeouts
with     1 mutant tested in 3m: 1 caught
```

Same tree, same command, one file the difference — and, on the tree this was
written against, no `.rs` file differed from the sweep at `1d51be0` that
reported the same mutant as `TIMEOUT`.

**Re-anchor the check before you run it.** The sentence was written at
`ef4b1090` (2026-08-14), and it is still reproducible *there*:

```sh
git diff ef4b1090 1d51be0 -- '*.rs' 'Cargo.*'   # empty — the claim holds
```

It does **not** hold at `HEAD`, and running the original form now proves the
opposite of what it asserted:

```sh
git diff --stat 1d51be0 HEAD -- '*.rs' 'Cargo.*' | tail -1
# 423 files changed, 66850 insertions(+), 10800 deletions(-)   (2026-09-20)
```

So the equality is a statement about the tree of 2026-08-14, not about the
tree you are reading. What it established — that the `TIMEOUT` was the
harness and not the code — stands on that tree; it is not evidence about
HEAD, and the `1d51be0`-to-HEAD form of the command must not be cited as if
it were. The claim is measured in both directions rather than inferred from
the fixed one, which is the whole lesson of the two bullets above it.

The general rule this produced: **a passing test is not evidence that a mutant
died — only a mutation run is.** The third adds the corollary that was still
missed after the first two: **and a mutation run is only evidence if the outcome
column is read.** `0 missed` and `0 timeouts` are different statements, and the
summary line prints both.

### Residue left behind deliberately

The two public `write_timeout` setters are gone, but the value is still
threaded through `new_in_memory_queue_with_options` into an
`#[allow(dead_code)]` field on `InMemoryQueueWriter`, and
`DEFAULT_WRITE_TIMEOUT` is still `pub`. Removing those changes a public
constructor's arity and deletes an exported constant, neither of which was on
the announced list — an unadvertised API break riding along with an advertised
one is exactly what a deprecation schedule exists to prevent. Left for a later
release, recorded here so it is a decision rather than an oversight.

## 0.8.x — the SLIMRPC binding and the send-path cliff — **2026-08-15**

Two pieces of work, on `claude/v0.8.0-transport-perf-3wq3w8`. Recorded here in
the shape a fresh session needs: what is settled, what it cost to learn, and
what is genuinely next.

### The 1.5 ms `message/send` — cause found, fixed, 91% off

The standing hypothesis was cross-thread scheduling on 4-core runners. It is
**disproved**: the same send on a single-worker runtime does not close the gap,
and cutting an executor event changes it by 2%.

The cause was `InMemoryTaskStore`. It caps at `max_capacity` (10,000); once full
it is over the cap on *every* subsequent write, and each write cloned every
`TaskId` into a `Vec`, sorted it, and removed one task. A blocking send performs
several saves, so one request paid that O(n log n) sweep several times.

A cliff, not a slope, and it never recovered — measured with
`cargo run --release -p a2a-benchmarks --example send_probe`:

| Sends so far | Before | After |
|---|---|---|
| 10,000 (at the cap) | 65.2 µs | 62.9 µs |
| 11,000 (past it) | **2.4 ms** | **67.3 µs** |

`transport/jsonrpc/send/single_message` improves 91% (2.18 ms → 191 µs,
p < 0.05). Control: `get_task` on a missing id — one round trip, no write — is
unchanged at −0.25% (p = 0.76). Scheduling turned out to be real but
second-order, worth ~50 µs of the remaining 191, entirely masked by the
eviction cost.

### The SLIMRPC binding — `bindings/a2a-protocol-slimrpc`

All eleven spec methods plus multicast, deliberately outside the workspace with
its own `Cargo.lock` (`agntcy-slim-rpc` brings 387 transitive dependencies
including `aws-lc-sys`; `a2a-protocol-types` has 11). **86 test functions**
across ten topologies — in-process, multicast group, one node over TCP, that
node with verified TLS, mutual TLS, two peered nodes, a node in its own OS
process, and three suites against a real SPIRE deployment (identity,
federation, rotation).
The crate README carries a security posture table separating what is *verified
by a test* from what is merely *available*.

Re-measure the 86 with:

```sh
grep -rn '#\[test\]\|#\[tokio::test\]' bindings/a2a-protocol-slimrpc \
  --include=*.rs | grep -v '/target/' | wc -l
```

The `grep -v '/target/'` is load-bearing: without it the same command returns
**184**, because a stale build directory holds
`target/debug/build/aws-lc-sys-*/out/bindings.rs`, a generated file with 98
`#[test]` attributes that are not this crate's. It counts attributes, not
executed tests — a `#[test]` behind a `#[cfg]` that is off still counts — so
treat it as an upper bound on first-party test functions, not a pass count.

**One change to a published crate was needed**, and it is the finding worth
carrying forward: `Transport::send_streaming_request` must return an
`EventStream`, and every `EventStream` constructor was `pub(crate)`. A
third-party binding could implement the unary half of the trait and not the
streaming half. The trait is `pub`, its parameters are `pub`, its return type is
`pub`, and it was still unimplementable from outside.
`EventStream::from_event_channel` closes that — purely additive.
`docs/rust-sdk-assessment.md` §4.1.1 previously concluded no change was needed,
verified by reading declarations; the correction is recorded there.

### Things that cost time, so they need not cost it twice

* **SLIM names carry a fourth instance component** (`org/ns/agent/NULL_COMPONENT`).
  Keying on the full rendering filed every multicast response under a name no
  invited member matched: all agents answered, all were reported as timeouts.
* **A client must announce its own name to the node.** `Channel` sets a route
  outwards only, so without it nothing can route an agent's reply back and every
  call fails its session handshake. Invisible in-process.
* **`SpireIdentityManager` must be built once and cloned** for provider and
  verifier — it holds an MLS signature key, and two managers carry two different
  ones. **And each app needs its own SPIFFE ID**: two apps sharing one cannot
  complete an MLS handshake. Both present as a session that never completes
  rather than as an authentication error.
* **Federation is bundles-before-entries.** An entry naming `-federatesWith` is
  rejected outright unless that trust domain's bundle is already imported.
* **The new eviction sweep's fallback path passed review and every test, and
  was still unpinned.** `cargo-mutants` on the PR diff found that sizing the
  top-up as `overflow - terminal.len()` could become `overflow + terminal.len()`
  — which over-evicts — without breaking an assertion: the capacity tests either
  fill the quota from terminal tasks alone and return before the top-up runs, or
  find none at all, where both operators agree. The partial-supply case between
  them had no test. Worth generalising: when a function has an early-return fast
  path and a fallback, the tests tend to cover *each* and not the seam. The
  remedy taken was the repo's standing one — the top-up is now a second bounded
  pass sharing the first's exit condition, so the arithmetic is gone rather than
  excluded, and the seam has its own test.

### Next, in the order I would take them

1. **Soak.** The one thing none of this covers: sustained traffic over hours.
   It would settle rotation-under-load, RSS and queue growth, and the
   store-eviction path at steady state in one job — and it is the class of bug
   the current suite structurally cannot reach, since every test starts from an
   empty store.
2. **~~Split `handler/messaging.rs`~~ Done 2026-09-10** — it was 2,395
   lines, then `messaging/mod.rs` at 681 with `send_message_inner` carrying
   the whole send path in one ~415-line function. The path is now a
   sequence of phases, each a submodule named for what it does
   (`validation`, `continuation`, `admission`, `eviction`, `create`,
   `execute`), with `CleanupGuard` a documented type whose arm/disarm
   lifetime is spelled out rather than inferred from scope; `mod.rs` is
   354 lines and off `.file-length-baseline`. Mutation-tested file by file
   before and after: 0 missed both times, with five tests added to pin the
   phases whose no-op replacement the old suite could not see.
3. **~~A 30-line `hello-agent`, and a deployment example.~~ Done 2026-08-16** —
   both ends of the funnel existed only as a gap: the smallest example was
   736 LOC and nothing showed how to ship one. `examples/hello-agent` is now
   23 lines of code against the umbrella crate alone, and
   `examples/deploy-agent` carries the four things a container platform
   requires — env configuration, `/health` and `/ready`, `SIGTERM` drain, and
   a `0.0.0.0` bind — plus a two-stage `Dockerfile` and a Kubernetes manifest
   whose probes point at those endpoints. Its sharpest test asserts the agent
   card advertises the *public* URL and never leaks the bind address, which is
   the deployment bug whose only symptom is clients failing to call back.

Known limits of the SLIMRPC work, stated rather than implied: federation is by
manual bundle exchange rather than a bundle endpoint; rotation covers JWT-SVIDs
(what SLIM's app identity uses), not X.509 SVIDs or the node's own TLS
certificate under a live connection; everything runs on one machine, so real
network loss, latency and NAT are untested; and static-token identity is
supported via `with_identity` but has no test.

## 0.12 — what the release branch closed, and what it opened — **2026-09-10**

Landed on the branch that prepares 0.12.0, each verified as its commit
message states:

| Item | Where |
|---|---|
| Every dependency refreshed (both lockfiles, opentelemetry 0.32, tokio-tungstenite 0.30, rig-core 0.42); genai held at 0.5 because 0.6+ pulls the unmaintained `paste` | `deny.toml`, `CHANGELOG.md` |
| The three proved-equivalent mutants carry `#[mutants::skip]`; the sweep's two files grade 38 mutants, 0 missed | ADR 0006 |
| cargo-semver-checks on all four crates with all features; `dtolnay/rust-toolchain` pinned by SHA with an explicit toolchain on all 32 uses | `ci.yml` |
| Gates B13 (reachability), B14 (timeout nesting), B21 (inert knobs), the reverse API-reference check, the weekly codecov-ignore check; DCO on pushes to `main` and over the benchmark bot's own commit | `scripts/`, `dco.yml`, `benchmarks.yml`, `coverage.yml` |
| The four client "budget applied twice" defects B14 found, fixed with one deadline each; the blocking path reports every push outcome | `crates/a2a-protocol-client`, `sync_collector.rs` |
| SLIMRPC binding under coverage, packaged with verification, a runnable example, a Backpressure section, a bounded slow-consumer stall | `bindings/a2a-protocol-slimrpc` |
| Adoption edges: `tools/a2a-cli` (unpublished), a Rust worker in `multi-lang-team`, `examples/resilient-agent`, `book/src/reference/upgrading.md` | those paths |
| `HandlerLimits::push_delivery_budget`, `executor_drain_timeout`; `WebSocketTransportConfig::max_pending_requests`; `GrpcDispatcher::with_max_connections`; DNS lookup timeout in `HttpPushSender` | `CHANGELOG.md` |

Opened by that work — measured, not fixed, and each is a maintainer's call:

* **~~An executor's error text does not reach a blocking caller.~~ Done
  2026-09-10** — the `Failed` status event carried `metadata.error`, but
  `sync_collector.rs` copies only `status.message` onto the task, so
  `SendMessage` returned a `Failed` task with no message and no metadata;
  only streaming callers saw the text (`examples/resilient-agent`, Act 2).
  Fixed in the send-path split, as predicted: the failure event's
  `status.message` now carries the text as an agent-role message, so the
  blocking response and every `GetTask` after it say why, and
  `metadata.error` stays for streaming callers. The example's Act 2 asserts
  the message is present and reads it back through `GetTask`.
* **No executor resumes after a restart.** A task cut off mid-stream is
  persisted as far as it got and stays `Working` on the new handler forever
  (`examples/resilient-agent`, Act 1). Reconciliation of in-flight tasks at
  start-up is a design, not a patch; recorded, not scheduled.
* **The SLIMRPC agent side cannot see a client abandon a stream.** SLIMRPC
  has no cancel frame, so after the client's bounded stall the agent keeps
  publishing to completion. Upstream (`agntcy-slim-rpc`), stated in the
  binding's README.
* **`examples/resilient-agent`** reports `[NOT RUN]` for its PostgreSQL acts
  when `A2A_TEST_POSTGRES_URL` is unset and still exits 0, exactly as
  `incident-response` does; `RESILIENT_REQUIRE_ALL=1` turns that into exit 4.
  CI does not yet run it with a database — `example-surface` runs the older
  examples only.

## Verification debt

Work where the project's own gates do not yet measure what they claim to.
This is the category most worth clearing before any external review.

* **~~Demonstrate the SDK capabilities a deployment needs.~~ Done 2026-08-11** —
  tenant isolation, authentication interceptors, rate limiting, persistent
  stores, agent-card signing, the `Metrics` hook, OpenTelemetry export and
  graceful shutdown all shipped, all covered by unit and integration tests, and
  **no example demonstrated any of them over a socket**. That is a real gap and
  not a documentation one: a reader evaluating this SDK reads the examples, and
  the examples showed an in-memory, single-tenant, unauthenticated agent.

  `examples/incident-response` now runs **sixteen** such checks as Act 5, each
  asserting the specific wrong answer it rules out. The first eight covered a
  tenant reading another's tasks, an anonymous request succeeding, a rate limit
  that accepts everything, a tampered card verifying, a task that does not
  survive a handler change, a shutdown that hangs, served requests that reach no
  recorder, and an instrumented handler exporting no datapoint; the other eight
  are in the table below. Runnable alone as
  `cargo run -p incident-response -- harden`, gated by its own step in
  `ci.yml`'s `example-surface` job, and proven able to fail by
  `scripts/prove_gates_fail.sh` (`example_hardening`, which removes the tenant
  resolver — a defect under which every request still succeeds).

  Two things were checked rather than assumed while writing it. The OTel check
  collects from a real `ManualReader` because the default global meter provider
  is a no-op, under which a handler that records nothing and one that records
  everything are indistinguishable. And the signing check tampers with
  `supported_interfaces[0].url`, not the deprecated top-level `AgentCard::url`:
  the latter is `#[serde(skip_serializing)]` since A2A v1.0 removed it, so it is
  absent from the canonical bytes and rewriting it is correctly a no-op. The
  first draft tampered there, reported a failure, and the failure was the
  check's fault rather than the SDK's.

  Three of the eight assert that something must *not* succeed, and each
  originally accepted any error as proof — so killing the agent between setup
  and assertion would have read as "correctly refused". They now require the
  error to be a server refusal (`Protocol`/`AuthRequired`/`UnexpectedStatus`)
  rather than a transport failure, and all three arms were proven to fire by
  pointing the client at a closed port: before the change all three injections
  passed, after it all three go red naming the unreached server.

  **What this entry claims, and its boundary.** "Done" means each capability
  is demonstrated over a socket by an example, with an assertion that can fail —
  not that it is bug-free. Sixteen capabilities are covered as of 2026-08-11;
  a grep of `examples/` for the eight that had none confirms each now has one.

  Eight more landed the same day, closing the list this entry previously
  carried as outstanding:

  | Capability | How it is demonstrated | What the check rules out |
  |---|---|---|
  | `ApiKeyAuthInterceptor` | Custom header, three cases | An interceptor that rejects on header *presence* rather than value |
  | `JwtAuthInterceptor` (remote JWKS) | ES256 tokens against a JWKS the example serves | A forged signature accepted, or an expired token accepted |
  | `HandlerLimits` | `max_id_length` on a caller-controlled `context_id` | An unbounded identifier a caller can make the server allocate |
  | `RetryPolicy` (client) | Fault-injecting proxy in front of a real agent | A retry layer that treats every 5xx alike and double-executes a non-idempotent `SendMessage` on an ambiguous `502` |
  | `TenantAwareSqliteTaskStore` | Two tenants, handler replaced, read back as both | Partitions that are correct in memory and share one table on disk |
  | `PostgresTaskStore` | Round-trip through two handlers | A second SQL backend assumed correct because SQLite is |
  | `init_otlp_pipeline` | Real collector socket, byte and HTTP/2-preface assertions | A pipeline that builds cleanly and exports nothing |
  | `HttpPushSender::with_tls_config` | rcgen cert, `tokio-rustls` sink, both trust stores | A sender that "supports HTTPS" without verifying certificates |

  Each was proven able to fail by removing the capability it covers. Two of the
  eight needed an external service the example cannot start; only PostgreSQL
  still does, so that check reports `[NOT RUN]` naming
  `A2A_TEST_POSTGRES_URL` rather than silently passing, and CI provides the
  service. `INCIDENT_REQUIRE_ALL=1` — set in CI — turns any `[NOT RUN]` or
  `[NOT BUILT]` into exit `4`, so a service that stops being provisioned fails
  the job instead of quietly downgrading a check to a printed line.

  Writing them found two mistakes in the checks themselves, both fixed rather
  than worked around: an "expired" JWT that expired 30 seconds ago is *correctly*
  accepted inside `JwtValidator`'s 60-second clock-skew leeway, and a proxy that
  forwards a request without its headers strips `A2A-Version` and gets
  `-32009` back. Both first reported as SDK defects; neither was.

* **~~Make every example's coverage claim measurable.~~ Done 2026-08-11** —
  all six examples now report **44 of 44 cells** and exit non-zero on a gap,
  gated by `ci.yml`'s `example-surface` job with each leg proven able to fail.
  The three that depend on an external service (LLM provider, cross-language
  workers) report that dependency's status separately, so a green matrix is
  never read as "the model works" or "four languages round-tripped".

* **~~Make the examples' coverage claims measurable.~~ Done 2026-08-11** —
  `echo-agent` drove 4 of the 11 A2A methods over 2 of the 4 transports and
  `incident-response` 4 over 1, while `examples/README.md` called the first
  "the complete request lifecycle". Both now drive every method over every
  binding they serve — **44 of 44 cells each** — and exit non-zero on a gap,
  gated by `ci.yml`'s `example-surface` job.

  The denominator is deliberately not this project's: `Method::ALL` is asserted
  equal to `service A2AService` in the ratified `proto/a2a_v1/a2a.proto`, and
  `scripts/check_method_denominator.py` cross-checks both against the upstream
  `a2aproject/a2a-tck` on every Official TCK run. All three agreed on the same
  eleven methods when measured against `a2a-tck@5996b79`.

  Doing this found a real client defect — the WebSocket transport delivered its
  `stream_complete` control frame to the consumer, where it failed to
  deserialize. It only surfaces when a stream ends without a terminal task
  state, so only an agent that asks clarifying questions exposes it. Fixed with
  regression tests; see the changelog.

* **~~Run the SDK dogfood suite in CI.~~ Done 2026-08-11** — `examples/agent-team`
  holds ~5,900 lines of E2E tests and no workflow had ever executed it. It is a
  `main()`, not `#[test]`s, so `cargo test --workspace` compiled it and ran none
  of it; it appeared in the workflows only inside `cargo package --exclude`
  lists. First local run: **86 tests, 71 passed, 15 failed, exit 1**.
  Now **102 tests, 102 passing** on the default feature set and with
  `--all-features` alike — `agent-team`'s `default` already turns on the six
  optional areas, so the two builds measure the same thing; 87 with
  `--no-default-features`, gated by `ci.yml`'s
  `dogfood` job.

  This was the sixth gate found structurally incapable of failing, and the
  largest: the suite's "SDK FEATURES EXERCISED" table was a hardcoded list
  printed as `[x]` with no link to the results, so it stayed green through
  fifteen failing tests, and feature-gated rows were `#[cfg]`'d out of the list
  rather than reported unexercised. The table is now computed from outcomes and
  cross-checked against the suite in both directions; see
  `examples/agent-team/src/features.rs`.

  Of the 15 failures, 14 were test rot (a raw-HTTP helper that never sent
  `A2A-Version`; three tests assuming the first stream event is a status update
  rather than a `Task` snapshot; one assertion that contradicted the SDK's
  documented lag contract) and one — `GetExtendedAgentCard` — was a test whose
  agent had never been configured to support the operation, so it could not
  have passed on any commit. No SDK defect was found. That is a real result and
  worth stating plainly, but it was unknowable while nothing ran the suite.

* **~~Land one complete mutation sweep.~~ Done 2026-08-07** — run 31209868659,
  all 21 shards complete, aggregated by CI: **92%**, 2168 caught / 183 missed.
  Reproduced across two different shardings, which is why the number is
  trustworthy rather than merely produced.
  **The latest recorded sweep is 2026-09-07 at
  [`d3ebb72`](https://github.com/tomtom215/a2a-rust/commit/d3ebb72): 97%,
  2609 caught / 55 missed / 0 timeout / 1397 unviable** (run 34078555778,
  scheduled, on `main`) — this bullet records the first complete sweep, not
  the latest one. It replaces the figure this bullet used to carry, "97%
  (2254/63), from the 2026-08-13 sweep", which was three scheduled sweeps
  stale (2026-08-24, 2026-08-31, 2026-09-07) and five recorded rows behind.

  **No full-workspace sweep has been run on the 0.13.0 code.**
  `mutation-history.md` has no row at or after the 0.13.0 work, and the
  2026-09-07 row's own note says so of its burn-down: "This is a targeted run
  over the survivors' functions, not a workspace sweep." The survivors killed
  on the 0.13.0 branch were likewise found by *local, targeted* sweeps and by
  the incremental per-PR gate, not by a workspace one — `d501e322`
  (2026-09-18), then `b3d67222`, `c928b1e1`, `931a2f0e` and `e62786ef` (all
  2026-09-20). So there is no 0.13.0 score to quote; the next scheduled sweep
  is the figure to record, and inventing one in the meantime is exactly the
  defect the rest of this section is about. See
  [`mutation-history.md`](book/src/reference/mutation-history.md) for the
  dated table, and the burn-down item below for the survivor clusters.
  Getting there took three rounds of gate fixes, because each one exposed the
  next. The 2026-07-31 diagnosis — two shards lost to the job timeout — was wrong:
  re-checked on 2026-08-06 against the 2026-07-27 run's own artifacts, the
  nine shards that *completed* also reported `Missed: 0`, while holding **200
  surviving mutants** between them. Both gates, the weekly sweep and the
  PR-blocking `--in-diff` check, were structurally incapable of failing:
  cargo-mutants wrote to `mutants.out/mutants.out/` and every reader looked in
  `mutants.out/`. Fixed 2026-08-06, along with a no-data gate so an empty
  denominator can never again be scored as 100%.
  A third defect surfaced only once the gates worked: the completeness check
  read the matrix `result`, so a sweep whose shards correctly failed on
  survivors refused to aggregate. Completeness is now a per-shard `COMPLETED`
  marker written inline when cargo-mutants returns.
  See [`book/src/reference/mutation-history.md`](book/src/reference/mutation-history.md).
* **~~Record the first real mutation score.~~ Done** — the ledger's first row
  is 2026-08-07. Keep it current: a row per completed sweep, including clean
  ones.
* **Burn down the surviving mutants.** The four largest clusters from the
  2026-08-07 sweep are done, plus `agent_card/caching.rs` at 0:

  | File | Then | Now |
  |---|---:|---:|
  | `handler/messaging.rs` | 17 | **0** |
  | `store/task_store/in_memory/eviction.rs` | 13 | 2 (equivalent, deliberate) |
  | `dispatch/grpc/native.rs` | 11 | **0** |
  | `handler/lifecycle/list_tasks.rs` | 10 | **0** |

  **51 survivors, 49 killed or designed out.** An earlier revision of this
  bullet put the unkillable share at "roughly 12%", extrapolated from
  `messaging.rs` alone, and used it to estimate a floor of ~160 killable. That
  estimate was wrong and the error is worth keeping: the rate is not a property
  of the codebase, it is a property of the *shape* of each survivor.
  Whole-method survivors (`native.rs`: ten of eleven) and never-entered blocks
  (`list_tasks.rs`: all ten) yield no equivalents at all. Only boundary
  comparisons do, and half of even those turned out to be removable by deleting
  a branch that guarded a no-op rather than by testing harder — see the ledger's
  "retired by deleting the branch" section. Do not extrapolate a floor from one
  file; measure the next one.

  ~~**~132 survivors remain** from that sweep's 183 (a2a-server 165, a2a-client
  10, a2a-types 8). The next clusters are not yet identified — the sweep that
  named the top four is now three files out of date, so start by re-running it
  (or reading the latest `mutants-summary` artifact) rather than trusting this
  list.~~

  **Superseded 2026-08-11 by measurement.** The estimate was close but it was
  an estimate; the weekly sweep of 2026-08-10 (run
  [31352927429](https://github.com/tomtom215/a2a-rust/actions/runs/31352927429),
  `041c366` on `main`) settles it: **125 survivors, 94% — 2187 caught / 125
  missed / 2 timeout / 1277 unviable.** Per crate: `a2a-server` 1225/107 (91%),
  `a2a-client` 357/10 (97%), `a2a-types` 605/8 (98%), `a2a-sdk` 0/0. All 21
  shards completed and carry a `COMPLETED` marker, and it is the first sweep to
  run against a live database — Postgres-file survivors fall 18 → 3.

  Verified by re-deriving all of it from the run's 21 raw shard artifacts with
  a second implementation of the workflow's counting rule. Every figure,
  including all four per-crate rows, reproduces exactly.

  The clusters are now identified. Largest first:
  `handler/event_processing/sync_collector.rs` 9, `dispatch/grpc/service.rs` 9,
  `streaming/event_queue/in_memory.rs` 8,
  `handler/event_processing/background/state_machine.rs` 8, `push/sender.rs` 7,
  `dispatch/websocket.rs` 7, `dispatch/axum_adapter.rs` 7, `rate_limit.rs` 6.

  Two caveats before anyone works from that list. It is measured at `041c366`,
  which is 44 commits behind `af7a1f8`; the ledger quantifies that 61 of the 125
  sit in files changed since, and 64 are in files unchanged and therefore still
  valid.

  **Superseded 2026-08-13 — the sweep was re-run, and the arithmetic this
  paragraph used to carry was wrong.** It predicted "116 at most rather than
  125" on the reasoning that `dispatch/grpc/service.rs`'s 9 survivors sat in
  the `grpc-legacy-json` tunnel and would retire when 0.8 deleted the file.
  Run 31681284244 at `6ebf821` measures **63 survivors, 97%** — and
  `service.rs` holds **0** of them. Those 9 had already been killed by tests
  landed between `041c366` and `6ebf821`, so 0.8's deletion retires none of
  them; the improvement came from test work, not from removing code. The
  estimate was labelled "arithmetic on a stale measurement, not a new one",
  and the measurement duly disagreed with it in both directions: the total is
  lower than predicted, and the mechanism was not the one assumed.

  Also now zero, having been the two largest clusters: `handler/messaging.rs`
  (was 17) and `store/task_store/in_memory/eviction.rs` (was 13).
  `dispatch/grpc/native.rs` (was 11) is zero as well — worth noting because it
  is the only gRPC surface after 0.8.

  **Five of the 63 were in files 0.8 touches, and are killed on the release
  branch.** None sat in deleted code, so all five would otherwise have
  shipped: four in `streaming/event_queue/manager.rs` (`with_capacity`,
  the `>=` concurrency-limit guard, `raw_subscribe`, `subscribe_with_snapshot`)
  and one in `dispatch/grpc/dispatcher.rs` — `replace GrpcDispatcher::serve
  with Ok(())`, which is the one worth naming: no test in the crate called
  `serve` at all, so a server that never bound was indistinguishable from a
  working one, and only the out-of-crate TCK run covered it.

  Confirmed first by a targeted `cargo mutants --file` over both files rather
  than by the tests passing, which proves nothing about a mutant: 76 mutants,
  26 caught, 49 unviable, 0 missed. That run carried two stated limits — it
  used `--features grpc` rather than CI's `--all-features --run-ignored all`
  (the `#[ignore]`d Postgres suite needs a live database), and it covered two
  files rather than the workspace.

  **Both limits are now closed by a full sweep of the release branch.** Run
  [31742334862](https://github.com/tomtom215/a2a-rust/actions/runs/31742334862)
  at `7469fd5`, the complete CI configuration — `--all-features --run-ignored
  all`, live PostgreSQL service, 21 shards: **97%, 2210 caught / 57 missed /
  2 timeout / 1289 unviable**, with 21/21 `COMPLETED` markers and a
  `missed.txt` line count matching the summary. `manager.rs` and
  `dispatcher.rs` are **0**, so the narrower run was not misleading.
  `dispatch/grpc/service.rs` is absent from the report entirely, 0.8 having
  deleted it, and `dispatch/grpc/native.rs` remains 0.

  **Only five of the six-survivor drop from 63 is this branch's doing.** Two
  mutants changed classification in files the branch does not modify —
  `rest/mod.rs:255 delete match arm ("POST", ["tasks", id, "cancel"])` went
  from `MISSED` to caught, and `sse.rs:102 send_event` from `TIMEOUT` to
  caught. Both sit on async paths where the harness is timing-sensitive, so
  this is run-to-run variance, not an improvement to claim. Counted honestly,
  the branch removes five and the measured total happens to be 57.

  The remaining `TIMEOUT` on `replace EventQueueManager::destroy with ()` is
  pre-existing — recorded by run 31681284244 too, as `manager.rs:403:9`
  against `main`'s line numbering versus `385:9` on the branch, the
  `with_write_timeout` removal having shifted the file. It survived a third
  sweep — run 31814679306 at `1d51be0` reports it as the run's only `TIMEOUT`,
  in shard 12/12, **a shard that exited 0**, because the workflow fails on
  `missed` and not on `timeout`. **Closed 2026-08-14** by the 45s per-test kill
  in `.config/nextest.toml`; it now reports caught. See the third bullet under
  "claimed before they were true" above for what it actually was, and why the
  fix is not a test.

  **The 57 is measured at `7469fd5` and is already behind.** All nine
  `a2a-protocol-types` survivors it reports — 5 in `error.rs`, 2 in
  `days_from_civil`, 2 in `proto/convert` — are addressed in `df6f023` and
  `05272fa`, which post-date the sweep. The `error.rs` five are confirmed
  dead by a targeted run (70 mutants, 54 caught, 16 unviable, 0 missed); the
  other four await theirs. ~~**The figure is not 48 until a sweep says so**~~ —
  the same rule that this file's "116 at most" line broke once already.

  **A sweep has now said so, and it is not 48 either.** Run
  [31814679306](https://github.com/tomtom215/a2a-rust/actions/runs/31814679306)
  at `1d51be0`, full CI configuration, 21/21 shards with `COMPLETED` markers:
  **2262 caught / 4 missed / 1 timeout / 1293 unviable, 99%** (99.82% exact),
  3560 mutants total. `a2a-protocol-types` and `a2a-protocol-client` are both
  **100% with zero survivors and zero timeouts** — so the nine types survivors
  really were dead, but the count was 57 → 4, not 57 → 48. Estimating the
  endpoint would have been wrong by an order of magnitude in the other
  direction this time; the rule holds regardless of which way the error runs.

  The weekly sweep fails until survivors are killed or explicitly
  justified, which is the intended state, not a problem to suppress. No
  baseline file: the `--in-diff` PR gate already prevents new code from adding
  survivors, so the count can only fall.

  Method that worked, in order: reproduce the file's survivor count on an
  unmodified tree first, read *why* each survives before writing anything, then
  re-measure. Report the exit code next to the counts — a cargo-mutants
  baseline failure writes empty result files and prints `caught=0 missed=0`,
  which is indistinguishable from a clean file. `scripts/preflight.sh` runs the
  CI gates locally; a live Postgres and `--run-ignored all` are required or
  every Postgres mutant survives for want of a database.
* **~~`mutants.toml` is not read by cargo-mutants, and never has been.~~
  Retired 2026-11-28 (FND-08).** The root file and its checker are deleted;
  every `cargo mutants` invocation passes `--no-config`, so the workflow's
  command line is the whole configuration. The findings (generated protobuf
  code is mutated; the full sweep's per-mutant budget is the default 5.0x
  baseline, uncapped) and the measurements are in
  `book/src/reference/mutation-history/gate-defects.md`. Still open, as its own
  measured change: whether to exclude `src/proto/` (155 mutants in
  `a2a-protocol-types`), re-measured with `--list` before and after and recorded
  as a new baseline row.
* **~~The blocking send path's post-executor drain has no bound.~~ Done
  2026-09-10** — bounded by `HandlerLimits::executor_drain_timeout` (default
  5 s). The answer when it elapses is the task as collected so far — exactly
  what a closed queue would have produced, which is the protocol answer the
  note below said was missing — and `Metrics::on_error` is called with
  `executor_drain_timeout`. Pinned by
  `a_drain_that_never_closes_is_bounded_and_answers_with_the_task_so_far`
  on paused time. The original note, kept for the reasoning: noted while
  proving out the `destroy` mutant, and left as an observation rather than a
  change. `SyncCollector::collect` breaks on a terminal or interrupted state, or
  on the reader returning `None`; that `None` requires the event queue to close,
  which requires `EventQueueManager::destroy`, which `CleanupGuard::drop` spawns
  as a task. In normal operation the executor is bounded by `executor_timeout`
  and a well-behaved executor reaches a terminal state, so the loop exits on the
  state check without needing EOF. The gap is narrow: an executor that completes
  without a terminal state, and a `destroy` that never runs, waits forever — and
  the only realistic way the spawn does not run is runtime shutdown, when the
  process is going away regardless. Not changed at the tail of a release, since
  bounding it means deciding what a blocking `message/send` returns when the
  drain gives up, which is a protocol answer and not a local one.
* **~~Decide whether the 500-line guideline applies to scripts.~~ Done
  2026-08-11** — it does, and `check_file_lengths.sh` now enforces it over
  `.rs`, `.sh` and `.py` rather than `.rs` alone. Widened rather than splitting
  the two long provers, because the same measurement found two more over-limit
  scripts nobody had counted (`benches/scripts/extract_benchmark_json.py` 658,
  `benches/scripts/generate_book_page.sh` 650): a ratchet catches the next one,
  a refactor catches only this one. Baseline 77 → 81 entries of 333 tracked
  sources. Both directions of the widened check were proven by injection — a
  new 501-line script exits 1, and a baseline entry naming a 201-line script
  exits 1 as stale.
* **Decide the wording of the zero-survivor rule.** Partly done.
  `CONTRIBUTING.md` no longer claims a blanket "zero surviving mutants": it now
  separates the blocking per-PR `--in-diff` gate (which a contributor is
  accountable for) from the advisory workspace sweep (pre-existing debt), and
  states the sweep's real number. ~~**Still open:** ADR 0006 carries the old
  absolute wording.~~ **Done 2026-08-11** — ADR 0006's Consequences section
  said developers "must address surviving mutants before merge" with no scope,
  which read as the whole workspace's 125. It now says "on the lines their PR
  changes", matching what the gate actually enforces, and the stale 92% / 183
  figure in its Target section is updated to 94% / 125.

  **The `#[mutants::skip]` question is closed, and closed by removal rather
  than by decision** (2026-08-09). The exception list is empty: the two
  `eviction.rs` equivalents were retired by rewriting the guard as
  `saturating_sub(...)` + `!= 0`, which keeps the O(n log n) short-circuit the
  old `>` guard existed for while removing the operator whose weakened form was
  equivalent. `--exclude-re` is gone from both the sweep and the incremental
  gate, so there are now no mutation exclusions anywhere. Measured: `eviction.rs`
  25 mutants → 17, all 17 caught (exit 0); the old pattern matches 0 of the
  crate's 2097 mutants. With nothing left to skip, taking the `mutants` crate as
  a dependency of a published crate is no longer a decision anyone is waiting on.

  **Reopened by measurement, 2026-08-14 and every sweep since.** Three
  survivors are equivalent by construction and no rewrite removes them
  without a breaking change: `TenantLimits::builder` and
  `PerTenantConfig::builder` return `<Builder>::default()`, which is textually
  the `Default::default()` the mutant substitutes, and dropping the derived
  `Default` from a public builder is a semver break; `SseBodyWriter::close(self)`
  is `drop(self)`, and a body of `()` drops `self` at scope end just the same,
  while removing a public method is a break too. (A fourth, `build_jwks_client`,
  was a `#[cfg]` twin compiled out under `--all-features` and is retired by
  folding the split inside one function.) So the decision ADR 0006 defers —
  take the `mutants` crate as a dependency of a published crate, or carry
  three known survivors in every sweep — is waiting on someone after all.

  **Taken 2026-09-10: the dependency.** See "Mutants no test can kill" above
  and ADR 0006. Measured with `cargo mutants --list`: `tenant_config.rs` 12 →
  10 mutants, `streaming/sse.rs` 29 → 28, exactly the three.
* **Raise coverage on the genuinely weak files.** After the 2026-07-31 pass,
  the weakest are `handler/event_processing/background/mod.rs` (54.2%),
  `serve.rs` (67.5%), and `background/push_delivery.rs` (72.8%). The first
  was on the previous shortlist and is still untouched; `serve.rs` was not
  on any list and should have been.
* **`handler/helpers.rs` is over the 500-line guideline** — 612 lines, up from
  463, crossed by the `truncate_history` extraction and its tests (2026-08-08).
  Flagged rather than silently accepted: it is a grab-bag module, so the split
  is real work (validation, call-context, history shaping, and the
  `find_task_by_context` impl are four unrelated concerns) and was not worth
  doing at the tail of that change. ~~59 of 232~~ **77 of 310** tracked `.rs`
  files already exceed the guideline (measured 2026-08-10), so this is not
  novel, but it is one more. Since 2026-08-10 the guideline is enforced as a
  ratchet by `scripts/check_file_lengths.sh`: the 77 are recorded in
  `.file-length-baseline` and the list may only shrink, so no further file can
  cross 500 lines unnoticed the way this one did. *(2026-11-25: these
  figures are of 2026-08-10 and have moved. Measure the file with
  `wc -l crates/a2a-protocol-server/src/handler/helpers.rs`, and the files
  over the limit, `.rs`, `.sh` and `.py` since 2026-08-11, with
  `grep -v '^#' .file-length-baseline | grep -c .`.)*
* **~~Decide whether `A2aRouter` should route `/tenants/{tenant}/…`.~~
  Decided 2026-09-10: it does not, by design.** The built-in REST dispatcher
  strips that prefix and threads the tenant through; the axum adapter
  registers no such routes and resolves tenants through the configured
  `TenantResolver` instead, which is authoritative over any client-supplied
  value. The split is intentional: an adapter that a host mounts under an
  arbitrary prefix cannot know where `/tenants/{tenant}` sits in the host's
  URL space, while a header resolver works wherever the router is mounted.
  Fails closed (404, never the default partition), pinned by a test, and
  documented in the adapter's module docs under "Multi-tenancy: use a
  resolver, not the URL prefix". Recorded as decided rather than left as the
  open question it was in "Open questions" below.

## Release engineering and supply chain

* **Signed tags.** Ten release tags (`v0.2.0` … `v0.7.0`) are lightweight:
  no tagger, no date, no signature, despite `RELEASING.md` prescribing
  `git tag -a`. Adopting `git tag -s` needs a maintainer key and a documented
  way for adopters to obtain it — an unmade decision, not just a missing
  step. See [`RELEASING.md`](RELEASING.md).
  **Half of this is closed as of 2026-08-10, and confirmed since:**
  `release.yml` fails the release if the pushed tag is not an annotated tag,
  and the two releases cut under it — `v0.8.0` and `v0.9.0` — are annotated
  tag objects carrying a tagger and a date.
  **The signing half is built as of 2026-10-08 and waits on one commit.** The
  maintainer chose their own SSH or OpenPGP key (the open question below).
  `release.yml` now refuses a tag that is not on `main` or not signed by a
  key in `.github/release-signers/` as it stands on `main`
  (`scripts/verify_tag_signature.sh`, with a ten-case `--self-test` the same
  step runs). *(Superseded 2026-11-25: the maintainer's key was committed on
  2026-10-25, `7e32313c`, in `.github/release-signers/allowed_signers`, and
  `SECURITY.md` lists tags after `v0.14.1` as signed. The tag ruleset is a
  repository setting, not re-checked here.)* No key is committed yet, so the next release is blocked until
  the maintainer adds theirs — deliberately, since a gate that passes
  unsigned tags while it waits is the gap itself. Remaining: that key, and a
  `v*` tag ruleset in the repository settings (`.github/release-signers/README.md`
  says why).
* **PGP key for security reports.** `SECURITY.md` has none, so emailed
  vulnerability reports cannot be encrypted. GitHub Security Advisories is
  the recommended channel in the meantime.
* **~~Add the four missing governance files.~~ Done 2026-08-11** —
  `MAINTAINERS.md`, `.github/CODEOWNERS`, `SUPPORT.md` and `TRADEMARKS.md`.
  `GOVERNANCE.md`'s duplicated maintainer table was removed at the same time
  and now points at `MAINTAINERS.md`, so the two cannot drift.

  **These are necessary and nowhere near sufficient**, and the checklist being
  complete must not be read as progress on adoption.
  [`docs/rust-sdk-assessment.md` §7](docs/rust-sdk-assessment.md) is explicit
  that the remaining blockers are not repo-hygiene items: an official Rust SDK
  already occupies the slot, the decision mechanism is an eight-corporation TSC
  vote, the provenance disclosure has to be assessed by that body, and the
  maintainer group is one person. Adding four files moves none of those. What
  it does is stop their absence from being a distraction, and — in the case of
  `CODEOWNERS` — it documents plainly that with one maintainer the mechanism is
  inert for the maintainer's own commits.
* **Register `a2a-rust.dev`.** The domain is unregistered (NXDOMAIN — re-verified
  2026-08-11 via DoH, `Status: 3`), so both
  `conduct@a2a-rust.dev` and `security@a2a-rust.dev` are undeliverable. Both
  documents now point at the maintainer address instead; the dedicated
  addresses can be restored once the domain is live.

## Reporting accuracy

* **The last complete gate sweep is 2026-09-19: `55 proven, 10 unproven, 0 not
  selected (of 65 gates)`.** That is `scripts/prove_gates_fail.sh` run to
  completion in a detached worktree; `docs/handoff-history.md` records the run and why
  the ten are not stale needles (seven were already red on the clean tree —
  five wanting a PostgreSQL server, one the SLIMRPC SPIFFE suite, one a
  missing `cargo-hack`).

  **The harness has grown since: it now enumerates 66 gates.** Re-checked
  2026-09-20 —

  ```sh
  bash scripts/prove_gates_fail.sh --list | head -1
  # Gate / injection pairing (66 gates):
  ```

  So the 2026-09-19 sweep does not cover the current set, and **no sweep has
  been run against the 66**. This bullet deliberately states no current pass
  rate: what is proven is 55 gates as of 2026-09-19 against a 65-gate harness,
  and what is unproven is everything added or unresolved since. A run of the
  harness is the only thing that may replace this paragraph, and it must be
  recorded with its date, its commit and its three counts.

  Superseded, kept for the timings and the lesson: **all 39 CI gates re-run
  locally at `6ebf821` on 2026-08-12 — 39 of 39 pass**, via
  `scripts/preflight.sh --full`, with a live PostgreSQL so the 16 `#[ignore]`d
  `postgres_store_tests` actually execute rather than being skipped into a
  green. Notable timings: workspace clippy 233s, `cargo test --workspace` 233s,
  `agent-team --release --all-features` 343s. That figure describes a 39-gate
  harness and says nothing about the 66 that exist now.

  The first pass reported 38 pass / 1 fail, and the failure was **an artefact of
  the harness, not a defect**: `examples/incident-response` binds ports
  **9200, 9201 and 9202**, and a `@a2a-js/sdk` experiment running in the same
  session was holding 9200 and 9201, so the demo died with
  `Os { code: 98, AddrInUse }`. Re-run with the ports free it exits 0 with
  "15 passed, 0 failed, 0 not compiled, 1 not run" — the one `[NOT RUN]` being
  the PostgreSQL check, which that invocation does not set
  `A2A_TEST_POSTGRES_URL` for and which the separate `harden` gate does cover.

  Recorded because it is defect class 4 — a measurement artefact that reads
  exactly like a real failure in a summary line. **Anything run locally
  alongside this suite must avoid 9200-9202**, along with the TCK's
  9994-9999 and 9897-9899.

* **~~Codecov's total excludes less than `codecov.yml` says.~~ CLOSED
  2026-09-09 — by measuring the Postgres files instead of excluding them.**
  `codecov.yml`'s `ignore:` list no longer contains a single Postgres path;
  the comment that stands in their place records the resolution in the file
  itself: "Resolved 2026-09-09 by measuring them rather than hiding them."
  `coverage.yml` now runs the same live-database suites the `test-postgres`
  CI job runs (`postgres_store_tests` and `multi_replica`) under
  instrumentation against a `postgres:16` service, and the profiles merge into
  one report. `codecov.yml`'s comment records the figure measured that day —
  the seven files at 84.87% line coverage in aggregate, up from 0-8% — and
  that number is quoted from there, dated 2026-09-09, not re-measured here.
  So the question below — why a pattern did or did not apply — was retired by
  removing the need for the pattern, not by answering it. **There is no third
  `codecov.yml` fix to write, because there is nothing left to exclude.**

  The rest of this entry is the history of the two attempts that failed, kept
  because the repository values recording what was tried and why. **It
  describes a configuration that no longer exists — do not read any of it as
  a live open question.**

  Verified 2026-08-06 against Codecov's per-file report for `615d01f8`: the
  three `**` directory globs were applied, the five bare Postgres file paths
  were not, so 793 lines then believed permanently uncoverable sat in the
  public denominator. The entries were rewritten into glob-token form
  (`**/store/postgres_store.rs` etc.) in `0e64636` on the hypothesis that
  "the three patterns that do work here all contain a glob token".

  **Measured 2026-08-12: the hypothesis is disproven, not merely unconfirmed.**
  `git merge-base --is-ancestor 0e64636 db1da90` is true, and four uploads
  post-date the fix (`d6d28d8`, `af7a1f8`, `c008ab0`, `db1da90`), so the
  confirmation this entry was waiting on has happened. Codecov API v2, per-file
  report for `db1da9006cdf98e37ed3ea38b4a1f7817abdf429`:

  | Query | Result |
  |---|---|
  | files in report | 124 |
  | CONTROL — `tck/` files | **0** (that ignore *does* work) |
  | CONTROL — `crates/` files | **124** (query is live, not empty) |
  | TEST — postgres / `pg_migration` files | **5 — still present** |

  Both controls are load-bearing. A first attempt used the abbreviated sha, got
  HTTP 404 with an empty body, and "found no postgres files" — a vacuous pass;
  the `crates/` control is what separates "absent" from "nothing was queried".

  The five total **793 lines / 40 hits**, exactly the 793 this entry predicted:
  `postgres_config_store.rs` 124, `tenant_postgres_config_store.rs` 140,
  `pg_migration.rs` 73, `postgres_store.rs` 228, `tenant_postgres_store.rs` 228.
  Reported at `db1da90`: 35343 lines / 33290 hits = **94.19%**. With the five
  genuinely ignored: 34550 / 33250 = **96.24%** — a 2.05 point gap.

  So "contains a glob token" was *not* the discriminating property. What is
  was never isolated, and this entry will not name a cause it did not test —
  it stays **UNKNOWN as a matter of Codecov's behaviour**, and that is now a
  question nothing in this repository depends on.

  **How it was actually closed, and the rule that came out of it.** Two fixes
  shipped, each plausible, each without a pre-merge check that could have
  caught it; the second (`0e64636`, 2026-08-09) was not disproven until
  2026-08-12, three days later, and only because somebody went looking. The
  third
  attempt was not a third pattern. It was the observation that the files were
  never *permanently* uncoverable — they were uncovered because nothing ran
  them against a database — so the honest move was to run them. Two artefacts
  survive from the failed approach and are worth keeping:
  `scripts/check_codecov_ignores.py`, which fails on any `ignore:` entry
  Codecov is still counting, so a future exclusion cannot be *recorded* as
  applied without *being* applied; and `coverage.yml`'s weekly
  `ignores-applied` job, which has run it since 2026-09-10 (before that,
  nothing ran it). The rule: **an exclusion you cannot test before merge is a
  claim, not a fix — prefer measuring the thing to hiding it.**

  Two file names cited above are also stale as paths: `postgres_store.rs` and
  `tenant_postgres_store.rs` became *directories* in 0.13.0. They are left as
  written because they name what the 2026-08 patterns targeted, which is the
  point of the record.
* **Say which coverage number is meant.** A bare "coverage: N%" in this
  project is ambiguous between at least four figures, and the *file set*
  matters as much as the metric. Re-measured 2026-08-10 with
  `cargo llvm-cov --workspace --all-features`: lines are **90.88%** over
  everything instrumented, **93.52%** over the badge's file set, and
  **95.57%** over `codecov.yml`'s full ignore list; functions are **89.00%**.
  The four-way rollup and the commands behind it are in
  `docs/rust-sdk-assessment.md` §4.4 — quote a row from that table rather
  than a bare percentage.

## Conformance

Measured against the official `a2a-tck` suite on 2026-11-22 (CI's nightly run
44981785033 on `334fa45c`, against `a2a-tck@5e6f37c`, the commit CI pins for
pull requests since then): **87 of 115 MUST requirements passing, 0 failing, 5
skipped, 7 manual, 16 not tested**; 87 graded (`docs/official-tck-findings.md`
§27; §26 and §1 have the earlier measurements). The two that failed at the
previous pin, `CORE-SEND-003` and `HTTP_JSON-ERR-001`, were defects in the
suite, as read from its source (§22, §23, §26), and upstream corrected both in
a2aproject/a2a-tck#276. Four requirements that failed against an older revision
(`CORE-CANCEL-002`, `GRPC-ERR-002`, `HTTP_JSON-STATUS-001`, `STREAM-SUB-003`)
pass since a2aproject/a2a-tck#258 refreshed the suite's vendored v1.0.1 copy
(§20, §21, §25). `HTTP_JSON-SVC-001` is a SHOULD and not gated. (Before
2026-08-30 this section read 92 passing, 0 failing; the four moved out of the
passing column as upstream tightened its assertions onto the stale rows, not as
anything here changed.) Of the rest, the 5 skipped need a differently configured
SUT, 7 are reported as manual, and 16 have no automated test upstream
(`docs/official-tck-findings.md` §1, §12, §15, §18, §26). Full analysis and
reproduction steps in [`docs/official-tck-findings.md`](docs/official-tck-findings.md).

* **`SSE-001` is closed.** Reported upstream as
  [a2aproject/a2a-tck#225](https://github.com/a2aproject/a2a-tck/issues/225)
  (filed 2026-08-07), fixed upstream 2026-08-31 by
  [`38ab89e`](https://github.com/a2aproject/a2a-tck/commit/38ab89e) (PR #226).
  The `--deselect` in `.github/workflows/official-tck.yml` was dropped on
  2026-09-01 — measured at `a2a-tck@de6af18`, the minimal profile grades the
  same 66 MUST requirements with and without it. See
  `docs/official-tck-findings.md` §21.
* **The stale specification pin was reported upstream** as
  [a2aproject/a2a-tck#231](https://github.com/a2aproject/a2a-tck/issues/231)
  (filed 2026-09-01); upstream's #258, merged 2026-11-05, says it fixes #231 and
  refreshes the vendored specification and the error mappings, and the four
  baseline entries it covered passed at the pin and were removed from
  `tck/conformance-baseline.json` (§26). The submitted body is in
  [`docs/upstream/a2a-tck-231-spec-pin-report.md`](docs/upstream/a2a-tck-231-spec-pin-report.md).
* **The root cause is reported to the specification** as
  [a2aproject/A2A#2200](https://github.com/a2aproject/A2A/issues/2200) (filed
  2026-09-01, open): §3.6 says patch releases do not affect protocol
  compatibility, and `v1.0.1` changed six wire-observable §5.4 rows, which is
  why the kit's snapshot did not look stale to anyone — this project included.
  It does not ask for a revert; the new table is the better one. Record in
  [`docs/upstream/a2a-2200-patch-versioning-report.md`](docs/upstream/a2a-2200-patch-versioning-report.md).
* **Track the 13 open upstream backlog items** that would move requirements
  out of `NOT TESTED` if `a2a-tck` implements them. Nothing to do here except
  re-measure when upstream moves; the ceiling is not this project's to raise.
* **WebSocket** remains a custom binding under spec §12 and is deliberately
  outside the official suite's scope. Since 2026-08-10 it is graded by the
  in-repo runner's `--binding websocket` leg (21 checks, 1 not applicable) in
  addition to this repository's feature-gated tests — the official suite's
  silence about it is expected, but ours was a real gap.
* **Cross-binding equivalence (§5.1, `BIND-EQUIV-001..004`)** is graded by the
  in-repo runner's `--equivalence` mode since 2026-08-10, across all four
  bindings. This does not move the upstream count: the official suite still
  reports those four MUSTs `NOT TESTED`, because the tests that would change
  that have to live in `a2aproject/a2a-tck` (its own `task-28`). What changed
  is that this repository no longer ships a four-binding server with nothing
  checking the bindings agree. ~~`BIND-EQUIV-004` is graded structurally only —
  the enforcement half needs a target configured to require credentials,
  which no job here provides.~~

  **`BIND-EQUIV-004`'s enforcement half closed 2026-08-11** — the last
  in-scope conformance claim this repository had recorded as unmeasured.
  `tck/sut` gained a `SUT_PROFILE=secured` profile that declares a bearer
  scheme on its card and enforces it with one `BearerTokenAuthInterceptor`
  above the dispatchers, and `--equivalence --auth-token` grades two sweeps
  against it: every binding must refuse an uncredentialed request, and every
  binding must serve a credentialed one. Gated in `tck.yml`.

  The acceptance sweep is not symmetry for its own sake. The first draft of the
  probe sent the JSON-RPC method as `tasks/list` where this SDK's name is
  `ListTasks`; it authenticated correctly, failed method dispatch, and reported
  a binding asymmetry that did not exist. On the rejection sweep alone, a probe
  that can never succeed looks exactly like enforcement working — the same
  shape as the gates this repo has found that could not fail. Proved by
  injection that the check goes red: run with a wrong token it exits 1.

## Audit, oversight and provenance — what is left (2026-10-09)

The audit trail, the delegation cascade, the halt switch, the approval gate,
the provenance extension, the Kani proofs and the ACTS gate landed on
`claude/bold-gauss-9qc9dc`. The control map has each row and its tests.
Work committed to and not yet built:

* ~~**A halt that holds across replicas and restarts.**~~ **Done
  2026-10-18 (ADR 0019):** `RequestHandlerBuilder::with_halt_store` writes
  halts through to a `HaltStore` every replica polls and reads before its
  first send.
* ~~**G1-B: children that stop when their parent goes quiet.**~~ **Done
  2026-10-18 (ADR 0020):** the lease extension, `Delegation::start_leased`
  and `RequestHandlerBuilder::with_lease_store`.
* ~~**The in-diff mutation sweep over this work.**~~ **Done 2026-10-09:**
  every mutant in the B–F diff has run. Every miss now has a test, or is a
  Kani harness that only Kani compiles. `docs/handoff-history.md` has the counts.
* **Listing on the ITK dashboard.** This waits on upstream changes, drafted
  in `docs/upstream/a2a-itk-dashboard-enrolment-draft.md`.

## Waiting on upstream

| Item | Blocked on | What happens until then |
|---|---|---|
| SDK exemplars on this crate's metrics (audit C-05, SDK half; ADR 0038) | `opentelemetry_sdk` recording exemplars: 0.33.1, the version in `Cargo.lock`, builds every data point with `exemplars: vec![]`, has no exemplar filter or reservoir, and keeps the field `pub(crate)` | `OTEL_METRICS_EXEMPLAR_FILTER` asking for exemplars is noted at `WARN` (ad037faa); metrics-to-traces correlation comes from the stack half (Tempo span-metrics exemplars, `deploy/observability`). Pick it up on the first `opentelemetry_sdk` release that ships a reservoir: honour the variable and drop the notice |

## Open questions

Genuinely undecided — listed so they are not mistaken for oversights.

* **Whether, and how, to distribute the `a2a` CLI.** Release binaries are
  built, checksummed and attested only when the repository variable
  `PUBLISH_CLI_BINARIES` is `true`. Homebrew and winget manifests are drafts
  under `packaging/`, and `tools/a2a-cli` stays `publish = false` on
  crates.io. The maintainer decided on 2026-10-08 that this is theirs to
  turn on.

* ~~Whether to adopt signed tags at all, or to rely solely on the SLSA build
  provenance attestations already produced for release artifacts
  (see [`PROVENANCE.md`](PROVENANCE.md)).~~ **Decided 2026-10-08:** signed
  tags, with the maintainer's own SSH or OpenPGP key, verified in
  `release.yml` (see "Signed tags" above). The SLSA attestations stay; they
  answer a different question (what built the artifact), the signature
  answers who released it.
* ~~Whether `0.8` should also raise MSRV, and what support window to state.~~
  **Decided 2026-09-09:** lowered to **1.88**, the oldest toolchain the
  dependency tree declares support for, with edition 2024 and the
  MSRV-aware resolver; the policy and the raise rule are in
  [`STABILITY.md`](STABILITY.md#5-minimum-supported-rust-version). Going
  lower (a2a-rs is at 1.85) would mean holding `time`, `serde_with` and
  `darling` at older releases, which is the remaining open trade-off.
* ~~Whether the axum adapter should reach parity with the REST dispatcher on
  tenant routing, or whether the split is intentional and should simply be
  documented as such.~~ **Decided 2026-09-10:** intentional, documented; see
  the "Verification debt" entry above.

## Maintaining this file

Add an item when the repository commits to it — a deprecation, a documented
removal, a measured gap. Remove it when the work lands, and say where it
landed. Do not add speculative milestones: a roadmap that lists intentions
nobody has committed to is worse than no roadmap, because it cannot be
checked against anything.
