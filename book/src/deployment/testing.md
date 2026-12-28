# Testing Your Agent

a2a-rust lets you test an agent at several levels: grade the executor
against the protocol's invariants with no server at all, unit-test it
against a real event queue, test it end to end over HTTP, and fuzz the
parsers that read peer input. Each page below does one of those.

| You want to | Read |
|---|---|
| Check your executor handles cancellation, parking and terminal states as the protocol requires, with no server | [Grading an executor](./testing/conformance.md) |
| Grade a halt store you wrote | [Kill-switch conformance](./testing/conformance.md#kill-switch-conformance) |
| Unit-test an executor, or test it end to end over HTTP, on both transports and streaming | [Unit and integration tests](./testing/unit-and-integration.md) |
| Test client retries, timeouts, and stream recovery against fault-injecting loopback peers (`ScriptedPeer`, feature `testing`) | [Client resilience with ScriptedPeer](./testing/unit-and-integration.md#testing-client-resilience-with-scriptedpeer) |
| Check the JSON on the wire, or fuzz the parsers | [Wire format and fuzz tests](./testing/wire-and-fuzz.md) |
| Measure what the SDK itself costs | [Benchmark results](../reference/benchmarks.md#reproducing-locally) |
| Check official A2A protocol conformance | [Conformance Testing](../reference/conformance-testing.md) |

## Why no single test type is enough

A key lesson from a2a-rust is that **no single testing technique — not even all
of them together minus one — is sufficient.** Each layer catches a different
class of bug, and the gaps between layers are where production incidents hide:

| Test type | What it proves | What it cannot prove |
|---|---|---|
| **Unit tests** | Individual functions return correct values | That calling code uses those values correctly |
| **Integration tests** | Components work together pairwise | Multi-hop and emergent system behavior |
| **Property tests** | Invariants hold for all generated inputs | That real-world inputs exercise those invariants |
| **Fuzz tests** | Parser doesn't crash on malformed input | Semantic correctness of valid input handling |
| **End-to-end integration** | The full stack works under realistic conditions | That your *assertions* actually detect regressions |
| **Mutation tests** | Your assertions detect real code changes | Protocol-level emergent behavior |

Mutation testing complements unit, integration, property, and fuzz suites by
verifying that your assertions fail when behavior changes — answering "would the
tests catch it if the code broke?" rather than only "does the code pass?" Run
`cargo mutants` locally against your own agent executor crate to audit assertion
strength on critical state transitions and authorization checks.

## Next steps

- **[Production Hardening](./production.md)** — Preparing for deployment
- **[Pitfalls & Lessons Learned](../reference/pitfalls.md)** — Common testing mistakes
