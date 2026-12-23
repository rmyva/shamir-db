# Bincode → Postcard migration design (revision 2)

**Status:** design-only proposal. Source audit against this checkout; reads/searches only, no cargo/build/test was run in this lane. This revision incorporates the independent source-audit findings: it adds previously missing call sites and durable families, corrects misattributed types and serde facts, replaces unsupported totals with a reproducible scanner definition, reclassifies the replication receipt as an active durable writer, resolves the lane-8/legacy-reader contradiction, and demotes the dependency candidate to "pending external registry/source verification".

## 1. Scanner, classification, and limits of the inventory

**Scanner (reproducible):** `rg -n 'bincode::(serialize|deserialize|serialize_into|deserialize_from|DefaultOptions::new|Options|to_bytes|from_bytes)' crates --glob '*.rs'`, plus the alias surfaces listed in §1.7. On this checkout the regex reports 239 matching lines across 71 `.rs` files. That number counts *regex lines*, not a completeness proof: it is textual, misses nothing only where the list below supplements it (turbofish forms, indirect codec-helper invocations, aliases, benches), and five of those lines are comments identified in §1.8. **Indirect helper use is distinguished from literal `bincode::` expressions throughout**: a call through `shamir_types::codecs::basic::{to_bytes,from_bytes}` or the golden test helpers is marked "indirect (helper)" and is owned by the lane that owns the helper's call sites.

Class key: **disk** = durable bytes in the on-disk store/WAL/snapshot; **transit** = bincode bytes as an inter-process/network payload (none found, §1.9); **test** = fixture/oracle only; **memory/test-only** = bench or in-memory-store fixture. Where a reviewer-supplied citation could not be confirmed at the stated path in this checkout, it is marked *unverified here* and left out of firm claims.

## 1.1 Durable on disk: WAL

| Site(s) (file:line) | Value; class | Current framing, checksum, version |
|---|---|---|
| `crates/storage/shamir-wal/src/entry/wal_entry_v2.rs:114,223-228,299,317,364-388` | `WalOpV2`, `WalEntryV2`; **disk**. 223-228 is the v1 legacy decode that tries TWO shadow shapes (`WalEntryV2LegacyPreHigh5`, `WalEntryV2LegacyPostHigh5`, declared 202-219) with strict fixint+reject-trailing options and refuses ambiguity. `encoded_len` (112-117, 297-302) is sizing only. | Body under `[magic "WAL2":4][version:u8][body]`; current version 3; reads v1 (two shadow shapes), v2, v3; all strict fixint/reject-trailing. Outer segment frame `[len u32 LE][payload][crc32 LE]` (`segment/wal_segment.rs:357-365`), frame reader caps at 64 MiB and checks CRC (`segment/frame_reader.rs:9-12,72-100`). CRC is framing-level; no body checksum. |
| `crates/storage/shamir-wal/src/entry/segment_meta.rs:63,85-86,142-166` | Fixed sidecar bytes, **disk** (not serde): accepts BOTH the 18-byte current form and the accepted legacy 17-byte WMT2 form (142-150: len 17, legacy magic, version byte 2, CRC over first 13). | Fixed-layout, CRC'd, dual-width accepted. A postcard migration must preserve both sidecar widths or version-gate them; it is not a bincode serde site. |
| Test/bench expressions for this family: `src/tests/entry/wal_entry_v2_tests.rs:92-97 (options decode),406,505`; `event_header/tests/header_tests.rs:91,122,187,214`; `crates/storage/shamir-tx/src/version/wal_event/tests/derive_tests.rs:205`; `crates/engine/shamir-engine/src/tx/recovery/clean_horizon/tests/repair_pending_tests.rs:507` — **test**. Bench indirect: `wal_append.rs:62-64`, `wal_startup_open.rs:45-57` (verified at 62-64: `WalEntryV2::new(..).encode()`), `segment_set_lock.rs:73-80` use `WalEntryV2::encode`/append payloads — **memory/test-only**, indirect via the production `encode`. | Legacy/current WAL shapes seeded for decode/replay and timing. | Fixtures prepend WAL2+version; append CRC added by `WalSegment`. Keep as legacy oracles only if the legacy policy (§3.1) retains readers. |

## 1.2 Durable on disk: MetaEnvelope callers (full set found)

`MetaEnvelope` (`crates/index/shamir-index-core/src/model/meta/meta_envelope.rs:10-19,74-116`): bincode-encoded `[magic "SDB2":4][version u16][written_at_nanos u64][payload]`, free-function encode/decode, no checksum, no strict trailing rejection, header probe via leading-fields decode (84-103). **All callers below inherit this framing** and migrate together in the envelope lane:

| Caller / type | Site(s) | Notes |
|---|---|---|
| Repo identity `(u16, RepoIdentity, Option<[u8;16]>)`, lifecycle `(u16, LifecycleState)` | `crates/engine/shamir-engine-repo/src/meta/repo_identity.rs:88-105,137,222,244` | Exact-length checks 41/57 bytes reject suffixes (96-103); envelope+flush on durable ops. Tests: `meta/tests/envelope_tests.rs:32,44`, `shamir-engine/src/repo/tests/identity/repo_identity_tests.rs:166,173` (**test**). |
| Recovery markers `u64` under `LastCommittedVersion` / `NextTxId` | `crates/engine/shamir-engine-repo/src/meta/recovery_marker.rs:25-86` (**disk**, previously missing) | `MetaEnvelope::open::<u64>` / `new(value).encode()`; flush variant at 36-42. Follower writer also writes these markers in its atomic batch (§ below). |
| Replication receipt `(u16, ReplicationReceipt)` | codec `crates/engine/shamir-engine-repo/src/meta/repl/receipt.rs:187-251`; **active writer** `crates/engine/shamir-engine/src/tx/replication/follower_durability/receipt/stage.rs:381-406,443-490` (stages receipt + bookmark + floor markers in ONE atomic batch, commits, flushes; uncertain-commit read-back reconcile 455-479); resume read `.../receipt/resume/lookup.rs:22-42` (per review; consistent with `load_outstanding_receipt` seam) | Tuple version 2 (v1 never shipped, comment 187-191). Structural bounds only (`MAX_RECEIPT_EVENTS=4096`, ops 65536; 20-28). The 8 MiB `MAX_RECEIPT_BYTES` is a **documented, storage-owned, NOT pre-deserialize-enforced** bound (comment 25-28) — treat as a proposal; a real byte cap must be added before decode. Trailing-byte rejection today = re-encode length comparison (224-237), a defensive wrapper, not format strictness. |
| Bookmark v3 `(u16, BookmarkV3)` | `crates/engine/shamir-engine-repo/src/meta/repl/bookmark_v3.rs:73-125` | Tuple version 3; strict v3 sniff; fence/bookmark consistency; re-encode length rejects trailing. |
| Follower floor markers in the atomic batch (`u64` via `marker_bytes`) | `stage.rs:241-246,415-424` (**disk**, previously missing) | Same `u64` MetaEnvelope form as recovery markers; must migrate atomically with the receipt/bookmark batch. |
| Per-table `MemBufferConfig` | `crates/engine/shamir-engine-table/src/support/model/buffer_config.rs:34-62` (**disk**, previously missing) | Envelope is itself the breaking-change marker over the older raw-bincode format (34-39 comment); legacy raw blobs fail closed. |
| Index2 metadata `PersistedIndexes` (+ pre-`state` shadow) and version markers | `crates/index/shamir-index-core/src/model/meta/persistence.rs:134-145,192-227`; envelope versions 1/2 accepted | Pre-state shadow fallback (230-285). The p34-12 identity test encodes **`PersistedIndexes` metadata bytes**, not `IndexInfo` vectors (`crates/engine/shamir-engine/src/table/tests/behavior/lifecycle/pipeline/p34_12_index2_identity_tests.rs:647-678`, **test**) — earlier draft was wrong. |
| Index2 DROP tombstone `[0x81][bincode(Vec<(u32,String,Option<String>)>)]` | `persistence.rs:502-619` (strict decode 537-545; legacy unversioned tier kept, bare `Vec<u32>` dropped) | Version byte 0x81 chosen to avoid the fixint length-prefix collision (514-529) — evidence that low-byte sniffing is unsafe for unversioned list blobs. |
| Index2 RENAME tombstone `Vec<(u32,String,String,Option<String>)>`, permissive free decode | `persistence.rs:743-810` (752, 788, 806) | No version/checksum. |
| Index2 identity-failure records `Vec<(u32,String)>` under `_m.idx.err` | `crates/engine/shamir-engine-table/src/table_manager/admission/domain/barrier/identity_migration.rs:45-75` (**disk**, previously missing) | Plain MetaEnvelope open/new; no extra cap. |
| Seed install state `SeedInstallState` (Installing/Complete of `SeedReceipt`) | `crates/engine/shamir-engine-repo/src/seed/install/receipt.rs:59-89` (**disk**) | 32 KiB metadata budget enforced BEFORE decode (62-66) — a model for the receipt cap. |
| Per-table `PersistedValidators` (validator bindings) | `crates/engine/shamir-engine-table/src/support/validator_bound/persistence.rs:21-55` (**disk**, previously missing): save builds `PersistedValidators` and encodes via `MetaEnvelope::new(..).encode()` (25-34); load decodes via `MetaEnvelope::open` (45-50); stored under `MetaKey::Validators` (`__meta__/validators`) | **MetaEnvelope-mediated, not a direct bincode expression** — this caller is owned by lane 3 in the `shamir-engine-table` write set and inherits the envelope's framing. It is distinct from `shamir-engine-validator`'s direct bincode uses, which are test-only (§1.5): the validator crate itself gets no postcard dependency. |
| Seed table inventory `Vec<SeedTable>` and local-id mapping `Vec<(String, RecordId)>` | `crates/engine/shamir-engine/src/repo/instance/seed/install/inventory.rs:30-129` (**disk**) | Inventory load/save with metadata + count budgets (61-87); id map at 118. |
| Seed schema records — **MessagePack payload wrapped in the bincode MetaEnvelope**, disk/in-store (NOT a bincode peer protocol) | `crates/engine/shamir-db/src/shamir_db/shamir_db/seed/records_codec.rs:6-18` (encode/decode; comment: QueryValue needs self-describing format, so envelope carries msgpack bytes), used at `.../seed/schema.rs:106-111` | `QueryValue`/`Value` requires `deserialize_any` (§2), so this payload must STAY MessagePack; only the envelope moves. |
| Vector snapshot manifest/sidecar, and per-chunk delta log `Vec<DeltaOp>` | manifest/sidecar: `crates/index/shamir-vector/src/snapshot/codec.rs:492-570`; legacy probe `snapshot/legacy.rs:51-75`; **delta chunks**: `snapshot/load.rs:523-583` (`append_delta` 556-577 writes `MetaEnvelope<Vec<DeltaOp>>` per chunk; `decode_delta_chunk` 581-583) — previously missing | `DeltaOp` enum (523-529). The snapshot's active `format_version` does NOT discriminate per-chunk delta records (separate `keyspace.delta.NNNNNNNNNN` keys across generations); **postcard migration needs its own explicit wrapper/version on delta chunks (or key-namespace generation), not the snapshot version alone**. |

## 1.3 Durable on disk: interner, counters, migration state

| Site(s) | Value; class | Framing |
|---|---|---|
| `crates/engine/shamir-engine-table/src/support/storage/interner_manager.rs:221,248,344,441` | `Vec<(InternerKey,UserKey)>` legacy blob + chunks; **disk** | Direct helper; keys distinguish legacy blob from `i.d…` chunks (30-43); flush-before-cursor-advance (453+). No checksum. |
| `.../support/storage/record_counter.rs:305,343` | `u64`; **disk** | Helper bytes; corrupt bytes fatal (305-315). |
| `crates/engine/shamir-engine/src/tx/replication/follower_durability/receipt/stage.rs:757` | `u64` count via `shamir_types::codecs::basic::bincode::to_bytes` (indirect helper); **disk** | Same raw count format; staged atomically with receipt/bookmark. |
| `.../table_manager/migration/coordinator.rs:252,267-272` | `MigrationState`; **disk** | Writer free `serialize`; reader strict fixint/reject-trailing; crash-recovery state. |
| `.../table_manager/migration/shadow_log.rs:58,83-87` | `ShadowEntry`; **disk** format, writer currently `#[cfg(test)]` (47-55) | `[0x01][bincode entry]`, strict. Hostile-input fixtures: `shadow_log/hostile_input/decode_tests.rs`. |

## 1.4 Durable on disk: indexes and postings

| Site(s) | Value; class | Framing |
|---|---|---|
| `crates/index/shamir-index/src/base_index/index_manager_unique/create.rs:459`; `.../index_manager/drop_rename.rs:330`; `.../meta/index_info.rs:198-209` | `IndexInfo` (serialized as `BTreeMap<u64, IndexDefinition>`, 128-153) / unique registry; **disk** | `IndexDefinition` = `name_interned, paths: Vec<IndexInfoItem>, state: IndexState, instance_epoch` (`meta/index_definition.rs:16-60`) — it does **not** embed `IndexExpr`/`Value` options; the earlier draft's claim was wrong. Strict current→pre-`state` shadow fallback (183-241). |
| Hash drop/rename tombstones | `.../index_manager/flags.rs:67,81,119-139,223,375,389,407-410,488,523,645` | Drop tuple list strict+legacy `Vec<u64>` fallback; rename list written free (375,389,488,523), read strict (407-410). |
| Sorted definitions + tombstones | `.../sorted_index_manager/inner.rs:637,673-725,819`; `.../sorted_index_manager/ddl.rs:64,81-89,145,548,565-573,625,750` | Four-tier strict decode; `inner.rs:819` writes an empty `Vec<u64>` to CLEAR the `sidx_drop` tombstone (not definitions — earlier draft implied definitions; corrected). |
| DDL op log | `.../infra/ddl_op_log.rs:114-147` | `[0x01][bincode DiskDdlOpStatus]`, strict. Codec-golden test drives the production `encode_disk_status`/`decode_op_status` at `tests/durability/ddl_op_log_disk_golden_tests.rs:38,54` (**test, indirect** through production codec — previously missing). |
| FTS posting value | `.../backends/fts_ranked_backend.rs:214,275,323` | Raw 8-byte fixed two-`u32` payload; long-identity suffix bytes follow; loader slices first 8 bytes. **Replay coupling:** WAL/recovery replay copies old postings as opaque value bytes (`crates/engine/shamir-engine/src/tx/recovery/v2.rs:210-239`, per review), so an FTS payload cutover must handle replayed legacy-shaped values or be version-gated per index. |
| Snapshot `QuantMeta` + `ChunkHeader` | `crates/index/shamir-vector/src/snapshot/codec.rs:299-302,496,596,643,662`; `snapshot/load.rs:178-185,453` | `ChunkHeader {idx,crc32,bytes}` bincode; `QuantMeta` blob inside sidecar. Error mapping: **encode failures → `SnapshotError::Serde`** (codec 299-302, 570-572); **malformed `QuantMeta`/`ChunkHeader` decode → `Corrupt`** (load 178-185, 452-455). Integrity is OPTIONAL on read: manifest is decoded BEFORE the integrity check and a missing/absent integrity record is tolerated (`load.rs:59-82` verify path); the cross-section CRC32 covers qgraph/qdata too when present (`load.rs:192-225`). A strict common postcard MetaEnvelope open cannot serve `legacy.rs:51-60`'s probe, which decodes only a `VersionProbe` prefix out of the full envelope (it relies on trailing-tolerant decode); use external magic/codec dispatch before full decode or a dedicated probe wrapper (§3). |

## 1.5 Validator/QueryValue surfaces (classification caveats)

- `PersistedValidators` / `ValidatorBinding`: production persistence EXISTS at `crates/engine/shamir-engine-table/src/support/validator_bound/persistence.rs:1-55` (an earlier draft wrongly reported the path absent; the reviewer's crate prefix was a typo, the table-layer path is present). It serializes/deserializes `PersistedValidators` through `MetaEnvelope` (save 25-34, load 45-50) under `__meta__/validators` — a durable §1.2 caller, NOT a direct bincode expression. The type is declared in the validator crate (`validator/registry/persisted_validators.rs`, exported via `validator/mod.rs:4,41`); `shamir-engine-validator`'s only DIRECT bincode expressions are tests (`validator/tests/execution/binding_tests.rs:13-14,38-39,55-56`, **test**), so the validator crate still gets no postcard dependency — the postcard dependency stays on `shamir-engine-table`, which already requires it for its other literal bincode production calls.
- `QueryValue`/`Value`: hand-written `Deserialize` built on `deserialize_any` (`shamir-types/src/types/value.rs:154,180,242,420`); `sorted_index_manager/covering.rs:23-25,83-85` states bincode cannot support it, so covering projections use MessagePack. The `#[serde(untagged)]` at `value.rs:123` belongs to the **`BigIntSource`** helper enum (122-128), not to `Value` — the earlier draft misattributed it; corrected.

## 1.6 `IndexExpr` recursion risk

`IndexExpr` (`crates/index/shamir-index-core/src/model/query/expr.rs:26-58`) is a recursive serde-persisted AST (`Box<IndexExpr>`, `Concat(Vec<IndexExpr>)`, `Coalesce`). Byte-length and collection caps bound allocation, not decode depth; a deeply nested legitimate-or-hostile blob can still drive unbounded recursion on decode. Any postcard migration of descriptor payloads carrying `IndexExpr` must add an explicit depth bound with a typed refusal (e.g. fail the descriptor decode past N nesting levels) and an oversize/over-depth oracle. Same applies to any other recursive persisted type discovered per lane.

## 1.7 Aliases, indirect callers, turbofish/indirect references (previously missing)

- Helper facade (production): `crates/foundation/shamir-types/src/codecs/basic/bincode.rs:23,50` (`bincode::serialize`/`deserialize`); re-exports `crates/foundation/shamir-types/src/codecs/basic/mod.rs:4` and `crates/foundation/shamir-types/src/codecs/mod.rs:12` (`pub use basic::{from_bytes, to_bytes, MessagePackCodec}`); crate-root alias `crates/engine/shamir-db/src/lib.rs:14` (`pub use shamir_types::codecs`). Production callers of the facade: `interner_manager.rs:221,248,344,441`, `record_counter.rs:305,343`, `stage.rs:757`.
- Test alias imports: `crates/engine/shamir-engine/src/tx/replication/follower_durability/receipt/tests/receipt_apply_tests.rs:16` and `.../checkpoint_uncertain_tests.rs:19` (`use ... as bincode_codec`), decode sites at 144 / 137 (**test**).
- Turbofish forms (from scanner): `record_id_tests.rs:172`, `shamir-index-core/src/tests/model/index_state_compat_tests.rs:115`, `shamir-index-core/src/model/meta/persistence.rs:752`, `shamir-index/src/base_index/tests/info/index_info_tests.rs:104`, `.../index_info_item_tests.rs:40`, `.../index_definition_tests.rs:40`, `.../meta/tests/index_info_tests.rs:32`; comment-only: `.../tests/index_lifecycle/recovery/drop_durability/p03b_index2_drop_durability_tests.rs:123`.
- Indirect production-codec invocations in tests: `ddl_op_log_disk_golden_tests.rs:38,54`; WAL benches (§1.1).
- `PersistedValidators` production persistence: located — see §1.5 (MetaEnvelope caller in `shamir-engine-table`, lane 3).

## 1.8 Test/bench inventory (literal expressions; comments excluded)

Groups (all **test** unless noted; every line was matched by the scanner):

- **WAL/recovery fixtures:** `wal_entry_v2_tests.rs:92-97,406,505`; `event_header/tests/header_tests.rs:91,122,187,214`; `shamir-tx .../derive_tests.rs:205`; `shamir-engine .../repair_pending_tests.rs:507`.
- **KeyBytes identity:** `shamir-storage .../serde_byte_identity_tests.rs:74-75,102-103,132-138`.
- **Repo metadata tests:** `shamir-engine-repo .../meta/tests/envelope_tests.rs:32,44`; `shamir-engine .../repo/tests/identity/repo_identity_tests.rs:166,173` and `repl_bookmark_tests.rs:123-124` (**test**, construct legacy/alt envelope bytes).
- **Seed install tests:** `shamir-engine .../seed/install/tests/validation_tests.rs:18,35,45`; `image_tests.rs` (loads via production codec; no direct bincode expression) — **test**.
- **Table-layer fixtures:** `record_counter_tests.rs:280,376`; `write_domain_counter_tests.rs:19,74,104`; `interner_manager_tests.rs:150,239,423,462,570,577`; hash-rename `p997_...tests.rs:116,126,137,149`, `rename_parity.rs:55`; `shadow_log_tests.rs:225`; migration `load_state_tests.rs:56,65,101`; `buffer_config_tests.rs:320,341` (encodes `MetaEnvelope<BufferConfig>` and the older raw-blob form); `p34_12_index2_identity_tests.rs:652,678` (encodes **`PersistedIndexes`** metadata bytes).
- **Validator tests:** `binding_tests.rs:13-14,38-39,55-56`.
- **Index-core model tests:** `descriptor_tests.rs:16-17`; `expr_tests.rs:328-329`; `kind_tests.rs:28-29,44-45,75-76,97-98,186,195,213-214,220-221`; `index_state_compat_tests.rs:110,113,115,142-143`; `runtime/persistence_tests.rs:285,307,402,429,444,459`; `model/meta/tests/index_options_tests.rs:112-116`.
- **shamir-index tests:** FTS `bm25_tests.rs:146,148`, `fts_ranked_hostile_tests.rs:342`; info `index_definition_tests.rs:15-16,30-31,39-40`, `index_info_item_tests.rs:16-17,28-29,39-40`, `index_info_tests.rs:69-70,84-85,103-104`, `meta/tests/index_info_tests.rs:22-23,31-32,44,71`; durability `p03_drop_durability_tests.rs:59,96,128,219,321,384,404,649,718,798`, `p03b_sorted_drop_durability_tests.rs:87,96,236`, `p05b_sorted_rename_durability_tests.rs:100,109`; ddl `f72_legacy_state_compat_tests.rs:58,88,247,288`, `p12_ddl_partial_error_tests.rs:371`; sorted `f71_epoch_init_tests.rs:87`, `covering_tests.rs:145`, hostile `defs_tests.rs:22`, `support.rs:299,402,438`; hostile `flags_loaders_hostile_tests.rs:277,394,488,562,586,594-595,618,689,762`; lifecycle `lifecycle_tests.rs:35,55`.
- **Vector tests:** `quantization_snapshot_tests.rs:654-655`; `tests/lifecycle/snapshot_tests.rs:181,190`, `crash_recovery_tests.rs:234,244`; `snapshot/tests/streaming_tests.rs:106,177,180`, `streaming_acceptance/parity.rs:84,151,228,240`, `memory.rs:128`, `integrity_tests.rs:232,266,272,406,420,433`.
- **Bench (memory/test-only, indirect through production codecs):** `shamir-engine/benches/.../interner_cold_growth.rs:127` (facade `to_bytes`); WAL benches in §1.1.
- **Facade generic-oracle tests:** `shamir-types .../codecs/basic/tests/bincode_tests.rs` (primitives, nested Vec, tuple, `Option`, truncated/wrong-type behavior); `types/tests/record_id_tests.rs:163-164,171-172`.

**Comment-only scanner hits (not call sites):** `wal_entry_v2_tests.rs:441,479`; `key_bytes/mod.rs:47-52`; `storage_membuffer/core.rs:22`; `table_manager_index_mgmt.rs:560`; `support/model/buffer_config.rs:36`; `records_codec.rs:6`; `p03b_index2_drop_durability_tests.rs:110,123`; `shadow_log/hostile_input/decode_tests.rs:411`; `load_state_tests.rs:6,97,259,263,270,332`; `p03_drop_durability_tests.rs:758`; `decode_op_status_hostile_tests.rs:13`; `ddl_op_log_disk_golden_tests.rs:8`; `meta/index_info.rs:24`; `sorted_index_manager/covering.rs:23-25,84`.

## 1.9 Durable-in-transit check

No production bincode network/transit codec found: `crates/net`, `crates/client`, `crates/server`, `crates/query` use MessagePack/protocol-specific codecs. Receipt/bookmark/markers are durable store records (§1.2), not wire payloads.

## 2. Encoding differences — confirmed vs pending

**Confirmed (source-backed):**

- bincode 1.3.3 default fixint: fixed-width little-endian ints; `usize` encoded as fixed **`u64`** width (the shared helper's own doc, `codecs/basic/bincode.rs:28-33`, notes byte/alloc limits separate; golden bytes in `buffer_config_tests.rs:378-388` confirm fixed widths). Postcard uses varints — same value, different width. Never assume old bytes parse under the new decoder; enum ordinals and `Option` tags also differ.
- Postcard is non-self-describing like bincode: `deserialize_any`/untagged dispatch is unsupported for both. `Value`/`QueryValue` (deserialize_any, §1.5) and the seed-schema records carrying them must remain MessagePack; only their bincode MetaEnvelope wrapper migrates.
- Postcard `from_bytes` ignores any unused suffix (docs.rs 1.2.0, `de/mod.rs:12-19`); `take_from_bytes` returns the remainder (61-70). **`take_from_bytes` + asserting the remainder is empty is a valid strict-consumption strategy** — it is not "inherently permissive". Alternatives: strict flavor wrappers, or decode-then-compare-length. Canonical re-encode equality is an *optional* extra (it additionally rejects noncanonical encodings); require it only where a family needs canonical-byte invariants (receipt id binding), not as the general trailing-bytes mechanism.
- Recursion: byte/collection caps are not depth bounds for recursive types (§1.6).

**Pending external verification (do not implement on this document's word):**

- Postcard's map serialization semantics, exact `Option`/enum-tag encoding, `alloc`/`use-std` feature effects, and strictness behavior must be verified against the **published crate source of the admitted version** before implementation. "Postcard cannot serialize maps" applies to flattened *dynamic maps*; a known-length struct is a different serde shape and must not be conflated — re-check per type graph in CI.
- `#[serde(flatten)]` / `skip_serializing_if` occurrences elsewhere in the workspace are MessagePack/wire-protocol types, not bincode call sites; they matter only if a type graph feeding a bincode family carries them.

**Decoder hardening (both codecs):** no `bincode::Options::with_limit` use exists. Enforce, per family, before decode: input-length cap, element/count caps consistent with existing budgets (seed receipt 32 KiB is the enforced precedent, `receipt.rs:62-66`; receipt 8 MiB is currently only documented), overflow-checked sizing, typed `CodecError`/`DbError`/`SnapshotError` refusals, and oracles for truncated input, trailing bytes, oversize actual input, oversize declared lengths, and (for recursive types) over-depth input.

## 3. Durable-family dispatch and old-file policy

No reliable auto-detection exists; never "try postcard then bincode". Dispatch only by external magic/version/key generation. Note the probe constraint: snapshot `legacy.rs` version-probing decodes a prefix of the full envelope; a strict postcard open would break it — introduce a new outer magic/codec id (or a probe-specific wrapper) before full decode.

| Family | Discriminator proposal | Old-file policy choice |
|---|---|---|
| WAL entry | Bump body version byte to v4 = postcard (keeps 5-byte header, len+CRC framing) | §3.1 |
| SDB2 MetaEnvelope users (§1.2) | New outer magic (or codec id inside a bumped envelope version); one central dispatch in the envelope codec | §3.1 |
| Raw base/sorted index metadata + tombstones, DDL op log, shadow log | Per-key-family magic/version envelope or new key namespace; never a low version byte on unversioned list blobs (0x81 lesson, §1.2) | §3.1 |
| Interner blob/chunks, record counter, `_m.idx.ren`, FTS posting payload, snapshot `QuantMeta`/`ChunkHeader`/delta chunks | New wrapper/version or key-namespace generation; **delta chunks need their own dispatch independent of the snapshot version**; FTS must also cover WAL-replayed opaque legacy posting values (§1.4) | §3.1 |
| Seed schema records | Keep MessagePack payload; migrate only the envelope (§1.2) | envelope-only change |

### 3.1 Old-file recommendation (single coherent policy)

**Recommendation: remove EVERY bincode durable decoder, including WAL v1-v3 legacy readers.** The alpha contract already provides no in-place upgrade path and requires export/import between alphas (`CHANGELOG.md:5-13`, `README.md:14-16`). A single "no bincode anywhere" end-state makes the deny.toml ignore removal (§4 lane 8) unconditionally coherent and minimizes permanently carried legacy code. Cost: a repo closed uncleanly across the cutover loses WAL-recoverable state; mitigation is a documented "run the previous release / export before upgrading" gate (format-stamp refusal message), plus requiring quiescence before cutover.

*Alternative (rejected as default, owner may elect):* retain v1-v3 WAL and in-flight migration readers under an explicit compatibility exception; then lane 8 keeps the RUSTSEC ignore with a documented, expiring justification until those readers are deleted. Do not mix: whichever policy is chosen, "zero bincode" and "legacy readers retained" cannot both hold.

**Owner decision required:** (a) full bincode removal with legacy-WAL refusal (recommended), or (b) time-boxed legacy-reader exception? (c) Which owner signs the detached-vector-snapshot and unclean-WAL loss tradeoff?

## 4. Ordered implementation lanes (disjoint write sets)

No new helper crate. Shared codec work lives once in `shamir-types`. Lane 2 and lane 5 both touch `shamir-index-core` but on **disjoint file subsets** (lane 2 owns exactly `src/model/meta/meta_envelope.rs` and its codec tests; lane 5 owns `src/model/meta/persistence.rs` and the model/payload files) and are sequential — lane 5 starts only after lane 2 lands, so no file is edited by two lanes concurrently. Bottom-up order; every lane lands its oracle set (golden postcard bytes for the family's types, round-trip, truncated/trailing/oversize/over-depth refusal, legacy verdict per §3.1) before deleting old codecs.

| Lane | Write set (files/family) | Oracle focus |
|---|---|---|
| 0 | `shamir-types`: `codecs/basic` postcard API + strict-decode wrapper (input cap, typed errors), fixture replacement | Primitives/nested/Option/enum/bytes golden; truncated/trailing/oversize/over-depth typed refusals |
| 1 | `shamir-wal`: WAL body v4 + (per §3.1 decision) removal of v1-v3 readers; benches updated | v4 golden; legacy verdicts; CRC/segment integration via CI |
| 2 | `shamir-index-core`: **only** `model/meta/meta_envelope.rs` (+ its tests): new magic/codec dispatch, probe path | Envelope goldens; allowed-version table; probe compatibility for `legacy.rs` |
| 3 | `shamir-engine-table`: interner, record counter, migration state/shadow log, `buffer_config.rs`, `_m.idx.err`, `support/validator_bound/persistence.rs` (`PersistedValidators` MetaEnvelope caller) | Per-key legacy verdicts; budget-capped refusals; atomic-batch behavior preserved; validator-bound envelope golden + save/load round-trip at `__meta__/validators` |
| 4 | `shamir-engine-repo` + follower receipt writer: repo identity, lifecycle, recovery markers, receipt (+8 MiB pre-decode cap), bookmark v3, seed install receipt/inventory/ids | Marker/receipt/bookmark goldens; receipt id binding; uncertain-commit reconcile unchanged; seed budgets enforced pre-decode |
| 5 | `shamir-index-core` (sequential after 2): `model/meta/persistence.rs`, tombstones, `PersistedIndexes` payloads; `shamir-db` seed schema envelope (payload stays MessagePack) | Pre-state fallback verdict; tombstone versioning; depth-bounded `IndexExpr` decode |
| 6 | `shamir-index`: `IndexInfo`/unique registries, hash/sorted tombstones, DDL op log, FTS posting payload (incl. WAL-replayed legacy postings) | Per-key dispatch; FTS legacy-value policy; hostile-input oracles |
| 7 | `shamir-vector`: `QuantMeta`, `ChunkHeader`, delta-chunk wrapper/version, snapshot probe migration | Delta-chunk dispatch independent of snapshot version; CRC/SVI behavior preserved; error mapping (`Serde` vs `Corrupt`) preserved |
| 8 | Admission cleanup (single final lane): remove `bincode = "1.3.3"` from the last remaining manifests (per §5.1/§5.2 ownership), remove the `RUSTSEC-2025-0141` ignore in `deny.toml`; also owns the `shamir-engine-validator` dev-dep/fixture cleanup (§5.2) | Under §3.1 recommendation: workspace regex and alias scan show zero bincode references (production and test) and zero manifest entries. If the owner elected the legacy-reader exception instead, the ignore stays with a documented expiring justification until those readers are removed |

Manifests currently declaring `bincode = "1.3.3"` (line refs, roles detailed in §5.1): `foundation/shamir-types/Cargo.toml:33`; `storage/shamir-wal/Cargo.toml:12`; `storage/shamir-tx/Cargo.toml:28` (dev-only); `storage/shamir-storage/Cargo.toml:81` (dev-only); `index/shamir-vector/Cargo.toml:25`; `index/shamir-index-core/Cargo.toml:33`; `index/shamir-index/Cargo.toml:29`; `engine/shamir-engine-table/Cargo.toml:12`; `engine/shamir-engine-repo/Cargo.toml:30`; `engine/shamir-engine-validator/Cargo.toml:27` (dev-only); `engine/shamir-engine/Cargo.toml:57`.

## 5. Dependency admission — candidate, contingent

Repo-local policy facts only: `cooldown.toml:39-47` sets a 3-day minimum publish age (`incompatible-publish-age = "deny"`, `global-min-publish-age = "3 days"`); `deny.toml:84-100` allowlists MIT / Apache-2.0 (postcard's declared `MIT OR Apache-2.0` would be covered). **These files do not themselves verify any postcard release.** The current `Cargo.lock` postcard state is **uncertain** (see the lockfile note after the candidate line); `=1.2.0` is not confirmed locked.

**Candidate line (pending admission):**

```toml
postcard = { version = "=1.2.0", default-features = false, features = ["alloc", "use-std"] }
```

Before admission, the reviewing lane must verify against the **published registry/source tree** (crates.io API + docs.rs/crate source of the exact version): publication date ≥ 3 days, license files match the allowlist, feature graph of `alloc`/`use-std` (and absence of unwanted defaults such as `heapless-cas`), no yank, checksum, and MSRV compatibility with the pinned toolchain. No `std`-off games; no admission on this document's word. Lockfile note: one earlier read of this checkout's `Cargo.lock` appeared to show a transitive `postcard 1.1.3` entry, but the orchestrator's targeted search did not reproduce it — **treat the current lockfile state as uncertain and re-verify by reading `Cargo.lock` at admission time**; nothing below depends on it.

### 5.1 Postcard-add manifest set (production runtime vs test/dev)

Roles verified by reading the manifests in this checkout. **Exactly seven manifests** get the candidate line from §5 added to their `[dependencies]` **in their owning lane, with the lockfile change reviewed through the normal dependency-admission gate** — each owns literal production `bincode::` expressions or the shared postcard helper itself:

| Crate (manifest) | bincode today | postcard needed? | Why |
|---|---|---|---|
| `foundation/shamir-types/Cargo.toml` (dep line 33) | `[dependencies]` | **Yes, production** | Lane 0 adds the shared postcard codec helper (`codecs/basic`). |
| `storage/shamir-wal/Cargo.toml` (dep line 12) | `[dependencies]` | **Yes, production** | Lane 1 writes WAL body v4. |
| `index/shamir-index-core/Cargo.toml` (dep line 33) | `[dependencies]` | **Yes, production** | Lanes 2/5 (envelope codec + index2 payloads). |
| `engine/shamir-engine-table/Cargo.toml` (dep line 12) | `[dependencies]` | **Yes, production** | Lane 3 (interner, counter, migration state, buffer config, `_m.idx.err`). |
| `engine/shamir-engine-repo/Cargo.toml` (dep line 30) | `[dependencies]` | **Yes, production** | Lane 4 (identity, markers, receipt, bookmark, seed install). |
| `index/shamir-index/Cargo.toml` (dep line 29) | `[dependencies]` | **Yes, production** | Lane 6. |
| `index/shamir-vector/Cargo.toml` (dep line 25) | `[dependencies]` | **Yes, production** | Lane 7. |

`crates/engine/shamir-engine/Cargo.toml` is **NOT** in the seven-manifest list: its only production bincode use is the indirect `shamir_types::codecs::basic::bincode::to_bytes` call at `stage.rs:757`, which keeps working unchanged once the shared helper in `shamir-types` becomes postcard-backed (lane 0) — a helper/transitive call is not a reason for a direct postcard dependency. No other manifest needs direct postcard solely due to transitive or shared-helper calls.

**Deliberately NOT given a postcard `[dependencies]` entry** (indirect-helper-only or test/dev-only bincode use):

| Crate (manifest) | bincode today | Action |
|---|---|---|
| `engine/shamir-engine/Cargo.toml` | `[dependencies]` line 57; production use is the indirect shared-helper call (`stage.rs:757`), direct `bincode::` expressions are test/fixture-only | **Do not add postcard.** After its test expressions migrate (§5.2), lane 8 removes the bincode dependency line. |
| `storage/shamir-tx/Cargo.toml` | `[dev-dependencies]` line 28 only | **Remove bincode dev-dep; do not add postcard.** Its only use is the WAL v2 legacy fixture (`version/wal_event/tests/derive_tests.rs:205`). |
| `storage/shamir-storage/Cargo.toml` | `[dev-dependencies]` line 81 only | **Remove bincode dev-dep; do not add postcard.** Only use is the `KeyBytes` byte-identity oracle vs bincode (`key_bytes/tests/serde/serde_byte_identity_tests.rs`). |
| `engine/shamir-engine-validator/Cargo.toml` | `[dev-dependencies]` line 27 only | **Remove bincode dev-dep; do not add postcard.** Its production `PersistedValidators` persistence lives in `shamir-engine-table` via `MetaEnvelope` (§1.2/§1.5), so the postcard dependency remains on `shamir-engine-table` (already required by its other literal bincode production calls); the validator crate's own direct bincode uses are tests only (`binding_tests.rs:13-14,38-39,55-56`). |

### 5.2 Cleanup ownership for test/dev-only bincode (so lane 8's zero-reference gate is truthful)

Lane 8's gate ("zero bincode references and manifests") holds only if every dev-dep removal and every test-fixture rewrite is assigned to a family lane that finishes before lane 8:

- **`shamir-tx`** (dev-dep + fixture): owned by **lane 1** (WAL family). When WAL v4 lands, `derive_tests.rs:181-214` is rewritten to either a fixed legacy-golden byte array (no bincode needed) or, if the §3.1 full-removal policy is elected and the legacy-derivation test is retired, the test is deleted with the legacy reader; the `shamir-tx` dev-dep line is dropped in the same lane's commit set.
- **`shamir-storage`** (dev-dep + KeyBytes identity tests): owned by **lane 1** (the tests assert byte-identity against the WAL's bincode `Bytes` encoding — the premise is WAL-family). Under full removal, the identity oracle is rewritten against the WAL v4 postcard encoding or dropped as obsolete; the dev-dep line drops with it.
- **`shamir-engine-validator`** (dev-dep + binding tests): owned by **lane 8** (no family lane owns this crate; no production codec exists). Fixtures are rewritten as fixed golden byte arrays asserting the *persisted* format (or deleted if the asserted format is test-only), and the dev-dep line is removed in lane 8 itself, immediately before the gate runs.
- **`shamir-engine` test-only bincode references**: none exist as dev-deps (bincode is a `[dependencies]` entry). The direct test expressions (`buffer_config_tests.rs:320,341`, `repair_pending_tests.rs:507`, `p34_12_index2_identity_tests.rs:652,678`) compile against the production dep, so after lanes 2/3/4 migrate the underlying codecs these tests are rewritten **by their family lanes** — through the migrated production codec or fixed golden byte arrays, never a direct postcard dependency (lane 3 owns the buffer-config and WAL-repair fixtures' formats; lane 4/5 own the metadata-envelope fixtures; the lane write sets explicitly include those `shamir-engine` test files as fixture-rewrite targets of the family lane, keeping file ownership disjoint). After those rewrites, no literal `bincode::` expression remains anywhere in `shamir-engine` (the `stage.rs:757` helper call is already postcard-backed via lane 0), and lane 8 removes the now-unused bincode dependency line 57.
- The shared helper's own tests (`shamir-types .../codecs/basic/tests/bincode_tests.rs`) and `record_id_tests.rs` are lane 0's file set; their bincode usage is replaced by postcard equivalents in lane 0.

(Complete manifest reference with line numbers is in §4's closing list; the tables above define per-manifest role and postcard action.)

## 6. Evidence index

Primary sources read in this checkout: `wal_entry_v2.rs:16-47,110-117,202-253,296-392`; `segment_meta.rs:63,85-86,140-166`; `segment/wal_segment.rs:357-365`; `segment/frame_reader.rs:9-12,72-100`; benches `wal_append.rs:53-65`; `meta_envelope.rs:10-19,74-116`; `recovery_marker.rs:1-86`; `receipt.rs:20-28,52-141,187-251`; `bookmark_v3.rs:73-125`; `repo_identity.rs:79-150,218-244`; follower `stage.rs:225-250,262-305,376-490,743-759`; `buffer_config.rs:1-63`; `identity_migration.rs:41-80`; `seed/install/receipt.rs:52-141`; `seed/install/inventory.rs:10-129`; `records_codec.rs:1-18`; `seed/schema.rs:95-113`; `interner_manager.rs:20-115,190-260,326-460`; `record_counter.rs:295-347`; `coordinator.rs:247-276`; `shadow_log.rs:36-97`; `index_info.rs:1-241`; `index_manager/flags.rs:44-145,164-232,364-420,459-531,590-666`; `sorted_index_manager/inner.rs:631-730,800-830`; `sorted_index_manager/ddl.rs:41-95,130-155,530-578,610-634,740-760`; `ddl_op_log.rs:14,63-148` + golden test 26-60; `fts_ranked_backend.rs:191-330`; snapshot `codec.rs:21-60,133-200,260-305,470-570,580-675`; `load.rs:21-82,155-230,440-480,505-590`; `manifest.rs:59-117`; `legacy.rs:1-75`; `value.rs:110-260`; `expr.rs:24-58`; `codecs/basic/bincode.rs` + `codecs/mod.rs:1-12`; `shamir-db/src/lib.rs:11-17`; validator registry/exports and binding tests; `persistence.rs:120-300,470-620,736-840`; `Cargo.lock` postcard state (uncertain, see §5); `cooldown.toml`; `deny.toml:55-100`; `CHANGELOG.md`/`README.md` alpha statements.

Reviewer-supplied citations not independently confirmed at the stated path in this checkout (carried as *unverified*, not as fact): `receipt/resume/lookup.rs:22-42` (consistent with the `load_outstanding_receipt` seam but not opened); `tx/recovery/v2.rs:210-239` FTS replay block; `logical_import/load/stage_load.rs:432-509,771-802` sizing assumptions (the `encoded_len` uses there were observed via search; the sizing-contract reading follows the review). (The validator `support/validator_bound/persistence.rs` item was resolved this revision — the path exists under `shamir-engine-table`, see §1.5.) Each remaining item must be confirmed by the owning lane before implementation.

No commands were executed in producing this revision beyond repository reads/searches; git state untouched; only this file was written.
