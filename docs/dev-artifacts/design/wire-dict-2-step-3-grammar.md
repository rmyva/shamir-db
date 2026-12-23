# WIRE-DICT-2 step 3 — Filter / FilterValue grammar and conversion plan

**Status: design only.** Section 1 records observed current behavior; sections 2–5 are proposals or explicitly labelled inferences. No conversion or test is claimed here. All citations are repository-relative and identify source opened for this design.

## 1. Observed current shapes

### Filter

`Filter` currently derives `Debug, Clone, PartialEq, Serialize, Deserialize`; its container attributes are `#[serde(tag = "op", rename_all = "snake_case")]` (`crates/query/shamir-query-types/src/read/filter/filter_enum.rs:12-15`). Except for `FieldEq`'s variant rename and the listed field attributes below, no variant or field has a Serde attribute. Indices below are zero-based declaration indices, counted in source order. Field IDs are zero-based declaration positions within each struct variant.

| Variant ID | Variant (current named discriminator) | Struct fields: field ID, name, type; Serde attributes |
|---:|---|---|
| 0 | `Eq` (`eq`) | 0 `field: FieldPath` (`deserialize_with = "de_field_path"`); 1 `value: FilterValue` (`crates/query/shamir-query-types/src/read/filter/filter_enum.rs:17-21`) |
| 1 | `Ne` (`ne`) | 0 `field: FieldPath` (`deserialize_with = "de_field_path"`); 1 `value: FilterValue` (`crates/query/shamir-query-types/src/read/filter/filter_enum.rs:22-26`) |
| 2 | `Gt` (`gt`) | 0 `field: FieldPath` (`deserialize_with = "de_field_path"`); 1 `value: FilterValue` (`crates/query/shamir-query-types/src/read/filter/filter_enum.rs:27-31`) |
| 3 | `Gte` (`gte`) | 0 `field: FieldPath` (`deserialize_with = "de_field_path"`); 1 `value: FilterValue` (`crates/query/shamir-query-types/src/read/filter/filter_enum.rs:32-36`) |
| 4 | `Lt` (`lt`) | 0 `field: FieldPath` (`deserialize_with = "de_field_path"`); 1 `value: FilterValue` (`crates/query/shamir-query-types/src/read/filter/filter_enum.rs:37-41`) |
| 5 | `Lte` (`lte`) | 0 `field: FieldPath` (`deserialize_with = "de_field_path"`); 1 `value: FilterValue` (`crates/query/shamir-query-types/src/read/filter/filter_enum.rs:42-46`) |
| 6 | `Like` (`like`) | 0 `field: FieldPath` (`deserialize_with = "de_field_path"`); 1 `pattern: String` (`crates/query/shamir-query-types/src/read/filter/filter_enum.rs:49-53`) |
| 7 | `ILike` (`i_like`: `rename_all = "snake_case"` splits the capitals; the snapshot and `filter_tests.rs` agree) | 0 `field: FieldPath` (`deserialize_with = "de_field_path"`); 1 `pattern: String` (`crates/query/shamir-query-types/src/read/filter/filter_enum.rs:54-58`) |
| 8 | `Regex` (`regex`) | 0 `field: FieldPath` (`deserialize_with = "de_field_path"`); 1 `pattern: String` (`crates/query/shamir-query-types/src/read/filter/filter_enum.rs:59-63`) |
| 9 | `IsNull` (`is_null`) | 0 `field: FieldPath` (`deserialize_with = "de_field_path"`) (`crates/query/shamir-query-types/src/read/filter/filter_enum.rs:66-69`) |
| 10 | `IsNotNull` (`is_not_null`) | 0 `field: FieldPath` (`deserialize_with = "de_field_path"`) (`crates/query/shamir-query-types/src/read/filter/filter_enum.rs:70-73`) |
| 11 | `In` (`in`) | 0 `field: FieldPath` (`deserialize_with = "de_field_path"`); 1 `values: Vec<FilterValue>` (`crates/query/shamir-query-types/src/read/filter/filter_enum.rs:76-80`) |
| 12 | `NotIn` (`not_in`) | 0 `field: FieldPath` (`deserialize_with = "de_field_path"`); 1 `values: Vec<FilterValue>` (`crates/query/shamir-query-types/src/read/filter/filter_enum.rs:81-85`) |
| 13 | `Contains` (`contains`) | 0 `field: FieldPath` (`deserialize_with = "de_field_path"`); 1 `value: FilterValue` (`crates/query/shamir-query-types/src/read/filter/filter_enum.rs:86-90`) |
| 14 | `ContainsAny` (`contains_any`) | 0 `field: FieldPath` (`deserialize_with = "de_field_path"`); 1 `values: Vec<FilterValue>` (`crates/query/shamir-query-types/src/read/filter/filter_enum.rs:91-95`) |
| 15 | `ContainsAll` (`contains_all`) | 0 `field: FieldPath` (`deserialize_with = "de_field_path"`); 1 `values: Vec<FilterValue>` (`crates/query/shamir-query-types/src/read/filter/filter_enum.rs:96-100`) |
| 16 | `Between` (`between`) | 0 `field: FieldPath` (`deserialize_with = "de_field_path"`); 1 `from: FilterValue`; 2 `to: FilterValue` (`crates/query/shamir-query-types/src/read/filter/filter_enum.rs:103-108`) |
| 17 | `Exists` (`exists`) | 0 `field: FieldPath` (`deserialize_with = "de_field_path"`) (`crates/query/shamir-query-types/src/read/filter/filter_enum.rs:111-114`) |
| 18 | `NotExists` (`not_exists`) | 0 `field: FieldPath` (`deserialize_with = "de_field_path"`) (`crates/query/shamir-query-types/src/read/filter/filter_enum.rs:115-118`) |
| 19 | `And` (`and`) | 0 `filters: Vec<Filter>` (`crates/query/shamir-query-types/src/read/filter/filter_enum.rs:121-123`) |
| 20 | `Or` (`or`) | 0 `filters: Vec<Filter>` (`crates/query/shamir-query-types/src/read/filter/filter_enum.rs:124-126`) |
| 21 | `Not` (`not`) | 0 `filter: Box<Filter>` (`crates/query/shamir-query-types/src/read/filter/filter_enum.rs:127-129`) |
| 22 | `FieldEq` (`field`, explicit `#[serde(rename = "field")]`) | 0 `field: FieldPath` (`deserialize_with = "de_field_path"`); 1 `value: FilterValue` (`crates/query/shamir-query-types/src/read/filter/filter_enum.rs:131-137`) |
| 23 | `ValueCompare` (`value_compare`) | 0 `left: FilterValue`; 1 `cmp: ValueCompareOp`; 2 `right: FilterValue` (`crates/query/shamir-query-types/src/read/filter/filter_enum.rs:147-154`) |
| 24 | `Fts` (`fts`) | 0 `field: FieldPath` (`deserialize_with = "de_field_path"`); 1 `query: String`; 2 `mode: String` (`default = "default_fts_mode"`); 3 `limit: Option<u32>` (`default`, `skip_serializing_if = "Option::is_none"`) (`crates/query/shamir-query-types/src/read/filter/filter_enum.rs:159-168`) |
| 25 | `VectorSimilarity` (`vector_similarity`) | 0 `field: FieldPath` (`deserialize_with = "de_field_path"`); 1 `query: Vec<f32>`; 2 `k: u32`; 3 `ef_search: Option<u32>` (`default`, `skip_serializing_if = "Option::is_none"`); 4 `oversample: Option<f32>` (same attributes) (`crates/query/shamir-query-types/src/read/filter/filter_enum.rs:180-189`) |
| 26 | `Computed` (`computed`) | 0 `expr_op: String`; 1 `field: FieldPath` (`deserialize_with = "de_field_path"`); 2 `expr_args: Option<Vec<FilterValue>>` (`default`, `skip_serializing_if = "Option::is_none"`); 3 `cmp: String`; 4 `value: FilterValue` (`crates/query/shamir-query-types/src/read/filter/filter_enum.rs:194-202`) |

Thus `de_field_path` is used on the `field` of IDs 0–18 where present, and IDs 22, 24, 25, 26; the remaining `Filter` fields have no Serde field attributes. There are no `Filter` unit or newtype variants. Only Fts `mode` has a non-Option default; optional fields default to `None` and are omitted on serialization as listed. `expr_args` is field ID 2, so omitting it does not renumber later IDs. The helper's untagged `StringOrSeq` accepts one string or a string sequence and normalizes a string to a one-segment `FieldPath`; its comment says serialization is canonical array form (`crates/query/shamir-query-types/src/read/filter/filter_enum.rs:408-429`). `FieldPath` is `Vec<String>` (`crates/query/shamir-query-types/src/read/core/field_path.rs:1-2`). `ValueCompareOp` is separately derived with `#[serde(rename_all = "snake_case")]`, and has `Eq, Ne, Gt, Gte, Lt, Lte` in that order (`crates/query/shamir-query-types/src/read/filter/filter_enum.rs:205-218`).

`Filter`'s Serde traits are derives, and no handwritten `Serialize`/`Deserialize` impl for `Filter` appears in `filter_enum.rs`; the local `StringOrSeq` helper in `de_field_path` itself derives `Deserialize` (`crates/query/shamir-query-types/src/read/filter/filter_enum.rs:12-15,415-429`).

### FilterValue and structural graph

`FilterValue` derives `Debug, Clone, PartialEq, Serialize` with `#[serde(untagged)]`; it does **not** derive `Deserialize`. The `Binary` newtype field has `serialize_with = "serde_bytes::serialize"`; `FieldRef.path` is renamed `$ref`; `QueryRef.alias` is renamed `$query`, while its field 1 `path` defaults and skips when `None`; `FnCall.call`, `Expr.expr`, `Cond.cond`, and `Param.name` are renamed `$fn`, `$expr`, `$cond`, `$param`, respectively. No other FilterValue Serde attrs are declared (`crates/query/shamir-query-types/src/read/filter/filter_value.rs:11-56`). The declaration-index inventory and struct payload field IDs are:

| Variant ID | Variant | Current payload and field IDs |
|---:|---|---|
| 0 | `Null` | unit (`crates/query/shamir-query-types/src/read/filter/filter_value.rs:15`) |
| 1 | `Bool` | newtype field 0 `bool` (`crates/query/shamir-query-types/src/read/filter/filter_value.rs:16`) |
| 2 | `Int` | newtype field 0 `i64` (`crates/query/shamir-query-types/src/read/filter/filter_value.rs:17`) |
| 3 | `Float` | newtype field 0 `f64` (`crates/query/shamir-query-types/src/read/filter/filter_value.rs:18`) |
| 4 | `Binary` | newtype field 0 `Vec<u8>` (`serde_bytes::serialize`) (`crates/query/shamir-query-types/src/read/filter/filter_value.rs:19`) |
| 5 | `String` | newtype field 0 `String` (`crates/query/shamir-query-types/src/read/filter/filter_value.rs:20`) |
| 6 | `Array` | newtype field 0 `Vec<FilterValue>` (`crates/query/shamir-query-types/src/read/filter/filter_value.rs:21`) |
| 7 | `FieldRef` | struct field 0 `path: FieldPath` (`rename = "$ref"`) (`crates/query/shamir-query-types/src/read/filter/filter_value.rs:23-26`) |
| 8 | `QueryRef` | struct field 0 `alias: String` (`rename = "$query"`); field 1 `path: Option<String>` (`default`, `skip_serializing_if = "Option::is_none"`) (`crates/query/shamir-query-types/src/read/filter/filter_value.rs:27-34`) |
| 9 | `FnCall` | struct field 0 `call: FnCall` (`rename = "$fn"`) (`crates/query/shamir-query-types/src/read/filter/filter_value.rs:35-39`) |
| 10 | `Expr` | struct field 0 `expr: FilterExpr` (`rename = "$expr"`) (`crates/query/shamir-query-types/src/read/filter/filter_value.rs:40-44`) |
| 11 | `Cond` | struct field 0 `cond: Box<Cond>` (`rename = "$cond"`) (`crates/query/shamir-query-types/src/read/filter/filter_value.rs:45-49`) |
| 12 | `Param` | struct field 0 `name: String` (`rename = "$param"`) (`crates/query/shamir-query-types/src/read/filter/filter_value.rs:50-55`) |

Manual Deserialize is in `crates/query/shamir-query-types/src/read/filter_value_decoder.rs:10-14`; it calls `deserialize_any`, and its map visitor reads string keys, recognizes `$ref`, `$query`, `$fn`, `$expr`, `$cond`, `$param`, and optional `path`, and rejects duplicate/conflicting or unexpected keys (`crates/query/shamir-query-types/src/read/filter_value_decoder.rs:81-134`). `FilterValue::try_from_query_value_ref` takes the direct-literal conversion first and otherwise calls its `BufferedValue` deserializer (`crates/query/shamir-query-types/src/read/filter/filter_value.rs:64-73,226-253`). That adapter converts `QueryValue::Map` into a `MapDeserializer` of **string** keys (`crates/query/shamir-query-types/src/read/filter/filter_value.rs:284-332`); its enum adapter accepts string/integer enum markers or a one-entry string-key map (`crates/query/shamir-query-types/src/read/filter/filter_value.rs:284-332,348-369`). This is not a raw indexed-wire decoder. `BufferedValue` implements `IntoDeserializer` as well as `Deserializer`, including custom `deserialize_any` and `deserialize_enum` behavior (`crates/query/shamir-query-types/src/read/filter/filter_value.rs:284-378`).

Structural codec recursion (ordinary Serde values traversed as payloads): `Filter::And.filters`, `Or.filters`, and `Not.filter` return directly to `Filter`; `Eq.value`, `Ne.value`, `Gt.value`, `Gte.value`, `Lt.value`, `Lte.value`, `In.values`, `NotIn.values`, `Contains.value`, `ContainsAny.values`, `ContainsAll.values`, `Between.from`/`to`, `FieldEq.value`, `ValueCompare.left`/`right`, and `Computed.expr_args` (optional) / `value` hold `FilterValue` edges (`crates/query/shamir-query-types/src/read/filter/filter_enum.rs:17-45,76-108,121-129,131-154,194-202`). `FilterValue::Array` returns to itself; `FnCall` reaches `FilterValue` via `FnCall::Complex.args`; `Expr` reaches it through `FilterExpr.args`; and `Cond` reaches `Filter` through `Cond.condition: Box<Filter>` and reaches `FilterValue` through `then`/`or_else` (`crates/query/shamir-query-types/src/read/filter/filter_value.rs:21-49`; `crates/query/shamir-query-types/src/read/filter/cond.rs:40-50`; `crates/query/shamir-query-types/src/read/filter/filter_expr.rs:53-57`; `crates/query/shamir-query-types/src/read/filter/fn_call.rs:22-34`). `Filter` therefore reaches itself via direct logical variants and via `FilterValue::Cond -> Cond -> Filter`; direct `Filter -> FilterValue` recursion also includes the optional `Computed.expr_args` edge; `FilterValue` reaches itself directly and through `FnCall`, `FilterExpr`, and `Cond`. `FnCall` is an untagged `WireCodec` enum with `Simple(String)` and `Complex { name, args }`, where `args` defaults empty and skips serialization when empty (`crates/query/shamir-query-types/src/read/filter/fn_call.rs:22-34`). `FilterExpr`/`FilterExprOp` are ordinary Serde-derived struct/enum; `FilterExpr.args` is `Vec<FilterValue>` (`crates/query/shamir-query-types/src/read/filter/filter_expr.rs:11-57`). `Cond` is an ordinary Serde-derived struct; only its `condition` and `or_else` fields have `rename = "if"` and `rename = "else"` (`crates/query/shamir-query-types/src/read/filter/cond.rs:40-50`).

`SelectExpr` is a **separate** codec recursion/conversion relationship, not a structural `Filter` field: its Add/Sub/Mul/Div fields recurse through `Box<SelectExpr>`, and Field/Literal carry `FieldPath`/`SelectExprValue` (`crates/query/shamir-query-types/src/read/core/select_expr.rs:15-43`). Its `to_filter_value` method translates expression nodes into `FilterValue::Expr` / `FieldRef` / literal values (`crates/query/shamir-query-types/src/read/core/select_expr.rs:45-83`). Separately, the Filter depth walker includes `SelectExpr` as a `DepthNode` and traverses SelectExpr children (`crates/query/shamir-query-types/src/read/filter/filter_enum.rs:220-225,244-255,387-401`); neither fact makes SelectExpr a FilterValue structural codec edge.

### Depth validation as observed

`MAX_FILTER_DEPTH` is 64. `check_filter_depth`, `check_filter_value_depth`, `check_select_expr_depth` and `check_filter_depth_at` run the iterative `DepthNode` walker; `check_depth` rejects `depth > MAX_FILTER_DEPTH` (`crates/query/shamir-query-types/src/read/filter/filter_enum.rs:8-10,227-279`). The walker descends through logical Filter variants, embedded values, arrays, FnCall/FilterExpr args, and Cond's condition/branches (`crates/query/shamir-query-types/src/read/filter/filter_enum.rs:285-384`). Engine batch validation calls the Filter and FilterValue guards in `validate_filter_surface` / `validate_value_surface` (`crates/engine/shamir-engine/src/query/batch/exec/batch_validate.rs:266-282`); parameter substitution validates a decoded marker (`crates/engine/shamir-engine/src/query/batch/runner/param_subst.rs:207-219`); builder validation reuses the depth checker at accumulated depth for Cond (`crates/query/shamir-query-builder/src/write/ops/doc.rs:120-169`). By contrast, `wire_decode` wraps a deserializer in `StrictIds`, deserializes, maps decode errors, and checks trailing bytes; it contains no depth-check call (`crates/query/shamir-query-types/src/wire/codec/entry.rs:47-60`). **Inference from this call flow only:** raw wire decoding by itself does not enforce `MAX_FILTER_DEPTH`; a caller must reach a separate validation path for the limit to apply.

## 2. Proposed numeric grammar

This is a proposal, not current production encoding. Use the declaration IDs above regardless of Serde names/renames. Externally tagged enum payload variants encode as a one-entry map `{unsigned_variant_id: payload}`; a unit variant encodes as a bare unsigned ID. Newtype payloads are their single inner value. Struct variants encode their payload as a numeric-key map `{field_id: value}`. Plain nested structs such as Cond and FilterExpr are numeric-key maps as well. IDs are unsigned; skipped/defaulted fields keep their declaration positions and simply do not appear when their current skip predicate applies. These forms follow the indexed codec's enum and struct behavior (`crates/query/shamir-query-types/src/wire/codec/indexed_keys.rs:81-105,289-307,321-333`) and the derive's external variant map/newtype/named-payload arms (`crates/query/shamir-wire-derive/src/lib.rs:96-139`).

| Filter ID | Proposed numeric payload fields |
|---:|---|
| 0 `Eq` | `{0: field, 1: value}` |
| 1 `Ne` | `{0: field, 1: value}` |
| 2 `Gt` | `{0: field, 1: value}` |
| 3 `Gte` | `{0: field, 1: value}` |
| 4 `Lt` | `{0: field, 1: value}` |
| 5 `Lte` | `{0: field, 1: value}` |
| 6 `Like` | `{0: field, 1: pattern}` |
| 7 `ILike` | `{0: field, 1: pattern}` |
| 8 `Regex` | `{0: field, 1: pattern}` |
| 9 `IsNull` | `{0: field}` |
| 10 `IsNotNull` | `{0: field}` |
| 11 `In` | `{0: field, 1: values}` |
| 12 `NotIn` | `{0: field, 1: values}` |
| 13 `Contains` | `{0: field, 1: value}` |
| 14 `ContainsAny` | `{0: field, 1: values}` |
| 15 `ContainsAll` | `{0: field, 1: values}` |
| 16 `Between` | `{0: field, 1: from, 2: to}` |
| 17 `Exists` | `{0: field}` |
| 18 `NotExists` | `{0: field}` |
| 19 `And` | `{0: filters}` |
| 20 `Or` | `{0: filters}` |
| 21 `Not` | `{0: filter}` |
| 22 `FieldEq` | `{0: field, 1: value}` |
| 23 `ValueCompare` | `{0: left, 1: cmp, 2: right}` |
| 24 `Fts` | `{0: field, 1: query, 2: mode, 3: limit?}`; absent mode uses `default_fts_mode`, absent limit defaults `None` |
| 25 `VectorSimilarity` | `{0: field, 1: query, 2: k, 3: ef_search?, 4: oversample?}` |
| 26 `Computed` | `{0: expr_op, 1: field, 2: expr_args?, 3: cmp, 4: value}`; absent expr_args leaves IDs 3–4 unchanged |

| FilterValue ID | Proposed numeric payload |
|---:|---|
| 0 `Null` | bare unsigned `0` |
| 1 `Bool` | `{1: bool}` |
| 2 `Int` | `{2: i64}` |
| 3 `Float` | `{3: f64}` |
| 4 `Binary` | `{4: MessagePack bin bytes}` |
| 5 `String` | `{5: string}` |
| 6 `Array` | `{6: [FilterValue, ...]}` |
| 7 `FieldRef` | `{7: {0: FieldPath}}` |
| 8 `QueryRef` | `{8: {0: alias, 1: path?}}`; absent `path` keeps its ID gap |
| 9 `FnCall` | `{9: {0: FnCall}}` |
| 10 `Expr` | `{10: {0: FilterExpr}}` |
| 11 `Cond` | `{11: {0: Cond}}` |
| 12 `Param` | `{12: {0: name}}` |

The Filter and FilterValue field paths still carry `FieldPath = Vec<String>` values:
for Filter `field` fields, `de_field_path` may accept its existing string-or-sequence form
if invoked on the payload, while the current serializer's canonical path is an array
(`crates/query/shamir-query-types/src/read/filter/filter_enum.rs:408-429`;
`crates/query/shamir-query-types/src/read/core/field_path.rs:1-2`). It is not a numeric
field identifier. The proposed outer numeric variant dispatch must not send a marker map
through the current buffered string-key logic.

At raw decode, `StrictMap::next_value_seed` wraps each map value's seed in `StrictSeed`,
which deserializes that value through `StrictIds`; therefore a field's custom
`de_field_path` deserializer is invoked under the wrapper (`crates/query/shamir-query-types/src/wire/codec/strict_ids.rs:360-395`). This wrapping does not turn a numeric key inside the FieldPath payload into an identifier: `de_field_path`'s untagged `StringOrSeq` is a value-shape parser for a `String` or `Vec<String>`, not a numeric-key identifier parser (`crates/query/shamir-query-types/src/read/filter/filter_enum.rs:408-429`). **INFERRED:** a nested numeric map at this FieldPath payload site has no matching string/sequence form, so it is a payload `Decode` failure rather than field-ID dispatch; exact Serde untagged replay/error behavior is not established here. Keep outer numeric variant/struct field IDs distinct from the string field-path data they select.

In the raw codec path `StrictIds` reaches identifiers through `deserialize_identifier`,
struct keys via wrapped map access, nested sequences, enum accesses, and variant payloads
(`crates/query/shamir-query-types/src/wire/codec/strict_ids.rs:38-110,113-136,360-442`).
But the current FilterValue decoder requests `String` in its `deserialize_any` map visitor;
an integer key is not routed through `deserialize_identifier` as an enum ID by that visitor,
and the buffered `QueryValue` bridge only has string map keys
(`crates/query/shamir-query-types/src/read/filter/filter_value_decoder.rs:10-13,81-134`;
`crates/query/shamir-query-types/src/read/filter/filter_value.rs:324-332,348-369`).
**Inference from those method calls:** current decoder dispatch cannot interpret nested
numeric `{variant_id: payload}` maps as the proposed FilterValue grammar; the wire-mode
branch must dispatch by numeric variant before invoking typed payload decoding. Since the
visitor asks for `String`, do not assume such a key receives `InvalidIdentifier` rather
than an ordinary payload decode error; strict identifier categorization is guaranteed
only when the decoder actually requests an identifier
(`crates/query/shamir-query-types/src/wire/codec/strict_ids.rs:41-88`).

For Binary, the proposed numeric payload should preserve `serde_bytes`' MessagePack `bin`
representation, not encode the bytes as an integer sequence. `IndexedKeys::serialize_bytes`
forwards the byte slice to its underlying serializer
(`crates/query/shamir-query-types/src/wire/codec/indexed_keys.rs:241-242`);
`serialize_newtype_variant` emits a one-entry map keyed by the variant index and serializes
the payload through `IndexedValue`
(`crates/query/shamir-query-types/src/wire/codec/indexed_keys.rs:297-306`). Thus, when the
proposed wire branch passes a `serde_bytes`-serialized Binary payload through `IndexedKeys`,
the adapter preserves the bin bytes inside the numeric variant map. This describes the
proposed wire use of the adapter, not current FilterValue behavior: its serializer does not
currently emit numeric external variants.

Typed errors must follow `StrictIdsError` and the shared contract: `InvalidIdentifier` for a non-unsigned identifier (including signed marker, string/bin) or unknown unsigned enum ID; `InvalidShape` for malformed external enum shape, including empty map or a bare ID for a payload variant; `MultipleEntries` for a second external-map entry; `Decode` for payload/type/trailing-byte decode failures; `PositionalStruct` for struct or struct-variant arrays (`crates/query/shamir-query-types/src/wire/codec/strict_ids.rs:8-25`; mapping is in `crates/query/shamir-query-types/src/wire/codec/entry.rs:63-95`). The shared byte table covers the first four categories and includes signed IDs, bad payload, trailing bytes, bare payload ID, and arrays; PositionalStruct is asserted separately by converted tests (`crates/query/shamir-query-types/src/wire/codec/tests/derive/typed_error_contract.rs:9-24,26-52`; e.g. `crates/query/shamir-query-types/src/wire/codec/tests/derive/converted/read_side/untagged/fn_call_tests.rs:126-131`). For numeric struct fields, retain existing type-specific unknown-field/default behavior rather than broadening to strict unknown-field denial: no `deny_unknown_fields` is declared on Filter/FilterValue (`crates/query/shamir-query-types/src/read/filter/filter_enum.rs:12-15`; `crates/query/shamir-query-types/src/read/filter/filter_value.rs:11-14`).

### Hand-calculated MessagePack examples

The following bytes are **calculated by hand**, not produced by an encoder.

* `Filter::Eq { field: ["x"], value: FilterValue::String("y") }`: outer variant ID 0; payload fields 0 and 1; `FieldPath` is a one-element array; FilterValue String is variant ID 5 with a newtype payload. Bytes: `81 00 82 00 91 a1 78 01 81 05 a1 79`.
* Nested `FilterValue::Cond` example: condition is `Filter::IsNull { field: ["x"] }`, then is `FilterValue::String("yes")`, else is Null. Cond's indexed fields are 0 (`condition`), 1 (`then`), 2 (`or_else`); Filter is ID 9 and String is ID 5. Bytes: `81 0b 81 00 83 00 81 09 81 00 91 a1 78 01 81 05 a3 79 65 73 02 00`.

## 3. Mechanism per type

### Filter

As-is, `WireCodec` accepts tagged or untagged enums only with `remote = "Self"`; its generated numeric struct-variant path already wraps the variant index and a numeric-field payload (`crates/query/shamir-wire-derive/src/analyze.rs:25-70,83-139`; `crates/query/shamir-wire-derive/src/lib.rs:96-139`). `Filter` already has named struct variants and its field-level `deserialize_with` is accepted by the current analysis whitelist. For struct-variant fields, `crates/query/shamir-wire-derive/src/analyze.rs` accepts `rename`, `alias`, `default`, `skip_serializing_if`, `deserialize_with`, `serialize_with`, `with`, and `skip`; other Serde field keys are rejected. Variant-level Serde keys are limited to `rename`, `alias`, `rename_all`. A newtype variant with any field Serde attribute is rejected, as are tuple variants and direct recursive newtype references (including Box/Option) (`crates/query/shamir-wire-derive/src/analyze.rs:72-139,198-217`).

`Filter` cannot be declared “safe as-is” merely because named attributes parse: derive documentation warns that an **indirect** cycle through another type can make Serde's internally tagged `TaggedSerializer` recurse without bound, and the exact `Filter -> FilterValue -> Cond -> Filter` cycle is present here (`crates/query/shamir-wire-derive/src/lib.rs:1-5`; graph above). This is a named compilation risk for `Filter` and needs a CI compiler oracle; no local compile is part of this design.

Options:

1. **As-is derive:** add the required remote configuration and derive `WireCodec`. This gives the desired numeric IDs and can carry `de_field_path` on struct fields, but does not resolve the indirect-recursion compile risk or prove exact preservation of the named custom behavior.
2. **`named_with` — INFERRED (sibling derive-line feature; not assumed present here):** INFERRED: the contract is a module path whose named branch calls `module::serialize(&T, S)` and `module::deserialize(D)`, in the shape of Serde `with`; the numeric half remains generated by `WireCodec`. INFERRED: this could preserve an explicit named implementation while retaining derived numeric arms, but it only helps if generated remote/TaggedSerializer recursion is actually avoided and the gate recognizes the proof. Every `named_with` statement in this document is intentionally marked INFERRED.
3. **Mode-aware handwritten pair:** select named versus numeric behavior using `is_wire_mode()`. This makes recursion and exact compatibility explicit, but implementing 27 arms plus typed decode errors is a large review surface; the current ledger detector does not count a pair merely because it is in `crates/query/shamir-query-types/src/read/filter/filter_enum.rs` (see section 4).
4. **Split:** a mirror/wire enum plus conversions could isolate the numeric grammar, but it creates a second 27-arm match/conversion table and does not eliminate recursive payload construction or the handwritten named compatibility problem. Prefer only if it makes the compile oracle tractable.

### FilterValue

The current derive cannot simply replace both halves. The type's current Serialize is derived and untagged, while Deserialize is handwritten; a combined `WireCodec` derive would supply its own Deserialize and would no longer use the existing buffered shape decoder. Also `Binary` is a newtype variant whose field has `serialize_with = "serde_bytes::serialize"`, and the current derive explicitly rejects any Serde attribute on a newtype payload (`crates/query/shamir-query-types/src/read/filter/filter_value.rs:12-20`; `crates/query/shamir-wire-derive/src/analyze.rs:83-98`). Numeric newtype encoding must also respect the bin payload rather than treating the wrapper as a normal unannotated `Vec<u8>`.

A handwritten mode-aware pair can preserve current named semantics by keeping the existing untagged serializer behavior and named decoder behavior behind the off-mode branch, while the wire branch serializes/deserializes the 13 declaration IDs and numeric payloads. That is a proposal, not current behavior. The named decoder's string-marker shape changes in numeric mode: `{"$ref": ...}` becomes external variant 7 with `{0: FieldPath}`; `$query`, `$fn`, `$expr`, `$cond`, `$param` similarly become IDs 8–12. `crates/query/shamir-query-types/src/read/filter_value_decoder.rs:81-134` therefore needs a numeric enum/ID dispatch branch in wire mode, not merely the current `String`-keyed marker-map loop. Numeric decoding must retain strict ID visitation and decode typed payloads directly rather than round-tripping through `QueryValue`'s string-key map.

INFERRED: `named_with` could retain hand-written named Serialize and Deserialize as module functions while the derive emits only numeric behavior. INFERRED: its named function contract is `module::serialize(&T, S)` / `module::deserialize(D)`, and its numeric half remains derived. INFERRED: that option alone does not bypass current newtype-field-attribute rejection for Binary unless the derive's analysis/codegen also gains an appropriate rule or Binary gets a compatible numeric wrapper. INFERRED: this feature must also be compiled against FilterValue's recursive Array/Cond graph before adoption; the derive docs identify indirect recursion as a real compile risk (`crates/query/shamir-wire-derive/src/lib.rs:1-5`). Splitting FilterValue into a named mirror and numeric DTO is possible in principle but adds exhaustive conversion work and still requires preserving the custom decoder and byte semantics.

## 4. Dependency-first conversion plan (maximum five types per round)

Observed prerequisites already available: `FnCall` is a `WireCodec` untagged enum (`crates/query/shamir-query-types/src/read/filter/fn_call.rs:22-34`); `SelectExpr` and `SelectExprValue` are `WireCodec` types (`crates/query/shamir-query-types/src/read/core/select_expr.rs:7-15,85-95`). `FilterExpr`/`FilterExprOp`, `ValueCompareOp`, and `Cond` are ordinary Serde-derived shapes already marked `indexed` in the checked-in snapshot (`docs/guide-docs/client-server-protocol-spec/wire-dictionary.json:9628-9678,9979-10015,10138-10175`); `FieldPath` is a plain `Vec<String>` alias (`crates/query/shamir-query-types/src/read/core/field_path.rs:1-2`). `QueryValue`, `RecordId`, and `QueryRecord` are already ledger terminals (`crates/query/shamir-query-types/src/wire/tests/wire_dictionary/ledger/wire_dictionary_ledger/core/status.rs:3-4`); `QueryValue` map keys are string user-data keys in the current buffered adapter (`crates/query/shamir-query-types/src/read/filter/filter_value.rs:324-332`). Caveat: a converted `FnCall` does not mean its nonempty `args` can currently exercise converted FilterValues; the existing conversion test explicitly omits that oracle while FilterValue is pending (`crates/query/shamir-query-types/src/wire/codec/tests/derive/converted/read_side/untagged/fn_call_tests.rs:43-46`). The strongly connected cycle is `Filter ↔ FilterValue ↔ Cond`: Filter embeds values and nested filters; FilterValue::Cond embeds Cond; Cond embeds Filter and FilterValue. Thus do not attempt a Filter-only or FilterValue-only conversion round.

The `converted/read_side/` folder has exactly four direct entries—`mod.rs`, `visibility_tests.rs`, `tagged/`, and `untagged/`—with its root manifest registering the three modules (`crates/query/shamir-query-types/src/wire/codec/tests/derive/converted/read_side/mod.rs:1-3`) and the visibility test source at `crates/query/shamir-query-types/src/wire/codec/tests/derive/converted/read_side/visibility_tests.rs:1-5`; each of `tagged/` and `untagged/` currently comprises its manifest plus five listed test module files (six entries), within the seven-entry folder limit (`crates/query/shamir-query-types/src/wire/codec/tests/derive/converted/read_side/tagged/mod.rs:1-5`; `crates/query/shamir-query-types/src/wire/codec/tests/derive/converted/read_side/untagged/mod.rs:1-5`). Add a separate `filter/` subfolder rather than growing those folders.

**Gate prerequisite (one gate work item; no type conversion).** Before removing either type from the shard, change the ledger proof rule and its fixtures so it recognizes a complete conversion pair or a derive that generates both halves. Today the detector accepts `WireCodec` derive only in the snapshot-pinned definition file, but recognizes `is_wire_mode()` proofs only in source files under `src/wire/` outside `wire/tests`; an ordinary handwritten pair in `crates/query/shamir-query-types/src/read/filter/filter_enum.rs` / `crates/query/shamir-query-types/src/read/filter/filter_value.rs` is therefore not accepted there (`crates/query/shamir-query-types/src/wire/tests/wire_dictionary/ledger/wire_dictionary_ledger/core/detector.rs:257-319`). In fact it marks a type converted when **either** a Serialize or Deserialize impl contains `is_wire_mode()` (`crates/query/shamir-query-types/src/wire/tests/wire_dictionary/ledger/wire_dictionary_ledger/core/detector.rs:71-97`), and the fixture explicitly accepts a Serialize-only `is_wire_mode()` impl (`crates/query/shamir-query-types/src/wire/tests/wire_dictionary/ledger/ledger_fixture_tests.rs:94-102`). The shard status validator only resolves each named type as pending, converted, or terminal and rejects unlisted named types/stale pending entries (`crates/query/shamir-query-types/src/wire/tests/wire_dictionary/ledger/wire_dictionary_ledger/core/status.rs:6-11,84-121`).

Required later gate change: make proof path/owner rules count a complete mode-aware pair at the pinned definition, and count an accepted derive option only when that derive guarantees both Serialize and Deserialize; test a serializer-only and deserializer-only fixture as failures, a complete pair as success, and a derive/named-module case as success. INFERRED: if the sibling `named_with` feature is adopted, the detector/fixture must explicitly accept its generated two-half proof without treating a one-half custom implementation as conversion. Expected gate files: `crates/query/shamir-query-types/src/wire/tests/wire_dictionary/ledger/wire_dictionary_ledger/core/detector.rs`, `crates/query/shamir-query-types/src/wire/tests/wire_dictionary/ledger/ledger_fixture_tests.rs`, `crates/query/shamir-query-types/src/wire/tests/wire_dictionary/ledger/wire_dictionary_ledger/core/status.rs` (only if status representation changes), and the relevant `crates/query/shamir-query-types/src/wire/tests/wire_dictionary/ledger/hooks.txt` / snapshot scanner fixtures if the accepted hook inventory changes. Do not remove shard entries until this gate is merged and accepts the selected mechanism.

**Round 1 — the two-type SCC (2 items, after the gate prerequisite).** Convert `Filter` and `FilterValue` together; their helper dependencies above are already converted/indexed, not pending work. Expected source files: `crates/query/shamir-query-types/src/read/filter/filter_enum.rs`, `crates/query/shamir-query-types/src/read/filter/filter_value.rs`, and `crates/query/shamir-query-types/src/read/filter_value_decoder.rs`. Add `crates/query/shamir-query-types/src/wire/codec/tests/derive/converted/read_side/filter/mod.rs`, `filter_tests.rs`, and `filter_value_tests.rs`; register `mod filter;` in `crates/query/shamir-query-types/src/wire/codec/tests/derive/converted/read_side/mod.rs`. Keep each subfolder at no more than seven entries. Update `docs/guide-docs/client-server-protocol-spec/wire-dictionary.json`, `crates/query/shamir-query-types/src/wire/tests/wire_dictionary/ledger/shards/step_3.txt`, and `crates/query/shamir-query-types/src/wire/tests/wire_dictionary/ledger/hooks.txt` only when the accepted gate proof exists. Add or extend `crates/query/shamir-query-types/src/wire/tests/wire_dictionary/wire_dictionary_decode_tests.rs` for an end-to-end Filter under its existing read-side request fixture. No conversion or test is asserted to have happened.

**Round 1 oracle:** (a) hand-derived bytes for nested Filter and FilterValue (examples above); (b) table-driven coverage of all 27 Filter IDs and all 13 FilterValue IDs, with the expected numeric variant prefix and named-byte compatibility; (c) exhaustive source `match`es with no wildcard so adding a variant fails compilation; (d) defaults, omitted optionals and skipped-field ID gaps (especially Computed IDs 3/4 after optional ID 2); (e) shared typed-error cases plus explicit `PositionalStruct`; (f) depth tests at `MAX_FILTER_DEPTH` and `MAX_FILTER_DEPTH + 1`, including Filter→Cond→FilterValue and Array/FnCall/Expr paths, asserting validation behavior after decode rather than assuming decode enforces it. The explicit indirect-recursion CI compile risk applies to **both Filter and FilterValue** and must be reported as an oracle result before the round is accepted.

The docs snapshot currently labels Filter and FilterValue `named` and their existing hook inventory records manual Serialize/Deserialize, Filter's per-variant `de_field_path`, and FilterValue Binary `serialize_with` (`docs/guide-docs/client-server-protocol-spec/wire-dictionary.json:8887-8903,9680-9690`; `crates/query/shamir-query-types/src/wire/tests/wire_dictionary/ledger/hooks.txt:40-67`). The shard presently contains only `Filter` and `FilterValue` (`crates/query/shamir-query-types/src/wire/tests/wire_dictionary/ledger/shards/step_3.txt:1-2`). Those facts establish bookkeeping targets, not a completed conversion. The numeric behavior also needs to be exercised through `wire_encode`/`wire_decode`; those entry points activate wire mode and StrictIds (`crates/query/shamir-query-types/src/wire/codec/entry.rs:40-60`).

## 5. Ranked open questions

1. **Critical — generated compile recursion.** Will the chosen Filter mechanism (and FilterValue's recursive payloads) compile without unbounded `TaggedSerializer` recursion? Next inspect/experiment in CI with `crates/query/shamir-wire-derive/src/lib.rs:1-5` plus the generated test target for the real cycle. A failure blocks the only conversion round.
2. **High — accepted ledger proof and half-conversion guard.** What exact proof shape will the later gate recognize for a handwritten pair, and can it reject either half alone? Next inspect `crates/query/shamir-query-types/src/wire/tests/wire_dictionary/ledger/wire_dictionary_ledger/core/detector.rs:71-97,257-319` and `crates/query/shamir-query-types/src/wire/tests/wire_dictionary/ledger/ledger_fixture_tests.rs:94-102`. Failure leaves both types pending or risks a false conversion proof.
3. **High — FilterValue numeric dispatch and StrictIds reachability.** Which visitor entry point lets enum IDs flow through strict unsigned-ID handling while nested payload structs remain map-only? Next inspect `crates/query/shamir-query-types/src/wire/codec/strict_ids.rs:38-110,113-136,360-442`, `crates/query/shamir-query-types/src/read/filter_value_decoder.rs:10-14,81-134`, and `crates/query/shamir-query-types/src/wire/codec/entry.rs:63-95`. A wrong visitor commonly changes typed errors or rejects nested IDs.
4. **High — Binary bytes and named compatibility.** How will `Binary` preserve `serde_bytes` bin markers in both modes without violating derive's newtype attribute rejection? Next inspect `crates/query/shamir-query-types/src/read/filter/filter_value.rs:11-20` and `crates/query/shamir-wire-derive/src/analyze.rs:83-105`. Failure changes a value representation or prevents derive expansion.
5. **Medium — depth policy at the real root.** Which decoded query entry points guarantee validation before execution, and which callers decode a FilterValue independently? Next inspect `crates/engine/shamir-engine/src/query/batch/exec/batch_validate.rs:266-282`, `crates/engine/shamir-engine/src/query/batch/runner/param_subst.rs:207-219`, and `crates/query/shamir-query-types/src/wire/codec/entry.rs:47-60`. Failure can leave excessive nesting outside the validator call flow.
6. **Medium — enum evolution and unknown payload fields.** Should numeric unknown struct-field IDs retain permissive Serde behavior while unknown variant IDs remain `InvalidIdentifier`? Next inspect the relevant generated payload behavior and `crates/query/shamir-query-types/src/wire/codec/tests/derive/typed_error_contract.rs:9-24`; failure changes forward-compatibility or the typed-error contract.
7. **Medium — named marker compatibility.** Can existing QueryValue conversion callers continue using the `$ref`/`$query`/`$fn`/`$expr`/`$cond`/`$param` shapes while raw wire decode uses numeric tags? Next inspect `crates/query/shamir-query-types/src/read/filter/filter_value.rs:58-73,284-369` and `crates/query/shamir-query-types/src/read/filter_value_decoder.rs:81-134`. Failure couples separate named conversion and raw wire formats.

**Verification policy:** Design only. No builds, tests, cargo commands, or other verification commands were run; compilation/builds/tests belong on GitHub CI as specified by the brief.

## 6. Amendments after the review of this document (orchestrator)

These replace the conflicting statements above. They come from the review that the executor's own
session produced and that the orchestrator checked against the cited code.

1. **`ILike` is `i_like` on the named path** (fixed in the table of section 1). The variant id 7 is right.
2. **Typed-error oracle for `Filter`.** The shared helper `typed_error_contract::assert_cases`
   requires a unit variant at id 0 and a payload variant at id 1; `Filter` has no unit variant, so the
   round writes Filter-specific vectors with the same expected classes: a valid struct payload
   BEFORE the probes for a second map entry (`MultipleEntries`) and trailing bytes (`Decode`), a bare
   string value (`InvalidShape`) against a string map key (`InvalidIdentifier`), a signed marker
   carrying a valid id, an unknown unsigned id, the empty map, nil, a bare id of a payload variant, and
   one positional-array payload (`PositionalStruct`). `FilterValue` has a unit variant at id 0
   (`Null`) and a payload variant at id 1 (`Bool`): it may use the shared helper.
3. **`FilterValue` binary and named preservation.** The numeric reader must get the bytes of
   `Binary` through a byte-aware payload decoder (`deserialize_bytes` / `visit_byte_buf`), not the
   current `deserialize_any` string-key visitor; the round proves a bin round trip with hand-derived
   bytes (`c4 <len> ...`) and that a plain array of integers is NOT accepted as bin. The existing
   untagged `Serialize` derive cannot coexist with a second hand-written `Serialize` impl: it moves to
   a private named-only helper (a borrowed mirror enum or a module of functions) that the mode-aware
   `Serialize` calls when the wire flag is off; the same for the buffered `Deserialize`.
4. **Ledger.** Gate round 10 (task #2078) makes a complete `is_wire_mode()` pair, or a derive with
   `remote = "Self"` (or `named_with`), count in the pinned definition file. The detector rejects
   either hand-written half alone. When both rows leave `step_3.txt` the file itself is deleted, and
   the list of shard files in `ledger/wire_dictionary_ledger/core/shard_checks.rs` loses the entry;
   an empty pending shard is an error.
5. **End-to-end oracle.** The exact-byte oracle of step 3 is rooted at `ReadQuery` through
   `wire_encode` and `wire_decode`; the batch path (`BatchRequest` and `QueryEntry`) belongs to step 4
   and its test file. New tests go into the new `filter/` folder (and one new file for the `ReadQuery`
   oracle), never into `wire_dictionary_decode_tests.rs` (922 lines).
6. **Order of work.** The first conversion round (the SCC `Filter`, `FilterValue`, with `Cond` and
   `FilterExpr` plain structs) is a spike with a CI compile oracle: `Filter` by the derive as it is
   (`remote = "Self"`), `FilterValue` by a hand-written mode-aware pair. If the indirect
   `TaggedSerializer` recursion overflows the compiler for `Filter`, that is the finding of the round:
   the fallback is the split (a private named mirror with plain serde derives and a mode-aware pair on
   `Filter`), decided from the exact compiler message.
