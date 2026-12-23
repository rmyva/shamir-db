# WIRE-DICT-4: TypeScript codec from the wire dictionary and type graph, byte-exact against Rust

Status: design (task #2030, brief 212). Design only — no implementation, no local build or test run.
Inputs of record: `docs/dev-artifacts/design/wire-keyword-dictionary.md` (Package 2 plan, parts A–I; parts G, H, I are binding), the snapshot `docs/guide-docs/client-server-protocol-spec/wire-dictionary.json`, and the Rust codec under `crates/query/shamir-query-types/src/wire/codec/`.
Scope note: the step-3/4/5/7 grammar documents named by the brief (`docs/dev-artifacts/design/wire-dict-2-step-{3,4,5}-grammar.md`, `wire-dict-2-step-7-reply-dtos.md`) are NOT present in this checkout; their content is unverified here and is not invented. Every claim about present code in this document cites a file:line that was opened this session. Where exact numeric grammars depend on WIRE-DICT-2's effective-id snapshot or its steps, this document says "open" and defers.

---

## 1. Current-state inventory of the TypeScript client (observed)

All TS paths relative to `crates/client/shamir-client-ts/`. There are SEVERAL independent MessagePack surfaces, not one:

### 1.1 MessagePack library and options (core session path)

- Library: `@msgpack/msgpack` ^3.0.0 (`package.json:28`); devDeps `typescript ^5.4` and `vitest ^1.6` (`package.json:39-40`).
- Import and options: `src/core/protocol/framing.ts:13` imports `encode`/`decode`; the ONLY option in use is `useBigInt64: true` on both directions (`framing.ts:22-24` encode options const, `framing.ts:218-220` decode). No `ExtensionCodec` and no ext support of any kind: `ExtensionCodec` appears nowhere in `src/` (searched this session); `framing.ts:132` even documents "No msgpack extension reaches the wire" for the float path.
- BigInt promotion: `promoteWideInts` (`framing.ts:58-96`) recursively converts integer `number`s outside [i32 min, u32 max] to `bigint` before `rawEncode`, because `useBigInt64` would otherwise emit float64 for them (`framing.ts:46-57`). `Uint8Array` payloads are left untouched (`framing.ts:68-69`).
- MigrationFloat escape hatch: when a `MigrationFloat` marker is present, `encode` reruns the tree through `encodeWithFloats` (`framing.ts:139-164`), writing float64 manually (`0xCB` + big-endian bits, `framing.ts:140-146`) and map/array headers with fixed/u16/u32 codes (`framing.ts:103-125,147-154`).
- Decode default: `rawDecode(buffer, { useBigInt64: true })` returns ordinary objects with STRING keys (`framing.ts:218-220`). An integer map key `0` and the string key `"0"` are indistinguishable in today's decoded objects — the dictionary design already flags this (`wire-keyword-dictionary.md` §3.3 key-normalization oracle list).
- Frame transport: `[u32_be length][payload]` framing in `WsFramer` (`framing.ts:230-318`).

### 1.2 Core session request path (serialization sites)

| Site | file:line | What is serialized |
|---|---|---|
| Inner DB request | `src/core/client/client.ts:420` | `encode(req)` — the named, internally tagged `DbRequest` object built by the builders |
| Outer envelope | `src/core/client/client.ts:420` | `{ sid, rid, req: <inner bytes> }` — one encode over the whole envelope; `req` travels as msgpack `bin` (serde_bytes on the server) |
| Ping (core session) | `src/core/client/client.ts:442` | `{ op: 'ping' }` sent through the normal `sendDbRequest` path (it DOES carry a body; the bodyless REST ping is token-REST only, §1.4) |
| SCRAM auth_init | `src/core/protocol/protocol.ts:135-142` | named map `{ user, client_nonce, binding_mode, version }` |
| SCRAM client_proof | `src/core/protocol/protocol.ts:183` | named map `{ client_proof }` |
| Resume init | `src/core/protocol/session/resume.ts:46` | positional array `[clientNonce]` |
| Resume finish | `src/core/protocol/session/resume.ts:113` | named map |

### 1.3 Core session reply and push path

| Site | file:line | Read style |
|---|---|---|
| Outer envelope decode | `src/core/client/client.ts:277` | `decode(frameBytes)` → plain object; `rid` read as `frame.rid` (`client.ts:286`), `error` as string key (`client.ts:287-288`) |
| Inner reply decode | `src/core/client/client.ts:316` | `decode(frame.res)` — `frame.res` is the raw bytes of `DbResponse`, decoded separately |
| `kind` dispatch | `src/core/client/client.ts:323-328` | string compare `dbResponse.kind === 'error'` / expected kind from the waiter |
| Push demux | `src/core/client/client.ts:348-352` | `typeof frame.push === 'string'` routes the OUTER envelope (`frame` itself, not an inner payload) to the subscription router |
| Router | `src/core/client/subscription-router.ts:54-60` | copies `kind: envelope.push`, `seq`, `data: envelope.data`, `gap_at` to handlers; `data` stays RAW `Uint8Array`, decoded by each consumer |

### 1.4 Token REST transport (independent encode/decode path)

`src/core/protocol/token/http.ts` — a separate transport class, same `@msgpack/msgpack` `encode`/`decode` via framing:

- Request gating and dispatch: `http.ts:78-85` (op allow-list `ping | execute | wait_for_visibility | get_ddl_op_status`; tx/cursor/subscribe ops refused over REST).
- Body: `ping` sends NO body at all — `GET /shamir/v1/ping` (`http.ts:112-116`: `body = ping ? undefined : encode(request)`, method `ping ? 'GET' : 'POST'`, `Content-Type: application/msgpack` only when a body exists). Every non-ping request body is the MessagePack encoding of the whole named `TokenHttpRequest`.
- Reply: success body must be `application/msgpack` and is `decode(response.body)` (`http.ts:141-142`); error bodies are decoded only when the content type matches (`http.ts:133-137`).

### 1.5 Token WebSocket transport (independent encode/decode path)

`src/core/protocol/token/ws.ts` and `src/entry/ws/token-lifecycle.ts`:

- Binding frame: `encode({ token })` (`ws.ts:11-16`).
- Binding reply: named map `{ ok, sid, expires_at_ns }` validated field-by-field (`ws.ts:18-25`).
- Request: DOUBLE encode — inner `encode(request)`, then outer envelope `encode({ sid, rid, req: <inner bytes> })` (`ws.ts:27-30`); sent by the lifecycle request loop (`token-lifecycle.ts:83`). This mirrors the core session envelope shape but is an independent code path.
- Reply: outer frame decoded (`decodeTokenFrame`, `ws.ts:32-35`); must contain exactly `rid` plus exactly one of `res`/`error` (`token-lifecycle.ts:99-102`); `error` maps to an application error (`token-lifecycle.ts:103`); `res` is raw bytes decoded by `decodeTokenPayload` (`ws.ts:43`), then its `kind` is checked as a named string (`'error' | 'as_of_visibility_timeout'`, `token-lifecycle.ts:104`). Keep this DB reply form DISTINCT from the auth/binding reply form above.
- Push: `decodeTokenPush` (`ws.ts:36-42`) validates and copies the METADATA (`push`, `sub`, `seq`, `gap_at`) but `data` remains a raw `Uint8Array` (`ws.ts:39,41`); the lifecycle routes it to the subscription handler or buffers it (`token-lifecycle.ts:97-98`). So on BOTH token and core paths today: push metadata is decoded, push `data` is raw bytes for the consumer.

### 1.6 Login MessagePack path (independent, hand-rolled reader)

- `src/login/protocol.ts:1` imports `@msgpack/msgpack` directly (NOT via framing); `encodeMessage` = `encodeWire(value, { useBigInt64: true })` (`protocol.ts:338-344`).
- Decode is a HAND-WRITTEN bounded reader (`BoundedReader`, `protocol.ts:232-327`): its own marker dispatch (`protocol.ts:267-295`), string-only map keys with duplicate rejection (`protocol.ts:308-317`), depth/size caps (`protocol.ts:268,301-302,309`), full-consumption check (`protocol.ts:319-326`), entry point `decodeMessage` (`protocol.ts:329-336`). It never produces integer keys.
- Login core sends named maps via `encodeMessage` and reads replies with `decodeMessage` + exact named-field checks: begin body `{ protocol_version, user, client_nonce, binding_mode, token }` (`src/login/core.ts:357-388`, esp. 380-383), challenge reply fields (`core.ts:389-397`), proof body `{ protocol_version, handshake_id, client_proof }` (`core.ts:431`), finish reply exact named fields (`core.ts:452-460`).

### 1.7 Independent data-plane interner record codec

`src/core/support/interner-ops.ts` — a platform-agnostic codec for id-keyed STORAGE records, separate from the protocol paths:

- Imports `@msgpack/msgpack` directly (`interner-ops.ts:13`).
- Encode: `encodeRecordIdMsgpack` (`interner-ops.ts:36-43`) builds bytes MANUALLY because the library cannot emit bin-keyed maps (stated at `interner-ops.ts:31-34`): map headers fixed/16/32 (`interner-ops.ts:58-75`), each key written as bin8 + minimal little-endian interner id matching Rust `InternerKey::serialize` (`interner-ops.ts:84-90`), values recursively (`interner-ops.ts:101-135`: nested maps id-keyed, arrays with manual headers, scalars delegated to `msgpackEncode`).
- Decode: `decodeIdKeyedRecord` (`interner-ops.ts:352-431`) is a cursor parser: bin key markers bin8/16/32 (`interner-ops.ts:383-405`), nested bin-keyed maps recursed, all other values sliced and delegated to `msgpackDecode` (`interner-ops.ts:415-426`).
- `$fn` marker scan for the id-keyed INSERT diversion: `qvHasFnMarker` (`interner-ops.ts:226-235`).

### 1.8 Builders (all produce named-object shapes)

Representative builder entry points, opened and cited this session (family-level entry points — the per-op sub-builders inside each enumerated file are covered by these entry points and are not listed exhaustively):

- Read: `src/core/builders/read/query.ts` — `Query` class (`query.ts:53`), `atVersion`/`atTimestamp` (`query.ts:41,46`); `src/core/builders/read/filter.ts` — comparison/boolean filter constructors (`filter.ts:33-163`, e.g. `eq` `:33`, `in_` `:124`, `fts` `:212`, `and`/`or`/`not` `:522,539,551`); `src/core/builders/read/select.ts` — select items (`select.ts:31-155`, e.g. `field` `:36`, `aggregate` `:53`, `func` `:136`); `src/core/builders/read/cursor.ts` — `createCursor` (`cursor.ts:49`), `fetchNext` (`cursor.ts:74-81`), `cancelCursor` (`cursor.ts:88-93`).
- Write: `src/core/builders/write/write.ts` — `insert`/`update`/`upsert`/`del` (`write.ts:77,180,194,215`, exported via `write` `:239`); `src/core/builders/write/batch.ts` — the `Batch` class assembling the `BatchRequest` wire object (`batch.ts:68`), validated by `validateBatchRequest` (`batch.ts:543`); `src/core/builders/write/call.ts` — `call` (`call.ts:19`).
- Cursor: `src/core/builders/read/cursor.ts` (above: `fetch_next`, `cancel_cursor` named ops).
- Stream: `src/core/builders/stream/subscribe.ts` — `subscribe` assembling `SubscribeOp` with `subscribe`/`deliver`/`initial`/`from_version` fields (`subscribe.ts:107-153`), `unsubscribeOp` (`subscribe.ts:158-160`); `src/core/builders/stream/replication.ts` — `replScope`/`replStream`/`replicationProfile`/`publication`/`subscription`/`alterSubscription`/`listPublications`/`listSubscriptions`/`replicationStatus` (`replication.ts:46-175`, aggregate `replication` `:177`).
- DDL: `src/core/builders/ddl/ddl-schema.ts` — `createDb`/`createTable`/`dropDb`/`dropRepo`/`dropTable`/`renameTable` (`ddl-schema.ts:43,53,76,92,109,128`); `ddl-index.ts` — `createIndex` and index-family helpers (`ddl-index.ts:31,220,255,292,329,367,411,458`, `renameIndex`/`dropIndex` `:491,510`); `ddl-func.ts` — function/validator builders (`ddl-func.ts:32,74,126,134,228`); `ddl-misc.ts` — retention/buffer/list ops (`ddl-misc.ts:46,93,114,132,175-194`).
- Admin: `src/core/builders/admin/admin.ts` — resource refs + chmod/chown/group/user/role ops (`admin.ts:47-102` refs, `chmod` `:102`, `createUser` `:233`, `grantRole` `:319`); `src/core/builders/admin/token-admin.ts` — `createApiToken`/`listApiTokens`/`revokeApiToken`/`revokeUserTokens` (`token-admin.ts:34,52,58,63`); `src/core/builders/admin/activity/wire.ts` — `listActivity` (`wire.ts:6`), `activityRequest` (`wire.ts:31`); `walk.ts:4` (`listAllActivity`).
- Operand constructors currently emit NAMED marker shapes: `$param` (`src/core/builders/read/filter.ts:367-369`), `$query` (`filter.ts:379-386`), `$ref` (`filter.ts:392-394`), `$fn` simple/complex (`filter.ts:405-410`), `$expr` (`filter.ts:417-419`), `$cond` (`filter.ts:421-425`).

Direct top-level request assembly outside the builders (each opened this session; family-level, not per-op exhaustive):

- `src/core/client/client-internals.ts` assembles named `DbRequest` objects directly: `get_ddl_op_status` (`client-internals.ts:150-166`, op literal at `:158`), `create_scram_user` (`:315-317`), `change_password_challenge` (`:409`), `change_password_verify` (`:467`); `apiTokenAdmin` (`client-internals.ts:31-150`) delegates to the token-admin builders above (`client-internals.ts:40,49,58` send `createApiToken`/`listApiTokens`/`revokeApiToken` results).
- `src/core/visibility/wait.ts` — `waitForVisibility` builds `{ op: 'wait_for_visibility', query_version, db, repo, version, visibility_wait }` directly (`wait.ts:5-14`, op at `:13-14`).
- `src/core/visibility/commit.ts` — `commitTransaction` builds `{ op: 'tx_commit', query_version, db, tx_handle, … }` (`commit.ts:7-17`, op at `:17`).
- Token public API operations are constructed inline in `src/entry/token-client.ts`, not by the core builders: `{ op: 'ping' }` (`token-client.ts:86`), `{ op: 'execute', db, batch, query_version: 4 }` (`:91`), `{ op: 'wait_for_visibility', … }` (`:96`), `{ op: 'get_ddl_op_status', … }` (`:100`).

Final serialization is per-path, NOT shared: the core session encodes the whole envelope at `src/core/client/client.ts:420` (`encode({ sid, rid, req: encode(req) })`); the token REST path encodes the whole `TokenHttpRequest` at `src/core/protocol/token/http.ts:113` (`body = ping ? undefined : encode(request)`); the token WS path double-encodes at `src/core/protocol/token/ws.ts:29-30` (inner `encode(request)` into `outer.req`, then `encode(outer)`). These are three distinct encode sites; a named→numeric translation must be applied at each.

### 1.9 Receipts and named-field readers

- `src/core/receipts/extract.ts` — reads `state`, `reason`, `visible_through`, `blocking_version` by string key (`extract.ts:41-50`); accepts u64 as bigint/safe-number/decimal-STRING through `QueryValue` (`extract.ts:22-35`).
- `src/core/receipts/changes-since.ts` — reads `event.changes`, `p.changes_since`, `result.records[0]`, alias key `'changes_since'` by name (`changes-since.ts:55,68,92,96`).
- `src/core/builders/admin/activity/decode.ts` — strict named-field decoder: `own(record, field)` (`decode.ts:19-21`), u64 range checks (`decode.ts:28-32`), per-row validation from `decodeRow` (`decode.ts:40`).

### 1.10 Handshake (positional, NOT part of the dictionary switch)

- Main SCRAM: `Challenge`/`AuthOk` consumed as rmp_serde ARRAYS with numeric indices (`protocol.ts:25-63` constants; reads at `protocol.ts:147-155,188-225`). Error is a named map `{ error }` (`protocol.ts:189-194`).
- Resumption: positional `[clientNonce]` out, array `resp` in (`src/core/protocol/session/resume.ts:46-47,137`).
- The dictionary design excludes the SCRAM handshake body codec from versioning (`wire-keyword-dictionary.md:109` region, §3.6); the handshake stays positional and untouched.

## 2. Current-state inventory of the Rust codec (observed)

- Entry points: `crates/query/shamir-query-types/src/wire/codec/entry.rs:40-45` (`wire_encode` installs the thread-local `WIRE_MODE` guard, wraps the rmp_serde serializer in `IndexedKeys`) and `entry.rs:47-61` (`wire_decode` installs the guard, wraps the deserializer in `StrictIds`, rejects trailing bytes at `entry.rs:55-59`). Guard: `entry.rs:15-38`.
- Typed errors: `StrictIdsError<E>` has FIVE variants — `Decode(E) | InvalidIdentifier | MultipleEntries | InvalidShape | PositionalStruct` (`crates/query/shamir-query-types/src/wire/codec/strict_ids.rs:8-26`).
- The committed negative-vector contract is INCOMPLETE relative to those five: the shared `Expected` enum and `CASES` table in `crates/query/shamir-query-types/src/wire/codec/tests/derive/typed_error_contract.rs:1-24` cover only InvalidIdentifier, MultipleEntries, InvalidShape, Decode — there is NO `PositionalStruct` expectation in `Expected` or in the matcher (`typed_error_contract.rs:26-40`). Positional-form negatives exist today only as ad-hoc asserts elsewhere, e.g. the enum struct-variant payload `[0x81,0x02,0x91,0x07]` in `tests/derive/attribute_matrix_tests.rs:91-92` and the recursive positional case in `tests/codec_toy_tests.rs:620`. So the existing 13-case table is NOT a complete five-class oracle; §3.5 requires extending it.
- Derive: `#[derive(WireCodec)]` exists on this branch (`crates/query/shamir-wire-derive/src/lib.rs:18-19`, per-variant payload structs `lib.rs:36-37`, remote twin `lib.rs:27`, attribute list `lib.rs:13`). NOT every named type carries it yet; conversion steps 3–7 of the Package 2 split (`wire-keyword-dictionary.md:336-344`, corrected by part I `wire-keyword-dictionary.md:348-357`) are in flight on other branches. This TS design therefore consumes the SNAPSHOT, not the derive state, and must not assume a given type is already mode-aware.
- Snapshot: 238 types, kinds `{enum: 68, struct: 163, newtype: 5, map: 2}` (counted from `docs/guide-docs/client-server-protocol-spec/wire-dictionary.json` this session: per-kind grep counts and 240 top-level keys = `schema_version` + `roots` + 238 types); roots `DbRequest`, `DbResponse` ONLY (`wire-dictionary.json:3-6`). Per-type top-level keys INCLUDE `crate, path, kind, impl, verdict, reason, serde, fields` AND ADDITIONALLY (all present in the snapshot, opened this session): `note` and `requires` (e.g. the 16-byte key type record at `wire-dictionary.json:657-660`), `unreachable_reason` (e.g. `wire-dictionary.json:6668`), `decode_helpers` (`wire-dictionary.json:3273`, `5988`, `9637`), `ops` (`wire-dictionary.json:4641`), and `variants` for enums (e.g. `DbResponse`, `wire-dictionary.json:681+`). The list above is therefore REPRESENTATIVE, not exhaustive: the exact schema members should be taken from the scan model that writes the JSON, not from this summary. Per-variant keys `name, wire, shape, serde, fields`. The snapshot records source serde ATTRIBUTES and verdicts/reasons — it does not record effective numeric ids or numeric grammars (e.g. the adjacent enums appear only as `tag`/`content`/`rename_all` attribute listings, `wire-dictionary.json:14713-14737` and `15727+`; the flatten types only as a `flatten` attr with a reason string, `wire-dictionary.json:5300-5306` and `11157-11192`).

## 3. Codec design: how the TS side produces and reads the numeric form

### 3.1 The numeric form (contract, and what is NOT yet pinned)

- Structs: maps whose keys are unsigned ids; a positional ARRAY at a struct site is a typed error (`PositionalStruct`, `strict_ids.rs:23-25`; shape rules `wire-keyword-dictionary.md:60-70` region, §3.3).
- External-tagged enums: a ONE-ENTRY map `{variant_index: payload}`; a unit variant NESTED at a non-root position is the bare unsigned id; DB/replication ROOTS use `{id: nil}` for unit variants (`wire-keyword-dictionary.md:252`).
- Internally tagged enums (`DbRequest` tag `op`, etc.): wire form replaces the tag field with the variant index per part G/H findings (`wire-keyword-dictionary.md:317-318`); the exact per-variant grammar for `Execute`/struct variants is still being settled by the Rust steps (open; see §7/§9).
- Strict decode: unsigned ids only (signed markers rejected, `wire-keyword-dictionary.md:207`), one-entry enum maps, positional arrays rejected, trailing bytes rejected.
- EFFECTIVE IDS ARE NOT IN THIS CHECKOUT'S ARTEFACTS. The snapshot records source declaration data, not the WIRE-DICT-2 effective-id snapshot or step outputs. Exact variant/field ids, the exact untagged/adjacent/flatten grammars, and skipped-id behaviour all come from WIRE-DICT-2's effective snapshot and steps (its step 1 builds the effective-id snapshot; `wire-keyword-dictionary.md` part H rewritten split, step 1). The TS generator must consume THAT snapshot, not re-derive ids from `wire-dictionary.json` source arrays.
- Skipped ids: NOT asserted "never accepted". On the encode side `IndexedStruct::skip_field` advances the index without emitting (`indexed_keys.rs:99-102`), so skipped fields consume an id on encode. Whether a decoder accepts an unknown/skipped id on decode is type- and attribute-specific (`deny_unknown_fields` vs permissive; custom impls) and is pinned per type by the derive/impls and by shared vectors — not asserted here.
- Untagged enums get an explicit `{effective_variant_id: payload}` form with dispatch on the id and NO trial matching (`wire-keyword-dictionary.md:205`); they are NOT today's trial-decoded forms, and not "adjacent two-key maps".
- Adjacent enums (`SchemaMigrationAdminOp`, `SchemaMigrationOp`) convert to the externally tagged form per the category table (`wire-keyword-dictionary.md:73`); the snapshot itself only records their source attributes (`wire-dictionary.json:14719`, `15733`), so the numeric grammar is a design ruling pending WIRE-DICT-2 step 5, not snapshot fact.
- Flatten: the flattened value becomes a NORMAL typed field of the parent — e.g. `QueryEntry` carries an `op` field holding the `BatchOp` wire form (`wire-keyword-dictionary.md:75`), and `FieldRuleDto.constraints` likewise (`wire-keyword-dictionary.md` same table row). The snapshot confirms the flatten sites (`QueryEntry` reason "has a #[serde(flatten)] field (op: BatchOp)", `wire-dictionary.json:5300-5306`; `FieldRuleDto` constraints flatten + `from = "FieldRuleWire"`, `wire-dictionary.json:11157-11192`). Exact indexed layout is a WIRE-DICT-2 step output (open).
- Newtypes (5 in the snapshot) are NOT uniformly bare transparent scalars. The snapshot shows a mix: transparent-over-u64 indexed newtypes (`wire-dictionary.json:1542-1550`, `2332-2340`), a hand-written raw-bin `[u8;16]` form (`wire-dictionary.json:16260-16272`), a hand-written transparent String pass-through (`wire-dictionary.json:16277-16289`), and a fixed-16-byte-bin adapter via `record_id_wire` with an exact-length typed error (`wire-dictionary.json:16952-16961`). Each is handled through its serde/custom impl in the type graph; the TS side mirrors each per its snapshot verdict, pinned by shared vectors — no blanket rule.
- Map kind (2): `TMap` is an insertion-order map with STRING keys (`wire-dictionary.json:16455-16463`: "insertion-order map with string keys", instantiations all `TMap<String, …>`) — that is the snapshot-recorded reason string keys are preserved (e.g. `BatchRequest.queries` alias keys stay strings per `wire-keyword-dictionary.md:81`), not merely an alias-key claim.

### 3.2 Recommendation: GENERATED dictionary module from the WIRE-DICT-2 effective snapshot (not a runtime interpreter)

Options considered:

| Option | Verdict | Why |
|---|---|---|
| (a) Runtime interpreter of the JSON shipped in the TS package | rejected | ~240-type JSON parsed at import time on the browser path; per-field `Map` lookups on the hot path; the snapshot's `serde` attribute text would need re-interpretation in TS anyway. |
| (b) Generated TS module (codegen reads the effective snapshot once, emits typed tables + per-type encode/decode) | **recommended** | Small committed artifact, tree-shakeable, type-checked against builder shapes, drift detectable by regeneration (§4). |
| (c) Hand-written tables kept in sync by review | rejected | ~238 types; hand-writing drifts (Rust spike measured ~70 lines per root struct variant, `wire-keyword-dictionary.md` part H finding). |

Concretely:

- Generator: a Node-only script (proposed `scripts/codegen/gen-wire-dict-ts.mjs`) reading the WIRE-DICT-2 EFFECTIVE-id snapshot (§3.1), emitting `crates/client/shamir-client-ts/src/core/protocol/wire-dict/gen.ts`. Blocked until that snapshot lands (§7).
- Emitted artifacts per type: (i) id tables (name → id, id → name for errors), (ii) an encode function over a `Uint8Array` chunk sink (header-writer pattern as in `framing.ts:103-125`), (iii) a decode function over the strict reader of §3.4 — generic `@msgpack/msgpack` decode is NOT used at keyed positions, because integer keys must survive as integers (the design's strictness-before-key-normalization oracle).
- Placement warning (measured this session): `src/core/protocol/` already contains SEVEN direct entries (`__tests__/`, `framing.ts`, `hmac.ts`, `protocol.ts`, `scram.ts`, `session/`, `token/`), i.e. it is AT the folder limit of 7 (`scripts/ci/check_layout.py:84`). Adding `wire-dict/` there is a NEW violation, and `check_layout.py --update-baseline` never adds a new violation nor raises a recorded value (`check_layout.py:62-68`). The generated-code home must be chosen so the target folder is recomputed UNDER the limit first (owner decision, §8.1).

### 3.3 Representation per dictionary kind

| Snapshot kind / shape | TS numeric representation | Notes |
|---|---|---|
| `struct` (163) | msgpack map, unsigned keys by effective declaration index | Skipped fields consume their index on encode (`indexed_keys.rs:99-102`); whether a specific skipped/unknown id is accepted on decode is type/attr-specific and pinned by vectors, not asserted; omitted optionals absent per `skip_serializing_if` |
| `enum` external wire form | one-entry map `{variant_id: payload}`; bare unit id nested; roots `{id: nil}` (`wire-keyword-dictionary.md:252`) | |
| internally tagged (category A) | variant id replaces the string tag; remaining fields indexed (`wire-keyword-dictionary.md:317-318`) | Exact grammar pending the Rust steps (open, §7) |
| adjacent (2: `SchemaMigrationAdminOp`, `SchemaMigrationOp`) | externally tagged form per the design ruling (`wire-keyword-dictionary.md:73`); snapshot records only source attrs (`wire-dictionary.json:14719`, `15733`) | Grammar not pinned by any merged doc — unverified, defer to WIRE-DICT-2 step 5 + vectors |
| untagged (7) | explicit ONE-entry map `{effective_variant_id: payload}`, id-dispatch, no trial matching (`wire-keyword-dictionary.md:205`) | Exact effective ids owned by WIRE-DICT-2 |
| flatten (2: `QueryEntry`, `FieldRuleDto`) | flattened value as a normal typed field (e.g. `QueryEntry.op` carrying the `BatchOp` wire form, `wire-keyword-dictionary.md:75`); snapshot flatten sites `wire-dictionary.json:5300-5306`, `11157-11192` | Indexed layout pinned by step + vectors |
| newtype (5) | per type, per its impl: transparent scalars, raw bin, string pass-through, fixed-length bin (`wire-dictionary.json:1542`, `2332`, `16260`, `16277`, `16952`) | No blanket rule; shared vectors decide |
| `map` kind (2, `TMap`) | string keys preserved — snapshot reason: insertion-order map with string keys (`wire-dictionary.json:16455-16463`) | |
| `QueryValue` terminal | data plane: strings, bins, u64-as-bigint, nested lists/maps with string keys — today's named form, unchanged | Terminal by design (`wire-keyword-dictionary.md:263`) |
| `RecordId`, `SecretString` terminals | exact scalar forms are hand-written verdicts pending pinning (`wire-keyword-dictionary.md:264,266`) | TS must not guess; shared vectors decide |
| u64 fields | `bigint` required in TS above `Number.MAX_SAFE_INTEGER`; see §3.6 for the scalar-writer rules | |
| bytes | field- and serde-impl-specific; see §3.5 | |

### 3.4 Strict decode in TS (mirror of the Rust contract, completed)

TS decoder raises the same FIVE classes, mapped to a `WireStrictError` union with discriminants `decode | invalid-identifier | multiple-entries | invalid-shape | positional-struct`. Prerequisites in Rust, before TS can mirror "all five verbatim": the shared contract in `typed_error_contract.rs` must be EXTENDED with a `PositionalStruct` expectation plus (a) a plain-struct positional negative and (b) an enum STRUCT-VARIANT positional negative (both forms are what `PositionalStruct` guards, `strict_ids.rs:23-25`; precedents for the bytes: `attribute_matrix_tests.rs:91-92`, `codec_toy_tests.rs:620`). After that extension, the shared CASES become TS unit fixtures byte-for-byte so the error taxonomies cannot drift; until then the 13-case table is the oracle for FOUR of the five classes only. Additional TS rules: unsigned id markers only (positive fixint, uint8/16/32/64; reject negative fixint/int8/…), exactly one entry for enum maps, arrays rejected where a struct is expected, trailing-byte check identical to `entry.rs:55-59`.

Hand calculation (LABELLED DESIGN HAND-CALCULATION — not a Rust-produced shared vector): `DbRequest::Ping` at the root is a unit variant of a root enum; the root override (`{id: nil}` for unit variants at DB roots, `wire-keyword-dictionary.md:252`) with variant index 0 gives fixmap(1) `0x81`, key `0x00`, value nil `0xc0` → `81 00 c0`. This hand calc demonstrates only the root override rule plus index 0; it CANNOT prove the payload grammar of any non-root variant, and index 0 itself depends on the effective-id snapshot (Ping's position in `DbRequest`). It becomes a fixture row only once a Rust-produced vector confirms it (§4).

### 3.5 Bytes contract and operand extension nodes

- Bytes are NOT universally "bin". Observed today: `changes-since.ts:15-19` explicitly documents journal `key` as MessagePack bin (decoded to `Uint8Array`) while the optional `value` arrives as an ARRAY OF BYTE INTEGERS (serde `Some`-slice transparency), and `asBytes` (`changes-since.ts:20-28`) normalizes both. Where `serde_bytes` applies, the form is bin/`Uint8Array`; other impls may transparently emit byte arrays. The TS representation is therefore FIELD- and serde-impl-specific, pinned per field by the shared vectors — no blanket "never integer arrays" claim.
- Operand nodes (`$query`, `$fn` incl. nested `$ref`, `$cond`, `$expr`, `$param`) are protocol-owned: on a NUMERIC body each travels as a MessagePack EXTENSION value whose payload is the numerically coded typed node (`wire-keyword-dictionary.md:89`); a named marker, named operator or string identifier inside a numeric body is a typed protocol error (`wire-keyword-dictionary.md:206-207`). Builders currently emit the NAMED marker shapes (`src/core/builders/read/filter.ts:367-425`, §1.8); the named form is unchanged on named bodies.
- The transformation is scoped: it runs ONLY at the registry's operand positions (`InsertOp.values[*]`, `UpdateOp.set`, both `SetOp.key` and `SetOp.value`, `wire-keyword-dictionary.md:94`), recursively through those slots; it must NEVER recode literal data — a literal map with a reserved `$` key in a registry slot is a typed protocol error, and in data slots it is preserved verbatim (`wire-keyword-dictionary.md:94`). Classification also happens BEFORE the id-keyed INSERT diversion (`wire-keyword-dictionary.md:94`; TS scan at `src/core/support/interner-ops.ts:226-235`), so a conversion done only at final serialization would be wrong.
- Current msgpack usage has NO extension support: no `ExtensionCodec` anywhere in `src/`, options are only `useBigInt64` (`framing.ts:13,22-24,218-220`), and the float path documents that no extension reaches the wire (`framing.ts:132`). The proposed codec therefore needs an explicit ext writer/reader (markers `0xc7`–`0xc9`; possibly a custom reader/writer rather than the library's codec), and the strict decoder must REJECT unknown extension types wherever a typed position does not expect one. Ext support and its numeric-type registry are Rust-side work (open, §8.5); TS implements against merged vectors.

### 3.6 Canonical scalar writing (BigInt and integer widths)

- Today: `useBigInt64: true` with `promoteWideInts` (`framing.ts:46-66,173-219`) — accurate as observed, but NOT a byte-parity contract.
- Why not: `@msgpack/msgpack` with BigInt uses 64-bit markers for bigint values; Rust's `rmp` serializer chooses the SHORTEST integer marker for the value (a u64 field holding 5 may be emitted as positive fixint by `rmp_serde`). A TS codec that emits every u64 field as uint64 would not be byte-exact. No claim is made here about which widths current Rust replies actually use — that is observed only via vectors.
- Proposal: a TYPE-AWARE canonical scalar writer — normalize by the DECLARED numeric type of the field (from the effective snapshot), then emit with rmp-compatible shortest-marker rules for the value; values above `Number.MAX_SAFE_INTEGER` must be `bigint` in builder/API output; whether safe-range fields additionally accept `number | bigint` is an owner/API decision (§8.3), not a codec fact.
- Exact integer-width byte parity is marked as an EARLY ORACLE: the first shared vectors must include u64 fields with small, u32-range, and >2³² values on both directions, before any production type serialization is promised (§7).

## 4. Shared byte vectors and the CI ratchet

- ONE committed canonical fixture location, consumable by both sides. Recommendation: `crates/query/shamir-query-types/src/wire/tests/wire_dictionary/vectors/` (JSON, `{type, input_desc, wire_hex}` entries, produced by a Rust test that calls `wire_encode`/`wire_decode` from `entry.rs:40-61`). The TS test reads the SAME committed files via a repo-relative path from the TS package — NO manually duplicated/TS-maintained copy under `crates/client/shamir-client-ts/configs/` (a copy creates a second authority that will drift). (Alternative: a Rust CI-generated artifact uploaded and downloaded explicitly by both jobs — acceptable only if the artifact is never hand-edited; the committed-files recommendation is preferred for reviewability.)
- Folder-budget note (measured): `wire/tests/` currently has SEVEN direct entries (`db_message_tests.rs`, `mod.rs`, `repl_tests.rs`, `seed_identity_tests.rs`, `seed_subscription/`, `value_types/`, `wire_dictionary/`) — at the limit (`check_layout.py:84`); `wire_dictionary/` itself has FIVE (`ledger/`, `mod.rs`, `scan/`, `wire_dictionary_batchop_tests.rs`, `wire_dictionary_decode_tests.rs`), so adding `vectors/` there fits today. Any other placement must be recomputed the same way before asserting it fits.
- Consumption: `src/core/protocol/wire-dict/__tests__/vectors.test.ts` (or wherever §8.1 places the codec) asserts `encode(named) === wire_hex` and `decode(wire_hex) === named`, with byte equality on encode and structural equality + full consumption on decode.
- Coverage requirements: per-type vectors for everything reachable from the roots (ratchet per the pending-list mechanism, which already exists as the ledger shards, `wire/tests/wire_dictionary/ledger/shards/step_{3,4,5,6,7}.txt`), PLUS explicit vectors for (i) extension/executable operand nodes at registry positions (`$query/$fn/$cond/$expr/$param`, §3.5) including the literal-map-in-registry-slot negative, and (ii) integer-width scalar cases (§3.6).
- Drift checking: regenerating the TS `gen.ts` and `git diff --exit-code` covers GENERATED TS metadata only; the vector fixtures themselves are the committed authority and are never regenerated by the TS side.

CI facts (observed this session):

- `ts-unit` job: `.github/workflows/ci.yml:842-866`; runs only on the full tier AND `run_ts` (`ci.yml:847`: `needs.plan.outputs.full == 'true' && needs.affected.outputs.run_ts == 'true' && … tree_green != 'true'`); steps `npm ci && npm run typecheck && npm test` (`ci.yml:862-864`).
- Selector behaviour (`scripts/ci/matrix/affected_crates.py`): a diff touching ONLY `docs/` or `*.md` yields an EMPTY affected list (`affected_crates.py:206-207`, empty return at `214-215`), so `run_ts` is false and `ts-unit` does NOT run; a change under `crates/client/shamir-client-ts/` sets the ts flag (`affected_crates.py:198-200`, header `:31`); a file in an UNKNOWN folder (e.g. a new `scripts/codegen/` script) falls back to the WORKSPACE selection (`affected_crates.py:208-213`), which sets `run_ts` (header `:31`). Consequence, stated plainly: adding new TS tests or generator code does NOT automatically cause `ts-unit` to run unless the diff also touches the TS package (or another workspace-fallback path), and dictionary/doc-only changes never trigger it. Whether generator/document inputs must trigger the job is an OWNER GATE (§8.4), not something this design can enable.
- Live-server lane: `.github/workflows/ts-e2e-nightly.yml` — the `ts-e2e` job builds a release server, verifies the binary, then runs typecheck + the TS suites (`ts-e2e-nightly.yml:60-91`); `node-e2e` covers the napi binding on Windows (`ts-e2e-nightly.yml:126+`).
- No standalone generator-drift CI exists today: searched `.github/workflows/` and `scripts/ci/` for wire-dictionary generator references — none; the Rust snapshot/scanner checks run as package tests under `crates/query/shamir-query-types/src/wire/tests/wire_dictionary/` (scan + ledger). Any drift gate is a proposed addition (§8.1/§8.4).

## 5. NAPI boundary (observed) and recommendation

Facts read:

- JS wrapper: `execute(db, batchObj)` encodes the named builder result with `@msgpack/msgpack` (`useBigInt64: true`) and calls the native `execute` (`crates/client/shamir-client-node/js/wrapper.js:407-414`, encode at `:412`); the reply is decoded the same way (`decodeOrThrow`, `wrapper.js:108-110`).
- Native side: the napi `execute` takes `db: String, batch: Buffer` and deserializes with `rmp_serde::from_slice::<core::BatchRequest>` (`crates/client/shamir-client-node/src/client.rs:334-358`, `from_slice` at `:347`); responses and DB errors are encoded with `to_vec_named` (`src/lib.rs:155-158`; error path `lib.rs:204`; token reply `client.rs:463`).
- The DB network request happens inside the Rust core `Client` invoked from the binding (`client.rs:349-352`). The Rust network leg is NOT numeric today: the Rust client's own session still decodes replies with `rmp_serde::from_slice::<DbResponse>` (`crates/client/shamir-client/src/client/api/request.rs:670,683`) and encodes named — observed named call sites remain (`request.rs`, handshake modules, `session/mux/export.rs`, `session/token/api_token.rs`). Task #2029 (Rust client migration, `wire-keyword-dictionary.md` part I item 7) is outstanding/in flight; no statement about its landing state is made beyond these observations.
- This FFI boundary is a stated NON-goal of the dictionary (`wire-keyword-dictionary.md:22`, part F decision 2).

Recommendation: keep the FFI boundary NAMED (`to_vec_named`/`from_slice`, unchanged); the TS codec of this task is NOT used by the Node FFI path — it is exercised by the pure TS client only. The napi lane (`node-e2e`) is unaffected by the numeric switch at the FFI, and picks up numeric wire behaviour only through the Rust core client after #2029.

## 6. Build policy and where TS tests run

No `npm`, `tsc`, `vitest`, `cargo` or test command is run in this design round (binding brief rule; none was run). Runtime facts only:

- TS unit + typecheck: `ts-unit` job, `ci.yml:842-866` (conditions `ci.yml:847`; selector behaviour §4).
- TS e2e against a live server: `ts-e2e`, `ts-e2e-nightly.yml:60-91`.
- napi e2e: `node-e2e`, `ts-e2e-nightly.yml:126+`.
- Proposed addition (not present today): wire-dictionary generator drift step, §4/§8.1.

## 7. Dependency-first implementation plan (rounds of ≤ 5 items)

Round A — can start NOW; each item depends only on oracles already closed on this branch (the committed typed-error contract, the committed snapshot's scalar/newtype records, and the existing hand-rolled reader precedent):

1. Strict msgpack reader/writer primitives (`reader.ts`/`writer.ts` under the §8.1 home): unsigned markers, one-entry maps, trailing-byte check, bin/u64/bigint scalars, explicit ext write/read with unknown-ext rejection (§3.5). Oracle: the shared negative vectors of `typed_error_contract.rs:10-24` as TS fixtures for the four covered classes, PLUS locally written positional-struct negatives mirroring `attribute_matrix_tests.rs:91` and `codec_toy_tests.rs:620` (labelled: Rust-side contract extension pending, §3.4).
2. Map-key-preserving parser: integer keys survive as integers through decode (the strictness-before-key-normalization oracle), modelled on the existing hand-rolled `BoundedReader` precedent (`src/login/protocol.ts:232-327`) but with integer-key support. Oracle: TS unit fixtures (integer key vs `"0"` string key distinguished).
3. Type-aware canonical scalar writer (§3.6): normalize by declared numeric type, shortest-marker rules matching rmp. Oracle: scalar-width parity fixtures — marked EARLY ORACLE; small/u32/u64-range cases hand-labelled until Rust vectors land.
4. Generator script skeleton reading the committed snapshot, emitting id TABLES only (no production encode/decode). Oracle: regenerated output diff-stable. Explicitly NOT claiming effective ids: tables are marked provisional until the WIRE-DICT-2 effective snapshot lands.
5. Layout/home resolution: recompute direct-entry counts of the candidate folders (`check_layout.py:83-85` limit, `:55-68` baseline ratchet; `src/core/protocol/` measured AT 7) and pick a home that is under the limit without a new baseline violation (§8.1). Oracle: `python -I scripts/ci/check_layout.py` in CI.

Round B — vector infrastructure (needs the Rust vector-writer test to exist; the test itself is Rust-side work):

1. Canonical vector directory + Rust writer test under `wire/tests/wire_dictionary/vectors/` (§4); oracle: Rust test green in the package test run.
2. TS vector consumer reading the same files repo-relatively; oracle: green in `ts-unit` — with the explicit caveat that `ts-unit` runs only when the affected selector fires (§4); a diff that touches only the new fixture dir may NOT trigger it (owner gate, §8.4).
3. Generator drift gate (regenerate `gen.ts`, `git diff --exit-code`) as a CI step; oracle: a deliberate one-character revert fails it in CI.
4. Extension/executable operand vectors: `$fn`/`$expr`/`$param`/`$cond`/`$query` nodes at registry positions, plus the literal-`$`-map negative (§3.5, `wire-keyword-dictionary.md:89,94,206-207`); oracle: Rust-produced vectors consumed by TS.
5. Integer-width scalar vectors (§3.6) closing Round A item 3's provisional labels; oracle: byte parity both directions.

Round C — blocked on WIRE-DICT-2 effective snapshot + steps 3–5/7 landing (branch-external; NOT promised as pre-Rust work):

1. Production encode/decode for the first root slice (`Ping`, `WaitForVisibility`) from merged vectors — depends on effective ids.
2. Tagged/adjacent/untagged/flatten shapes (`Filter`, `QueryEntry`, `FieldRuleDto`) — grammars absent from this checkout (unverified); blocked on the step docs + vectors.
3. Terminal pins (`QueryValue` passthrough, `RecordId`, `SecretString`) from merged verdict vectors.
4. Typed reply DTOs (Rust step 7) and full `DbRequest`/`DbResponse` coverage (step 6, including the full `Execute` oracle).
5. Numeric-mode e2e suites under `src/__tests__/` in the `ts-e2e` nightly once the server accepts numeric forms; push-envelope typed metadata decode (step 6 assignment, part I item 3).

## 8. Owner questions

1. **Generator placement, output home, and drift ownership.** Context: `src/core/protocol/` is measured at the 7-entry limit (`check_layout.py:84`), a new violation cannot be baselined (`check_layout.py:62-68`), and no generator drift CI exists today (§4). Options: (a) committed generated module + Node script, drift step in CI (recommended); (b) build-time generation needing a Rust checkout (rejected: breaks the pure-TS consumer); (c) runtime interpreter (rejected §3.2). Sub-decision: the output folder (e.g. a new `src/core/protocol/wire-dict/` only after restructuring, or another home measured under the limit). Recommendation: (a) with the home chosen by recomputed counts.
2. **Compatibility/cutover mode.** Context: the Rust side accepts both forms during rollout and the end state is strict (`wire-keyword-dictionary.md` §3.6). Options: (a) TS hard-switch at cutover (recommended: matches the strict end state, no dead dual decoder); (b) permanent per-message sniff dual path (rejected: doubles the reply decode surface). Recommendation: (a), timed to the strict server decode milestone.
3. **Typed builders vs named builder outputs.** Context: builders emit named objects (§1.8); the codec can translate named→indexed at the `client.ts:420` boundary; safe-range u64 fields could additionally accept `number | bigint` (§3.6). Options: (a) keep builders named, translate in the codec, strict `bigint`-above-2^53 API rule (recommended); (b) builders emit ids directly (rejected: destroys builder readability and tests); for scalar acceptance: strict `bigint` everywhere vs `number | bigint` in safe range (owner API choice). Recommendation: (a), with the scalar acceptance decision recorded in the API docs.
4. **TS selector/trigger for changed dictionary/generator inputs.** Context: `ts-unit` runs only on full tier + `run_ts` (`ci.yml:847`); doc/`*.md`-only diffs select NOTHING (`affected_crates.py:206-207,214-215`); unknown-folder files (a new generator script) fall back to workspace (affected_crates.py:208-213). Options: (a) treat the generator + vector dir as inputs that must set `run_ts` (a selector change — owner gate); (b) rely on incidental workspace fallback; (c) always run `ts-unit`. Recommendation: (a), because fixture-only or doc-only changes currently cannot run the TS suite at all.
5. **Extension registry support and version on the Rust side.** Context: operand nodes become MessagePack EXTENSION values on numeric bodies (`wire-keyword-dictionary.md:89,206-207`), and the registry per-slot rule is settled by WIRE-DICT-2 (`:94`); the TS side needs the ext type numbers/registry and version handshake semantics before implementing §3.5. Options: (a) fixed ext type allocation documented in the effective snapshot; (b) negotiated per connection. Recommendation: (a), with unknown-ext rejection on both sides.
6. **Push root type graph.** Context: the snapshot's roots are ONLY `DbRequest`/`DbResponse` (`wire-dictionary.json:3-6`), but the design makes the push payloads (metadata, nested `BatchResponse`, error payload, grant) typed DTOs in the subscribing request's codec (`wire-keyword-dictionary.md:91`). The push type graph is therefore not presently a snapshot root; how it becomes reachable (added roots vs field-closure from the subscribe request) is undecided. Options: (a) extend snapshot roots; (b) closure only. Recommendation: (a) so vectors and the generator cover push types uniformly.
7. **Named napi boundary confirmation.** Context: §5 facts; the design's non-goal ruling (`wire-keyword-dictionary.md:22`). Options: (a) FFI stays named forever until/unless a separate task revisits (recommended); (b) migrate the FFI to numeric with the Rust client (rejected: second migration surface, no consumer benefit). Recommendation: (a); record it as a standing decision, revisited only after #2029 lands.
8. **Who migrates the remaining Rust callers** (part I item 7's hidden decision, restated): server decode points (#2063/#2064), Rust clients/shell/napi/TS (#2029/#2030). Context: current named Rust client call sites observed (§5). This plan delivers only the TS entry points; the caller migration stays assigned as listed.

## 9. Open questions ranked by chance of a failed CI round

1. **Exact internally-tagged / struct-variant grammar for `DbRequest::Execute` and nested `BatchOp`/`Filter`.** Not pinned on this branch; the Rust steps are still settling it (`wire-keyword-dictionary.md` part H "not established" list). Next file: `crates/query/shamir-query-types/src/wire/codec/tests/codec_toy_tests.rs` on the branch that lands the step, plus the (absent) step-3 grammar document. BRANCH STEP GRAMMARS ARE ABSENT/UNVERIFIED in this checkout. Failure mode: TS encodes `Execute` with a shape Rust rejects → nightly red.
2. **Vector fixture placement and the layout ratchet.** `wire/tests/` is measured AT the 7-entry limit; any fixture/codec home must be recount before commit (`check_layout.py:83-85`, baseline `:55-68`); the scanner pins paths and moves break it (part H finding 6). No claim is made here that any future folder "will stay under the limit" without recomputation. Next files: `scripts/ci/layout_baseline.txt`, the scanner registry. Failure mode: layout gate red on the first codec commit.
3. **Terminal scalar forms (`RecordId`, `SecretString`, untagged `FilterValue`) are unverified** (`wire-keyword-dictionary.md:258,264,266`). Guessing before vectors land produces nightly-only failures (these paths are not covered by unit-only `ts-unit` runs). Next file: `crates/query/shamir-query-types/src/wire/tests/value_types/` after the relevant step lands.

Unverified claims carried explicitly: the step-3/4/5/7 grammar documents are absent from this checkout; all statements about their content are omitted by design. Adjacent/untagged/flatten numeric grammars and all effective ids are design rulings or WIRE-DICT-2 step outputs, not snapshot facts; the root `81 00 c0` hand calc is a design calculation, not a Rust-produced vector.
