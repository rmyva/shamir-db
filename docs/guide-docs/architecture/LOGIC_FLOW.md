# Logic Flow

> **Partly outdated** (storage file names and some components). The
> [guide](../guide/README.md) and [Known Limitations](../KNOWN_LIMITATIONS.md)
> are authoritative.

A view from above of how a single request travels through ShamirDB —
which crate owns which slice of work, where the boundaries are, and
which background streams run alongside the main current.

For storage-engine internals, types, and indexes see
[ARCHITECTURE.md](./ARCHITECTURE.md). For the wire-level contract
between client and server see
[../client-server-protocol-spec/](../client-server-protocol-spec/).

---

## The forward path

**A drop arrives from outside** — bytes on a socket, still meaningless.
`shamir-transport-tcp` or `shamir-transport-ws` catch them in the TLS
cup; from there a TLS exporter is pulled — the thin channel-binding
thread that later layers will tug on for verification. This is the
first membrane.

**Through the membrane — `shamir-connect`.** Here is the handshake:
`auth_init → challenge → client_proof → auth_ok → activation`. SCRAM-Argon2id
kneads the password down to a `stored_key`; Ed25519 signs the server's
own identity. The output is a `Session`. Sessions live in the
`SessionStore`, each with permissions and expiry; a session family
holds the client's holder key and lets it reconnect. Authentication and storage are not
yet "the database" — they are the contract of the connection.

**`shamir-server` is the dispatcher.** It bridges *connection* and
*database*. `dispatch_request_view` first checks §7.5 — has the
session been revoked (`tickets_invalid_before_ns`)? If alive, it
unwraps the signed request envelope → `DbRequest`. The single coarse permission
check happens here: `is_admin? → require superuser`. After that it
hands the batch to `ShamirDb::execute`.

**`shamir-db` is the facade.** It does not run queries itself; it
wires the pieces together: `DbTableResolver` (db/repo/table → concrete
`TableManager`), `ShamirAdminExecutor` (DDL and auth-ops via
`SystemStore`), and lets the batch executor pick up from there.

**`shamir-engine` is where queries come alive.** `BatchRequest` is
parsed by the planner: queries with `{"$query": "@alias[].field"}`
references are ordered by their dependency graph into stages, which
execute sequentially. Each operation dives deeper:

- *Read* → `ReadQuery + FilterContext` → `TableManager.read` →
  `IndexManager` picks a plan → collects `InternerKey`-encoded
  `InnerValue`s → resolves them back to strings via the interner →
  yields `Vec<Value>`.
- *Write* (Insert / Set / Update / Delete) → checks unique indexes
  *before* the write → writes through the `Store` → updates indexes
  *after* → returns the affected count.
- *Admin* (CreateDb / Repo / Table / Index) → `SystemStore` (itself
  a `DbInstance` backed by its own Fjall keyspace) + `RepoManager` brings
  up a new backend.
- *Auth* (CreateUser / Role) → set/delete on the system `users` /
  `roles` tables.

**`shamir-storage` is the solid floor.** The `Store` trait moves
buckets of bytes: `insert / get / set / remove / iter_stream`.
Underneath it are Fjall (durable) and InMemory, plus Cached and
MemBuffer wrappers. There are no types, no queries here — only key/value.

**`shamir-types` is the foundation.** The Value model, MessagePack
codecs (plus a legacy text-encoding codec), `RecordId` (a 16-byte timestamped ULID), and the
`Interner` (`String → u64` for memory economy). Nothing above it
violates its abstractions, and it knows nothing of storage or
sessions.

**The ebb.** `BatchResponse` (records + stats + plan + transaction
info) → `DbResponse::Batch` → msgpack → `ResponseEnvelope` → frame
→ TLS → back to the client.

---

## Background streams

Running alongside the main current:

- **Scheduler** ticks: GC of stale sessions and session families,
  eviction of expired lockout entries.
- **AuditAppender** accumulates events and flushes an HMAC-chained
  block into `audit.log` at most every 5 seconds.
- **Argon2Semaphore** (capacity = configured `argon2_concurrent_max`) caps
  server-side Argon2id derivations triggered by privileged user-creation.
  SCRAM proof verification never runs Argon2id, so ordinary logins never
  queue on the gate. Gated user creation runs **after** authentication
  (an authenticated superuser session calls `create_scram_user`) — it is
  not part of the login path. The gate admits at most `2 × capacity`
  derivations (running or waiting); further requests are refused at once.
  Bootstrap superuser creation and bootstrap-token rotation (including
  the first login with a bootstrap token) retain the existing **ungated**
  behavior — that first token login is the one login-path flow that can
  run a KDF, and it does not touch the gate or its metrics.
- **RateLimit / Backoff / Lockout** — three layers of brute-force
  defence: per-subnet sliding window, per-`(subnet, user_hash)`
  exponential backoff, durable one-hour lockout after 50 failures without a five-minute pause.

---

## The shape

The project is a cone. The narrow neck on top is the wire (TLS,
frame, envelope). Going down it widens: handshake → session →
dispatch → batch → plans → many operations → many tables → many
backends. At the bottom is a `DashMap` or a Fjall keyspace — a concrete
place where the bytes physically sit.

Each crate is a horizontal slice of the cone. Lower layers do not
know about higher ones; higher layers reach into lower ones only
through narrow traits (`Store`, `RequestHandler`, `RepoFactory`).
That is why feature flags work: a storage backend can be turned off
without anything above it breaking.

What is striking: **no layer does another layer's work.**
`shamir-connect` does not touch the database (it keeps only a
`UserDirectory` trait; the implementation lives in `shamir-server`).
`shamir-server` does not parse SQL (the batch is a structured MessagePack
object, dispatched by `shamir-engine`). `shamir-engine` does not know what a
session is — it receives `SessionPermissions` from outside. The
boundaries stay clean.

---

## Notes on a few design choices

- `SystemStore` uses the same query operations (`SetOp`, `DeleteOp`,
  `ReadQuery`) as user databases — a deliberate recursion of the
  abstraction. The system store is itself a `DbInstance` with a single
  repo `system` and five tables (`databases`, `repositories`,
  `settings`, `users`, `roles`). The bootstrap chicken-and-egg is
  resolved in `ShamirDb::init()`, which opens the system store
  directly before the regular API is available. The reuse keeps the
  read/write path single — the alternative would be a parallel
  specialized binary path for system metadata.
- *Reconnect* continues a live session without a password: the client proves
  its holder key, and every reconnect retires the previous generation. See
  `docs/guide-docs/client-server-protocol-spec/SESSION_RESUMPTION.md`.
- *Transactions* — `BatchRequest.transactional: bool` exists on the
  wire but the executor currently ignores it. The plan to wire it
  through (MVCC via the storage backends that support it; one-repo
  rule; serial execution inside a tx) is in
  `docs/dev-artifacts/roadmap/TRANSACTIONS.md`.
- *Embeddings & vector search* — not implemented yet; the design
  decision is "DB stores + indexes vectors, embedders plug in via
  the OpenAI-compatible HTTP standard." Pure-storage path always
  available (client computes vector); optional auto-embed-on-change
  through configured embedders for convenience. Full design in
  `docs/dev-artifacts/roadmap/EMBEDDINGS_AND_VECTORS.md`.
- *Full-text search* — not implemented yet; the design adds a new
  `IndexKind::FullText` alongside Regular/Unique/Vector, with own
  tokenizer (Unicode by default for Cyrillic-friendly handling),
  per-token posting lists, and BM25 scoring. Phase 0 is boolean
  match; Phase 1 adds relevance ranking. Full design in
  `docs/dev-artifacts/roadmap/FULL_TEXT_SEARCH.md`.
- *Constant-factor performance* (orthogonal to the above feature
  work) — A/B/C/D landed asymptotic wins on hot write paths
  (800-1100×). The next class of gains is structural: removing
  async ceremony where work is sync, allocation pressure, repeated
  reverse-interner lookups, monolithic index-blob deserialisation,
  vtable jumps in inner loops, persist amplification recurrences.
  ~3 weeks of cleanup for cumulative 3-10× across the whole profile;
  catalogue + sprint plan in `docs/dev-artifacts/roadmap/PERF_OPPORTUNITIES.md`.
- All three layers — DTOs (`shamir-query-types`), pure planning, and
  runtime execution — are now properly separated. The batch planner
  and `$query` reference parser live in `shamir-query-types::batch`
  next to the DTOs; only the executor (which actually drives a
  `TableManager`) stays in `shamir-engine::query::batch::executor`.

---

## Silence in the code

Well-named code carries almost no comments. Where a comment exists,
it points at an invariant that is not visible from the surface — a
library quirk worked around, a constraint enforced elsewhere, a race
that *would* happen if you reordered two lines. Big docstrings are
rare. The structure is meant to be read directly, layer by layer.
