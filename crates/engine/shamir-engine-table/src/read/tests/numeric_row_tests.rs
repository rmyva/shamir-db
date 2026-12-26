//! #2599 — the numeric row conversion must not compile `$cond`s: the
//! producing grouped scan prepares them once, and the conversion only needs
//! the slot→label metadata (keys-only, no projection build).

use bytes::Bytes;
use shamir_engine_query::query::filter::{
    cond_compiles, reset_cond_compile_counter, Cond, Filter, FilterContext, FilterValue,
};
use shamir_engine_query::query::read::aggregate::try_apply_group_by;
use shamir_engine_query::query::read::exec::select_output_keys_only;
use shamir_funclib::scalar_resolver::ScalarResolver;
use shamir_query_types::read::{
    FieldId, FieldTarget, GroupBy, IdPath, OutputSlot, QueryRecord, Select, SelectItem,
};
use shamir_query_types::write::DVal;
use shamir_storage::error::DbError;
use shamir_types::codecs::interned::query_value_to_inner;
use shamir_types::core::interner::Interner;
use shamir_types::types::common::{new_map, new_map_wc};
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::QueryValue;

use super::{records_from_qvs, RowContract};

fn fid(interner: &Interner, name: &str) -> u64 {
    interner.touch_ind(name).unwrap().into_key().id()
}

fn lit_int(v: i64) -> FilterValue {
    FilterValue::Int(v)
}

/// `strings/upper($cond(v == 2, "then", "else"))` — a scalar projection
/// whose argument embeds a `$cond`.
fn cond_upper_projection(v_id: u64) -> SelectItem {
    SelectItem::Function {
        name: "strings/upper".to_string(),
        args: vec![FilterValue::Cond {
            cond: Box::new(Cond::new(
                Filter::Eq {
                    field: FieldTarget::Source(
                        IdPath::new(vec![FieldId::new(v_id).unwrap()]).unwrap(),
                    ),
                    value: lit_int(2),
                },
                FilterValue::String("then".to_string()),
                FilterValue::String("else".to_string()),
            )),
        }],
        alias: OutputSlot(0),
    }
}

/// Name-keyed row map as the grouped producer emits it: the group key `v`
/// plus the function projection's derived label.
fn row(v: i64, label: &str, value: &str) -> QueryValue {
    let mut map = new_map();
    map.insert("v".to_string(), QueryValue::Int(v));
    map.insert(label.to_string(), QueryValue::Str(value.to_string()));
    QueryValue::Map(map)
}

/// The conversion compiles NOTHING: the grouped scan prepared the
/// projection's `$cond` once, and `records_from_qvs` only reads the
/// keys-only metadata. Without the fix the conversion built a full
/// `SelectProjection` and recompiled the condition a second time
/// (total 2 instead of 1).
#[test]
fn numeric_conversion_compiles_no_conditions_after_the_scan() {
    let interner = Interner::default();
    let v_id = fid(&interner, "v");
    let refs = new_map_wc(0);
    let ctx = FilterContext::new(&interner, &refs).with_scalars(ScalarResolver::builtins_only());
    let select = Select {
        items: vec![cond_upper_projection(v_id)],
        distinct: false,
    };
    let group_by = GroupBy {
        fields: vec![IdPath::new(vec![FieldId::new(v_id).unwrap()]).unwrap()],
        having: None,
        output_slots: vec![OutputSlot(1)],
    };
    // Eight real stored records, one per DISTINCT group (fixture mirrors
    // `aggregate_expression_input_tests::rows`).
    let records: Vec<(RecordId, Bytes)> = (0..8)
        .map(|v| {
            let mut record = new_map_wc(1);
            record.insert("v".to_string(), QueryValue::Int(v));
            let inner = query_value_to_inner(&QueryValue::Map(record), &interner).unwrap();
            (RecordId::new(), inner.to_bytes().unwrap())
        })
        .collect();

    // Producing scan: the ONLY compilation of the nested `$cond`.
    reset_cond_compile_counter();
    let grouped = try_apply_group_by(&records, &group_by, &select, &interner, &ctx).unwrap();
    assert_eq!(grouped.len(), 8, "eight DISTINCT groups");
    assert_eq!(cond_compiles(), 1, "the scan compiles the condition once");

    // The numeric conversion of the SAME grouped rows adds zero compiles.
    let ids: Vec<RecordId> = records.iter().map(|(id, _)| *id).collect();
    let converted = records_from_qvs(
        grouped,
        RowContract::Numeric(Default::default()),
        &select,
        Some(&group_by),
        &ids,
        &interner,
        &ctx,
    )
    .unwrap();
    assert_eq!(converted.len(), 8);
    assert_eq!(
        cond_compiles(),
        1,
        "the numeric conversion must not compile any `$cond`",
    );

    // Both slots survive the conversion on every group, keyed by the
    // DVal::Int group key (not by emission order): slot 1 is the group key,
    // slot 0 the uppercased `$cond` projection.
    let mut seen = std::collections::BTreeSet::new();
    for (index, record) in converted.iter().enumerate() {
        let QueryRecord::Projection(slots, id) = record else {
            panic!("row {index}: expected a Projection row, got {record:?}");
        };
        // A grouped conversion has no 1:1 id slice: no row id carrier.
        assert_eq!(*id, None, "row {index}");
        let DVal::Int(v) = slots.get(&OutputSlot(1)).expect("group key slot") else {
            panic!("row {index}: group key must be DVal::Int");
        };
        let expected = if *v == 2 { "THEN" } else { "ELSE" };
        let DVal::String(upper) = slots.get(&OutputSlot(0)).expect("projection slot") else {
            panic!("row {index}: projection must be DVal::String");
        };
        assert_eq!(upper, expected, "group v={v}");
        seen.insert(*v);
    }
    assert_eq!(
        seen,
        (0..8).collect::<std::collections::BTreeSet<i64>>(),
        "exactly the groups v = 0..8 present",
    );

    // EMPTY: zero rows, still no compile.
    reset_cond_compile_counter();
    let empty = records_from_qvs(
        Vec::new(),
        RowContract::Numeric(Default::default()),
        &select,
        Some(&group_by),
        &[],
        &interner,
        &ctx,
    )
    .unwrap();
    assert!(empty.is_empty());
    assert_eq!(cond_compiles(), 0);

    // ONE row: same zero-compile conversion.
    reset_cond_compile_counter();
    let one = records_from_qvs(
        vec![row(3, "strings/upper", "else")],
        RowContract::Numeric(Default::default()),
        &select,
        Some(&group_by),
        &[RecordId([1; 16])],
        &interner,
        &ctx,
    )
    .unwrap();
    assert_eq!(one.len(), 1);
    assert_eq!(cond_compiles(), 0);
}

/// The keys-only metadata keeps the constructor's validations: the
/// `SELECT *` combination and the duplicate-slot plan errors still refuse,
/// at construction time (before any prescan could run).
#[test]
fn keys_only_metadata_preserves_constructor_validation() {
    let interner = Interner::default();
    let a_id = fid(&interner, "a");
    let refs = new_map_wc(0);
    let ctx = FilterContext::new(&interner, &refs);

    // SELECT * combined with another item: refused.
    let select = Select {
        items: vec![SelectItem::All, cond_upper_projection(a_id)],
        distinct: false,
    };
    let error = select_output_keys_only(&select, &interner, Some(&ctx)).unwrap_err();
    assert!(
        matches!(&error, DbError::Validation(_)),
        "SELECT * combination must be refused, got {error:?}"
    );

    // The same slot declared twice: refused.
    let select = Select {
        items: vec![cond_upper_projection(a_id), cond_upper_projection(a_id)],
        distinct: false,
    };
    let error = select_output_keys_only(&select, &interner, Some(&ctx)).unwrap_err();
    assert!(
        matches!(&error, DbError::Validation(_)),
        "a duplicate output slot must be refused, got {error:?}"
    );

    // A clean select yields its labels — and compiles nothing.
    reset_cond_compile_counter();
    let select = Select {
        items: vec![cond_upper_projection(a_id)],
        distinct: false,
    };
    let keys = select_output_keys_only(&select, &interner, Some(&ctx)).unwrap();
    assert!(keys.contains_key(&0));
    assert_eq!(keys.get(&0), Some(&"strings/upper".to_string()));
    assert_eq!(cond_compiles(), 0, "keys-only metadata compiles nothing");
}
