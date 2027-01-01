# ShamirDB documentation

Two top-level categories:

- **[`guide-docs/`](guide-docs/)** — user- and operator-facing documentation:
  guides, architecture, wire protocol, security model. Kept current and
  meant to be read by anyone using the project.
- **[`dev-artifacts/`](dev-artifacts/)** — internal development artefacts:
  audits, checkpoints, design records, perf research, prompts, roadmap.
  Historical/in-progress by nature; status is authoritative only when a
  document explicitly says a feature is implemented and the code and tests
  agree.

## Start here

- [Quick Start](guide-docs/guide/00-quickstart.md) — run the server and make the first request.
- [Guided documentation](guide-docs/guide/README.md) — progressive tour from basic queries to operations and interconnection.
- [Rust client](guide-docs/guide/rust-client.md), [Node client](guide-docs/guide/node-client.md) and the [client matrix](guide-docs/guide/client-matrix.md).
- [Agents without a connection](guide-docs/guide/mcp-jack.md) — the experimental mcp-jack listener, step by step.
- [OQL reference](guide-docs/reference/OQL.md) — reading and writing data: every filter, expression, batch and transaction form.
- [DDL reference](guide-docs/reference/DDL.md) — databases, tables, indexes, schema rules, functions and rights.
- [Error codes](guide-docs/reference/ERRORS.md) — the codes the server answers with.
- [Known limitations](guide-docs/KNOWN_LIMITATIONS.md) — what the project does not do yet.
- [Protocol specification](guide-docs/client-server-protocol-spec/README.md) — authentication, sessions, subscriptions, and transports.
- [Security and data protection](guide-docs/security/data-protection.md) — current guarantees and limitations.
- [Compatibility policy](guide-docs/COMPATIBILITY_POLICY.md) — protocol, storage-format and proposed release policy, separated from observed facts.
- [Hard limits reference](guide-docs/LIMITS_REFERENCE.md) — implementation caps, enforcement points and observed refusals.
- [First-release boundaries](guide-docs/guide/first-release-boundaries.md) — operational scope of the first release.
- [Operator facts](guide-docs/guide/operator-facts.md) — default row scan order and verified/unverified Linux baseline facts.
- [Roadmap](dev-artifacts/roadmap/ROADMAP.md) — planned work and known gaps.

## By topic

- `guide-docs/guide/` — progressive user and operator guide.
- `guide-docs/reference/` — OQL, DDL and error-code references.
- `guide-docs/architecture/` — the seed format (`SEED_FORMAT.md`).
- `guide-docs/client-server-protocol-spec/` — wire protocol specification.
- `guide-docs/security/` — security model and data-protection guarantees.
- `guide-docs/COMPATIBILITY_POLICY.md` and `guide-docs/LIMITS_REFERENCE.md` — compatibility facts/proposals and hard limits.
- `guide-docs/guide/first-release-boundaries.md` and `operator-facts.md` — first-release and operator references.
- `guide-docs/CI_PERF_GATE_RUNBOOK.md`, `follower-journal-durability.md` and `runtime-orphan-repair.md` — CI performance gate, replica journal and orphan repair notes.
- `native-code.md` — where the project uses native code.
- `checkpoints/` — session snapshots of the development work.
- `dev-artifacts/design/` — design decisions and implementation plans.
- `dev-artifacts/ops/` — operating, capacity, and performance guidance.
- `dev-artifacts/audits/` — security, performance, and architecture reviews.
- `dev-artifacts/benchmarks/` and `dev-artifacts/perf/` — benchmark methodology and measured results.
- `dev-artifacts/checkpoints/` — historical development notes; these are not release notes.
- `dev-artifacts/prompts/` — briefs used to delegate work to sub-agents (prompt-first discipline).
- `dev-artifacts/packaging/` — how the project presents itself: positioning, website plan, quick start draft.
- `dev-artifacts/research/` — investigation notes that informed design decisions.
- `dev-artifacts/reports/` — reports on finished work.
- `dev-artifacts/dev/` — developer notes.
- `dev-artifacts/roadmap/` — planned work and known gaps.
- `dev-artifacts/release-1/` — plan of the first release: versioning and migrations, backup, export, observability.
- `dev-artifacts/pre-transactional/` — notes from before the transactional engine existed.
- `dev-artifacts/AUDIT_REPORT.md`, `dev-artifacts/BACKLOG.md`, `dev-artifacts/PROJECT_STATE.md` — top-level tracking documents.

Some documents describe proposed or incomplete work. Their status is authoritative only when the document explicitly says that the feature is implemented and the code and tests agree.
