# FK1-D — Repo dictionary delivery at authorization (task #2333)

**Oracle:** [field-id-wire.md](field-id-wire.md) §B governs dump/refresh/touch,
scope tables (§B.6) and reconnect semantics (§B.7). This document does not
re-open those contracts; it decides *how and when a client obtains its
dictionaries*, per the owner decision of 17.12 (binding):

> The dictionary is sent at EVERY authorization. The client is obliged to
> request a new dictionary if it has new words. The language dictionary
> (the wire member ids) is static code. Each repository has its own
> dictionary; to work with a repository the client gets that repo's
> dictionary. Backward compatibility may be broken freely.

**Evidence tags:** OBSERVED = inspected in this worktree
(numeric-fkd2-2210, base `numeric-fk-int-2210`); PROPOSED = this design.

## 0. Current state (OBSERVED)

- `ScopeTable { repo: String, incarnation: Vec<u8> }` —
  `crates/query/shamir-query-types/src/read/core/field_path.rs:554–557`;
  wire codec enforces exactly 16-byte incarnations
  (`crates/query/shamir-query-types/src/wire/db_message.rs:324,406,497–531`).
- `BatchRequest.scopes` (member 13) is mandatory per batch/cursor root;
  members 11 (`interner_epochs`) and 12 (`result_encoding`) are tombstones
  (`crates/query/shamir-query-types/src/ops/batch/req/batch_request.rs:32,122–142`).
- The server refuses a batch whose target repo is absent from the scope
  table: `unknown_repo_scope` / "repo scope is not present in the request
  scope table" (`crates/engine/shamir-engine/src/query/batch/runner/query_runner/arms_write.rs:73–74,291–292,501`).
- Control ops already exist as BatchOps: `InternerDump` / `InternerTouch`
  (`crates/query/shamir-query-types/src/ops/batch/ops/batch_op.rs:145–146`,
  DTOs in `crates/query/shamir-query-types/src/admin/types/ddl/interner_ops.rs`).
  §B.1–§B.5 restates them as control-only ops 60/61 with reply record 21
  (`{0:60|61, 1:Inc, 2:W|observed_high, 3:[[F,name]…]|[F…]}`) — none of
  that reply record exists in the wire registry yet (PROPOSED below).
- The public client API has no way to learn an incarnation:
  `crates/client/shamir-client` exposes only the local `FieldMap`
  (`crates/client/shamir-client/src/interner_cache/cache.rs:14`); client-driven
  tests send placeholder/empty scopes (`TODO(F…)` notes in
  `crates/server/shamir-server/tests/e2e/**`, `crates/devtools/shamir-e2e/**`).
- In-process fixtures use
  `ShamirDb get_db().get_repo().write_domain().admit()` +
  `dictionary_incarnation_admitted`
  (`crates/engine/shamir-db/tests/rename_repo_e2e/scope_util.rs:41–46`).
- Auth/handshake: SCRAM in `crates/net/shamir-connect`; the server's
  accepted-auth view is `AuthOkView`
  (`crates/net/shamir-connect/src/server/auth/handshake.rs:112–149`), already
  carrying optional extension payloads (`challenge_rotation`,
  `rotation_in_progress`). Session establishment / session setup lives in
  `crates/server/shamir-server` (`engine/server/server_launcher/listeners.rs`).

## 1. What is sent at authorization

**PROPOSED.** `AuthOkView` gains one new member
`dictionaries: Vec<RepoDictionarySnapshot>` (PROPOSED DTO):

```text
RepoDictionarySnapshot {
  0: database: String,        // database the repo belongs to
  1: repo: String,            // repo name (one snapshot per repo)
  2: incarnation: BIN16,      // the Inc of the live dictionary
  3: watermark: U,            // W, contiguous prefix of ids, 0 if empty
  4: complete: Bool,          // false → entries omitted, refetch via op 60
  5: entries: [[F, name]…],   // sorted by F ascending; empty when !complete
}
```

Scope of the set: **every repo of every database the authenticated
principal may access at authorization time**, mirroring the owner decision
("each repository has its own dictionary"). If a principal gains access to
a repo mid-session (admin grant), the client learns it only on its next
authorization, or by an explicit op-60 dump of a repo it can already
address — no server push of new dictionaries mid-session (PROPOSED; the
wire has no unsolicited dictionary push and §16/§B keep control pushes
dictionary-free).

Size / limit rules:

- Total snapshot payload is bounded by the existing post-auth response
  frame budget for the transport; each repo's entry list is additionally
  bounded by the dump cap of `shamir-db/src/shamir_db/execute/admin_meta/admin_interner.rs:50–95`
  (OBSERVED today; lane reuses it, no new cap family).
- **Never truncate-and-claim completeness** (§B.2 rule applies verbatim):
  the snapshot size is measured with exact MessagePack header widths
  (fixint/fixstr/fixarray and their wider forms) against the remaining
  reply frame budget, and a repo's dictionary that does not fit is marked
  incomplete (`complete=false, entries=[]`, Inc and W still accurate)
  rather than exceeding the frame cap; the client bootstraps that repo
  with control op 60 exactly as a cold client does. The sizing lives in
  `crates/server/shamir-server/src/engine/db_handler/handlers/dictionary_snapshot.rs`.
- A repo with an empty dictionary is `complete=true, W=0, entries=[]`.
- Names are the registered spellings only; no guest strings, no
  language-dictionary members (§1 of the owner decision: the language
  dictionary is static code, shipped in `wire-dictionary.json` and the
  generated TS/Rust tables — lane 1 of field-id-wire.md §F — and is never
  transmitted).

The snapshot is a **snapshot at authorization instant**: the server reads
it once per auth after SCRAM acceptance, from the live repo instances
(post-admission, so `Inc` equals what `dictionary_incarnation_admitted`
would return in-process). A concurrent mutation during serialization is
fine: the client validates everything against the delivered `Inc` anyway.

## 2. Fetching a fresh dictionary; who mints new names

**Fetch (one repo):** control Execute, single top-level op, numeric label 0,
control DTO reader — exactly §B.1–§B.3:

- `60:{0:repo, 1:since?, 2:Inc?}` → record 21
  `{0:60, 1:Inc, 2:W, 3:[[F,name]…]}`. No `since`/`Inc` = full dump;
  with both = delta refresh. Reply validation (bijection, interval
  coverage up to `W`, widths, atomic merge) is §B.3 as written.
- **New wire member needed:** the control op and record 21
  (`{0:kind, 1:Inc, 2:cursor, 3:payload}`) are not in the registry yet;
  lane adds `21` to the reply-record registry and confirms op tags 60/61
  in the control slot schedule (field-id-wire.md §"Registry actions" says
  record 21 = dictionary receipts; this lane is its producer).

**Minting new names (op 61):** only the server's write admission mints.
A client that lowers a plan and misses a spelling sends
`61:{0:repo, 1:[name…], 2:Inc}` — **once** per distinct-spelling set per
plan — and gets `{21:{0:61, 1:Inc, 2:observed_high, 3:[F…]}}` in exact
request order (§B.4 as written). Registration requires Write on that repo
(§B.5; write-only principals keep the owner default in field-id-wire.md
§"Owner questions"). Failure rules — zero data frames on any denial,
stale Inc, incomplete reply or second miss — are §B.4, not re-decided.

**Registration limits.** A registered field name is at most 256 bytes on
every registration path — admin touch, guest `db_insert` and the interner
itself (`crates/foundation/shamir-types/src/core/interner/quota.rs`,
`Interner::validate_registration_name`). The guest insert path authorizes
`Write` on the repo before it registers any name and enforces the same
per-request caps as the admin touch path — at most 256 names and 60 KiB
of name bytes per request
(`crates/foundation/shamir-types/src/core/interner/quota.rs`,
`crates/engine/shamir-db/src/shamir_db/shamir_db/db/db_gateway/guest_insert.rs`).

The client never guesses, hashes or auto-mints; a failed touch fails the
plan locally (builder `Result` APIs already return typed errors).

## 3. Incarnation changes and staleness detection

Incarnation lifecycle is §B.7 verbatim (rename may retain Inc only for the
same live dictionary; drop/recreate/reset mints a fresh Inc; old fences
fail). Client behavior:

1. Every request carries `scopes:[[repo,Inc]…]` from its cached snapshot.
2. Server refusal `unknown_repo_scope` (fault code 0 invalid_request /
   context `2:R` in WireFault, field-id-wire.md §15) or code 2
   `dictionary_mismatch` ⇒ the cached Inc is stale.
3. On staleness: discard **both directions**, sparse entries, saved plans
   and handles for that Inc (§B.7), issue op 60 fresh dump for the named
   repo, replan, retry **the data request once**. A second refusal fails
   closed — no retry loop, no candidate-repo probing (§16 rule).
4. Reconnect/resume: revalidate cached Inc by a fenced refresh (op 60
   with `since=0` is permitted but the cheap form is a `since=W` delta —
   §B.3 covers it) before reusing any saved plan; a fresh authorization
   replaces the cache wholesale (owner decision: dictionary at EVERY
   authorization supersedes stale caches unconditionally).
5. Subscriptions on a stale Inc are invalidated (field-id-wire.md §16:
   "Invalidate the subscription on dictionary incarnation change").

## 4. Client APIs

### Rust (`crates/client/shamir-client` + builder)

- Reuse the existing `FieldMap` (`interner_cache/cache.rs`) as the
  per-repo storage, keyed `(database, repo, Inc)` in a new registry type
  `DictionaryCache` in the same module (one file = one primary export;
  `InternerCacheRegistry` already exists and gains the Inc dimension).
- `ShamirClient` gains, at auth completion: parse `AuthOkView.dictionaries`,
  populate the cache, and remember `Inc` per repo. Public reads:
  `repo_dictionary(repo) -> Option<(incarnation, &FieldMap)>`.
- Builder integration: the field resolver
  (`crates/query/shamir-query-builder/src/write/field_dictionary.rs`,
  `LocalFieldDictionary`/`FieldResolver`) is fed from the cache;
  `Query::with_scope` and every batch/cursor builder attach
  `scopes:[[repo,Inc]…]` **automatically** from the cached Inc so callers
  just use `QueryBuilder` (owner decision: client obliged to refresh; the
  auto path calls op 60/61 per §2/§3 and never sends placeholders).
  An explicit override stays available for tests.
- On lowering miss: op 61 touch per §2, retry lowering once, then send.

### TS (`crates/client/shamir-client-ts`) and node (`shamir-client-node`)

- Replace the `FieldMap`/`interner-ops.ts` bootstrap paths
  (`core/support/{field-map,interner-ops}.ts`) with the same
  `DictionaryCache` semantics; the auth parser reads the new
  `dictionaries` member of the decoded `auth_ok`.
- TS builders lower through the cache and auto-attach scopes, mirroring
  the Rust builder; touch-on-miss and single-refresh-on-stale behave
  identically (byte-identical requests, verified by lane 5 shared
  vectors).
- Node binding (`crates/client/shamir-client-node`): no new napi surface
  beyond what auth already returns; expose
  `repoDictionary(repo): {incarnation: bigint, entries: Map<string,bigint>}`
  for parity tests and shell display. The JS↔addon buffer stays numeric
  (field-id-wire.md release rule).

## 5. Server side and shamir-connect changes

- `shamir-connect`: extend `AuthOkView`
  (`crates/net/shamir-connect/src/server/auth/handshake.rs:112–149`) with
  `dictionaries`; extend the client-side handshake reader
  (`crates/net/shamir-connect/src/client/handshake.rs`) symmetrically.
  The snapshot type lives in shamir-connect's common messages (it is a
  post-handshake payload, not a DB body); the wire codec follows the
  positional map rules of the existing optional payloads.
- `shamir-server`: session setup, after SCRAM acceptance and before
  emitting `auth_ok`, enumerates the principal's authorized
  (database, repo) pairs, reads each live repo's admitted dictionary
  snapshot (same Read path as
  `shamir-db/src/shamir_db/execute/admin_meta/admin_interner.rs:50–95`),
  applies the frame-budget split of §1 and attaches it. **ACL:** only
  repos the principal is authorized on; enumeration needs repo Read
  (§B.5 / owner default — read access to a dictionary is the same grant
  as reading the repo's data plans need). No dictionary for a repo the
  principal cannot address; no existence leak for the rest.
- Engine: nothing new — `Inc` and admission already exist
  (`write_domain().admit()`, `dictionary_incarnation_admitted`,
  `crates/engine/shamir-db/tests/rename_repo_e2e/scope_util.rs:41–46`).
  Control op 60/61 handling follows field-id-wire.md §B (lane 2 of §F
  owns the dictionary/registration crate work; this lane is a consumer).

## 6. Test migration

- Replace every placeholder/empty scope in
  `crates/server/shamir-server/tests/e2e/**` and
  `crates/devtools/shamir-e2e/**`: real-network tests obtain `Inc` from
  the new public client API (`repo_dictionary`) after auth — no invented
  incarnations. Until this lane lands, sibling tests keep placeholders
  and `TODO(F…)` notes (established program rule).
- In-process tests keep
  `write_domain().admit()` + `dictionary_incarnation_admitted`
  (`rename_repo_e2e/scope_util.rs` pattern) — unchanged.
- New tests (this lane's acceptance): auth snapshot parity (delivered
  entries == op-60 dump of the same Inc); oversize repo ⇒
  `complete=false` + successful op-60 bootstrap; stale-Inc refusal →
  refresh → success on one connection; touch mint idempotence; TS/Rust
  byte parity of the auth snapshot decode.

## 7. Lane plan (exclusive write sets, in order)

| # | Lane | Write set | Depends on |
|---|---|---|---|
| 1 | Wire contract | `shamir-connect` common messages (`AuthOkView`, client handshake reader), `shamir-query-types` control reply record 21 + op 60/61 DTO tightening to numeric form; registry/manifest entries | field-id-wire lane 1 registry freeze |
| 2 | Server snapshot + ACL | `shamir-server` session setup; snapshot reader reusing admin-interner Read path | 1 |
| 3 | Rust client | `shamir-client` (`DictionaryCache`, auth wiring), `shamir-query-builder` auto-scope + touch-on-miss | 1 |
| 4 | TS + node | `shamir-client-ts` auth parser + `DictionaryCache` + builders, `shamir-client-node` surface | 1, vectors from 3 |
| 5 | Test migration | placeholder-scope replacement in `shamir-server/tests/e2e`, `shamir-e2e`, new acceptance tests of §6 | 2+3 (and 4 for TS cases) |

No two lanes share a file; 3 and 4 parallelize after 1. Replication/
follower dictionaries are field-id-wire.md §17 territory and are NOT in
this lane's write set (its `field_bindings` are already decided there).

## 8. Owner questions (only what the decision leaves open)

1. **Mid-session grants:** confirm no unsolicited dictionary delivery —
   a repo granted mid-session is learned only at next authorization or
   by explicit op-60 dump (PROPOSED: yes, no push).
2. **Authorized-but-empty vs unauthorized:** should the auth snapshot
   distinguish "repo exists, dictionary empty" from "no access"? Both
   yield no entries; PROPOSED: include only authorized repos (no
   existence leak for unauthorized ones).
3. **`complete=false` threshold:** fixed byte budget (existing response
   cap) vs a configured per-repo entry cap. PROPOSED: the existing
   response frame budget decides, no new knob.
