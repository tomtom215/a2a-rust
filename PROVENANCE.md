<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# Provenance and Developer Certificate of Origin

This document records how the code in this repository is produced, who is
responsible for it, and under what certification it is offered.

## 1. AI-Assisted Development Disclosure

This project is developed with extensive use of AI coding assistants under the
direction of the human maintainer.

In every case:

- The work is initiated, scoped, and directed by the human maintainer.
- Changes are reviewed, tested against automated conformance and verification
  suites, and accepted by the maintainer before merging.
- No third-party contribution is accepted except under Apache-2.0 and the
  Developer Certificate of Origin ([`DCO`](DCO)).

Early repository history (prior to commit `b416c1a43212775afa68fb5d4824043311ca7de5`)
contains commits whose git author metadata names an AI tool identity. That
commit-authoring pattern was permanently discontinued when DCO enforcement was
adopted (§3). Quality claims rest on independently runnable tests, fuzzers,
formal checks, and official A2A conformance suites — not on how source code was
typed.

### Third-Party Material Incorporated

Files originating outside this project are listed in [`NOTICE`](NOTICE), each
remaining under its original open-source license (`Apache-2.0`, `MIT`, or
`OFL-1.1`). All compiled Rust crate dependencies are restricted at build time
to the SPDX allowlist enforced by `cargo deny` (`deny.toml`).

## 2. Retroactive Developer Certificate of Origin Certification

The Developer Certificate of Origin 1.1 (reproduced verbatim in [`DCO`](DCO))
was adopted after initial development began. Rather than rewriting git history
— which would invalidate historical release tags and published SLSA provenance
attestations — the maintainer issued the following one-time blanket
certification covering all prior commits:

> ### Certification
>
> I, **Tom F. \<tomf@tomtomtech.net\>** (GitHub [@tomtom215](https://github.com/tomtom215)),
> the sole maintainer and sole copyright holder of the a2a-rust project, hereby
> certify that:
>
> 1. I have read the Developer Certificate of Origin, Version 1.1, as
>    reproduced in the [`DCO`](DCO) file in this repository.
>
> 2. I make the certification set out in that document — clauses (a) through
>    (d) — **with respect to every commit in this repository reachable from
>    commit `b416c1a43212775afa68fb5d4824043311ca7de5`**, inclusive, whether or
>    not that commit carries a `Signed-off-by:` trailer, and whatever identity
>    appears in its git author field.
>
> 3. This certification is made in the same terms, and with the same effect, as
>    if a `Signed-off-by: Tom F. <tomf@tomtomtech.net>` trailer appeared on each
>    of those commits individually.
>
> 4. Specifically, and for the avoidance of doubt: the commits whose git author
>    field reads `Claude <noreply@anthropic.com>` were made at my direction,
>    under my review, and on my behalf. I claim them as my contributions under
>    clause (a) of the DCO, and I certify that I have the right to submit them
>    under the Apache-2.0 licence indicated in the files.
>
> 5. I understand and agree that this project and these contributions are
>    public, and that a record of them — including the personal information in
>    this certification — is maintained indefinitely and may be redistributed
>    consistent with this project and the Apache-2.0 licence.
>
> Signed-off-by: Tom F. \<tomf@tomtomtech.net\>

## 3. Forward Policy

- **Per-commit DCO sign-off:** Every contributed non-merge commit must carry a
  `Signed-off-by:` trailer matching a real human git author (`git commit -s`).
- **Human authorship:** Commits authored by non-human AI assistant identities
  are rejected. Contributors disclose AI assistance in pull request
  descriptions rather than tool author fields.
- **Automated enforcement:** [`.github/workflows/ci.yml`](.github/workflows/ci.yml)
  enforces these rules via `scripts/check_dco.sh` on pull requests and pushes
  to `main` (with a narrow exemption strictly for Dependabot dependency-bump
  commits authored by `49699333+dependabot[bot]@users.noreply.github.com`).

## 4. Contact

Questions regarding provenance, licensing, or DCO certification may be directed
to Tom F. \<tomf@tomtomtech.net\> ([@tomtom215](https://github.com/tomtom215)).
