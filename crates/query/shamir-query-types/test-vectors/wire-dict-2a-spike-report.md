# WIRE-DICT-2a (#2049) spike status — incomplete

## Result

The worktree contains test-only prototypes in `crates/query/shamir-query-types/src/wire/tests/wire_dictionary/wire_dict_spike.rs` (serializer adapter) and `wire_dict_strict_decode.rs` (generic Serde `Deserializer` wrapper, `Strict<D>`). `wire_dict_strict_decode` is registered in `src/wire/tests/mod.rs`. The adapter is incomplete and does not establish a production wire codec. No production DTOs, codecs, handlers, clients, or design/protocol snapshot were changed. No tests were run. Final formatting, all-target check, and Clippy gates passed; see the final verification record below. Source inspection and fixture assertions are not evidence of runtime success or passed tests.

The only actual `Deserialize` tests exercise local derived `Record`, `RecordNewtype`, and `Choice` types (strict decoder tests lines 367–446), not production types. Serializer cursor/skip and unit/newtype variant tests are implemented (adapter tests lines 249–285), but tuple/struct variant behavior is delegated and the actual adapter is incomplete (lines 15–44, 198–220). Root/key checks are synthetic byte predicates, not Serde decode oracles (synthetic predicate lines 326–354).

Test names and source locations:
- Decoder tests: `unsigned_identifier_struct_roundtrips_and_string_identifier_is_rejected`, `option_and_newtype_record_decoding_keep_strict_wrapper_recursive`, `struct_sequence_is_rejected_but_map_roundtrip_is_meaningful`, `external_enum_map_and_struct_variant_payload_shape_are_checked` (`crates/query/shamir-query-types/src/wire/tests/wire_dictionary/wire_dict_strict_decode.rs:367–446`). Strict decoder model definitions start at line 325 of that file.
- Adapter tests: `indexed_serializer_adapter_counts_skipped_fields`, `indexed_serializer_adapter_rewrites_unit_and_newtype_variant_callbacks` (`crates/query/shamir-query-types/src/wire/tests/wire_dictionary/wire_dict_spike.rs:249–285`).
- Synthetic predicates: `unsigned_key_marker_probe_accepts_positive_and_rejects_negative`, `root_grammar_checks_map_length_key_type_and_unit_payload` (`crates/query/shamir-query-types/src/wire/tests/wire_dictionary/wire_dict_spike.rs:326–354`).

`cargo fmt -p shamir-query-types` completed with exit 0, followed by `cargo fmt -p shamir-query-types -- --check` (exit 0), `cargo check -p shamir-query-types --all-targets -j 1` (exit 0; `Finished dev profile`), and `cargo clippy -p shamir-query-types --all-targets -- -D warnings` (exit 0; `Finished dev profile`). The final order was formatter, then check and Clippy. Earlier, a check had compile errors and the first Clippy run failed two lints; both were repaired before the final gates. `python -I scripts/ci/check_layout.py` output `layout check: OK (0 baselined, 0 hint(s))`; it ran in parallel before this report-only edit, so it was not after this edit. The layout check evaluates tracked files and may not evaluate an untracked report. No Rust code changed after the final Rust gates; this report-only update does not invalidate them. No tests were run. Final `wc` output after final formatting: adapter 351 lines, strict decoder 446 lines, `src/wire/tests/mod.rs` 10 lines, fixture 24 lines, and this report 102 lines (the earlier adapter count of 354 preceded final formatting). These are prototype LOC only.

## Acceptance oracle status

All items below are **unrun locally; CI pending**. “Prototype only” indicates source/tests exist, not execution or success. Requested design oracles are specified in §3.5 (`docs/dev-artifacts/design/wire-keyword-dictionary.md:98–105).

| Requested oracle | Implementation status | Test status |
|---|---|---|
| Synthetic serializer skipped-field cursor and variant callbacks | Added: cursor/skip and unit/newtype variant adapter tests only; actual adapter incomplete | Unrun locally; CI pending |
| Actual `Deserialize` | Added only for local derived `Record`/`RecordNewtype`/`Choice`; not production DTOs | Unrun locally; CI pending |
| `DbRequest::Execute` nested filter + create-table-with-index DDL; `DbResponse::Batch` | Not implemented | Not run; CI pending |
| `ResourceRef::Database` versus `ResourceRef::Function`; buffered `FnCall::Complex → FilterValue → FilterExpr` | Not implemented | Not run; CI pending |
| Mixed data-and-keyword reply; request-cap refusal with numeric preflight | Not implemented | Not run; CI pending |
| Bodyless HTTP `Ping`; early pre-body HTTP refusal | Not implemented | Not run; CI pending |
| Mixed-codec push through shared delivery cache | Not implemented | Not run; CI pending |
| `$expr` operand and reserved-`$` literal map in registry and data slots | Not implemented | Not run; CI pending |
| Non-`$fn` operand preserved through `execute_with_touch` / `executeWithTouch`, compared with ordinary execute | Not implemented | Not run; CI pending |
| TypeScript strictness before key normalization (integer key versus numeric-looking string key) | Not implemented | Not run; CI pending |
| Raw-byte Rust-to-TypeScript and TypeScript-to-Rust parity | Not implemented | Not run; CI pending |
| TypeScript corpus reader | Optional; not authored | Not run; CI pending |
| Same-oracle B implementation and A/B comparison | Not implemented; B unavailable on these same oracles | Not run; comparison unavailable |

## Prototype behavior and byte fixtures

Adapter facts from `wire_dict_spike.rs`: struct fields are assigned numeric positions and `skip_field` advances the position (lines 46–69); unit and newtype enum variant callbacks emit one-entry numeric-key maps (lines 175–196). `serialize_some` and newtype-struct values are wrapped (lines 134–149). Sequence, tuple, tuple-struct and arbitrary map serialization delegate to the underlying serializer (lines 150–165). Tuple-variant and struct-variant callbacks also delegate; their wrappers do not rewrite the external variant to a numeric map, and struct-variant field names pass through (lines 15–44, 198–220). Recursive serializer coverage is incomplete.

Fixture file `crates/query/shamir-query-types/test-vectors/wire-dict-spike.json` labels itself `wire-dict-2a-spike-v1` and states these are test-only adapter and structural root-classifier bytes, not a protocol snapshot (lines 1–24). Exact fixture hex values:

| Fixture key | Hex |
|---|---|
| `indexed_fields_skip_gap` | `8200a16102a17a` |
| `unit_variant_map` | `8100c0` |
| `newtype_variant_map` | `8101a178` |
| `root_numeric_unit` | `8100c0` |
| `root_named_unit` | `81a178c0` |
| `numeric_struct_map` | `810007` |
| `named_struct_negative` | `81a576616c756507` |
| `signed_negative_fixint_key_negative` | `81ff07` |
| `uint8_struct_map` | `81cc0007` |
| `nested_option_named_negative` | `81a576616c756507` |
| `newtype_record_named_negative` | `81a576616c756507` |
| `positional_struct_negative` | `9109` |
| `unit_enum` | `8100c0` |
| `tuple_variant` | `8101920203` |
| `struct_enum_map` | `8102810004` |
| `struct_enum_sequence_negative` | `81029104` |

The decoder is also deliberately not universal: its module comment disclaims custom seeds, internally/adjacently tagged enums and all nested strategies (`crates/query/shamir-query-types/src/wire/tests/wire_dictionary/wire_dict_strict_decode.rs:1–6`). `Strict<D>` delegates `deserialize_any`, `deserialize_map`, unit, unit-struct, and many scalar entrypoints directly to the wrapped deserializer (`.../wire_dict_strict_decode.rs:96–222`); unit enum variant access delegates directly (`:288–302`). It does wrap seed/map/sequence/enum/variant and option/newtype access (`:224–325`), but those limited local derived-type tests do not prove every Serde route or private-buffer path. The adapter limitations are listed above; neither prototype implements production wire forms or a complete parser/preflight.

## Design inventory and comparison

**Retraction:** the prior report's claim that §3.4 “says 12 internally-tagged forms but names 13” is unsupported and is withdrawn. §3.4's category table lists 13 internally tagged names; §3.3's attribute inventory says 15 tag types (13 internal plus 2 adjacent). No 12-versus-13 inconsistency is demonstrated (design §3.4, lines 68–76; §3.3, lines 49–62).

Design §3.4 states that the WIRE-DICT-1 committed snapshot marks 51 reachable types as non-indexed, and calls that mark an inventory, not a coverage proof (design §3.4, lines 68–76). This spike has **not independently recomputed or reconciled** the count. The supplied evidence does not disprove the committed snapshot inventory or establish a discrepancy. Do not conflate that snapshot inventory with this incomplete implementation.

Categories listed in design §3.4 (lines 68–76):

| Category | Names | Count |
|---|---|---:|
| Internally tagged | `DbRequest`, `DbResponse`, `ReplRequest`, `ReplResponse`, `ActivityRow`, `ListOp`, `VisibilityState`, `VisibilityWait`, `Temporal`, `Pagination`, `SelectItem`, `SelectExpr`, `Filter` | 13 |
| Adjacent | `SchemaMigrationAdminOp`, `SchemaMigrationOp` | 2 |
| Untagged | `ResourceRef`, `GroupRef`, `FnCall`, `SelectExprValue`, `AggregateField`, `NumDto`, `FilterValue` | 7 |
| Flatten sites | `QueryEntry.op`, `FieldRuleDto.constraints` | 2 sites |
| Hand-written | `BatchOp`, `TableRef`, `QueryRecord`, `FilterValue`, `InsertedRecord`, `TransactionInfo`, `ListActivityReq`, `ListShapeStatsReq`, `ResetShapeStatsReq`, `RecordId`, `SecretString`, `QueryValue` | 12 |

`FilterValue` occurs in both the untagged and hand-written category descriptions; these categories cannot be summed as a unique total. Design §3.4's “51 non-indexed” is stated but not independently recomputed or reconciled by this spike. No category is claimed implemented here; all category-level production costs are unavailable.

| Comparison dimension | A: adapter + explicit forms | B: derive reachable DTOs |
|---|---|---|
| Evidence here | Test-only adapter and local generic decoder prototype; production A not implemented | No B implementation |
| Same acceptance oracles | Not completed | Not run; same-oracle comparison unavailable |
| Production LOC, attributes touched, failure modes | Unavailable | Unavailable |

Measured LOC is limited to the final formatted prototypes: adapter 351 lines, strict decoder 446 lines; `src/wire/tests/mod.rs` is 10 lines and the fixture is 24 lines. Final Rust gates passed (fmt, all-target check, and Clippy); the separate layout check output was `layout check: OK (0 baselined, 0 hint(s))` before this report-only edit. No tests were run. Every per-category production cost, A/B production comparison, touched-attribute count, and comparative failure data is unavailable. The design's B description (dedicated wire derive for 233 types) is a design description, not a measurement from this spike (design §3.5, lines 98–105).

## Clients and evidence limits

Clients are **not changed**. No compatibility result follows. Design §3.4 describes operand classification before id-keyed INSERT handling in Rust and TS (line 94), but this report establishes neither client implementation nor compatibility.

### Not provable by reading this source/report

- Runtime results or whether any test passes; no tests were run.
- Exact actual bytes beyond the fixture assertions listed above, especially for unimplemented production oracles.
- Correctness/coverage of unsupported or incomplete adapter, decoder, parser, preflight, production DTO/handler, push-cache, operand, HTTP, and cross-language paths.
- Independent reconciliation of the 51-type snapshot count (not attempted; this does not disprove the committed inventory).
- B's implementation or cost on the same oracles, or any production A-versus-B cost comparison.
- Client compatibility; clients were not changed.

**Recommendation: proceed with A only as a correctness-first follow-up investigation; this spike is not acceptance or cost evidence.**
