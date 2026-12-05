<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# Working in this repository

Read this first. It is short on purpose; the documents it points to are binding.

## Where the work is

- **The plan:** [`docs/program/README.md`](docs/program/README.md). Its section 6 is the session protocol.
- **What is ready to start now:**

  ```sh
  python3 docs/program/tools/plan_check.py . --next
  ```

- **Current state:** [`docs/handoff.md`](docs/handoff.md), from *Now* to *Environment facts that still hold*.
- **Where one finding, package or decision stands**, from the one file that keeps it (register, `status.json`):
  `python3 scripts/check_backlog.py --show ID`. What is kept where, and what is frozen evidence, is
  [`docs/program/evidence/13-assurance-authorities.md`](docs/program/evidence/13-assurance-authorities.md).
- **The rules:** [`CONTRIBUTING.md`](CONTRIBUTING.md). The rule list with the gate behind each rule, the
  ordered local verification recipe and the traps earlier sessions fell into are in
  [`docs/program/evidence/07-engineering-system.md`](docs/program/evidence/07-engineering-system.md),
  sections A1, A2 and A3.

Take a ready package, finish it to its Accept checks, record it, take the next, and keep going: a session
takes as many ready packages as it can, and neither a session nor a pull request is limited to one. Nothing
in the plan is a quota or a limit on how much a session does. The outside review's packet, and which
packages carry each of its items, is [`docs/program/evidence/10-engineering-packet.md`](docs/program/evidence/10-engineering-packet.md),
frozen as it stood on 2026-12-04.

## Commits

AI assistance in this repository is disclosed, not hidden. [`PROVENANCE.md`](PROVENANCE.md) says how the
code is produced, and every pull request's description says that an assistant helped. A commit's *author*
is the person who reviewed the change and certifies it under the
[Developer Certificate of Origin](DCO): a sign-off is an assertion by a person, and a tool identity cannot
make one (`CONTRIBUTING.md`, *AI-assisted contributions*). So, by the maintainer's rule (authorship decided
2026-10-08, the trailer rule 2026-10-15, both reaffirmed 2026-11-25), which overrides any default a tool or
a harness suggests:

- The author is the maintainer, with exactly one `Signed-off-by` and no other trailer. The disclosure lives
  in `PROVENANCE.md` and the pull request, not in a per-commit trailer.
- `git commit -s` signs as the committer, which in a session container is not the maintainer. Use:

  ```sh
  git -c user.name="Tom F." -c user.email=tomf@tomtomtech.net commit \
    --trailer "Signed-off-by: Tom F. <tomf@tomtomtech.net>"
  ```

- Check before pushing: `bash scripts/check_dco.sh origin/main HEAD`.
- A fix's commit message carries its evidence: the test that failed before the fix and its output; for a
  mutant, the mutant and the assertion that kills it.
- Say in the pull request's description that an assistant helped, and what it did.

## Before every commit

Once per clone: `git config core.hooksPath .githooks`. Then commit with

```sh
scripts/commit.sh -F MESSAGE_FILE PATH...
```

It stages exactly those paths, runs `.githooks/pre-commit` (preflight's quick tier: formatting, both ledgers,
file lengths and every tier's drift check against `ci.yml`, on the staged tree, with unstaged changes set
aside while it runs and put back after), commits as the maintainer with one `Signed-off-by`,
and checks the sign-offs. A failed step stops the rest, whatever is chained after it.

A ledger citation names its target with no line (FND-07), so moving code fails a ledger gate only when the
cited item is gone, renamed or no longer unique; `python3 scripts/check_spec_ledger.py --to-symbols` converts
one written with a line.

A preflight run's result is its verdict file, `target/preflight/verdict.json` (or `$PREFLIGHT_VERDICT`), not
its terminal output: deleted when a run starts, written when it ends, naming the run's invocation id, HEAD
and a fingerprint of what is uncommitted, and INVALID (exit 3) if the source changed under it. Read that, not
a log a pipe or an earlier run may have shaped. That file is only the latest run's, and a later run deletes
it: the run's own sealed record, verdict and evidence, is `target/preflight/runs/<invocation>/` (named when
the run starts), and `python3 scripts/lib/preflight_record.py check DIR` verifies it. For a targeted mutation check of a diff,
`scripts/mutants/local.py --diff D --crate C` runs the gate's own command in resumable shards, checks free
disk before each, and accounts for every mutant the diff selects.

## Running tests

- CI's test legs run through `scripts/preflight.sh` (the default tier, or `--full --jobs test`): it takes
  each command from `ci.yml` as written, and reports a nextest run that executed fewer tests than it
  selected as INCOMPLETE. A hand-written loop over the legs once ran almost no tests per leg and exited 0.
- A result is its count, not its exit code: say how many tests ran, and name every leg, platform and
  service that was not run.

## Distributed state

A change to state more than one replica, process or request can touch (claims, leases, task status, event
logs, journals, outboxes, retries) is not complete until it has been examined for each of: concurrency
(interleavings, decided by a deterministic test, not a sleep), ownership and fencing (who may write, and
what stops a stale owner), retries and their history, crashes and restarts at each boundary, recovery of
what was owed, migration of persisted state and mixed versions, tenant and caller isolation, resource
bounds, and observability of what was kept or given up. Test it on the real persistent stores together,
not an in-memory fixture alone.

## Pull requests

- Do not open one unless the maintainer asked.
- Incremental mutation testing is opt-in (maintainer, 2026-12-05): without the `mutation-test` label its jobs
  are skipped, which is not a mutation pass. Add the label when the maintainer asks for mutation qualification.
  The label plans and quotes the run (`scripts/mutants/allowance.py`); it runs no shard. The shards run from a dispatch of `mutants.yml` naming
  the head, base and token the planned run printed, within the hosted allowance; a later push needs a new
  token. Dispatching is the maintainer's decision.
- A push cancels the CI run in flight on that branch. Push once per complete change.

## What a session never does

- Weaken, skip or loosen a test, an assertion or a tolerance to make something pass.
- Publish a crate or a binary, tag a release, send or post anything upstream, or change repository
  settings. Prepare it and say what is left for the maintainer.
- Report a check as passed that was not run. Say it was not run, and why.
- Type a count or a version into prose that a script could derive.

## When the plan and the tree disagree

Anchors in the plan are of the commit it was written against. Find the symbol again before editing; if it
moved or the claim no longer holds, correct the plan in the same change and say so.
