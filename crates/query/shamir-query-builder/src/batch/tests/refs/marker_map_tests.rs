//! Regression test for RV-QUERY-BUILDER-224EF7B1: `collect_query_refs` must
//! use the planner's reserved-key marker convention (a len-1 map keyed
//! `$query`/`$fn`/`$cond`/`$expr`, or a len-2 `$query`+`path` map — see
//! `shamir-query-types` `ops/batch/plan/planner.rs`,
//! `extract_deps_from_value`; a len-2 `$query`+`path` marker additionally
//! requires `path` to be a STRING, mirroring the planner's typed decode
//! `QueryRef { path: Option<String> }`), not the loose "any map containing
//! `$query`" pre-#641 rule.
//!
//! FK1 migration: upsert payloads are id-keyed `DVal` maps keyed by
//! `FieldId`, so literal markers are lowered into the executable write-slot
//! representation (`DVal::Executable`) instead of name-keyed `QueryValue`
//! maps.

use shamir_collections::{new_map, TMap};
use shamir_query_types::write::{DVal, SetOp};
use shamir_query_types::TableRef;

use crate::batch::build_error::BuildError;
use crate::batch::Batch;
use shamir_query_types::filter::{Cond, Filter, FilterValue, FnCall};
use shamir_query_types::read::FieldId;

fn fid(name: &str) -> FieldId {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in name.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    FieldId::new(hash).expect("FNV-1a hash must be nonzero")
}

fn set_op_with_value(value: DVal) -> SetOp {
    SetOp {
        set: TableRef::new("cache"),
        key: DVal::String("k".to_string()),
        value,
    }
}

// rv_query_builder_224ef7b1_literal_query_key_map_is_not_a_marker
#[test]
fn rv_query_builder_224ef7b1_literal_query_key_map_is_not_a_marker() {
    // A write-value map with a sibling-free computed marker plus an ordinary
    // scalar key is literal DATA shaped like a function call payload — the
    // planner still recognizes the marker shape inside `DVal::Executable`,
    // but a plain multi-key literal `DVal::Map` must not be walked for refs.
    // Here: an executable `$fn` marker is embedded; its args carry no refs,
    // so try_build must succeed without an UnknownAlias.
    let args: Vec<FilterValue> = vec![
        FilterValue::String("@missing".to_string()),
        FilterValue::Int(1),
    ];
    let m: TMap<FieldId, DVal> = {
        let mut out = new_map();
        out.insert(
            fid("fn_call"),
            DVal::Executable(FilterValue::FnCall {
                call: FnCall::Complex {
                    name: "lookup".to_string(),
                    args,
                },
            }),
        );
        out.insert(fid("ordinary"), DVal::Int(1));
        out
    };

    let mut outer = Batch::new();
    outer.upsert("kv", set_op_with_value(DVal::Map(m)));

    outer
        .try_build()
        .expect("a computed fn-call payload without query refs is not an alias reference");
}

// rv_query_builder_224ef7b1_genuine_marker_still_recognized
#[test]
fn rv_query_builder_224ef7b1_genuine_marker_still_recognized() {
    // Recognition must be preserved: an executable `$query` ref to an
    // unknown op slot IS an outer ref and must still error.
    let m: TMap<FieldId, DVal> = {
        let mut out = new_map();
        out.insert(fid("user_id"), DVal::Executable(crate::val::qref_all(42)));
        out
    };

    let mut outer = Batch::new();
    outer.upsert("kv", set_op_with_value(DVal::Map(m)));

    match outer.try_build() {
        Err(BuildError::UnknownAlias { alias, .. }) => assert_eq!(alias, "op slot 42"),
        other => panic!("expected UnknownAlias for a genuine query ref, got {other:?}"),
    }
}

// rv_query_builder_224ef7b1_non_ref_cond_value_not_collected
#[test]
fn rv_query_builder_224ef7b1_non_ref_cond_value_not_collected() {
    // An executable `$cond` whose branches carry only literals collects no
    // query refs — it must not produce a false UnknownAlias.
    let cond = Cond {
        condition: Box::new(Filter::Eq {
            field: shamir_query_types::read::FieldTarget::Source(
                shamir_query_types::read::IdPath::new(vec![fid("flag")]).expect("nonempty path"),
            ),
            value: FilterValue::Bool(true),
        }),
        then: FilterValue::Int(5),
        or_else: FilterValue::Int(7),
    };
    let m: TMap<FieldId, DVal> = {
        let mut out = new_map();
        out.insert(
            fid("chosen"),
            DVal::Executable(FilterValue::Cond {
                cond: Box::new(cond),
            }),
        );
        out.insert(fid("path_like"), DVal::Int(5));
        out
    };

    let mut outer = Batch::new();
    outer.upsert("kv", set_op_with_value(DVal::Map(m)));

    outer
        .try_build()
        .expect("a computed cond with literal branches is not a query reference");
}
