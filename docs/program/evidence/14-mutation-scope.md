<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# E14: the changes PR 241's mutation plan does not examine, one by one (X4-35)

The hosted plan at `a53932a8` (run 47323996145, job "Mutants incremental (plan)") failed closed: 39 changes
that no mutant re-examines. `scripts/mutants/manifest.py impact`, run locally on a clean checkout of that commit
against base `f3d2c420`, lists the same 39 paths and reasons. The only override the planner takes is the
maintainer's `scope_authorize` digest. It covers all of a plan's unexamined changes at once and binds one head,
base and diff, so it is the maintainer's to give or withhold. This file is the evidence for that decision, change
by change. It records nothing as decided. It is evidence as of `a53932a8`; a later head's plan prints its own
list, and a path missing from the tables below needs its own row.

What each class's evidence is, and where it was run:

| Class | Changes | Why no mutant applies | Independent evidence |
|---|---|---|---|
| A. The mutation gate itself | 13 | A mutant of the code under test cannot examine the tool that grades it | Each script's self-test and `scripts/mutants/test_scope.py` in CI `static-checks`; `prove_workflow_gates_fail.py` probes for `mutants.yml`'s deciding steps |
| B. The `mutation` test profile | 1 | It chooses which tests grade every mutant | `required_coverage.py` `EXCLUDED` accounts for each excluded test, checked by `check_backlog.py` |
| C. Manifest metadata | 12 | Names, inherited fields and workspace membership; no code | `cargo package` of the net crate; the net crate is in the plan's crate set, so its source is mutated |
| D. Dependencies | 6 | Two removed; four version floors that no source names | `cargo-deny` advisories; `Cargo.lock` resolves above each floor |
| E. Licence files | 2 | Not code | `check_package_excludes.py`; byte-identical to the root's |
| F. Test files deleted | 3 | Tests are not mutated; their tests moved with their code | Each of the 18 deleted tests has a successor that passes, compared below |
| G. Integration tests changed | 2 | Tests are not mutated | They run in both nextest legs |

## The 39 changes

**A. The mutation gate itself (13).** `.github/workflows/mutants.yml`, `scripts/check_mutation_scope.sh`,
`scripts/install_cargo_mutants.sh`, and `scripts/mutants/` `allowance.py`, `impact.py`, `incremental.py`,
`local.py`, `manifest.py`, `resume.py`, `supervise.py`, `sweep.py`, `sweep_selftest.py`, `test_scope.py`.

**B. `.config/nextest.toml` (1).** Adds `[profile.mutation]` (the one copy of the filter, FND-08), JUnit output
and `[profile.obligation]`.

**C. Manifest metadata (12).**
- Root `Cargo.toml` `[workspace] members` adds `crates/a2a-protocol-net`.
- Root `Cargo.toml` `[profile.release] strip` is a misattribution: the lines changed there are the comment above
  `[profile.mutants]`, which the planner credits to the key before it. Nothing in `[profile.release]` changed.
- `crates/a2a-protocol-net/Cargo.toml` is new. Its root table, `[package]` and `[features]` are one entry each,
  and its `[package]` keys `authors`, `edition`, `homepage`, `license`, `name`, `repository` and `rust-version`
  are one entry each, six of those seven inherited from the workspace.

**D. Dependencies (6).**
- `a2a-protocol-client` drops `pin-project-lite` and `webpki-roots`. The code that used them moved to
  `a2a-protocol-net`, which depends on both (`Cargo.lock`).
- `a2a-protocol-net` floors `bytes` (RUSTSEC-2026-0007), `h2` (RUSTSEC-2026-0258) and `rustls-webpki`
  (RUSTSEC-2026-0382); `a2a-protocol-types` floors `bytes`. No source names them: each constrains a version
  another dependency compiles in. Locked at `a53932a8`: `bytes` 1.12.2 (floor 1.11.1), `h2` 0.4.20 (0.4.16),
  `rustls-webpki` 0.103.17 (0.103.16).

**E. `crates/a2a-protocol-net/LICENSE` and `NOTICE` (2).**

**F. Test files deleted (3).** They held 18 tests (8, 7 and 3; the rest of their functions are helpers). Each
test's successor was found by name in the tree at `5e830f52` and its body compared with the deleted one, comments
and whitespace removed:
- `crates/a2a-protocol-server/src/net/roots/tests.rs`: all 8 are in `a2a-protocol-net`'s `roots/tests.rs`; 6 are
  unchanged. `a_directory_is_read_in_name_order_and_non_pem_files_are_skipped` compares the whole list instead of
  its length and two elements. `a_certificate_from_the_environment_is_trusted_beside_mozillas` builds the store
  through `with_env_roots` instead of by hand, and also asserts that `root_cert_store` holds Mozilla's roots plus
  `env_roots()`.
- `crates/a2a-protocol-server/src/net/proxy/rules_tests.rs`: 6 of 7 are in `a2a-protocol-net`'s
  `proxy/no_proxy_tests.rs`; `a_proxy_chosen_in_code_still_carries_loopback` is in the server's
  `net/proxy/tests.rs`, unchanged, with the server's `matcher`, which it tests. Two of the six are unchanged. The
  other four keep every input and assertion and add inputs: `LOCALHOST` and two near-loopback hosts; more yes and
  no words for `A2A_PROXY_LOOPBACK`; an empty list; a suffix with a port, a bare IPv6 prefix and a mixed list.
- `crates/a2a-protocol-client/src/proxy_conn_tests.rs`: all 3 are in `a2a-protocol-net`'s `connector/tests.rs`.
  `a_connection_shut_down_is_closed_to_its_peer` is unchanged; `a_flush_sends_what_tls_still_holds` ignores a third
  value `tls_pair` now returns. `an_unsupported_proxy_is_warned_about_once` became
  `an_unsupported_proxy_is_named_on_the_first_connection_and_only_then`, on the same once-only flag
  (`ProxyConnector::said_unsupported`). It now also asserts what the warning says, and that a second scheme does not
  warn again. Its first warning is for an `https://` proxy where the old test's was for `socks5://`. The warning's
  branch in `ProxyConnector::call` does not depend on the scheme, and `proxy/tests.rs`
  `only_http_proxies_are_used_and_the_others_are_named` shows `socks5://` is reported as unsupported. That is a
  reading of the source, not a test of the socks5 warning.

The 18 successors, run by name with `cargo nextest run -p a2a-protocol-net -p a2a-protocol-server --lib
--all-features` on toolchain 1.100.0 at `5e830f52` plus uncommitted script changes (no Rust source among them): 18
run, 18 passed. The same filter also selected the server's `net::plain::tests` test of the same name, which passed.

**G. Integration tests changed (2).** `crates/a2a-protocol-client/tests/delegation_journal/main.rs` and
`crates/a2a-protocol-server/tests/handler_tests/send_message.rs`.

## The inventory, as one digest

The 39 rows above are the plan's `unexamined` list, each a path and a reason. Its digest is the SHA-256 of that list
as compact JSON (`separators=(",", ":")`), sorted by path and then reason, each row `[path, reason]`:

`f1b383e82b0bee683a32c287020d04d6fd17a5ff676c8430fcfb062e080e0edb`

It is the same from `manifest.py impact` at `a53932a8` and at `5e830f52`. Unlike the planner's `scope_digest`, it
does not name a head, so a later plan whose list hashes the same has no change this file does not cover. To compute
it from a plan's `impact.json`:

```sh
python3 -I -c 'import json,sys,hashlib; d=json.load(open(sys.argv[1])); print(hashlib.sha256(json.dumps(sorted([e["path"],e["reason"]] for e in d["unexamined"]),separators=(",",":"),ensure_ascii=False).encode()).hexdigest())' impact.json
```

It is evidence for the maintainer's decision, not an authorization. The planner still requires the head's
`scope_digest`.

## What this does not show

- That the 13 gate scripts are free of bugs a mutant would find. Their self-tests are written failure cases, not
  mutation-adequate suites.
- That metadata in C has no effect on behaviour through a build script or `cfg`. The net crate has no build
  script, and its source reads no `CARGO_PKG_*` variable; nothing else was checked.
