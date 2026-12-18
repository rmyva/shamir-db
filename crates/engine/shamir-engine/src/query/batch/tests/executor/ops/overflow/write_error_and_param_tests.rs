//! Extracted from `write_value_resolution_tests.rs`: fail-closed error
//! paths (`MalformedMarker` refusals), `$param` resolution/error behavior,
//! nested-marker recursion, and plan-time unknown-alias refusals. Imports
//! and shared helpers come from the parent module via `use super::*;`.
//!
//! FK1 typing: `resolve_write_value` takes TYPED `DVal` operands
//! (`DVal::Map` keyed by `FieldId`, `DVal::Executable(FilterValue)`), so the
//! direct resolver unit tests below build `DVal` operands directly — they
//! never construct name-keyed `QueryValue` marker maps. Malformed *named*
//! marker refusals (malformed `$fn` payloads, named `Filter` conditions,
//! named `$ref` markers) are asserted at the CODEC BOUNDARY of
//! `shamir-query-types` (`read/filter_value_decoder.rs`,
//! `read/filter/filter_enum/filter_{de,serialize}.rs`): the `DVal` resolver
//! never performs a named decode, so those payloads can never reach it as
//! operands.

use super::*;

use crate::query::batch::tests::executor::common::default_repo_scope;
use shamir_query_types::filter::{FilterExpr, FilterExprOp};
use shamir_query_types::read::{FieldTarget, IdPath};
use shamir_query_types::wire::codec::wire_encode;

// ---------------------------------------------------------------------------
// Typed-operand helpers (FK1): the resolver unit tests below build `DVal`
// operands directly — `DVal::Map` keyed by published `FieldId`s and
// `DVal::Executable` marker payloads. Named decode refusal contracts belong
// to the codec and are pinned by the `named_decode_refuses_*` tests.
// ---------------------------------------------------------------------------

/// A nonzero [`FieldId`] interned under `name` in `interner`.
fn interner_field_id(interner: &Interner, name: &str) -> FieldId {
    FieldId::new(interner.touch_ind(name).unwrap().into_key().id()).expect("nonzero field id")
}

/// An ID-keyed `DVal::Map` operand.
fn dval_map(entries: impl IntoIterator<Item = (FieldId, DVal)>) -> DVal {
    let mut map = new_map();
    for (key, value) in entries {
        map.insert(key, value);
    }
    DVal::Map(map)
}

/// A single-segment `$ref` operand pointing at the field with numeric `id`
/// (typed: no named decode involved).
fn field_ref(id: u64) -> FilterValue {
    FilterValue::FieldRef {
        path: FieldTarget::Source(
            IdPath::new(vec![FieldId::new(id).expect("nonzero field id")])
                .expect("non-empty id path"),
        ),
    }
}

/// Canonical shortest-width little-endian nonzero BIN encoding of a field id
/// (the same rule `template_map_key` enforces on insert-record map keys).
fn field_id_bin(id: u64) -> Vec<u8> {
    match id {
        1..=0xFF => vec![id as u8],
        0x100..=0xFFFF => (id as u16).to_le_bytes().to_vec(),
        0x1_0000..=0xFFFF_FFFF => (id as u32).to_le_bytes().to_vec(),
        _ => id.to_le_bytes().to_vec(),
    }
}

/// Craft an id-keyed INSERT record carrying one EXT +1 executable template
/// operand (`operand`) under `field_id`: the strict numeric form the
/// planner's INSERT dependency extraction decodes (`insert_record_template_
/// operands` in `shamir-query-types` `write/types.rs`). The builder only
/// transports record bytes (`row_idmsgpack`), so the template is built here.
fn insert_template_record(field_id: u64, operand: &FilterValue) -> Vec<u8> {
    let payload = wire_encode(operand).expect("numeric FilterValue wire encoding is infallible");
    let record = rmpv::Value::Map(vec![(
        rmpv::Value::Binary(field_id_bin(field_id)),
        // EXT tag +1: `INSERT_OPERAND_EXTENSION_TAG` (write/types.rs).
        rmpv::Value::Ext(1, payload),
    )]);
    let mut bytes = Vec::new();
    rmpv::encode::write_value(&mut bytes, &record)
        .expect("rmpv encoding of a valid template record is infallible");
    bytes
}

/// Real table interner key for `field` (touched + persisted in `scope`).
async fn interned_field_id(resolver: &TestResolver, table: &str, field: &str) -> u64 {
    let t = resolver.db.get_table(&resolver.repo, table).await.unwrap();
    let interner = t.interner().get().await.unwrap();
    let key = interner.touch_ind(field).unwrap().into_key();
    t.interner().persist().await.unwrap();
    key.id()
}

// ============================================================================
// Malformed marker → hard error, not silent literal pass-through
// ============================================================================

/// A `$query` marker referencing an op slot that no batch declares fails at
/// PLAN time, before the write executes at all. The carrier is a REAL INSERT
/// record: the planner scans id-keyed INSERT records for executable
/// templates (`insert_record_template_operands`), so a template EXT +1
/// payload whose `$query` ref names an undeclared op slot must abort
/// planning (dependency extraction) rather than silently write garbage.
#[tokio::test]
async fn insert_value_with_query_ref_to_unknown_alias_fails_at_plan_time() {
    let resolver = setup_resolver().await;
    let wire_scope = default_repo_scope(&resolver.db).await;
    let orders_scope = table_scope(&resolver, "orders", &["total", "owner", "name"]).await;
    let owner_id = interned_field_id(&resolver, "orders", "owner").await;

    let mut b = Batch::new();
    b.id(1);
    b.try_insert(
        "make_row",
        write::insert("orders").row_idmsgpack(ByteBuf::from(insert_template_record(
            owner_id,
            &val::qref(UNKNOWN_SLOT, &orders_scope, [NavStepInput::Output(0)]).unwrap(),
        ))),
        &orders_scope,
    )
    .unwrap();
    let req = {
        b.scopes([wire_scope.clone()]);
        b.build()
    };

    let err = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .expect_err("a $query ref to an unknown op slot must fail, not silently write garbage");
    let msg = err.to_string();
    assert!(
        msg.contains(&UNKNOWN_SLOT.to_string()) || msg.contains("Unknown operation slot"),
        "unexpected error message: {msg}"
    );
}

/// CODEC BOUNDARY: a malformed marker payload (a `$fn` value that is not a
/// valid `FnCall` shape — e.g. a bare integer instead of a string/complex
/// object) is refused by the NAMED DECODE of `FilterValue` in
/// `shamir-query-types` (`read/filter_value_decoder.rs`: `invalid $fn: ...`),
/// NOT by `resolve_write_value` — the resolver receives already-typed
/// `DVal::Executable` operands, so an undecodable `$fn` payload can never
/// reach it, let alone be written as the literal marker map.
#[test]
fn named_decode_refuses_malformed_fn_marker_payload_at_codec_boundary() {
    // {"$fn": 123} — a bare integer is not a valid FnCall shape.
    let bytes = rmp_serde::to_vec_named(&mpack!({"$fn": 123}))
        .expect("QueryValue named serialization is infallible");
    let err = rmp_serde::from_slice::<FilterValue>(&bytes).expect_err(
        "a malformed $fn payload must be refused at the named decode \
         boundary, not silently accepted as a literal marker map",
    );
    let msg = err.to_string();
    assert!(
        msg.contains("$fn"),
        "expected a clear malformed-$fn decode refusal, got: {msg}"
    );
}

// ============================================================================
// Regression: existing $param-only behavior is unchanged
// ============================================================================

#[tokio::test]
async fn insert_value_with_param_still_resolves_via_sub_batch_bind() {
    let resolver = setup_resolver().await;
    let wire_scope = default_repo_scope(&resolver.db).await;
    let users_scope = table_scope(&resolver, "users", &["name"]).await;

    let mut inner = Batch::new();
    inner.id(1);
    inner
        .try_insert(
            "insert_row",
            write::insert("users").row(doc().set("name", param(0)).unwrap()),
            &users_scope,
        )
        .unwrap();
    let inner_req = inner.build();

    let mut bind = new_map();
    bind.insert(BindingSlot(0), FilterValue::from("Frank"));

    let mut outer = Batch::new();
    outer.id(2);
    outer.sub_batch("sub", inner_req, bind);
    let check = outer
        .try_query(
            "check",
            Query::from("users").with_scope(Rc::clone(&users_scope)),
        )
        .unwrap();
    let req = {
        outer.scopes([wire_scope.clone()]);
        outer.build()
    };

    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let rows = &resp.results[&OpSlot(check.slot())].records;
    assert_eq!(rows.len(), 1);
    assert_eq!(
        direct_row_str(&rows[0], &resolver, "users", "name").await,
        Some("Frank".to_owned()),
        "$param resolution inside a write value (pre-existing behavior) \
         must be unchanged after generalizing the resolver"
    );
}

/// A `$param` slot absent from the sub-batch's `bind` map still errors with
/// an unbound-parameter/marker-resolution failure (pre-existing behavior:
/// never a silent literal pass-through).
#[tokio::test]
async fn insert_value_with_unbound_param_still_errors() {
    let resolver = setup_resolver().await;
    let wire_scope = default_repo_scope(&resolver.db).await;
    let users_scope = table_scope(&resolver, "users", &["name"]).await;

    let mut inner = Batch::new();
    inner.id(1);
    inner
        .try_insert(
            "insert_row",
            write::insert("users").row(doc().set("name", param(0)).unwrap()),
            &users_scope,
        )
        .unwrap();
    let inner_req = inner.build();

    let mut outer = Batch::new();
    outer.id(2);
    outer.scopes([wire_scope.clone()]);
    outer.sub_batch("sub", inner_req, new_map());
    let req = outer.build();

    let err = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .expect_err("an unbound $param must still error (pre-existing behavior)");
    let msg = err.to_string();
    assert!(
        msg.contains("not bound") || msg.contains("$param") || msg.contains("failed to resolve"),
        "unexpected error message: {msg}"
    );
}

/// Plain literal writes (the overwhelming common case, no markers at all)
/// are completely unaffected by the generalized resolver — this pins the
/// fast-path behavior.
#[tokio::test]
async fn insert_plain_literal_values_unaffected() {
    let resolver = setup_resolver().await;
    let wire_scope = default_repo_scope(&resolver.db).await;
    let users_scope = table_scope(&resolver, "users", &["name", "age"]).await;

    let mut b = Batch::new();
    b.id(1);
    b.try_insert(
        "make_row",
        write::insert("users")
            .row(doc().set("name", "Grace").unwrap().set("age", 41).unwrap())
            .row(doc().set("name", "Heidi").unwrap().set("age", 29).unwrap()),
        &users_scope,
    )
    .unwrap();
    let check = b
        .try_query(
            "check",
            Query::from("users").with_scope(Rc::clone(&users_scope)),
        )
        .unwrap();
    let req = {
        b.scopes([wire_scope.clone()]);
        b.build()
    };

    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let rows = &resp.results[&OpSlot(check.slot())].records;
    assert_eq!(rows.len(), 2);
}

// ============================================================================
// §2 gap 1: Top-level `$expr` in a write value (ZERO prior tests — the most
// direct mirror of the shipped `$fn`+`$ref` bug per report 08).
// ============================================================================

/// A top-level `$expr` with LITERAL args (no `$ref`) resolves to the computed
/// value. Exercises `param_subst.rs`'s msgpack round-trip into
/// `FilterValue::Expr` and `resolve_filter_query`'s `Expr` arm
/// (`eval_filter_expr` → `FilterExprOp::Add`).
#[tokio::test]
async fn insert_value_with_top_level_expr_literal_resolves() {
    let resolver = setup_resolver().await;
    let wire_scope = default_repo_scope(&resolver.db).await;
    let orders_scope = table_scope(&resolver, "orders", &["total"]).await;

    let mut b = Batch::new();
    b.id(1);
    b.try_insert(
        "make_row",
        write::insert("orders").row(doc().set("total", add(2_i64, 3_i64)).unwrap()),
        &orders_scope,
    )
    .unwrap();
    let check = b
        .try_query(
            "check",
            Query::from("orders").with_scope(Rc::clone(&orders_scope)),
        )
        .unwrap();
    let req = {
        b.scopes([wire_scope.clone()]);
        b.build()
    };

    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let rows = &resp.results[&OpSlot(check.slot())].records;
    assert_eq!(rows.len(), 1);
    assert_eq!(
        direct_row_i64(&rows[0], &resolver, "orders", "total").await,
        Some(5),
        "the $expr marker inside the INSERT value must resolve to the REAL \
         computed value (2+3=5), not be stored as the literal marker map"
    );
}

// ============================================================================
// §2 gap 2a: `$expr`+`$ref` is asymmetric — a typed `DVal::Executable` Expr
// whose args contain `$ref` FAILS CLOSED in `resolve_write_value` with
// `MalformedMarker` (the resolver has no per-row record, so the `$ref`
// operands cannot resolve against the dummy Null record). Pin this exact
// error on a typed operand.
// ============================================================================

/// Unit-level (typed operand): a top-level `$expr` whose args contain `$ref`
/// (a record-field reference) hard-errors with
/// `WriteValueError::MalformedMarker`. This is the KNOWN, DOCUMENTED
/// asymmetry: the resolver deliberately has no per-row record at this stage
/// (the row itself is what's being constructed), so a `$ref` in a write
/// value cannot resolve and fails closed.
///
/// NOTE on the named path: a NAME-KEYED `$ref` marker can never even become
/// a `FilterValue` operand — the named decode refuses it outright
/// ("named field references are not supported"). That refusal is a codec
/// boundary contract pinned by the sibling overflow module's
/// `named_decode_refuses_field_ref_marker_at_codec_boundary` test.
#[test]
fn resolve_write_value_top_level_expr_with_field_ref_errors() {
    let interner = Interner::new();
    let resolved_refs = new_map();
    let ctx = FilterContext::new(&interner, &resolved_refs);

    // $expr(op=add, args=[$ref(a), $ref(b)]) as a TYPED `DVal::Executable`
    // operand — both args are $ref, which cannot resolve without a record.
    let value = DVal::Executable(FilterValue::Expr {
        expr: FilterExpr {
            op: FilterExprOp::Add,
            args: vec![field_ref(1), field_ref(2)],
        },
    });
    let err = resolve_write_value(&value, &ctx).expect_err(
        "a top-level $expr containing $ref must error: the resolver has no \
         per-row record at this stage, so the $ref operands cannot resolve \
         and the marker fails closed",
    );
    assert!(
        matches!(err, WriteValueError::MalformedMarker(_)),
        "expected MalformedMarker for a $expr+$ref write value, got: {err:?}"
    );
}

// ============================================================================
// §2 gap 2b: `$cond` whose CONDITION is a named Filter — the named decode
// refuses `Filter` payloads outright ("Filter requires numeric wire
// encoding", `read/filter/filter_enum/filter_serialize.rs` /
// `filter_deserialize.rs`). That refusal is a CODEC BOUNDARY contract: the
// `DVal` resolver never performs a named decode, so it is pinned here
// against the codec, not against the resolver.
// ============================================================================

/// CODEC BOUNDARY: a `$cond` marker whose `condition` is a field-based
/// comparison (a named `Filter`, NOT a value-vs-value compare) cannot be
/// decoded as a `FilterValue` at all — `Filter`'s named serde is a typed
/// refusal, so the marker fails closed before any branch could be picked.
/// The comparison operator is irrelevant: the decode refuses the `Filter`
/// payload regardless.
#[test]
fn named_decode_refuses_named_filter_cond_condition_at_codec_boundary() {
    let cond_bytes = |op: &str| {
        let condition = mpack!({
            "op": @QueryValue::Str(op.to_string()),
            "field": ["total"],
            "value": 100
        });
        rmp_serde::to_vec_named(&mpack!({
            "$cond": {"if": @condition, "then": "high", "else": "low"}
        }))
        .expect("QueryValue named serialization is infallible")
    };

    for op in ["eq", "ne"] {
        let bytes = cond_bytes(op);
        let err = rmp_serde::from_slice::<FilterValue>(&bytes).expect_err(
            "a $cond with a field-based (named Filter) condition must fail \
             closed at the named decode boundary — the Filter payload cannot \
             resolve silently in either direction",
        );
        let msg = err.to_string();
        assert!(
            msg.contains("Filter requires numeric wire encoding"),
            "op {op}: expected the typed named-Filter decode refusal, got: {msg}"
        );
    }
}

// ============================================================================
// §2 gap 3: `SetOp.key` markers untested — only `.value` was exercised.
// The resolver IS called on the key, but no test pins it.
// ============================================================================

/// A `$param` marker inside an upsert's `key` field (the row-identity path)
/// IS resolved by `resolve_write_value` — proven via an unbound param: if the
/// key were NOT passed through `resolve_write_value`, the literal marker map
/// would be silently stored as the key and the batch would SUCCEED. The fact
/// that it ERRORS is the observable proof that the resolver was called on the
/// key and attempted slot→value lookup.
///
/// This is the strongest non-vacuous evidence: the test FAILS if anyone
/// removes the `resolve_write_value(&op.key, &ctx)` call site, because without
/// it the unbound param would never be looked up and the batch would succeed.
#[tokio::test]
async fn upsert_key_with_unbound_param_errors_proving_key_is_resolved() {
    let resolver = setup_resolver().await;
    let _wire_scope = default_repo_scope(&resolver.db).await;
    let orders_scope = table_scope(&resolver, "orders", &["name", "total"]).await;

    let mut inner = Batch::new();
    inner.id(1);
    inner
        .try_upsert(
            "upsert_row",
            write::upsert("orders")
                .key(doc().set("name", param(0)).unwrap())
                .value(doc().set("total", 100).unwrap())
                .scoped(Rc::clone(&orders_scope)),
        )
        .unwrap();
    let inner_req = inner.build();

    // Empty bind map → slot 0 is unbound.
    let mut outer = Batch::new();
    outer.id(2);
    outer.sub_batch("sub", inner_req, new_map());
    let req = outer.build();

    let err = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .expect_err(
            "an unbound $param in the upsert KEY must error — this proves \
             resolve_write_value IS called on SetOp.key. If it were NOT \
             called, the literal marker map would be silently stored as the \
             key and the batch would succeed.",
        );
    let msg = err.to_string();
    assert!(
        msg.contains("not bound") || msg.contains("$param") || msg.contains("failed to resolve"),
        "expected an unbound-param error from the $param in the upsert key, \
         got: {msg}"
    );
}

// ============================================================================
// §2 gap 4: Nesting combinations untested — the resolver recurses through
// Maps/Lists, but no test exercises a marker inside a nested Map, a List
// element, or a nested `$fn` arg.
// ============================================================================

/// Unit-level (typed operand): an executable marker nested two levels deep
/// inside an ID-keyed `DVal::Map`
/// (`outer: {inner: $fn(strings/lower("EVE"))}`) resolves correctly.
/// Exercises the resolver's Map-recursion path — the outer and inner maps
/// are NOT markers themselves, so the resolver recurses into their values
/// until it reaches the `DVal::Executable` leaf.
#[test]
fn resolve_write_value_marker_nested_two_levels_deep_in_map() {
    let interner = Interner::new();
    let resolved_refs = new_map();
    let ctx = FilterContext::new(&interner, &resolved_refs);

    let outer_id = interner_field_id(&interner, "outer");
    let inner_id = interner_field_id(&interner, "inner");
    let value = dval_map([(
        outer_id,
        dval_map([(
            inner_id,
            DVal::Executable(func("strings/lower", [FilterValue::from("EVE")])),
        )]),
    )]);

    let resolved = resolve_write_value(&value, &ctx).unwrap();
    let DVal::Map(outer) = &resolved else {
        panic!("expected DVal::Map, got {resolved:?}")
    };
    let DVal::Map(inner) = outer.get(&outer_id).expect("outer map present") else {
        panic!(
            "expected DVal::Map under outer, got {:?}",
            outer.get(&outer_id)
        )
    };
    assert_eq!(
        inner.get(&inner_id),
        Some(&DVal::String("eve".to_string())),
        "the executable marker nested two levels deep must resolve to its \
         computed value, proving the resolver recurses through non-marker maps"
    );
}

/// Unit-level (typed operand): an executable marker inside a `DVal::Array`
/// element (`items: [$fn(...), "literal"]`) resolves correctly, and the
/// non-marker literal sibling is left unchanged. Exercises the resolver's
/// Array-recursion path — each element is resolved independently; the
/// executable element resolves to its computed value while the plain string
/// passes through via the fast-path `other => Ok(other.clone())`.
#[test]
fn resolve_write_value_marker_inside_list_element() {
    let interner = Interner::new();
    let resolved_refs = new_map();
    let ctx = FilterContext::new(&interner, &resolved_refs);

    let items_id = interner_field_id(&interner, "items");
    let value = dval_map([(
        items_id,
        DVal::Array(vec![
            DVal::Executable(func("strings/lower", [FilterValue::from("EVE")])),
            DVal::String("literal".to_string()),
        ]),
    )]);

    let resolved = resolve_write_value(&value, &ctx).unwrap();
    let DVal::Map(map) = &resolved else {
        panic!("expected DVal::Map, got {resolved:?}")
    };
    let DVal::Array(items) = map.get(&items_id).expect("items present") else {
        panic!("expected DVal::Array, got {:?}", map.get(&items_id))
    };
    assert_eq!(items.len(), 2);
    assert_eq!(
        &items[0],
        &DVal::String("eve".to_string()),
        "the executable marker inside the list element must resolve to the \
         computed value"
    );
    assert_eq!(
        &items[1],
        &DVal::String("literal".to_string()),
        "the non-marker literal sibling must be left unchanged"
    );
}

/// A `$query` ref NESTED inside a `$fn`'s args (referencing an undeclared op
/// slot) is caught at PLAN time — the INSERT template decoder recursively
/// walks the template AST, so the nested `$query` operand is found even
/// inside a `$fn` payload (`valid_template_operand` admits `$ref`-bearing
/// `$fn` args, and the dependency extractor collects every collected
/// operand's slots). This extends the top-level unknown-slot test to the
/// nested case report 08 flags as untested.
#[tokio::test]
async fn insert_value_with_nested_query_ref_inside_fn_arg_unknown_alias_fails() {
    let resolver = setup_resolver().await;
    let wire_scope = default_repo_scope(&resolver.db).await;
    let orders_scope = table_scope(&resolver, "orders", &["owner", "name"]).await;
    let owner_id = interned_field_id(&resolver, "orders", "owner").await;

    let mut b = Batch::new();
    b.id(1);
    // $query ref nested inside a $fn's arg — dependency extraction must find
    // it at plan time and reject the unknown slot, same as a top-level $query.
    b.try_insert(
        "make_row",
        write::insert("orders").row_idmsgpack(ByteBuf::from(insert_template_record(
            owner_id,
            &func(
                "strings/lower",
                [val::qref(UNKNOWN_SLOT, &orders_scope, [NavStepInput::Output(0)]).unwrap()],
            ),
        ))),
        &orders_scope,
    )
    .unwrap();
    let req = {
        b.scopes([wire_scope.clone()]);
        b.build()
    };

    let err = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .expect_err(
            "a $query ref nested inside a $fn arg must be caught at plan time \
             — the INSERT template decoder recursively collects all operands",
        );
    let msg = err.to_string();
    assert!(
        msg.contains(&UNKNOWN_SLOT.to_string()) || msg.contains("Unknown operation slot"),
        "expected an unknown-slot error for the nested $query ref, got: {msg}"
    );
}

// ============================================================================
// #2128 regression: a marker in a row forces the substitution path, but the
// op's single emitted `records_idmsgpack` sequence (there is no separate
// "named" channel — the builder serializes textual Doc rows INTO the same
// `records_idmsgpack` vector it appends pre-encoded pass-through records
// to; within one op the vector is grouped by input kind: textual rows
// first, then `row_dval`, then `row_idmsgpack`) must SURVIVE substitution —
// the substituted op must preserve the sequence, not reset it to empty.
// ============================================================================

/// One INSERT op whose single emitted `records_idmsgpack` sequence carries
/// BOTH a template row with a bound `$param` (forcing `needs_subst` in
/// `arms_write.rs`; the builder serializes the textual Doc row into the same
/// vector) and one literal pre-encoded record (`row_idmsgpack`, appended
/// after the textual rows). The substituted op must carry the whole
/// `records_idmsgpack` sequence through: the table ends with BOTH rows.
/// Before the fix the substituted op reset `records_idmsgpack` to
/// `Vec::new()`, silently dropping the pre-encoded row.
#[tokio::test]
async fn insert_with_param_preserves_idmsgpack_channel() {
    let resolver = setup_resolver().await;
    let wire_scope = default_repo_scope(&resolver.db).await;
    let orders_scope = table_scope(&resolver, "orders", &["total"]).await;

    // Craft a valid id-keyed record for `orders` using the table's own
    // interner, so the bytes carry resolvable key ids. The builder
    // transports but cannot encode these bytes (`row_idmsgpack` docs).
    // `table_scope` above already interned + persisted "total" on this
    // interner, so the touched key and the dictionary agree.
    let orders = resolver
        .db
        .get_table(&resolver.repo, "orders")
        .await
        .unwrap();
    let interner = orders.interner().get().await.unwrap();
    let total_k = interner.touch_ind("total").unwrap().into_key();
    let mut id_keyed = new_map();
    id_keyed.insert(total_k, InnerValue::Int(7));
    let id_keyed_bytes = InnerValue::Map(id_keyed).to_bytes().unwrap().to_vec();
    orders.interner().persist().await.unwrap();

    // Sub-batch so the resolver receives a BOUND param (slot 0 → 99), matching
    // the established `$param`-via-`sub_batch(bind)` pattern above.
    let mut inner = Batch::new();
    inner.id(1);
    inner
        .try_insert(
            "insert_mixed",
            write::insert("orders")
                .row(doc().set("total", param(0)).unwrap())
                .row_idmsgpack(ByteBuf::from(id_keyed_bytes)),
            &orders_scope,
        )
        .unwrap();
    let inner_req = inner.build();

    let mut bind = new_map();
    bind.insert(BindingSlot(0), FilterValue::from(99_i64));

    let mut outer = Batch::new();
    outer.id(2);
    outer.sub_batch("sub", inner_req, bind);
    let check = outer
        .try_query(
            "check",
            Query::from("orders").with_scope(Rc::clone(&orders_scope)),
        )
        .unwrap();
    let req = {
        outer.scopes([wire_scope.clone()]);
        outer.build()
    };

    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    // Both entries of the one emitted records_idmsgpack sequence must land:
    // the template row ($param resolved to 99) and the literal pre-encoded
    // row (total = 7).
    let rows = &resp.results[&OpSlot(check.slot())].records;
    assert_eq!(
        rows.len(),
        2,
        "both rows must carry total: the records_idmsgpack sequence must survive \
         the substitution path — resetting \
         records_idmsgpack to empty silently drops a row (#2128)"
    );
    let mut totals = Vec::new();
    for row in rows {
        totals.push(
            direct_row_i64(row, &resolver, "orders", "total")
                .await
                .expect("both rows carry total"),
        );
    }
    assert!(
        totals.contains(&99),
        "the template row's $param must resolve to the bound value 99: {totals:?}"
    );
    assert!(
        totals.contains(&7),
        "the pre-encoded row (total = 7) must be present: {totals:?}"
    );
}
