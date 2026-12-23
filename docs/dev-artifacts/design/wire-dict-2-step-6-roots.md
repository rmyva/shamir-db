# WIRE-DICT-2 step 6 — wire roots: DbRequest, DbResponse, pushes, replication frames, boundary wrappers

Status: design only, 2026-11-30 (task #2071, brief 208). No code, snapshot, shard, hook or test change is made here, and no build, test or cargo command was run. Every current-code claim below was read in this session and carries a repository-relative `file:line`. Hand-derived MessagePack byte strings are hand calculations, not encoder output.

Base: design of record `docs/dev-artifacts/design/wire-keyword-dictionary.md` parts G/H/I; sibling grammar documents `docs/dev-artifacts/design/wire-dict-2-step-3-grammar.md`, `wire-dict-2-step-4-grammar.md`, `wire-dict-2-step-5-grammar.md`, `wire-dict-2-step-7-reply-dtos.md` (all present in this worktree at HEAD `e0aeb2cd9`). The codec exists: `wire_encode`/`wire_decode` install the mode guard together with `IndexedKeys`/`StrictIds` exactly once (`crates/query/shamir-query-types/src/wire/codec/mod.rs:30-60`).

## 1. The root types, observed

### 1.1 DbRequest

- Definition: `crates/query/shamir-query-types/src/wire/db_message.rs` — `#[derive(Debug, Clone, Serialize, Deserialize)]` (`:59`), `#[serde(tag = "op", rename_all = "snake_case")]` (`:60`), `pub enum DbRequest` (`:62`). 23 variants, declaration order below. No `remote`, no `WireCodec`, and NO hand-written `Serialize`/`Deserialize` impl for `DbRequest` exists in the file (the only hand-written serde items are the module-local helpers `deserialize_tx_isolation` `:41-46`, `default_query_version` `:47-50`, and the `record_id_wire` `with` module `:402-418` — field hooks, not trait impls). Snapshot entry: `docs/guide-docs/client-server-protocol-spec/wire-dictionary.json:8` (root list `:4-5`; the entry's own variant table agrees with the source below).
- Current named representation: internally tagged map `{op: "<snake_case variant name>", <fields by wire name>}` under `to_vec_named`; per-variant current named examples/round-trips pinned by `crates/query/shamir-query-types/src/wire/tests/db_message_tests.rs` (tests cited per variant below). Root-adjacent decode controls: string tag decodes today (`crates/query/shamir-query-types/src/wire/tests/wire_dictionary/wire_dictionary_decode_tests.rs:873-886`); externally tagged indexed enums decode integer variant indices (`:895+`).
- Variants in declaration order (zero-based id; U = unit, N = newtype, S = struct; fields listed with EXACT type and every serde attr; `default_query_version` is the helper at `db_message.rs:47-50`):

| id | variant | fields (exact types + attrs) | line | named test |
|---:|---|---|---|---|
| 0 | Ping (U) | — | `db_message.rs:64` | `decode_tests.rs:878-886` |
| 1 | WaitForVisibility (S) | 0 `query_version: u32` [attr `default = "default_query_version"` at `:67`]; 1 `db: String` [`:69`]; 2 `repo: String` [`:70`]; 3 `version: u64` [`:71`]; 4 `visibility_wait: VisibilityWait` [`:72`] | `:66-73` | `db_message_tests.rs:688` (`visibility_request_response_roundtrip_and_tags`) |
| 2 | Execute (S) | 0 `query_version: u32` [`default = "default_query_version"` `:80`]; 1 `db: String` [`:83`]; 2 `batch: BatchRequest` [`:85`] | `:78-86` | section 3 oracle (this doc); step-4 §3 round 4 |
| 3 | CreateScramUser (S) | 0 `name: String` [`:99`]; 1 `password: crate::auth::SecretString` [`:108`]; 2 `roles: Vec<String>` [`default` `:114`]; 3 `hmac: Option<String>` [`:119`] | `:96-120` | `db_message_tests.rs:449,468` |
| 4 | TxBegin (S) | 0 `query_version: u32` [`default = "default_query_version"` `:130`]; 1 `db: String` [`:133`]; 2 `repo: String` [`:135`]; 3 `isolation: Option<IsolationLevel>` [`default`, `skip_serializing_if = "Option::is_none"`, `deserialize_with = "deserialize_tx_isolation"` `:138-142`] | `:128-144` | `db_message_tests.rs:240,260` |
| 5 | TxExecute (S) | 0 `query_version: u32` [`default = "default_query_version"` `:151`]; 1 `db: String` [`:154`]; 2 `tx_handle: u64` [`:156`]; 3 `batch: BatchRequest` [`:158`] | `:149-159` | `db_message_tests.rs:282` |
| 6 | TxCommit (S) | 0 `query_version: u32` [`default = "default_query_version"` `:164`]; 1 `visibility_wait: Option<VisibilityWait>` [`default`, `skip_serializing_if = "Option::is_none"` `:167-168`]; 2 `db: String` [`:170`]; 3 `tx_handle: u64` [`:172`] | `:162-173` | `db_message_tests.rs:297,328` |
| 7 | TxRollback (S) | 0 `db: String` [`:178`]; 1 `tx_handle: u64` [`:180`] | `:176-181` | `db_message_tests.rs:297` (`tx_commit_and_rollback_request_tags`) |
| 8 | Repl (N) | 0 `ReplRequest` [`:187`] | `:187` | `repl_tests.rs:43,73,102` |
| 9 | ChangePasswordChallenge (S) | 0 `client_nonce_cp: Vec<u8>` [`with = "serde_bytes"` `:198`] | `:196-200` | unresolved: no per-variant request test found in `db_message_tests.rs` |
| 10 | ChangePasswordVerify (N) | 0 `ChangePasswordSecrets` [`:208`] | `:208` | `value_types/debug_redaction_tests.rs` (redaction; the file was listed but its per-field asserts not re-opened — unresolved detail) |
| 11 | SetSuperuser (S) | 0 `user: String` [`:225`]; 1 `on: bool` [`:227`]; 2 `hmac: Option<String>` [`:231`] | `:223-232` | `db_message_tests.rs:155` (`api_token_admin_wire_requests_and_responses_roundtrip` covers admin shapes; per-variant superuser assert unresolved) |
| 12 | SetReplicator (S) | 0 `user: String` [`:240`]; 1 `on: bool` [`:242`]; 2 `hmac: Option<String>` [`:245`] | `:238-246` | same as id 11 (unresolved per-variant) |
| 13 | CreateApiToken (S) | 0 `label: String` [`:251`]; 1 `ttl_secs: Option<u64>` [`default` `:253`]; 2 `mode: Option<ApiTokenMode>` [`:256`]; 3 `channels: Option<ApiTokenChannels>` [`:258`]; 4 `databases: Option<Vec<String>>` [`:260`]; 5 `for_user: Option<String>` [`:262`]; 6 `hmac: Option<String>` [`:264`] | `:249-265` | `db_message_tests.rs:23,73,155` |
| 14 | ListApiTokens (S) | 0 `for_user: Option<String>` [`:269`]; 1 `hmac: Option<String>` [`:271`] | `:267-272` | `db_message_tests.rs:155` |
| 15 | RevokeApiToken (S) | 0 `id: String` [`:276`]; 1 `hmac: Option<String>` [`:278`] | `:274-279` | `db_message_tests.rs:155` |
| 16 | RevokeUserTokens (S) | 0 `user: Option<String>` [`:283`]; 1 `hmac: Option<String>` [`:285`] | `:281-286` | `db_message_tests.rs:155` |
| 17 | CreateCursor (S) | 0 `query_version: u32` [`default = "default_query_version"` `:299`]; 1 `db: String` [`:302`]; 2 `query: ReadQuery` [`:305`]; 3 `page_size: u32` [`:308`] | `:297-309` | `db_message_tests.rs:509,541` |
| 18 | FetchNext (S) | 0 `cursor_id: CursorId` [`:316`]; 1 `page_size: Option<u32>` [`default` `:322`] | `:314-324` | `db_message_tests.rs:558,577,600` |
| 19 | CancelCursor (S) | 0 `cursor_id: CursorId` [`:334`] | `:332-335` | `db_message_tests.rs:618` |
| 20 | GetDdlOpStatus (S) | 0 `db: String` [`:344`]; 1 `repo: String` [`:346`]; 2 `table: String` [`:348`]; 3 `op_id: String` [`:350`] | `:342-351` | `request.rs:450-457` (client mapping; no unit round-trip test found in `db_message_tests.rs` — unresolved) |
| 21 | Status (U) | — | `:362` | `shell/commands/state.rs:7,22` (consumer doc); no unit round-trip test found in `db_message_tests.rs` — unresolved |
| 22 | GetRecord (S) | 0 `db: String` [`:375`]; 1 `repo: String` [`:377`]; 2 `table: String` [`:379`]; 3 `key: RecordId` [`with = "record_id_wire"` `:383`] | `:373-385` | `db_message_tests.rs:637` (`cursor_id_serializes_as_bare_integer_not_wrapped_object` is cursor-side; a dedicated GetRecord round-trip was not found — unresolved) |


### 1.2 DbResponse

- Definition: `db_message.rs` — `#[derive(Debug, Clone, Serialize, Deserialize)]` (`:421`), `#[serde(tag = "kind", rename_all = "snake_case")]` (`:422`), `pub enum DbResponse` (`:423`). 28 variants. NO hand-written `Serialize`/`Deserialize` impl for `DbResponse` exists in the file (again only the field-hook helpers named in 1.1). Snapshot entry: `wire-dictionary.json:662` (root list `:4-5`).
- Current named representation: `{kind: "<snake_case variant name>", <fields>}` under `to_vec_named` (producers `core.rs:573,616,841`; consumer `client.ts:316,323-336` checks `kind`).
- Variants in declaration order (same notation as 1.1):

| id | variant | fields (exact types + attrs) | line | named test |
|---:|---|---|---|---|
| 0 | Pong (U) | — | `:425` | `db_message_tests.rs:349` area (client ping match, `request.rs:349-350`); no dedicated unit test found — unresolved |
| 1 | VisibilityObserved (S) | 0 `version: u64` [`:428`]; 1 `visibility: VisibilityState` [`:429`] | `:427-430` | `db_message_tests.rs:688` |
| 2 | AsOfVisibilityTimeout (S) | 0 `code: String` [`:433`]; 1 `message: String` [`:434`]; 2 `requested: u64` [`:435`]; 3 `visible_through: u64` [`:436`]; 4 `blocking_version: u64` [`:437`] | `:432-438` | `db_message_tests.rs:328` area (visibility commit override; per-field asserts unresolved) |
| 3 | Batch (S) | 0 `response: BatchResponse` [`:442`] | `:440-443` | step-4 §3 round 4 oracle |
| 4 | UserCreated (S) | 0 `name: String` [`:447`]; 1 `user_id: Vec<u8>` [`with = "serde_bytes"` `:449`] | `:445-451` | hooks.txt row `DbResponse.variant.UserCreated.field.user_id with`; no unit round-trip test found — unresolved |
| 5 | SuperuserSet (S) | 0 `user: String` [`:456`]; 1 `on: bool` [`:458`] | `:454-459` | `db_message_tests.rs:155` family (per-variant assert unresolved) |
| 6 | ReplicatorSet (S) | 0 `user: String` [`:464`]; 1 `on: bool` [`:466`] | `:462-467` | same as id 5 (unresolved per-variant) |
| 7 | ApiTokenCreated (N) | 0 `crate::auth::token_admin::CreatedApiToken` [`:469`] | `:469` | `db_message_tests.rs:73` (`api_token_response_secret_is_once_and_list_is_secret_free`) |
| 8 | ApiTokensListed (S) | 0 `tokens: Vec<ApiTokenView>` [`:473`] | `:471-474` | `db_message_tests.rs:73,155` |
| 9 | ApiTokenRevoked (U) | — | `:476` | `db_message_tests.rs:155` family (per-variant unresolved) |
| 10 | ApiUserTokensRevoked (S) | 0 `count: u64` [`:480`] | `:478-481` | `db_message_tests.rs:155` family (per-variant unresolved) |
| 11 | ActivityPage (S) | 0 `page: ActivityPage` [`:489`] | `:486-490` | `request.rs:693-724` (client mapping `DbResponse::ActivityPage`) |
| 12 | ShapeStatsPage (S) | 0 `page: ShapeStatsPage` [`:497`] | `:495-498` | `request.rs:738-767` |
| 13 | ShapeStatsReset (U) | — | `:503` | `request.rs:780-808` |
| 14 | Error (S) | 0 `code: String` [`:545`]; 1 `message: String` [`:547`] | `:507-548` | error producer `core.rs:566-575`; code vocabulary doc `:508-544` |
| 15 | TxOpened (S) | 0 `tx_handle: u64` [`:555`]; 1 `snapshot_version: u64` [`:557`]; 2 `isolation: String` [`:559`] | `:553-560` | `db_message_tests.rs:367` |
| 16 | TxBatch (S) | 0 `response: BatchResponse` [`:566`] | `:564-567` | `db_message_tests.rs:564` area (named round-trip unresolved per-variant) |
| 17 | TxCommitted (S) | 0 `transaction: TransactionInfo` [`:572`] | `:570-573` | `db_message_tests.rs:388,410` |
| 18 | TxRolledBack (S) | 0 `tx_handle: u64` [`:577`] | `:575-578` | `db_message_tests.rs:439` |
| 19 | Repl (N) | 0 `ReplResponse` [`:582`] | `:582` | `repl_tests.rs:120,167,197,219` |
| 20 | ChangePasswordChallenge (S) | 0 `server_nonce_cp: Vec<u8>` [`with = "serde_bytes"` `:588`]; 1 `salt: Vec<u8>` [`with = "serde_bytes"` `:591`]; 2 `kdf_memory_kb: u32` [`:594`]; 3 `kdf_time: u32` [`:596`]; 4 `kdf_parallelism: u32` [`:598`]; 5 `kdf_argon2_version: u8` [`:600`] | `:586-601` | no unit round-trip test found in `db_message_tests.rs` — unresolved |
| 21 | ChangePasswordOk (U) | — | `:604` | no unit round-trip test found — unresolved |
| 22 | CursorPage (S) | 0 `cursor_id: CursorId` [`:613`]; 1 `page: QueryResult` [`:616`]; 2 `has_more: bool` [`:620`] | `:610-621` | `db_message_tests.rs:645` |
| 23 | CursorClosed (S) | 0 `cursor_id: CursorId` [`:626`] | `:624-627` | `db_message_tests.rs:668` |
| 24 | DdlOpStatus (S) | 0 `status: Option<crate::read::DdlOpStatus>` [`:634`] | `:632-635` | `request.rs:450-457` |
| 25 | CancelOutcome (S) | 0 `outcome: CancelOutcome` [`:639`] | `:637-640` | `request.rs:835-842` |
| 26 | Status (S) | 0 `status: OperatorStatus` [`:645`] | `:643-646` | `shell/commands/state.rs:7` consumer |
| 27 | Record (S) | 0 `record: QueryRecord` [`:653`] | `:651-654` | `shell/commands/state.rs:22` consumer |

### 1.3 Replication frames: ReplRequest / ReplResponse — already converted

- `crates/query/shamir-query-types/src/wire/repl.rs:32-35`: `#[derive(Debug, Clone, PartialEq, Eq, WireCodec)]`, `#[serde(remote = "Self", tag = "repl_op", rename_all = "snake_case")]`, `#[wire_codec(crate = "crate")]`. Variants: `Hello` id 0 (struct: `proto_ver`, `node_id`, `capabilities: Option<Vec<String>>` default+skip, `repl.rs:36-48`), `Pull` id 1 (struct: `db`, `repo`, `from_version`, `limit`, `wait_ms` skip-None `repl.rs:62`, `capabilities` skip-None `repl.rs:67`) (`repl.rs:49-72`). Current named shape: `{"repl_op": "hello", "proto_ver": .., "node_id": ..}` and `{"repl_op": "pull", ..}` (internally tagged derive; pinned by the tag-reading helper `crates/query/shamir-query-types/src/wire/tests/repl_tests.rs:24-31`).
- `ReplResponse` `repl.rs:104-108`: `WireCodec` + `remote = "Self"` + tag `repl_kind`. Variants: `Hello` id 0 (`leader_epoch`, `repos: Vec<ReplRepoInfo>`, `repl.rs:109-116`), `Pull` id 1 (`leader_epoch`, `events: Vec<u8>` with `with = serde_bytes` at `repl.rs:123`, six optional skip-None fields `repl.rs:127-139`), `Error` id 2 (`leader_epoch`, `code`, `message`) (`repl.rs:141-150`). Named shape `{"repl_kind": "hello"|"pull"|"error", ..}` (tag helper `repl_tests.rs:33-41`).
- Numeric grammar (generated by the same derive; encode unit arm `crates/query/shamir-wire-derive/src/lib.rs:121`, decode map/unit arms `lib.rs:152,226-230,236-240`): all six variants across both enums carry payloads, so each is a one-entry map `{id: payload}`; e.g. numeric `ReplRequest::Hello` is `{0: {0: proto_ver, 1: node_id, 2: capabilities?}}` with the skip-None hole at field 2, and numeric `ReplResponse::Error` is `{2: {0: leader_epoch, 1: code, 2: message}}`.
- `ReplRepoInfo` (`repl.rs:73-103`) is a plain derived struct (indexed container; nine optional skip-None fields at `repl.rs:84-95` and a defaulted `publications` vector at `repl.rs:98`).
- Ledger state: neither name appears in any pending shard (`crates/query/shamir-query-types/src/wire/tests/wire_dictionary/ledger/shards/step_3.txt` … `step_7.txt`); the detector accepts the `WireCodec` derive in the pinned definition file as proof (`detector.rs:130-175`).
- Producers/consumers: client `crates/client/shamir-client/src/client/api/request.rs:404-417` (`pub async fn repl`, sends `DbRequest::Repl(req)`, matches `DbResponse::Repl(r)`). Leader side: the request arrives through the same root decode (`core.rs:564-566`), dispatch at `crates/server/shamir-server/src/engine/db_handler/handler/core.rs:738-740`, entry `handle_repl` at `crates/server/shamir-server/src/engine/db_handler/handlers/repl_handler.rs:85-87`. Follower side: `crates/server/shamir-sync/src/sync/replication/transport/wire_source.rs:42-56,69` calls the client `repl` API; the pull loop matches `ReplResponse::{Pull,Error,Hello}` at `crates/server/shamir-sync/src/sync/replication/follower_loop/loop_body.rs:506,517,551` and decodes the nested event payload with `rmp_serde::from_slice` at `loop_body.rs:591` (a separate named codec for `Vec<ReplicatedEvent>`, outside the dictionary).
- Tests: `crates/query/shamir-query-types/src/wire/tests/repl_tests.rs` — 8 tests at `:43,73,102,120,167,197,219,244` (hello/pull request and response round-trips, error response, additive capabilities).

### 1.4 Push envelopes: PushEnvelope / PushKind (subscriptions and changefeed pushes)

- `PushKind`: `crates/net/shamir-connect/src/common/messages/push_envelope.rs:7-18` — `#[serde(rename_all = "snake_case")]` (`:7`), externally tagged (NO `tag` attribute), unit variants in order: `Event` 0 (`:10`), `Gap` 1 (`:12`), `SlowConsumer` 2 (`:14`), `Ready` 3 (`:16`), `Closed` 4 (`:18`). Current named wire shape: a derived externally tagged UNIT variant serializes as its variant name string, so `to_vec_named` emits `"event"` / `"gap"` / `"slow_consumer"` / `"ready"` / `"closed"` — this is the derive-plus-rmp behaviour for `serialize_unit_variant` (byte form NOT captured at runtime in this session; it is stated from the derive at `push_envelope.rs:6-8` and serde's external-tag unit-variant rule).
- `PushEnvelope` `push_envelope.rs:24-44`: plain derived struct, fields in order: 0 `push: PushKind` (`:26`), 1 `sub: u64` (`:28`), 2 `seq: u64` (`:30`), 3 `data: Option<Vec<u8>>` (`default`, skip-None, `with = serde_bytes`, bin encoding, `:33-35`), 4 `gap_at: Option<u64>` (skip-None, `:37-39`). Current named shape: `{"push":"event","sub":..,"seq":..,"data":<bin>}` with `data`/`gap_at` omitted when `None`.
- Server producers: `crates/server/shamir-server/src/engine/subscriptions/flow/push.rs:22-33` (borrowing `PushEnvelopeRef` with the identical field set, encoded named at `push.rs:117`), slow-consumer push at `push.rs:110-127`; Gap producer at `crates/server/shamir-server/src/engine/subscriptions/core/bridge.rs:460-467` (`to_vec_named` at `:465`), Ready at `:613`, Closed at `:675`.
- Client consumer: the demux reader parses the transport envelope and extracts the push at `crates/client/shamir-client/src/client/session/mux/reader.rs:37-57` (`IncomingEnvelope`) and `:58-83` (`decode_frame`, push arm `:74-81`); routing to subscriptions at `crates/client/shamir-client/src/client/subscription/registry.rs:105-117`. TS client routes `frame.push` at `client.ts:346-349`.
- Tests: `crates/net/shamir-connect/src/common/tests/message_tests/push_envelope_tests.rs` (4 tests).
- Crate fact that constrains conversion: `shamir-connect` does NOT depend on `shamir-query-types` (`crates/net/shamir-connect/Cargo.toml` shamir dependencies list only `shamir-tunables`, `Cargo.toml:51`), so the `WireCodec` derive — whose generated code references `::shamir_query_types::wire::codec::is_wire_mode()` (`crates/query/shamir-wire-derive/src/lib.rs:75-77`) — cannot be applied here without either adding the dependency or a crate-path override. `PushEnvelope` is a struct, not a tagged enum, so the derive would not apply anyway.

### 1.5 Boundary wrappers (transport envelopes)

- `RequestEnvelope` / `RequestEnvelopeRef` / `RequestEnvelopeView` (`crates/net/shamir-connect/src/common/messages/envelope.rs:70-129`): fields `sid` (renamed, `serde_bytes`), `rid` (renamed, default), `req` (renamed, `serde_bytes`); the body is an opaque byte slice encoded/decoded by `to_vec_named`/`from_slice` (`envelope.rs:105-127`).
- `ResponseEnvelope` `envelope.rs:145-176` (`rid` skip-None, `res` as `serde_bytes`; `to_msgpack`/`from_msgpack` named at `:166-175`) and `ErrorEnvelope` `envelope.rs:178-211` (`rid` skip-None, `error: String`).
- These wrappers stay NAMED by design (brief section 2 non-goals; the body bytes are the numeric layer). The client's demux envelope is `IncomingEnvelope` (`reader.rs:37-57`), a local named view whose `res`/`push`/`error` fields are extracted with `deserialize_present`.

## 2. Numeric grammar of the roots

### 2.1 Ids and shapes

Ids are the zero-based declaration indices; the derive enumerates variants and casts the position to the id (`crates/query/shamir-wire-derive/src/lib.rs:117-119` encode arms, `:148-150` decode arms). Payload variants are one-entry maps `{id: payload}`; a struct-variant payload is a generated payload struct with the copied field attributes encoded as a numeric-key map (`lib.rs:64-114`). Unit variants encode as a BARE unsigned id (`serialize_u64(#id)`, `lib.rs:121`) and decode from a bare id (`lib.rs:226-230`) or from `{id: nil}` (section 2.2).

- `[0x63]` → `InvalidIdentifier`: a bare id that no unit variant owns is a typed identifier error, so the bare-unit grammar is bounded by the variant count, not open-ended (`typed_error_contract.rs:17`, expectations at `:1-7`).
- `[0x01]` → `InvalidShape`: a bare id of a PAYLOAD variant is rejected (`typed_error_contract.rs:18`) — a client cannot smuggle a struct payload by accident.
- `[0xd0, 0x00]` and `[0x81, 0xd0, 0x00, 0xc0]` → `InvalidIdentifier`: signed markers are refused even when they carry a valid id (`typed_error_contract.rs:14,22`; the visitor rejects every `visit_i*`, `crates/query/shamir-wire-derive/src/lib.rs:231-235`).
- `[0x81, 0xa1 x, 0xc0]` → `InvalidIdentifier`: string identifiers are refused (`typed_error_contract.rs:16`; `StrictIds` rejects `visit_str`/bytes, `crates/query/shamir-query-types/src/wire/codec/strict_ids.rs:67-80`).
- `[0x82, 0x00, 0xc0, 0x01, 0xc0]` → `MultipleEntries`, `[0x80]`/`[0xc0]`/`[0xa1 x]` → `InvalidShape`, `[0x90]` → `InvalidShape` (top-level array rejected): one-entry-map enforcement (`typed_error_contract.rs:11-13,19-21`).
- Multiple/unknown/second-entry checks live in the generated `visit_map` (`lib.rs:236-240`) and the shared constants (`crates/query/shamir-query-types/src/wire/codec/external_enum.rs:1-5`).

### 2.2 The root unit-variant representation — what the strict decoder and typed errors say today

The merged derive is decisive, and the behaviour is pinned by checked-in tests:

- ENCODE: a unit variant is a BARE unsigned id. The unit encode arm is `Self::#variant_name => serializer.serialize_u64(#id)` (`crates/query/shamir-wire-derive/src/lib.rs:121`); the toy-enum byte tables encode `Stop`/`Unit` as the single byte `0x00` (`crates/query/shamir-query-types/src/wire/codec/tests/derive/codec_derive_tests.rs:153,196`). So `DbRequest::Ping` (id 0), `DbRequest::Status` (id 21), and `DbResponse::{Pong 0, ApiTokenRevoked 9, ShapeStatsReset 13, ChangePasswordOk 21}` encode as bare ids (`db_message.rs:64,362,425,476,503,604`).
- DECODE accepts BOTH forms for a unit variant: (a) a bare id through `visit_u64` and the generated `unit_arms` (`lib.rs:226-230`); (b) the one-entry map `{id: nil}` through `visit_map` (`lib.rs:236-240`) whose unit arm reads the value with `map.next_value::<()>()` (`lib.rs:152`) — rmp delivers msgpack `nil` as `visit_unit` (`rmp-serde-1.3.1/src/decode.rs:510`), which serde's `()` visitor accepts. Form (b) is pinned by `codec_derive_tests.rs:265` (`wire_decode::<Recursive>(&[0x81, 0x00, 0xc0]).unwrap()`).
- Typed-error boundaries today (shared table `typed_error_contract.rs:9-23`, applied to every derived toy at `codec_derive_tests.rs:256-273`; the per-case list is in section 2.1).

Owner question (Q1): design 3.6 says `{id: nil}` at DB/replication roots; the code emits and pins the BARE id as canonical while keeping `{id: nil}` decodable. Recommendation: keep the derive (bare canonical), amend 3.6's wording; no `{id: nil}`-only mode exists in the code.

Strict-decoder plumbing: `StrictIds` forwards `deserialize_identifier` to an unsigned-only visitor (`strict_ids.rs:41-80`) and wraps enum access so a string tag is `"StrictIds: identifier rejected: string enum tag"` (`strict_ids.rs:110-134`); `wire_decode` maps these to `StrictIdsError::InvalidIdentifier` through `map_decode_error` (`crates/query/shamir-query-types/src/wire/codec/entry.rs:63-97`).

### 2.3 Omitted fields (`where: None` and friends)

A `skip_serializing_if` field keeps its declaration index; the adapter's `skip_field` advances the counter without writing (`crates/query/shamir-query-types/src/wire/codec/indexed_keys.rs:92-99`). The map header length is computed by the derive excluding skipped fields (brief 3.3), so `ReadQuery.where` (field 2) and `QueryEntry.when` (field 3) leave a numeric hole: a read with `where: None` emits keys `{0, 1}` and never renumbers `pagination` to 2. On decode, `default` attributes fill omitted fields (`read_query.rs:21-22`). A `None` that IS present decodes as `nil` (`deserialize_option` passthrough with `visit_none`/`visit_unit`, `strict_ids.rs:159-176`). `DbRequest::TxCommit.visibility_wait` and `FetchNext.page_size` behave identically (`db_message.rs:167,318-319`).

### 2.4 Named-equality oracle per root

For each root R in {`DbRequest`, `DbResponse`, `ReplRequest`, `ReplResponse`, `PushEnvelope` (+ its nested `PushKind`), and each transport wrapper kept named}, with a fixed set of representative values `v`:

1. BYTE oracle (required): `to_vec_named(v) == to_vec_named(wire_decode::<R>(wire_encode(v)).unwrap())` — the numeric round-trip must re-encode to byte-identical NAMED output. This is the primary equality because it needs no trait on R. Pinned precedent: `codec_derive_tests.rs:151-219` derives its per-variant expectations as `(value, named_twin, numeric_bytes)` triples and asserts named twin bytes (named-equivalence tables at `codec_derive_tests.rs:151,194,221`).
2. VALUE oracle (secondary): `wire_decode::<R>(wire_encode(v))` equals `v` value-for-value. Today this needs a comparison trait: `DbRequest` derives only `Debug, Clone` (`db_message.rs:59`) and `DbResponse` likewise (`db_message.rs:421`); `ReplRequest`/`ReplResponse`/`ReplRepoInfo` derive `PartialEq, Eq` (`repl.rs:32,104,73`); `PushEnvelope`/`PushKind` derive `PartialEq` (`push_envelope.rs:6,23`). For the two DB roots the tests compare WITHOUT adding a code change by (a) using the byte oracle of (1), and (b) `matches!`-pattern destructuring per variant as `db_message_tests.rs` already does (e.g. `:23-45` matches the decoded `DbRequest::CreateApiToken { .. }` fields; `:349-350` matches `DbResponse::Pong`). Adding `PartialEq` is a POSSIBLE round-6.1 convenience, not a design prerequisite.
3. Negative controls: `wire_decode::<R>(to_vec_named(v))` FAILS (strict identifier rejection, `strict_ids.rs:67-80,110-134`), and `from_slice::<R>(wire_encode(v))` fails on the tagged roots (buffered integer tag key never matches the string tag — observed mechanism at `wire_dictionary_decode_tests.rs:860-867`).

Round 2's GO/NO-GO gate table (brief I-2) extends to the attribute combinations of the roots: `default`, `skip_serializing_if`, `deserialize_with` (`TxBegin.isolation`, `db_message.rs:138-142`), `with` (`serde_bytes`, `record_id_wire`) — the derive's allowed field-attribute set is exactly `rename|alias|default|skip_serializing_if|deserialize_with|serialize_with|with|skip` (`crates/query/shamir-wire-derive/src/analyze.rs:125-141`), so every field of both DB roots qualifies. `PushEnvelope`/`PushKind` are outside the derive (section 2.5); their oracle is the same three-part form applied through the adapter path once a conversion home exists (owner Q2).

### 2.5 Mechanism per root, from `analyze.rs` as merged

The derive has TWO accepted shapes today: (a) `remote = "Self"` + `tag` (the named path stays the hidden remote derive), and (b) `#[wire_codec(named_with = "module_path")]` (the named path calls `module_path::serialize`/`deserialize`; no remote enum is generated). Evidence: `analyze.rs:12` (`named_with` field), `:27` (parsed from the attrs), `:44` (remote value free when `named_with`), `:65-72` (mutual-exclusion error), `:79-82` (tag/remote required only when `named_with` is absent), `:199` (parser); `lib.rs:7,16` (docs), `:48-56` (named branch dispatch), `:57-64` (remote definition only when `named_with` is none).

- `DbRequest`, `DbResponse`: use shape (a): `#[derive(WireCodec)]` + `#[serde(remote = "Self", tag = ..., rename_all = "snake_case")]` + `#[wire_codec(crate = "crate")]`, exactly the pattern already merged on `ReplRequest`/`ReplResponse` (`repl.rs:32-35`) and `SelectItem` (`crates/query/shamir-query-types/src/read/core/select.rs:61-69`). Rationale from `analyze.rs`: the derive requires tag+remote when `named_with` is absent (`analyze.rs:79-82`), rejects untagged/flatten/transparent/conversion attributes (`analyze.rs:49-53,68-70`), rejects tuple-variant shapes, newtype payload attributes and direct newtype recursion (`analyze.rs:87-116`), and allows only `rename|alias|default|skip_serializing_if|deserialize_with|serialize_with|with|skip` on struct-variant fields (`analyze.rs:125-141`). Both roots satisfy all of it: unit/newtype/struct variants only, allowed field hooks only (`with` for serde_bytes and `record_id_wire`, `deserialize_with` on `TxBegin.isolation`). The generated named branch forwards to the remote derive (`lib.rs:49-50`), keeping today's named bytes untouched; the numeric branch is the generated map grammar.
- `ReplRequest`, `ReplResponse`: already converted (1.3); step 6 adds only oracles.
- `PushEnvelope`/`PushKind`: NOT derivable. `PushKind` is externally tagged (no `tag`), which `analyze` rejects (`analyze.rs:79-81` — tag required when neither untagged nor `named_with`); `PushEnvelope` is a struct (derive rejects non-enum input, `analyze.rs:21-22`). Mechanism: encode `PushEnvelope` through `IndexedKeys` (plain struct = numeric field map; `PushKind` under the adapter emits a bare unit id via `serialize_unit_variant`, `indexed_keys.rs:325-329`) and decode through `StrictIds` (a derived externally tagged enum accepts a bare unit id via `visit_u64` and `{id: payload}` under `StrictIds::deserialize_enum`, `strict_ids.rs:110-134`). This needs either a `wire_encode`-reachable path in shamir-connect (dependency question, Q2) or a small hand-written mode-aware pair. The `data`/`gap_at` skip-None holes keep indices 3 and 4.
- `named_with` (shape b) is the committed mechanism for `BatchOp` (step 4 §6 item 2) and already exists in the derive (`analyze.rs:12,27,199`; `lib.rs:48-56`). `DbRequest`/`DbResponse` do not need it: their named path is the plain derived internally-tagged form, which the remote derive reproduces exactly.
- Boundary envelopes (1.5): stay named; no numeric grammar.
- Ledger acceptance today (this is what a round must satisfy to leave a shard): the detector marks a type converted when (i) the PINNED DEFINITION FILE carries a `WireCodec` derive TOGETHER WITH exactly one of `serde remote = "Self"` or `wire_codec(named_with = ..)` — one half alone or both together are errors (`detector.rs:144-175`), or (ii) a COMPLETE manual pair — a `Serialize` impl and a `Deserialize` impl for the type that each call `is_wire_mode()` — is found outside `src/wire/tests` (`detector.rs:73-104` collects the calls via `WireModeCall` at `:401-411`, `:177-178` requires both halves). TableRef, ListActivityReq, ListShapeStatsReq and ResetShapeStatsReq are converted by route (ii) (`ops/table_ref.rs:46,63`; `admin/activity/list_activity_req.rs`; `admin/shape_stats/{list_shape_stats_req.rs,reset_shape_stats_req.rs}`), while the tagged enums of the read/admin lines (e.g. `select.rs:61-69`, `read/clause/limit.rs`, `ops/batch/vis/visibility_state.rs`, `admin/activity/activity_row.rs`, `admin/types/schema_migration/model/operation.rs`, `read/filter/fn_call.rs`) are converted by route (i).

## 3. The Execute exact-byte oracle (hand calculations)

Example (all values chosen to be computable; ids from the step documents and declaration order):

- `DbRequest::Execute { query_version: 4, db: "db0", batch }`.
- `batch = BatchRequest { id: QueryValue::Null, name: None, transactional: false, isolation: None, durability: None, index_visibility: None, visibility_wait: None, queries: {"r": READ, "i": INSERT}, return_all: false, return_only: None, limits: BatchLimits::default(), interner_epochs: empty, result_encoding: ResultEncoding::Name }`.
- `READ = QueryEntry { op: BatchOp::Read(ReadQuery { from: TableRef{repo:"main", table:"users"}, select: Select::default(), where: None, ... all defaults }), return_result: true, after: [], when: None, abort_on_skip: false }` (BatchOp::Read id 0, `batch_op.rs:54-56` + snapshot `ops` array order).
- `INSERT = QueryEntry { op: BatchOp::Insert(InsertOp { insert_into: TableRef{main,"users"}, values: [QueryValue::Map{"qty": Int(1)}], records_idmsgpack: empty (skip), select: None (skip) }), return_result: true }` (BatchOp::Insert id 1).

Merged-code grammar facts used (verified in this tree): `QueryValue::Null` serializes as `nil` (`0xc0`) via the hand-written unit arm (`crates/foundation/shamir-types/src/types/value.rs:63-64`); alias keys stay strings and QueryValue data is terminal; `TableRef` wire mode serializes a bare table string for repo `main`, else the two-element `(repo, table)` array — an explicit `is_wire_mode()` branch (`crates/query/shamir-query-types/src/ops/table_ref.rs:44-57`) and the wire visitor accepts exactly a string or a two-string array (`table_ref.rs:119-160`); `Select` is a plain derived struct `{items: Vec<SelectItem>, distinct: bool}` (`crates/query/shamir-query-types/src/read/core/select.rs:20-29`), ids 0/1 under the adapter; `SelectItem` is `WireCodec` + `remote = "Self"` (merged; `select.rs:61-69`); `ReadQuery` is a plain derived struct, ids 0-9 with skips (`read_query.rs:15-44`); `InsertOp` is a plain derived struct, ids 0-3 (`crates/query/shamir-query-types/src/ops/write/types.rs:84-110`); `BatchLimits` ids 0-9 and defaults 50,10,30,10485760,4,1000,10000,1000000,100000,1000000 (`crates/query/shamir-query-types/src/ops/batch/req/batch_limits.rs:41-99,102-130`); `BatchRequest` ids 0-12 with skips at 1,3,4,5,6,9,11 (`batch_request.rs:60-176`); `DbRequest::Execute` id 2 with payload ids 0,1,2; the named `BatchOp::Read/Insert` serializer forwards the payload map verbatim (`batch_op.rs:266-267`); `QueryEntry` still flattens `op` today (`query_entry.rs:39-49`), which is what the named bytes below show.

STILL-PENDING grammar (proposals, not merged code): the numeric `QueryEntry` frame `{0: op, 1: return_result}` and the numeric `BatchOp` frames `{0: ReadQuery}` / `{1: InsertOp}` follow the step-4 document's proposed grammar (`docs/dev-artifacts/design/wire-dict-2-step-4-grammar.md` §2 table and its `82 00 81 59 07 01 c3` example; §6 item 2) because `batch_op.rs` and `query_entry.rs` carry no `WireCodec`/`is_wire_mode` today and both names sit in `shards/step_4.txt`. The step-4 documents' `TableRef` numeric form (bare string / two-element array, no tags) is what the merged code implements (`table_ref.rs:44-57,119-160`).

### 3.1 Named bytes (`rmp_serde::to_vec_named`)

Root internally-tagged map (4 entries; fixstr lengths checked by hand):

```
84
  a2 6f 70                      "op"
  a7 65 78 65 63 75 74 65       "execute"
  ad 71 75 65 72 79 5f 76 65 72 73 69 6f 6e   "query_version"
  04
  a2 64 62                      "db"
  a3 64 62 30                   "db0"
  a5 62 61 74 63 68             "batch"
  86
    a2 69 64                    "id"      -> c0                      (QueryValue::Null)
    ad 74 72 61 6e 73 61 63 74 69 6f 6e 61 6c "transactional" -> c2
    a7 71 75 65 72 69 65 73     "queries"
    82
      a1 72                     "r"
      83                        # flatten: op payload keys first, then return_result
        a4 66 72 6f 6d          "from"    -> a5 75 73 65 72 73       "users" (TableRef bare string)
        a6 73 65 6c 65 63 74    "select"
        82
          a5 69 74 65 6d 73     "items"   -> 90                      (empty)
          a8 64 69 73 74 69 6e 63 74 "distinct" -> c2
        ad 72 65 74 75 72 6e 5f 72 65 73 75 6c 74  "return_result" -> c3
      a1 69                     "i"
      83
        ab 69 6e 73 65 72 74 5f 69 6e 74 6f   "insert_into" -> a5 75 73 65 72 73
        a6 76 61 6c 75 65 73   "values"
        91
          81 a3 71 74 79 01    {"qty": 1}   (terminal user data)
        ad 72 65 74 75 72 6e 5f 72 65 73 75 6c 74 "return_result" -> c3
    aa 72 65 74 75 72 6e 5f 61 6c 6c  "return_all" -> c2
    a6 6c 69 6d 69 74 73        "limits"
    8a                          # BatchLimits, 10 entries
      ab 6d 61 78 5f 71 75 65 72 69 65 73 "max_queries" -> 32          (50)
      b4 6d 61 78 5f 64 65 70 65 6e 64 65 6e 63 79 5f 64 65 70 74 68 "max_dependency_depth" -> 0a
      b7 6d 61 78 5f 65 78 65 63 75 74 69 6f 6e 5f 74 69 6d 65 5f 73 65 63 73 "max_execution_time_secs" -> 1e
      af 6d 61 78 5f 72 65 73 75 6c 74 5f 73 69 7a 65 "max_result_size" -> ce 00 a0 00 00
      b1 6d 61 78 5f 6e 65 73 74 69 6e 67 5f 64 65 70 74 68 "max_nesting_depth" -> 04
      ae 6d 61 78 5f 69 74 65 72 61 74 69 6f 6e 73 "max_iterations" -> cd 03 e8
      b1 6d 61 78 5f 74 6f 74 61 6c 5f 71 75 65 72 69 65 73 "max_total_queries" -> cd 27 10
      ae 6d 61 78 5f 74 6f 74 61 6c 5f 77 6f 72 6b "max_total_work" -> ce 00 0f 42 40
      ad 6d 61 78 5f 70 61 67 65 5f 73 69 7a 65 "max_page_size" -> cd 01 86 a0
      aa 6d 61 78 5f 6f 66 66 73 65 74     "max_offset" -> ce 00 0f 42 40
    af 72 65 73 75 6c 74 5f 65 6e 63 6f 64 69 6e 67 "result_encoding"
      81 a4 6e 61 6d 65 c0      {"name": nil}   (externally tagged derived enum)
```

### 3.2 Numeric bytes (`wire_encode` through `WireCodec` + `IndexedKeys`)

VALIDITY: the root frame, `BatchRequest`, `BatchLimits`, `ReadQuery`, `Select`, `TableRef` and `InsertOp` frames follow from merged code (see the facts list above). The `QueryEntry` and `BatchOp` one-entry frames are the step-4 PROPOSED grammar (both names pending in `shards/step_4.txt`; `query_entry.rs:41` still flattens) — they become observable only after step 4 merges. `where: None` and the other skipped fields leave holes (`BatchRequest` ids 1,3,4,5,6,9,11 absent; `ReadQuery` ids 2-9 absent; `InsertOp` ids 2,3 absent; `QueryEntry` ids 2,3,4 absent):

```
81                              # root enum: one-entry map {2: payload}
  02
  83                            # Execute payload struct, fields 0,1,2
    00 04
    01 a3 64 62 30              "db0"
    02                          # batch
    86                          # BatchRequest, 6 serialized fields
      00 c0                     id: QueryValue::Null (terminal unit)
      02 c2                     transactional
      07                        queries (aliases stay STRINGS)
      82
        a1 72                   "r"
        82                      # QueryEntry numeric: {0: op, 1: return_result}
          00 81 00              op -> {0: ReadQuery}
            82                  # ReadQuery: fields 0,1 only
              00 a5 75 73 65 72 73      from: "users" (TableRef main)
              01 82 00 90 01 c2         select: {0: [], 1: false}
          01 c3                 return_result
        a1 69                   "i"
        82
          00 81 01              op -> {1: InsertOp}
            82                  # InsertOp: fields 0,1
              00 a5 75 73 65 72 73
              01 91 81 a3 71 74 79 01   values: [{"qty":1}]
          01 c3
      08 c2                     return_all
      0a                        limits
      8a
        00 32  01 0a  02 1e
        03 ce 00 a0 00 00
        04 04
        05 cd 03 e8
        06 cd 27 10
        07 ce 00 0f 42 40
        08 cd 01 86 a0
        09 ce 00 0f 42 40
      0c 00                     result_encoding: ResultEncoding::Name -> bare unit id 0
```

Control predictions (hand-derived; grounded in the observed integer-key behaviour of `wire_dictionary_decode_tests.rs:860-867`, where an integer tag key inside the internally tagged named decode buffers as content and fails with "missing field `op`"): the root `Ping` encodes as the single byte `00` (unit arm `lib.rs:121`); `DbResponse::Pong` as `00`; `from_slice` of the numeric root bytes fails with "missing field `op`" (the buffered integer key never matches the string tag, same mechanism as `wire_dictionary_decode_tests.rs:860-867`); `wire_decode` of the named root bytes fails with `InvalidIdentifier` (string identifier, `strict_ids.rs:67-80`). Both directions are part of the round oracle.

### 3.3 Pending payload types per root (closed boundaries)

Per the ledger shards (`.../ledger/shards/step_3.txt`, `step_4.txt`, `step_5.txt`, `step_7.txt`) the payload types still pending when step 6 starts are: step 3 — `Filter`, `FilterValue`; step 4 — `BatchOp`, `QueryEntry`, `TransactionInfo`, `CancelRequestWire`, `CancelTxWire`, `CancelCursorAdminWire`; step 5 — `SecretString`, `FieldRuleDto`, `FieldRuleWire`; step 7 — the sixteen reply/persisted DTOs (`ExportPhase` … `SchemaMigrationStatusResult`). Terminals (`QueryValue`, `RecordId`, `QueryRecord`, `InsertedRecord`) are classified, not pending (`crates/query/shamir-query-types/src/wire/tests/wire_dictionary/ledger/wire_dictionary_ledger/core/status.rs:3-4`). Consequences for the roots:

- `DbRequest` closes over: `VisibilityWait` (converted, `crates/query/shamir-query-types/src/ops/batch/vis/visibility_wait.rs` carries `WireCodec`), `BatchRequest` (plain derived container — containers need no conversion edit, brief H finding 4) and `ReadQuery` (same), `IsolationLevel` (plain derived enum, indexed), `ReadQuery.where -> Filter` (PENDING step 3, `shards/step_3.txt`), `batch -> QueryEntry -> BatchOp` (PENDING step 4, `shards/step_4.txt`), `SecretString` password (terminal-classified scalar, raw string unchanged), `ChangePasswordSecrets`, `RecordId` (terminal, `status.rs:3-4`), `ReplRequest` (converted). The Execute oracle above is COMPLETE for the merged-code frames and PROPOSED for the two step-4 frames; an oracle that populates `where` or `when` must wait for step 3.
- `DbResponse` closes over: `BatchResponse` (converted container) with `transaction -> TransactionInfo` (PENDING step 4), the step-7 reply DTOs reached through `BatchOp` reply payloads (PENDING step 7), `QueryRecord`/`QueryResult.op_id` (`with` hook, converted container side), `OperatorStatus` and its `Status*` structs (derived, indexed).
- `ReplRequest`/`ReplResponse` close over `ReplRepoInfo` and `CreatePublicationOp` (plain derived; `repl.rs:98`).
- `PushEnvelope` closes over nothing beyond `PushKind` and terminal bin data.

Step 6 therefore starts only the ROOT files and their tests; any variant whose payload is pending keeps a ratcheted exclusion exactly as the BatchOp table does (step 4 §6 item 2).

## 4. Depth policy

Observed facts:

- `wire_decode` builds `rmp_serde::Deserializer::new` and never calls `set_max_depth` (`crates/query/shamir-query-types/src/wire/codec/entry.rs:47-60`); it performs NO `MAX_FILTER_DEPTH` validation of any kind — `wire_decode` only installs the mode guard, wraps `StrictIds`, and rejects trailing bytes (`entry.rs:40-61`). rmp-serde's default depth is 1024 (`rmp-serde-1.3.1/src/decode.rs:213,294`; `set_max_depth` at `:309`). In-repo precedent for setting it exists (`crates/client/shamir-client/src/interner_cache/ops.rs:725` sets 128; `crates/engine/shamir-engine-repo/src/seed/install/row.rs:17` sets 64), but NONE of the root decode paths sets it.
- The filter depth cap `MAX_FILTER_DEPTH = 64` (`crates/query/shamir-query-types/src/read/filter/filter_enum.rs:8-10`) is enforced ONLY by post-decode validation: `check_filter_depth`/`check_filter_value_depth` (`filter_enum.rs:227-279`) are called from engine batch validation at `crates/engine/shamir-engine/src/query/batch/exec/batch_validate.rs:228,231` (wrappers `:266-282`) — never by a decode entry.
- The only raw-bytes preflight is `validate_request_alias_caps` (`crates/query/shamir-query-types/src/ops/batch/req/options/wire_preflight.rs:124-127`): it caps ALIAS ENTRIES (`MAX_ALIAS_ENTRIES = BatchLimits::CEILING.max_queries`, `wire_preflight.rs:11`; loops `:69,112`), not nesting, and never touches filter depth.

Every production raw-decode entry that skips the validator, traced:

| # | entry | preflight? | depth check? | notes |
|---|---|---|---|---|
| 1 | native handler `core.rs:564-566` (`from_slice::<DbRequest>`) | alias caps only (`core.rs:564`) | none (rmp 1024) | `MAX_FILTER_DEPTH` runs later in the engine (`batch_validate.rs:228,231`) |
| 2 | token REST `http_rest/executor.rs:235-238` | alias caps only (`:235`) | none | same |
| 3 | token WS `token_loop.rs:343-350` | alias caps only (`:343`) | none | same |
| 4 | Rust client replies `request.rs:670,683` (`from_slice::<DbResponse>`) | NONE | none | peer-supplied bytes; shell inherits via the SDK |
| 5 | client token transport `client/transport/token/status.rs:35,64,87` | NONE | none | `DbResponse` + login error body |
| 6 | client demux `client/session/mux/reader.rs:64` (`Deserializer::new`, `IncomingEnvelope` `:37-57`, `decode_frame` `:58-83`) | NONE | none | decodes envelope fields + `PushKind`; `data` stays opaque bin |
| 7 | export receipts `client/session/mux/export.rs:195` | NONE | none | QueryValue boundary payload (terminal) |
| 8 | receipts helpers `client/shamir-client/src/receipts/schema_migration/status.rs:230`, `receipts/nested_receipt.rs:109` | NONE | none | QueryValue-boundary re-decodes (terminal data) |
| 9 | napi `shamir-client-node/src/client.rs:347,377` (`BatchRequest`, `ReplRequest` from a JS buffer) | NONE | none | JS-supplied bytes reach typed decode directly |
| 10 | follower replication `shamir-sync/src/sync/replication/follower_loop/loop_body.rs:591` (`from_slice` of peer event bytes) | NONE | none | separate named codec for `Vec<ReplicatedEvent>` |
| 11 | `wire_decode` itself `codec/entry.rs:47-60` | NONE | NONE — no `set_max_depth`, no `check_filter_depth` | the entry point step 6 will switch callers to |

SCRAM/handshake frames (`client/handshake/resume.rs:66,84,185`, `scram.rs:79,137`, `handshake/token/{bearer.rs:63,login_wire.rs:73}`, server `shamir-sync/src/sync/connection/handshake.rs:165,302`) also decode peer bytes without a validator, but they carry handshake DTOs, not the DB roots — listed for completeness, out of step-6 scope.

Assessment: the 1024 rmp default is ~16x the semantic filter cap (64). Deep frames are bounded today by rmp's `DepthLimitExceeded`, so nothing is unbounded, but the strict decode path interposes on every map/seq access (`strict_ids.rs:41-241`), so per-frame work grows with depth even when validation later rejects; entries 4-10 have NO semantic backstop before typed decode.

Options: (1) no change — cheapest, semantic caps stay post-decode; (2) `set_max_depth` to a protocol constant inside `wire_decode` only (in-repo precedent uses 64-128: `ops.rs:725`, `row.rs:17`); (3) per-root budgets — the strict decoder is context-free, so this needs hooks per converted type, real cost, no benefit over (2) because semantic validation still runs.

Recommendation: option 2 with 128 (matches the interner-cache precedent at `ops.rs:725`); semantic `MAX_FILTER_DEPTH` validation stays post-decode (`batch_validate.rs:228,231` unchanged). Three explicit classes result:

- **DB wire roots (need the guard):** entries 1-3 already have a semantic backstop AFTER decode (engine filter/value/pattern validation at `batch_validate.rs:228,231,266-282`), so the added rmp cap is a resource bound, not a correctness change; entries 4-6, 9-10 (client, napi, follower) have NO backstop before typed decode, so their decoders need either the same `set_max_depth` or an explicit owner decision to keep rmp 1024; `wire_decode` (entry 11) is the single place step 6 can add it for every converted path.
- **Handshake frames (out of step-6 scope):** the SCRAM/resume/token frames (`resume.rs:66,84,185`, `scram.rs:79,137`, `bearer.rs:63`, `login_wire.rs:73`, server `handshake.rs:165,302`) decode small fixed-shape DTOs, not the DB roots; their limits belong to the handshake tasks, not this step.
- **Opaque data (no identifier grammar, no guard needed):** `PushEnvelope.data` stays an opaque `serde_bytes::ByteBuf` in the demux (`reader.rs:58`) and a `Vec<u8>` bin field in the envelope (`push_envelope.rs:33-35`) — depth inside it is the inner codec's problem; the nested replication event decode (`loop_body.rs:591`, `Vec<ReplicatedEvent>`) is a separate named codec for self-describing event values, outside the protocol dictionary (brief section 2 non-goals), and is not made deeper by step 6.

## 5. Dependency-first conversion rounds (step 6)

Ledger mechanics used below: a named type must be Pending (in a shard), Converted, or Classified; the conversion proofs the detector accepts are (a) a `WireCodec` derive in the type's pinned definition file together with exactly one of `serde remote = "Self"` or `wire_codec(named_with = ..)` (`detector.rs:144-175`), or (b) a COMPLETE manual pair — `Serialize` and `Deserialize` impls that each call `is_wire_mode()` — in a file outside `src/wire/tests` (`detector.rs:73-104,177-178`); stale pending entries for converted types fail (`status.rs:101-121`); hooks of converted owners are filtered from the expected set (`container_coverage.rs` per the step-5 document). Shard edits, snapshot edits and `hooks.txt` edits travel in the same commit as the conversion.

Test-folder budget: `crates/query/shamir-query-types/src/wire/tests/` currently has exactly 7 entries (`db_message_tests.rs`, `mod.rs`, `repl_tests.rs`, `seed_identity_tests.rs`, `seed_subscription/`, `value_types/`, `wire_dictionary/`); `wire/codec/tests/` has 7; `wire/codec/tests/derive/` exists as a subfolder. New root tests therefore go into a NEW subfolder `wire/tests/roots/` (one `mod.rs` + per-round files, ≤7 entries) registered in `wire/tests/mod.rs`, or extend the existing roundtrip files only where a slot is free. `ops/batch/ops` and `ops/batch/req` are at the 7-entry limit (step 4 §6 item 9) — step 6 touches neither.

- **Round 6.1 — `DbRequest` (1 type).** Add `WireCodec` + `remote = "Self"` to `crates/query/shamir-query-types/src/wire/db_message.rs` (attribute set as in `repl.rs:32-35`). Files: `db_message.rs`; new `wire/tests/roots/db_request_wire_tests.rs` + `mod.rs`; `wire/tests/mod.rs`; snapshot; `shards/step_6.txt`; `hooks.txt` (the three `DbRequest.*` hook rows are retained by the derive's allowed set — `with`/`deserialize_with` are forwarded to the remote derive — so no hook row is removed). Oracle: named bytes of every current `db_message_tests.rs` fixture unchanged; numeric round-trip per variant; the unit variants encode `00` (Ping) and `15` (Status); negative controls through `wire_decode` using the shared `typed_error_contract` categories; `GetRecord.key` stays 16-byte bin; `TxBegin.isolation` numeric form {0|1|2} accepted, string refused.
- **Round 6.2 — `DbResponse` (1 type).** Same mechanism on `db_message.rs:421-423`. Oracle additionally: `Error` replies from the server remain NAMED until the caller migration (tasks #2063/#2064) flips the encoder — the reply encoder switch is NOT part of this step (step 4 §6 item 10).
- **Round 6.3 — root oracles (no type).** The full `Execute` byte strings of section 3 as a table test in `wire/tests/roots/execute_oracle_tests.rs`; `where: None` hole test; named-equality oracle of 2.4 for both roots (re-encode comparison, since `DbRequest` lacks `PartialEq`); ratcheted exclusions for `Filter`/`when` payloads if step 3 has not merged. Files: tests only + shard bookkeeping.
- **Round 6.4 — push envelopes (2 types, blocked on Q2).** `PushEnvelope`/`PushKind` in `crates/net/shamir-connect`: either add the `shamir-query-types` dependency and route producers through `wire_encode` (producers `push.rs:110-127`, `bridge.rs:460-467,613,675`; consumer `reader.rs:58-83` gains a numeric `PushEnvelope` decode alongside `IncomingEnvelope`), or hand-write the two-impl pair locally. Ledger caveat: the ledger corpus covers `shamir-query-types` only (`detector.rs:220-235` filter and `statuses()` corpus source), so these two types cannot enter the existing shards; they get a snapshot registry entry and their own tests under `crates/net/shamir-connect/src/common/tests/message_tests/`.
- **Round 6.5 — closure.** Remove `shards/step_6.txt` (the detector already proves both roots), confirm zero pending root identifiers, and add the old-protocol fixture note for WIRE-DICT-5 (a named client against a numeric server gets `DbResponse::Error{code:"invalid_request"}` — that is today's decode-failure mapping at `core.rs:566-575`; the same mapping serves the numeric refusal).

Rounds 6.1-6.3 are serial (same file, same shard); 6.4 is independent.

## 6. Owner questions

**Q1 — root unit-variant grammar.** Context: design 3.6 says `{id: nil}` at DB/replication roots; the merged derive emits and pins the BARE id as canonical and accepts both forms (section 2.2; `lib.rs:121` encode, `lib.rs:152,226-230,236-240` decode; `codec_derive_tests.rs:153,196,265`; contract `typed_error_contract.rs:17-18`). Options: (a) bare id canonical, `{id: nil}` tolerated (today's behaviour); (b) `{id: nil}` canonical, bare rejected at roots (needs a root-only wrapper, extra code and bytes, and would break the pinned test expectations); (c) same as (a) with explicit snapshot documentation. Recommendation: (a)/(c).

**Q2 — push envelope conversion home.** Context: `shamir-connect` lacks the `shamir-query-types` dependency (`Cargo.toml:51`), so `wire_encode`/`is_wire_mode` are unreachable there; producers encode named today (`push.rs:117`). Options: (a) add the dependency and use the codec entry points; (b) hand-written mode-aware pair inside shamir-connect with its own tiny guard; (c) keep pushes named and convert them in #2029 (the subscriber's request codec is known server-side, so mirroring is possible). Recommendation: (c) for step 6 — pushes ride outside the request/response codec mirror today, and a push whose codec mismatches the subscriber has no negotiation path yet; revisit in #2029 with the codec-capture rule of brief 3.6.

**Q3 — decode depth limit.** Context and options in section 4. Recommendation: `set_max_depth(128)` (owner picks the constant) inside `wire_decode` only.

**Q4 — DbRequest lacks `PartialEq`** (`db_message.rs:59` derives only `Debug, Clone`; `ReplRequest` has `PartialEq, Eq`, `repl.rs:32`). Section 2.4's byte oracle needs no trait; a `PartialEq` derive would only simplify the value oracle of 2.4(2) and is an OPTIONAL round-6.1 convenience, not a prerequisite. Recommendation: rely on the byte oracle + `matches!` destructuring (`db_message_tests.rs:23-45` precedent); add `PartialEq` only if the round wants value asserts for every variant.

**Q5 — who migrates the callers** (brief I-7, restated as a decision): server decode/reply to #2063/#2064, clients/shell/napi/TS to #2029/#2030; step 6 ships only entry points and types. Confirmed by the fact that all cited production callers still call `rmp_serde` directly (section 1).

### Most likely CI-failure open questions, ranked

1. **Round 6.1 attribute gate:** `remote = "Self"` on `DbRequest` with three distinct hook kinds in one enum (`deserialize_with` on `TxBegin.isolation` `db_message.rs:136-141`, `with = serde_bytes`, `with = record_id_wire`); the borrowed Ref payload struct strips `default|deserialize_with|alias` (`lib.rs:73-93`), and the spike proved `Filter`/`DbRequest` only on the old branch (brief H). A failure here blocks both roots. Next file: generated payload test for `TxBegin` in `wire/tests/roots/`.
2. **Execute oracle vs real encoder:** the step-4 spike's request oracles failed on hand-built constants (brief H "not established"); the section 3 numeric bytes depend on every child grammar being merged as documented (`QueryEntry` non-flatten helper, `TableRef` no-tag form, `BatchLimits` header length 10). Any deviation in step 3/4 merged code breaks the byte table. Next files: `ops/batch/ops/query_entry.rs`, `ops/table_ref.rs` as merged.
3. **Ledger/shard mechanics on `DbRequest`:** the detector's proof window (pinned file, `src/wire` only) plus the three `DbRequest.*` hook rows and the snapshot path pin must move atomically with round 6.1, or the ratchet fails (`status.rs:101-121`). Next files: `hooks.txt`, `shards/step_6.txt`, snapshot pin test `scan/wire_dictionary_scan_typegraph.rs`.

Claims not verified in this session (explicitly unresolved): the full field lists of `UserCreated` (`db_message.rs:445`+, body only partially viewed), `ApiTokensListed` (`:471`) and `CreateScramUser` field-level detail beyond the hooks.txt rows; the byte form of the named `PushKind` string (stated from the derive at `push_envelope.rs:6-8` and serde's external-tag unit rule, not captured at runtime); the TS push object shape beyond the `frame.push` routing at `client.ts:346-349`; napi's reply ENCODE path; shell golden fixtures. The root-adjacent decode controls of `wire_dictionary_decode_tests.rs:868-885` (string tag `"op":"ping"` decodes today) and `:895+` (externally tagged indexed enums decode integer variant indices, unit-only enums from a bare integer) were read and are the current-behaviour evidence for the pre-conversion wire.
