# Compliance Overview

a2a-rust is a library. Most of what the EU AI Act, the GDPR and the Cyber
Resilience Act ask for falls on whoever builds and runs a system or a product
with it, not on the SDK. This section says, regime by regime, what the SDK
carries toward each obligation, what it leaves to you, and where it falls
short.

> **Not legal advice, and not a claim of compliance.** Nothing in this section
> says that the SDK, or anything built with it, complies with any law. It says
> what the SDK provides, with the test or CI step that proves each part, and
> what is left for you. Whether your system is in scope, and what you must do,
> is for you and your counsel.

## Where the SDK sits

- **EU AI Act.** The SDK is not an AI system and not a provider of one
  (Regulation (EU) 2024/1689, Articles 3(1) and 3(3)): it carries messages
  between agents and infers nothing. Whether the system *you* build is
  high-risk is yours to decide. See [EU AI Act](./ai-act-classification.md).
- **GDPR.** The SDK is neither a controller nor a processor. It is software
  that one of them runs. See [GDPR](./gdpr.md).
- **Cyber Resilience Act.** The SDK is a component a manufacturer builds into a
  product. The maintainer's position, in `SECURITY.md`, is that the crates are
  free software published by an individual and not monetised, which Recital 18
  treats as not made available in the course of a commercial activity, and
  that an open-source software steward is a legal person, which an individual
  is not. The project publishes the evidence a manufacturer would want from a
  supplier anyway. If that position changes, so does the page. See
  [Cyber Resilience Act](./cyber-resilience-act.md).

## Which page answers which question

| You need to… | Read |
|---|---|
| Decide whether your agent is a high-risk AI system | [EU AI Act](./ai-act-classification.md) |
| Keep tamper-evident logs of what agents did (AI Act Articles 12, 19, 26(6); GDPR Article 5(2)) | [Audit Trail](./audit.md) |
| Put a person between an agent and an action, or stop an agent (AI Act Article 14; GDPR Article 22) | [Human Oversight](./oversight.md) |
| Mark AI-generated content and sign what an agent sends (AI Act Article 50(2)) | [Provenance and Signatures](./provenance.md) |
| Store, protect, retain and erase personal data | [GDPR](./gdpr.md) |
| Show supply-chain and vulnerability-handling evidence for a product that embeds the SDK | [Cyber Resilience Act](./cyber-resilience-act.md) |
| Keep one tenant's data from another's | [Multi-Tenancy](../deployment/multi-tenancy.md) |
| See what is protected at rest, and the known gaps | [Security](../deployment/security.md) |

## Regulatory regimes covered

This section covers three EU regulatory regimes directly applicable to agent deployments and embedded SDK components, summarizing what the SDK provides, what requires opt-in configuration, and what remains the operator's responsibility:

| Regime | Reference | Focus in this guide |
|---|---|---|
| **EU AI Act** | Regulation (EU) 2024/1689 (as amended by 2026/1744) | [EU AI Act](./ai-act-classification.md), [Audit Trail](./audit.md), [Human Oversight](./oversight.md), [Provenance and Signatures](./provenance.md) |
| **Cyber Resilience Act** | Regulation (EU) 2024/2847 | [Cyber Resilience Act](./cyber-resilience-act.md) |
| **GDPR** | Regulation (EU) 2016/679 | [GDPR](./gdpr.md) |

For each obligation, the regime chapters classify what the SDK provides:

- **Supported.** The SDK implements its technical share, verified by workspace tests or CI checks.
- **Documented.** Covered by published repository policies (`SECURITY.md`, `STABILITY.md`, release artifacts).
- **Partial.** The SDK carries part of the technical control; the chapter explains what remains to configure or implement.
- **Yours.** An organizational or legal obligation (for example, privacy notices, lawful basis, or risk assessments) that only the deployer or product manufacturer can fulfill.

## Several protections are off until you switch them on

This is the point that most often separates what the SDK can do from what a
deployment does. These are the measures the map's rows name as off by default:

| Protection | How you turn it on | Why it matters |
|---|---|---|
| Audit trail | `RequestHandlerBuilder::with_audit` (the `audit` feature) | Without it nothing records who called what |
| Pseudonymised audit records | `AuditLog::with_privacy` (`audit` and `encryption`) | By default audit records name each caller in the clear |
| Encryption of stored tasks | `EncryptedTaskStore` (the `encryption` feature) | The SQL stores hold task content in the clear until you wrap them |
| Retention | Call `purge_expired` and `AuditLog::purge` | The SQLite and PostgreSQL task stores and the audit store keep everything until you purge |
| TLS on the server | `Server::with_tls` / `Server::with_tls_pem` or `WebSocketDispatcher::with_tls` (`tls-rustls`, on by default in both `a2a-protocol-sdk` and `a2a-protocol-server`), `GrpcDispatcher::with_tls` (opt-in `grpc-tls`), or terminate TLS in front of the server | The server's own listeners serve plaintext until you configure TLS |
| Rate limiting and the failed-credential throttle | Install their interceptors | Neither applies until installed |
| `https`-only webhooks | `HttpPushSender::new().https_only()`, or `HttpPushSender::with_tls_config(...)` (which defaults `https_only = true`; opt out via `.allow_http()`) | `HttpPushSender::new()` accepts `http://` webhooks until you require HTTPS |
| Authentication | An authenticating interceptor, and a card that declares its security requirement | An agent whose card declares no requirement serves every caller |

What *is* on by default: message content stays out of spans (the executor span
carries none unless you opt in), audit records hold content only as digests,
the in-memory task store evicts terminal tasks after an hour, a store that
cannot keep tenants apart refuses a tenant instead of sharing, file URLs
pointing into private or loopback networks are refused at ingress
(`refuse_private_file_urls` defaults to `true`), clients refuse to send
credentials over non-loopback plaintext `http://` or `ws://` unless opted in
via `ClientBuilder::allow_plaintext_credentials()`, and `ProxyConnector` fails
closed on unsupported proxy schemes (`https://`, `socks5://`, …) unless
`allow_direct_on_unsupported_proxy()` is explicitly set.

> **Enforce opt-ins at startup with deployment profiles.** Instead of tracking
> these controls by checklist, pass `Profile::Auditable` (in
> [Audit Trail](./audit.md#or-as-one-profile)) or
> `Profile::RegulatedData` (in [GDPR](./gdpr.md#enforcing-regulated-data-controls-at-build-time))
> to `RequestHandlerBuilder::with_profile`. `build()` refuses to start until
> every required control is configured and every out-of-process dependency is
> declared via `declare_external_control`, and `RequestHandler::profile_report()`
> prints what was checked alongside what the deployment declared.

## Where to start

1. Decide your position under the AI Act with
   [EU AI Act](./ai-act-classification.md).
2. If you hold personal data, read [GDPR](./gdpr.md), then switch on what the
   table above says you need.
3. If you sell a product that embeds the SDK, read
   [Cyber Resilience Act](./cyber-resilience-act.md).
4. Review [Security](../deployment/security.md) and
   [`SECURITY.md`](https://github.com/tomtom215/a2a-rust/blob/main/SECURITY.md)
   for technical guarantees, known gaps, and vulnerability reporting.
