<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# Provenance Manifest

**Measured 2026-12-06 at `25c2ee54`. Regenerate with `scripts/provenance_manifest.sh`.**

> Re-measured for 0.17.0, as `release.yml` requires: it fails a release whose
> manifest was measured at a different commit. The share of history that
> passes the project's own DCO gate is **81.1%** (79.4% at 0.16.0, 72.4% when the unpublished 0.15.1 was prepared, 71.9% at 0.15.0, 58.3% at 0.14.1, 58.2% at 0.14.0, 51.5% at 0.13.0, 47.5% at
> 0.12.1, 46.5% at 0.12.0, 41.4% at 0.11.0, 19.4% at `c008ab0` on 2026-08-11) — the figure moves
> with every signed-off commit,
> and a document written for counsel that silently understates the project
> is as much a defect as one that overstates it.

This document exists to answer one question in one pass: *what is actually in
this repository's commit history, and what would it cost to change it?*

It is written for a downstream project's counsel — in particular the A2A
project and the Linux Foundation — evaluating whether this repository's
provenance is clear enough to accept a contribution from it.
[`PROVENANCE.md`](../PROVENANCE.md) is the *certification*; this is the
*evidence*. Read that first. Nothing here modifies it.

Every figure below is produced by `scripts/provenance_manifest.sh`, which
classifies commits using the same rules as
[`.github/workflows/dco.yml`](../.github/workflows/dco.yml) — the gate that
decides whether a pull request is accepted today.

---

## 0. The measurement caveat, first, because it invalidated two prior attempts

**Every count in this document requires a complete clone.** A shallow clone
silently truncates the *oldest* commits. In this repository those are precisely
the non-compliant ones — the sign-off policy begins near the tip — so a shallow
measurement leaves the "passes" count untouched while understating every
failure category. It does not look broken. It looks like good news.

This is not hypothetical. It has now produced wrong numbers twice:

| Where | Reported | Actual | Cause |
|---|---|---|---|
| `PROVENANCE.md` §2.1 (2026-08-10) | 282 non-merge commits, 43% passing | 641 non-merge, 19% passing | shallow clone hiding 430 commits |
| Session brief (2026-08-10) | 319 commits, 139 AI-authored, 126 passing | 749 commits, 478 AI-authored, 126 passing | shallow clone, different boundary |

The `126 passing` figure is identical in the true measurement and in one of the
wrong ones. That is the whole problem in a single number: the part that gets
truncated is the part that fails.

§2.1 attributed its discrepancy to "squash-merged PR branches still present
locally". That was the wrong diagnosis, and the arithmetic disproves it. §2.1
reported reaching 178 commits from `b416c1a` and 311 from `af7a1f8`. On a
complete clone those refs reach 608 and 741:

```
608 − 178 = 430
741 − 311 = 430
```

An identical shortfall measured from two different refs is one truncation
boundary, not two ref sets. Differing local branches would not produce equal
differences.

`scripts/provenance_manifest.sh` refuses to run on a shallow clone rather than
print a number from one. To reproduce anything here:

```sh
git fetch --unshallow --tags origin
scripts/provenance_manifest.sh
```

---

## 1. What the history contains

At `25c2ee54`, **3173 commits**, spanning **2026-03-15 to 2026-12-06**.

| | Commits |
|---|---:|
| Total reachable | 3173 |
| Merge commits (`dco.yml` does not examine these) | 192 |
| **Non-merge commits — the population `dco.yml` grades** | **2981** |

Git author field, all 3173 commits:

| Author | Commits |
|---|---:|
| `Tom F. <tomf@tomtomtech.net>` | 2432 |
| `Claude <noreply@anthropic.com>` | 479 |
| `Tom F <tomtom215@users.noreply.github.com>` | 193 |
| `github-actions[bot] <41898282+…>` | 63 |
| `dependabot[bot] <49699333+…>` | 6 |

The two `Tom F` identities are the same person: a GitHub no-reply address used
for web-UI edits and merges, and a real address used for local commits. 177 of
the 193 no-reply commits are merge commits created by GitHub's merge button.

## 2. Verdict under the project's own DCO gate

Applying `dco.yml`'s rules to all 2981 non-merge commits:

| Outcome | Commits | Share |
|---|---:|---:|
| **Would pass** — human author, matching `Signed-off-by` | **2419** | 81.1% |
| Fail — author `noreply@anthropic.com` | 477 | 16.0% |
| Fail — author `github-actions[bot]` | 69 | 2.3% |
| Fail — human author, no matching `Signed-off-by` | 16 | 0.5% |

The bot row counts every `[bot]` author, as `dco.yml`'s rule does: 63
`github-actions[bot]` commits and 6 from `dependabot[bot]`.

The passing count has grown more than nineteenfold since the 2026-08-11
measurement — 126 to 2419. The compliant commits became the **majority** of the
graded population at 0.13.0 (51.5%) and are 81.1% now.
The AI-authored count has not moved at all, which is the shape a closed pattern
makes: that population is fixed and the compliant one grows past it.

Of the failing counts only the bot's still moves, with every generated-results
push (§2.2). The no-sign-off count is the same 16 commits it has been since
2026-07-24 — though not without incident while 0.11.0 was prepared, which
§2.3 records rather than leaves to be inferred from a figure that came back to
where it started.

Two facts that follow, and are not visible from the table alone:

**None of the 477 AI-authored commits carries any `Signed-off-by` trailer** —
not a mismatched one, not any. Verified directly rather than inferred from the
authorship rule, which short-circuits before the sign-off check.

**The pattern is closed, not ongoing.** The AI-authored *contributions* run
2026-03-15 to **2026-07-24** and stop there. `b416c1a` (2026-07-24, tagged
`v0.7.0`) is where `PROVENANCE.md` §3.2 took effect. Of the **2465 non-merge
commits since** — the population `dco.yml` grades — **zero** are AI-authored:

| Author, `b416c1a..25c2ee5` | Commits |
|---|---:|
| `Tom F. <tomf@tomtomtech.net>` | 2432 |
| `Tom F <tomtom215@users.noreply.github.com>` | 86 |
| `github-actions[bot]` | 40 |
| `dependabot[bot]` | 6 |
| `Claude <noreply@anthropic.com>` — one **merge** commit | 1 |

The single assistant-authored entry, `715b7ee9` (2026-09-19), is a merge commit
created while merging `origin/main` into a working branch. `dco.yml` does not
examine merge commits, so it is outside the graded population, and it asserts
nothing about authorship of contributed work. It is listed rather than filtered
out because a table that silently dropped it would be the kind of flattering
omission this document exists to prevent — the previous measurement could say
"zero" across all commits, and this one cannot.

The forward policy is doing what it claims. Whatever counsel decides about the
history, the practice that produced it has already stopped.

### 2.1 The 16 human-authored commits without a sign-off

Small enough to list in full, so no one has to go looking. All are GitHub
web-UI edits, which offer no sign-off affordance, plus the initial commit.

| Commit | Date | Subject |
|---|---|---|
| `c6b33cb` | 2026-03-15 | Initial commit |
| `d19d2da` | 2026-03-16 | Fix formatting in introduction.md table |
| `064c777` | 2026-03-16 | Fix formatting issue in README.md |
| `b0c8976` | 2026-03-16 | Fix formatting issue in README.md |
| `d53dbfa` | 2026-03-16 | Fix formatting in dogfooding.md |
| `634ebfe` | 2026-03-18 | Fix alignment of output header in dogfooding.md |
| `682c442` | 2026-03-19 | Fix formatting issues in README.md |
| `787e1a4` | 2026-03-19 | Fix formatting in README.md for agent team section |
| `f867a80` | 2026-03-19 | Fix formatting in README for client demos section |
| `5fd1ff1` | 2026-03-19 | Fix formatting in multi-lang team diagram |
| `5e29df8` | 2026-03-19 | Fix formatting in README for protocol components |
| `10db73a` | 2026-03-31 | Add official a2a.proto specification file to docs |
| `e131bad` | 2026-03-31 | Create v1.0.0-specification-complete.md |
| `7ac16a2` | 2026-07-24 | Update README.md |
| `f9ab2c1` | 2026-07-24 | Update README.md |
| `6a936ce` | 2026-07-24 | Update README.md |

Every one is documentation. None is source.

### 2.2 The bot commits are ongoing and will not stop

The 63 `github-actions[bot]` commits run 2026-03-20 to 2026-12-05 and will keep
accruing: the benchmarks workflow commits generated results and pushes to
`main` directly with `GITHUB_TOKEN`, which creates no workflow run, so
`dco.yml` never sees them — even now that it triggers on pushes to `main` as
well as pull requests (2026-09-10). Since that date `benchmarks.yml` grades its
own commit with `scripts/check_dco.sh` before pushing it, under an exemption
for exactly that identity and exactly the two generated pages
(`PROVENANCE.md` §3.2), so a bot commit that reached any other file would be
refused before it landed.

This is not a gap in the gate — a workflow committing its own generated output
makes no assertion about the authorship of contributed work — but it does mean
"every commit on `main` carries a sign-off" is false today and will stay false.
The narrower true statement is: every *contributed* commit does.

### 2.3 Two corrections to 0.11.0's own commits, before publication

Recorded because a provenance document that hides its own near-misses is worth
less than one that does not. Both were caught while 0.11.0 was being prepared,
both are fixed in the history measured above, and neither reached a published
tag.

**Author field.** Two commits were first written with
`Claude <noreply@anthropic.com>` in the git *author* field — the pattern
`PROVENANCE.md` §3.2 discontinued, and the first two such commits since
`b416c1a`. Had they stood, section 2's claim that zero commits since then are
AI-authored would have been false in the same release that re-measures it.
They were re-authored to the maintainer on his instruction.

**Sign-off.** Ten of that release's commits then carried either
`Signed-off-by: Claude <noreply@anthropic.com>` under the author `Tom F.`, or
no sign-off at all. `dco.yml` requires the sign-off email to equal the
author's, so all ten counted as failures and this section's population stood
at 25 rather than 16. A sign-off is a certification by a person and an
assistant is not in a position to make one in the maintainer's name, so the
shortfall was reported rather than resolved unilaterally. The maintainer then
signed off on all ten, and they were rewritten to carry
`Signed-off-by: Tom F. <tomf@tomtomtech.net>` in place of the assistant's.

Both rewrites left every tree and every message body unchanged — verified by
comparing tree SHAs across the rewrite — so nothing moved but authorship
metadata.

What generalises is the mechanism, not the defects. Both were introduced
mid-session by a convention that was being followed correctly at the start —
`855dd95`, the commit these ten build on, carries §3.2's documented shape — and
drifted with nothing checking it. That is the same failure this document's
section 0 describes for its own figures, and the same one that left every
third-party SDK pin behind upstream. `dco.yml` would have caught both at the
pull-request boundary. What caught them earlier was re-measuring this document,
which is what the release-time gate exists to force.

## 3. What a history rewrite would cost

If the receiving project requires literal per-commit `Signed-off-by` trailers
rather than the blanket certification in `PROVENANCE.md` §2, the rewrite is
mechanical. Its cost is not.

**There is no partial rewrite.** The earliest commit failing `dco.yml` is
`c6b33cb`, **the initial commit** (2026-03-15, "Initial commit", no sign-off).
Amending it changes its SHA, and therefore the SHA of all 3172 descendants.

| | |
|---|---|
| Commits whose SHA changes | **3173 — all of them** |
| Release tags that must be re-cut | **21** (`v0.2.0` … `v0.16.0`) |
| Published crates.io releases whose source link breaks | 21 versions × 4 crates |
| SLSA provenance attestations that stop resolving | all, for every published tag |

Every tag is an ancestor of `main`, so every one moves. The first ten are
*lightweight* — they point directly at a commit object, so they carry no tagger,
no date and no signature. `v0.8.0` through `v0.16.0` are annotated tag
objects, which is `release.yml`'s annotated-tag gate (added 2026-08-10)
working: the eleven releases cut since it landed are the first eleven in this
project's history that record who cut them and when. Nine of them are not
signed; `v0.15.0` and `v0.16.0` carry an SSH signature (checked on the tag objects). Since
2026-10-08 `release.yml` also refuses a tag not signed by a key committed
under `.github/release-signers/`, and the maintainer's key is there as of
0.15.0, so 0.15.0 was the first release that had to be signed.

| Tag | Object | Commit | Date |
|---|---|---|---|
| `v0.2.0` | commit | `28bface` | 2026-03-16 |
| `v0.3.0` | commit | `c690e44` | 2026-03-20 |
| `v0.3.1` | commit | `ba921b9` | 2026-03-21 |
| `v0.3.2` | commit | `faa2976` | 2026-03-30 |
| `v0.3.3` | commit | `f16ac7f` | 2026-03-31 |
| `v0.4.0` | commit | `0e2a216` | 2026-03-31 |
| `v0.4.1` | commit | `82bc4ae` | 2026-03-31 |
| `v0.5.0` | commit | `fae120d` | 2026-04-02 |
| `v0.6.0` | commit | `319c79f` | 2026-06-10 |
| `v0.7.0` | commit | `b416c1a` | 2026-07-24 |
| `v0.8.0` | **tag** | `031fa56` | 2026-08-14 |
| `v0.9.0` | **tag** | `5012e90` | 2026-08-17 |
| `v0.10.0` | **tag** | `be6a275` | 2026-08-27 |
| `v0.11.0` | **tag** | `b6f3afb` | 2026-08-30 |
| `v0.12.0` | **tag** | `4591124` | 2026-09-10 |
| `v0.12.1` | **tag** | `e057c8e` | 2026-09-17 |
| `v0.13.0` | **tag** | `391f0df` | 2026-09-20 |
| `v0.14.0` | **tag** | `10f3435` | 2026-09-26 |
| `v0.14.1` | **tag** | `2be81e7` | 2026-09-30 |
| `v0.15.0` | **tag** | `e4fc3bc` | 2026-10-25 |
| `v0.16.0` | **tag** | `334fa45` | 2026-11-19 |

The trade being offered is therefore explicit: **verifiable supply-chain
metadata is destroyed to gain a formality that `PROVENANCE.md` §2 already
supplies in substance.** That is the maintainer's stated reason for not having
done it unprompted, and he has pre-agreed to do it on request.

## 4. What this document does not settle

Deliberately out of scope, so that nobody reads a clean manifest as a clean
bill of health:

* **Whether the blanket certification is sufficient.** That is a legal
  judgement for the receiving project's counsel. This document supplies the
  facts it would need; it does not argue the conclusion.
* **Whether Anthropic's Commercial Terms assign output rights as
  `PROVENANCE.md` §1 relies on.** A recipient who needs that verified should
  read the version of the terms in force rather than this repository's summary
  of them.
* **Bus factor.** One maintainer, and no independent escalation path for a
  conduct report concerning him — see `GOVERNANCE.md` and
  `CODE_OF_CONDUCT.md`. Unrelated to provenance, and not fixed by any document.

## 5. Reproducing every figure here

```sh
git fetch --unshallow --tags origin      # required; the script refuses otherwise
scripts/provenance_manifest.sh           # every aggregate in sections 1-3
scripts/provenance_manifest.sh --csv     # one row per non-merge commit
scripts/provenance_manifest.sh --self-test
```

`--self-test` asserts that the script's classification rules still match
`dco.yml`'s, so this document cannot quietly start describing a different gate
than the one CI runs. Both guards were verified by deliberate injection on
2026-08-11: run inside a `--depth 20` clone the script exits 2 rather than
reporting the 83.3% pass rate it would otherwise have printed, and with
`dco.yml`'s `NON_HUMAN` regex altered by one character `--self-test` exits 1
naming the drift.
