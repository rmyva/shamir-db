# FKD1 — WASM guests on the numeric field-id wire (task #2327)

Design lane for the shamir-lang guest pipeline against the FK1 program.
Oracle: `docs/dev-artifacts/design/field-id-wire.md` (§A types/slots, §B
dictionary bootstrap, §C execution, §F ownership). Owner decision
(17.12, binding): *"The name↔id translator must live in a SHARED crate;
user code must simply use QueryBuilder, which translates under the hood
everywhere. String-based exchange must be removed completely in the end."*
Backward compatibility breaks freely.

All `file:line` references were inspected in this worktree
(`numeric-fkd1-2210`). Paths abbreviate `crates/<group>/<crate>/src/`.

## 0. The blocker, restated (evidence)

**Status:** closed in lane L-W — the guest is numeric-only and the named fallback was removed from guest and host; §2 and §5 describe the shipped form. The bullets below record the pre-cutover evidence.

The shamir-lang guest is the only remaining named-exchange producer on the
DB path:

- Requests: the guest's batch templates still serialize the named DTO —
  `back/batch/template.rs:30-37` bakes `REQUEST_FIELDS = ["id",
  "transactional", "queries", "return_all", "limits", "result_encoding"]`
  (member `result_encoding` was retired), and `back/batch/lower.rs` emits
  named records/`eq` filters with string field keys. The numeric
  `BatchRequest` decoder refuses this shape outright
  (`Q/ops/batch/req/batch_request.rs:155`: *"BatchRequest wire decoding
  requires numeric wire mode; the named request DTO is not accepted"*).
  This is the "requires numeric wire mode" failure of ~20 shamir-db
  `functions/gateway/shamir_lang/**` integration tests.
- Responses: `DbGateway::execute` passes gateway bytes to the guest
  unchanged (`shamir-wasm-host/wasm/bindings/db.rs:209-213`). Production
  replies are numeric-keyed; the guest decoder accepts string map keys
  only (`shamir-lang/back/runtime/codec/decode/root.rs:861-866`,
  `FAIL_KEY` when the key cell is not a string cell), and the response
  helpers walk `results → alias → records_scanned` by name
  (`back/emit/support/db/core.rs:268-303`). This is the 13
  `shamir-wasm-host` lib-test `guest codec: key` failures.
- Neither direction can be fixed host-side alone: translating requests
  needs name→`FieldId`, translating row bodies and `results` envelopes
  needs `FieldId`→name, and **no dictionary reaches the guest pipeline
  anywhere**. `CompileOptions` has only
  `stage/limits/admission/callable_catalog`
  (`shamir-lang/api/options.rs:50-58`); the production compile path
  passes a callable catalog only; `FnCtx` carries no resolver; the
  `DbGateway` trait (`shamir-wasm-host/gateway/db_gateway.rs:120-137`)
  exposes `query/get/insert/execute` but no dictionary. Under the
  current fixtures the numeric byte oracles are unsatisfiable by any
  host-side translation.

Per §C ("Isolate spelling-dependent *local* adapters at existing WASM …
boundaries"), the translation point is the WASM boundary itself: the
guest becomes a numeric peer, and the spellings it handles live only in
its own in-memory record API, lowered/raised against a dictionary
snapshot obtained from the host at invocation time.

## 1. Which shared crate owns the translator

**Decision: `shamir-query-builder`'s dictionary module
(`write/field_dictionary.rs`) is the shared translator. No new crate.**

It already satisfies the owner's requirement almost exactly:

- `LocalFieldDictionary` (`shamir-query-builder/write/field_dictionary.rs:53-105`)
  is a dump/touch-populated name→`FieldId` map with the §B semantics
  baked into its doc (refresh from BatchOp-60 pairs, `touch` from a
  BatchOp-61 reply, sparse entries above a watermark gap).
- `FieldResolver` (same file, :115-119) is the lookup-only trait: a miss
  is `DictError::UnknownField`, never an allocation — §B.4/§B.5
  fail-closed.
- `id_path` (:137+) lowers segment lists to `IdPath` through a scope.
- The crate is declared "WASM-friendly" and is **already a guest
  dependency**: `shamir-sdk` pulls it behind the `query-builder` feature
  for Builder-in-guest (Stage B2) (`shamir-sdk/Cargo.toml:8-20`), so
  hand-written wasm32 guests already lower plans through the same
  module. Host-side glue (`shamir-db`, `shamir-wasm-host`) can take it
  without new edges beyond the existing ones.

**Extensions required in that module (lane 1):**

1. A bidirectional view: `reverse()` (or a parallel `FieldNames` map)
   giving `FieldId → name` for response decode; same bijection checks
   (`refresh` already rejects id 0; extend to reject duplicate ids).
2. The dictionary snapshot wire type:
   `DictionarySnapshot { repo: String, inc: [u8; 16], watermark: u64,
   pairs: Vec<(u64, String)> }` — exactly the §B.2 dump reply members
   `{1:Inc, 2:W, 3:[[F,name]…]}` — with MessagePack encode/decode via
   the crate's existing `rmp-serde` dep, pinned by the lane-1 wire
   vectors (`Q/wire/tests/wire_dictionary/vectors/numeric_vectors.json`
   gains snapshot vectors; §F lane 1 owns vectors).
3. The `K(F)` storage-key helper from §A (smallest of 1/2/4/8 bytes
   little-endian, `BIN`) so guest and host share one writer for
   `K(F)`-keyed record maps.
4. The guest fault table: `WireFaultCode` (numeric, defined in
   `shamir-query-types/wire/db_message.rs`) → a closed guest error-kind
   enum, so all consumers decode the flat numeric fault identically.

**Why not the alternatives:**

- *New minimal crate*: duplicates a module that exists, is tested, and
  is already on the guest dependency path; a fourth spelling of the
  dictionary is exactly what the A1 register forbids.
- *shamir-lang depends on it*: rejected. `shamir-lang` production deps
  are pinned to exactly `shamir-wasm-admission`, `wasm-encoder`,
  `thiserror` by its own source-scan test, and — decisively — **the
  compiler never has a dictionary**: compilation is offline, the
  dictionary is per-repo runtime state (§C). A compile-time dependency
  cannot perform the translation; it would only invite baking a stale
  table into modules, which §C forbids ("No allocator/touch or
  overlay-ID mint in compilation").
- *Compiler embeds a generated table*: same objection — the table is
  unknown at compile time and would be wrong for every other repo/Inc.
- *Compiler links a precompiled shared guest module*: contradicts the
  self-contained guest runtime (the guest embeds its own bump allocator
  and MessagePack codec) and adds admission surface for no gain.

`shamir-lang` therefore implements the *snapshot-table builder* inside
its own emitted guest runtime (it already emits its own codec), and
conformance to the shared format is pinned by the lane-1 vectors +
the existing raw-byte guest conformance tests in
`shamir-wasm-host`'s `raw` tests (Milestone 8). The shared crate stays
the single canonical implementation for every Rust/TS consumer; the
guest implements the same byte contract, verified against the same
vectors.

## 2. How the guest obtains the current repo dictionary

**Decision: three new guest imports, resolved at the `DbGateway`
boundary; the snapshot is per-invocation, never compiled in.**

ABI additions (defined in `shamir-wasm-admission`, which owns the ABI
constants and import allowlist):

| Import | Signature (memory ABI, same pattern as `db_execute`) | Semantics |
|---|---|---|
| `db_dictionary` | `(out_ptr, out_cap) -> len` | Snapshot of the function's repo dictionary: `DictionarySnapshot` bytes (§1). Backed server-side by the BatchOp-60 dump path (Read sufficient; §B.2). |
| `db_touch_fields` | `(names_blob_ptr, len, out_ptr, out_cap) -> len` | §B.4 touch: `names_blob` is a MessagePack array of UTF-8 names (deduplicated); the reply is a `DictionarySnapshot` payload `{1: Inc, 2: W, 3: [[id, name], …]}` carrying the requested names' pairs in request order. Server checks Write on the repo, quota, persistence-before-success; denial/second-miss fails closed. |
| `db_refresh` | `(since: u64, out_ptr, out_cap) -> len` | §B.3 refresh: entries with id > `since` in the live snapshot; Inc validated host-side against the live repo handle. |

Notes:

- The imports are implicit-repo: a shamir-lang function executes against
  one repo (the `DbGateway::query(&self, repo, …)` target of its
  invocation). Cross-repo guest batches are **out of scope** for this
  lane (owner question 2); the scope table of the guest's request names
  exactly that one repo (§B.6: "for these roots require exactly their
  target repo" — here the batch root).
- The guest runtime calls `db_dictionary` once at invocation start
  (first plan lowering, lazily) and builds its internal table; it never
  re-dumps mid-invocation. `Inc` from the snapshot is embedded into the
  request's `scopes` entry.
- **New names:** only the server mints ids (§B.5); the guest asks via
  `db_touch_fields` on a lowering miss (deduplicated, once per
  invocation per spelling), merges via `LocalFieldDictionary::touch`
  semantics, retries local lowering once, then sends the numeric
  request. A read-only principal, quota failure or second miss = guest
  error kind "field resolution failed", zero data frames.
- **Unknown incoming ids** (row body key not in the table): one
  `db_refresh` of the producing repo, retry the same buffered decode;
  still unknown → guest error. Never touch by id, never guess.
- **Snapshot validation:** a refresh or touch snapshot with a different
  incarnation, a regressed watermark or an id 0 is refused and never merged.
- **`db_execute` request form:** the import serves only the numeric
  `BatchRequest`: the request is strictly decoded as numeric (named
  request bodies are refused by absence), passed to the gateway
  unchanged, and the reply is returned after strict `BatchResponse`
  validation. The in-process `shamir` language guest builds the same
  numeric wire through its guest dictionary imports; there is no named
  fallback in host or guest.

**Host plumbing:** the `DbGateway` trait gains three methods
(`dictionary()`, `touch_fields()`, `refresh()`, async, same
`DbGatewayError`); the wasm bindings layer in
`shamir-wasm-host/wasm/bindings/db.rs` implements the imports over the
trait exactly as `db_execute` does. `FacadeDbGateway` (shamir-db)
implements them from the live repo interner/scope fence — that is the
outside-write-set piece owed by lane 5 below. Existing mock gateways in
tests implement the trait; lane 7 updates them.

## 3. Request path: the guest builds the numeric `BatchRequest`

Inside `shamir-lang`:

1. **Templates** (`back/batch/template.rs`): the static request layout
   loses `result_encoding`; gains `scopes` (member 13, one entry
   `[repo, Inc]`, repo/Inc copied from the snapshot cells). Op slots
   are assigned in declaration order (§A.7) — the guest already uses
   ordinal slots internally for `results`/`$ref` walks, so the named
   alias strings become plain ordinals.
2. **Lowering** (`back/batch/lower.rs`, `back/lower.rs`): every field
   spelling in records/filters/`eq`/select/group/order/RETURNING is
   resolved through the runtime table to `FieldId` at plan-build time;
   a miss goes to `db_touch_fields` (§2). Field paths become `IdPath`
   (`P`, root→leaf, `U` per segment); output aliases become output
   slots `Cₒ` = item ordinal (§A.6); `$query` steps become `{0:F}` /
   `{1:U}` / `{4:Cₒ}` (§A.7). Literal strings (patterns, FTS text,
   comparison literals, the dotted-single-key case of §A) stay text —
   the compiler must distinguish "field name operand" from "literal"
   at lowering, which it already does in the typed IR.
3. **INSERT records** (`§A.8`): each row is one `BIN` of a map keyed by
   `K(F)`, recursively (maps in arrays too), written by the guest
   runtime's encoder with the new `K(F)` key writer; scalar/array rows
   stay as-is; computed rows keep the EXT +1 executable-node encoding
   (§A.9) — already scalar in the guest's `batch_insert` path.
4. **Builders for hand-written guests:** the `shamir-sdk`
   `query-builder` feature path is already numeric
   (`FieldResolver`-based); nothing to change there beyond exposing the
   snapshot (§6).

The host-side `db_execute` binding serves only the numeric
`BatchRequest` and passes it through unchanged
(`bindings/db.rs:209-213`; §2 describes that single numeric form): the
guest is a peer, so its request gets no translation and no fallback
(§D acceptor rows go to zero for `db-body`/`native-db`).

## 4. Response path: numeric replies, WireFault, validators, stored calls

1. **Envelope decode:** the guest decoder's root map switch accepts the
   numeric `BatchResponse` tags (`results` `{O:QueryResult}`,
   `execution_plan`, `edge_provenance`, typed receipts). The string-key
   branch in `decode/root.rs` (`FAIL_KEY` at :865) becomes the `K(F)`
   key check: key cells are `BIN` of canonical width, looked up in the
   reverse table (§1). The response helpers in
   `back/emit/support/db/core.rs` walk `results` by **OpSlot** (u64)
   instead of alias string; the alias registry the compiler keeps
   per-plan maps slot→guest-visible name for record decode only.
2. **Row bodies:** `query_record.rs`-style envelopes
   `{22|23|24:{0:BIN(K(F)-keyed map),1:base58 id}}` decode through the
   guest's existing `DVal`-cell decoder with the `K(F)` key reader;
   guest record maps keep named keys (the sanctioned WASM-boundary
   spelling adapter, §C). Unknown id → `db_refresh` once (§2).
   Typed-key results (§A.10 EXT +2) decode to typed keys, translated to
   names only at the guest record API.
3. **WireFault:** `DbResponse::Error` is decoded as the flat numeric
   fault (code from the shared table, no text fields), mapped to the
   guest's existing error kinds: kind 1 (`db_error`) carries the
   numeric code; the compile-time reference guards (kind 2 "batch
   reference did not resolve", kind 3 malformed shape) are unchanged.
   No legacy labels anywhere.
4. **Validators / stop semantics:** the host, not the guest, decides
   rejection: a validator's `Validation` record with `stop=true` must
   fold to a durable write rejection at the gateway fold
   (`shamir-db`). The second CI run's regression — *stop=true
   surfacing as `wasm invocation failed with code Validation` instead
   of a rejection* — is a **host-side fold defect** in that path, not a
   guest decode issue; lane 5 owns it. The guest-side `Validation`
   decode (validator return record, §A numeric field targets in
   `compare`/rule payloads) is updated with the same `K(F)` reader.
5. **Checked stored calls:** `call_checked` arguments and the persisted
   `call_signature` are scalar envelopes plus (for document args) `K(F)`
   keyed maps — the shared encoder gains the `K(F)` key writer; the
   signature check compares shapes, unchanged. The current `codec: arg`
   CI failures come from document args lowering as named maps; they
   follow the same table-driven fix.

## 5. Removal of the named exchange (what is deleted where)

Per §D the named grammar has no acceptors left; the guest is the last
producer. Deletions, all inside this lane plan:

- `shamir-lang/back/runtime/codec/decode/root.rs`: the string-map-key
  branch (`TAG_STRING` key check around :861-866) — replaced by the
  `K(F)` key check; no string-key fallback remains.
- `shamir-lang/back/batch/template.rs`: `result_encoding` from
  `REQUEST_FIELDS` (:30-37); the named alias registry cells shrink to
  ordinal slots.
- `shamir-lang/back/lower.rs` / `back/batch/lower.rs`: named
  record/filter emission; every field operand goes through the table.
- `shamir-lang/back/emit/support/db/core.rs`: the name-keyed
  `records_scanned` walk (:268-303) was replaced: response helpers walk
  the numeric `results` map by OpSlot and project `records`/`stats` by
  numeric member keys.
- Docs: `shamir-lang-design.md` and
  `shamir-lang-call-refs-addendum.md` mark the named-envelope sections
  tombstoned (FKD1 pointer here).
- `shamir-sdk`: the guest-facing helpers already produce numeric
  bytes via the builder; any residual named decode helper in the SDK's
  response path is deleted (lane 6 audits).
- Nothing in the wire DTO layer (`shamir-query-types`) is deleted by
  this lane: the numeric grammar is the only grammar there already.

## 6. Test migration strategy

- **`shamir-wasm-host` fixtures (lane 7):** every mock `DbGateway`
  gains the three dictionary methods; the fixture dictionary is built
  from the existing fixture table (`fixture_scope()` ids 1..9) via
  `LocalFieldDictionary::from_pairs`, the snapshot is encoded with the
  shared codec, and the mock answers `db_dictionary` with it. This
  makes the numeric byte oracles (`assert_matches_native_batch`,
  `tx_batch_tests.rs:278-291`) satisfiable **by the guest itself** —
  the oracles' bytes do not change; the guest finally produces them.
  Named-response oracles are rewritten to decode numeric rows into the
  expected guest maps (names restored only at the record API).
- **`shamir-db` `functions/gateway/shamir_lang/**` e2e (lane 5/7):** the
  real `FacadeDbGateway` implements the imports from the live repo
  interner; fixtures seed dictionaries via the public path
  `get_db().get_repo().write_domain().admit()` +
  `dictionary_incarnation_admitted`
  (`crates/engine/shamir-db/tests/rename_repo_e2e/scope_util.rs`). The
  "requires numeric wire mode" failures disappear once the guest sends
  numeric requests. **Known gap (report, not invented):** a
  client-driven test that needs a live scope fence/incarnation cannot
  learn one through the public client API; tests keep the
  placeholder/empty scope pattern of the migrated sibling tests
  (`facade/builder_execute_e2e.rs`, `query_dml/enforcement_dml_e2e.rs`)
  and the need is listed in the lane report.
- **scalar_refs:** the scalar-read reference subset decodes scalar
  results — slots and scalars, no field keys — so its oracles survive
  unchanged except for the shared envelope decode; its `when` guards
  and kind-2/3 raises stay as specified in the call-refs addendum.
- **Conformance:** the guest's table-builder and `K(F)` codecs are
  added to the Milestone-8 raw-byte conformance tests
  (`shamir-wasm-host` `raw` tests) against the lane-1 snapshot and
  key-width vectors; the source-scan purity test keeps
  `std::process/fs/net/env/thread` out (the dictionary imports are WASM
  imports, not host calls from `shamir-lang` production code, so the
  three-dependency pin is untouched).
- **Negative tests (§E.4):** mutate each formerly named slot back to
  text in guest-produced frames — the gateway must refuse before
  mutation; guest must reject a text-keyed reply without retry. These
  live in the existing hostile-input fixture trees.

## 7. Implementation lane plan (exclusive write sets, in order)

| # | Lane | Write set | Depends on |
|---|---|---|---|
| 1 | Shared translator | `shamir-query-builder/src/write/field_dictionary.rs` (+ tests), reverse map, `DictionarySnapshot` codec, `K(F)` helper, fault table; snapshot vectors in `shamir-query-types/wire/tests/wire_dictionary/vectors/` (coordinate: vectors are §F lane-1 property — this program's lane 1 supplies them, FKD1 consumes) | — |
| 2 | ABI | `shamir-wasm-admission`: import names/constants for `db_dictionary`/`db_touch_fields`/`db_refresh`, allowlist, ABI docs | 1 (snapshot shape frozen) |
| 3 | Guest runtime + compiler | `shamir-lang`: runtime table builder, `K(F)` key writer/reader, numeric templates and lowering, slot-keyed response helpers, named-branch deletion (§5) | 2 |
| 4 | Host bindings | `shamir-wasm-host`: `DbGateway` trait +3 methods, import bindings, `FnCtx`/state plumbing | 2 |
| 5 | Facade | `shamir-db`: `FacadeDbGateway` dictionary/touch/refresh from repo interner + scope fence; validator stop/reject fold regression fix (§4.4) | 4 |
| 6 | Rust SDK guests | `shamir-sdk`: expose snapshot + numeric response decode helpers to wasm32 guests; delete residual named helpers | 1 |
| 7 | Tests/fixtures | `shamir-wasm-host` lib tests + fixtures (mock gateways, oracles), `shamir-db` `functions/gateway/shamir_lang/**`, `raw` conformance, negative mutations | 3,4,5 |

Order: 1 → 2 → (3 ∥ 6 ∥ 4) → 5 → 7. Lanes 3 and 4 touch disjoint
crates and can proceed in parallel after 2; 5 needs 4's trait; 7 needs
all. Each lane's brief carries the compile/test policy verbatim; gates
run per touched crate (`-p shamir-query-builder`, `-p shamir-lang`,
`-p shamir-wasm-host`, `-p shamir-db`, `-p shamir-sdk`).

## Owner questions

1. **Guest table-builder duplication:** the shamir-lang guest runtime
   will implement the snapshot decoding and `K(F)` keys in its own
   emitted runtime (conformance-pinned by lane-1 vectors), because
   `shamir-lang` cannot take the shared-crate dependency (source-scan
   pin) and never holds a dictionary at compile time. Alternative:
   amend the pin to admit `shamir-query-builder` into `shamir-lang`.
   Recommended: keep the pin, accept the vector-pinned duplication.
2. **Guest scope breadth:** this design gives every shamir-lang
   function exactly one implicit repo scope (its invocation repo, slot
   0). Cross-repo guest batches (multi-entry `scopes`, crosswalk
   semantics of §C) are deferred to a later lane — confirm the
   single-scope ceiling for the numeric flag day.
3. **`db_touch_fields` reach:** the touch import performs a Write-
   authorized dictionary registration on behalf of the guest principal
   (§B.5 semantics). Confirm guests may register new spellings at all
   (vs. read-only guests failing closed on any novel name).
