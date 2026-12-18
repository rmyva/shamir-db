//! Tests for the `Batch::when` / `Batch::switch` conditional-execution
//! builder ergonomics (Epic03/C, task #646).

use std::rc::Rc;

use shamir_query_types::batch::QueryEntry;
use shamir_query_types::filter::{Filter, FilterValue};
use shamir_query_types::read::{FieldId, FieldTarget, IdPath, OpSlot, RefStep};

use crate::batch::{Batch, BuildError, Handle};
use crate::ddl;
use crate::dict::{DictError, FieldResolver};
use crate::filter;
use crate::query::Query;
use crate::write::{self, doc};

// ── dictionary scope ────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, Default)]
struct TestDict;

fn fid(name: &str) -> FieldId {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in name.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    FieldId::new(hash).expect("FNV-1a hash must be nonzero")
}

impl FieldResolver for TestDict {
    fn field(&self, name: &str) -> Result<FieldId, DictError> {
        Ok(fid(name))
    }
}

fn scope() -> Rc<dyn FieldResolver> {
    Rc::new(TestDict)
}

fn q(table: &str) -> Query {
    Query::from(table).with_scope(scope())
}

/// Scoped leaf equality (returns the built `Filter`).
fn feq(field: &str, value: impl Into<FilterValue>) -> Filter {
    filter::eq(scope().as_ref(), field, value).expect("field resolved")
}

fn key(name: &str) -> crate::val::NavStepInput {
    crate::val::NavStepInput::Key(name.to_string())
}

/// Fetch an entry by its handle's declaration slot.
fn ent<'a>(req: &'a shamir_query_types::batch::BatchRequest, h: &Handle) -> &'a QueryEntry {
    req.queries.get(&OpSlot(h.slot())).expect("entry by slot")
}

/// An executable `$query` ref filter leaf against an explicit op slot.
fn ref_eq(slot: u64) -> Filter {
    Filter::Eq {
        field: FieldTarget::Source(IdPath::new(vec![fid("x")]).expect("nonempty path")),
        value: FilterValue::QueryRef {
            reference: RefStep {
                op: OpSlot(slot),
                steps: Vec::new(),
            },
        },
    }
}

fn alice_row() -> crate::write::Doc {
    doc().set("name", "Alice").unwrap()
}

fn insert_op() -> shamir_query_types::write::InsertOp {
    write::insert("users")
        .row(alice_row())
        .build(scope().as_ref())
        .unwrap()
}

fn insert_emails(kind: &str) -> shamir_query_types::write::InsertOp {
    write::insert("emails")
        .row(doc().set("kind", kind).unwrap())
        .build(scope().as_ref())
        .unwrap()
}

fn insert_log(msg: &str) -> shamir_query_types::write::InsertOp {
    write::insert("log")
        .row(doc().set("msg", msg).unwrap())
        .build(scope().as_ref())
        .unwrap()
}

#[test]
fn when_sets_field_on_entry() {
    let mut b = Batch::new();
    let flag = b.try_query("flag", q("flags")).unwrap();
    let cond = feq("active", true);
    let guarded = b.insert("maybe_insert", insert_op());
    b.when(&guarded, cond.clone());
    let _ = &flag;

    let req = b.build();
    assert_eq!(ent(&req, &guarded).when, Some(cond));
}

#[test]
fn when_wire_serialization_round_trips() {
    let mut b = Batch::new();
    b.id(1);
    let cond = feq("active", true);
    let guarded = b.insert("maybe_insert", insert_op());
    b.when(&guarded, cond);

    // Wire round-trip: the `when` guard survives the numeric wire codec.
    let bytes = shamir_query_types::wire::codec::wire_encode(&b.build()).unwrap();
    let back: shamir_query_types::batch::BatchRequest =
        shamir_query_types::wire::codec::wire_decode(&bytes).unwrap();
    let when = ent(&back, &guarded)
        .when
        .as_ref()
        .expect("when present on wire");
    assert_eq!(when, &feq("active", true));
}

#[test]
fn when_absent_is_omitted_from_wire() {
    let mut b = Batch::new();
    let plain = b.insert("unconditional", insert_op());

    // Wire round-trip: an entry without a `when` guard must decode with
    // `when = None` (the field is omitted on the wire).
    let bytes = shamir_query_types::wire::codec::wire_encode(&b.build()).unwrap();
    let back: shamir_query_types::batch::BatchRequest =
        shamir_query_types::wire::codec::wire_decode(&bytes).unwrap();
    assert!(
        ent(&back, &plain).when.is_none(),
        "entry without a `when` guard must omit the field on the wire"
    );
}

// ============================================================================
// try_build validation — $query refs inside `when` are checked
// ============================================================================

#[test]
fn try_build_catches_unknown_alias_inside_when() {
    let mut b = Batch::new();
    let guarded = b.insert("maybe_insert", insert_op());
    b.when(&guarded, ref_eq(9));

    let err = b.try_build().unwrap_err();
    assert!(
        matches!(
            &err,
            BuildError::UnknownAlias { alias, referenced_by }
                if alias == "op slot 9" && referenced_by == "maybe_insert"
        ),
        "expected UnknownAlias, got: {err:?}"
    );
}

#[test]
fn try_build_catches_self_reference_inside_when() {
    let mut b = Batch::new();
    let guarded = b.insert("maybe_insert", insert_op());
    b.when(&guarded, ref_eq(guarded.slot()));

    let err = b.try_build().unwrap_err();
    assert!(
        matches!(&err, BuildError::SelfReference { alias } if alias == "maybe_insert"),
        "expected SelfReference, got: {:?}",
        err
    );
}

#[test]
fn try_build_accepts_when_referencing_known_alias() {
    let mut b = Batch::new();
    let flag = b.try_query("flag", q("flags")).unwrap();
    let cond = Filter::Eq {
        field: FieldTarget::Source(IdPath::new(vec![fid("x")]).expect("nonempty path")),
        value: flag
            .first()
            .field(scope().as_ref(), [key("active")])
            .expect("field resolved"),
    };
    let guarded = b.insert("maybe_insert", insert_op());
    b.when(&guarded, cond);

    assert!(b.try_build().is_ok());
}

// ============================================================================
// Batch::switch — complementary `when` filters across cases + default
// ============================================================================

#[test]
fn switch_generates_complementary_when_filters_for_two_cases_and_default() {
    let mut b = Batch::new();
    let case1 = feq("tier", "vip");
    let case2 = feq("tier", "regular");

    let handles = b.switch(
        vec![
            ("vip_email", case1.clone(), insert_emails("vip")),
            ("regular_email", case2.clone(), insert_emails("regular")),
        ],
        ("newbie_email", insert_emails("newbie")),
    );

    assert_eq!(handles.len(), 3);
    assert_eq!(handles[0].alias(), "vip_email");
    assert_eq!(handles[1].alias(), "regular_email");
    assert_eq!(handles[2].alias(), "newbie_email");

    let req = b.build();

    // Case 1: guard == case1 condition (no priors to negate).
    let e1 = ent(&req, &handles[0]);
    assert_eq!(e1.when, Some(case1.clone()));

    // Case 2: guard == AND(NOT case1, case2).
    let e2 = ent(&req, &handles[1]);
    assert_eq!(
        e2.when,
        Some(Filter::And {
            filters: vec![
                Filter::Not {
                    filter: Box::new(case1.clone())
                },
                case2.clone(),
            ]
        })
    );

    // Default: guard == NOT(OR(case1, case2)).
    let ed = ent(&req, &handles[2]);
    assert_eq!(
        ed.when,
        Some(Filter::Not {
            filter: Box::new(Filter::Or {
                filters: vec![case1, case2]
            })
        })
    );
}

#[test]
fn switch_single_case_plus_default_generates_simple_complementary_guards() {
    let mut b = Batch::new();
    let case1 = feq("active", true);

    let handles = b.switch(
        vec![("when_active", case1.clone(), insert_log("active"))],
        ("when_inactive", insert_log("inactive")),
    );
    assert_eq!(handles.len(), 2);

    let req = b.build();
    assert_eq!(ent(&req, &handles[0]).when, Some(case1.clone()));
    assert_eq!(
        ent(&req, &handles[1]).when,
        Some(Filter::Not {
            filter: Box::new(Filter::Or {
                filters: vec![case1]
            })
        })
    );
}

/// Gap #6 (Epic03/D brief item 6): `switch` with 4 cases + default —
/// confirms the NOT/OR chain accumulation is correct beyond the
/// already-covered 1-2-case shapes: each case's guard must AND-in a NOT
/// for every PRIOR case's condition (not just the immediately preceding
/// one), and the default's guard must NOT(OR(all 4 conditions)).
#[test]
fn switch_four_cases_plus_default_accumulates_full_not_or_chain() {
    let mut b = Batch::new();
    let case1 = feq("tier", "vip");
    let case2 = feq("tier", "regular");
    let case3 = feq("tier", "trial");
    let case4 = feq("tier", "guest");

    let handles = b.switch(
        vec![
            ("vip_email", case1.clone(), insert_emails("vip")),
            ("regular_email", case2.clone(), insert_emails("regular")),
            ("trial_email", case3.clone(), insert_emails("trial")),
            ("guest_email", case4.clone(), insert_emails("guest")),
        ],
        ("default_email", insert_emails("default")),
    );

    assert_eq!(handles.len(), 5);

    let req = b.build();

    // Case 1: guard == case1 (no priors).
    assert_eq!(ent(&req, &handles[0]).when, Some(case1.clone()));

    // Case 2: guard == AND(NOT case1, case2).
    assert_eq!(
        ent(&req, &handles[1]).when,
        Some(Filter::And {
            filters: vec![
                Filter::Not {
                    filter: Box::new(case1.clone())
                },
                case2.clone(),
            ]
        })
    );

    // Case 3: guard == AND(NOT case2, AND(NOT case1, case3)) — folded
    // left-to-right over all PRIOR conditions (case1, case2).
    assert_eq!(
        ent(&req, &handles[2]).when,
        Some(Filter::And {
            filters: vec![
                Filter::Not {
                    filter: Box::new(case2.clone())
                },
                Filter::And {
                    filters: vec![
                        Filter::Not {
                            filter: Box::new(case1.clone())
                        },
                        case3.clone(),
                    ]
                },
            ]
        })
    );

    // Case 4: guard folds over ALL THREE priors (case1, case2, case3).
    assert_eq!(
        ent(&req, &handles[3]).when,
        Some(Filter::And {
            filters: vec![
                Filter::Not {
                    filter: Box::new(case3.clone())
                },
                Filter::And {
                    filters: vec![
                        Filter::Not {
                            filter: Box::new(case2.clone())
                        },
                        Filter::And {
                            filters: vec![
                                Filter::Not {
                                    filter: Box::new(case1.clone())
                                },
                                case4.clone(),
                            ]
                        },
                    ]
                },
            ]
        })
    );

    // Default: guard == NOT(OR(case1, case2, case3, case4)) — all four
    // conditions collected, not just the last one.
    let ed = ent(&req, &handles[1]);
    assert_eq!(
        ed.when,
        Some(Filter::Not {
            filter: Box::new(Filter::Or {
                filters: vec![case1, case2, case3, case4]
            })
        })
    );
}

#[test]
fn switch_entries_participate_in_try_build_validation() {
    let mut b = Batch::new();
    let _mk = b.create_table("mk_tbl", ddl::create_table("emails").repo("main"));
    b.switch(
        vec![("when_active", feq("active", true), insert_emails("active"))],
        ("when_inactive", insert_emails("inactive")),
    );

    assert!(b.try_build().is_ok());
}

#[test]
fn abort_on_skip_unknown_handle_is_a_deferred_error() {
    let mut batch = Batch::new();
    let mut other_batch = Batch::new();
    let unknown = other_batch.try_query("ghost", q("flags")).unwrap();

    batch.abort_on_skip(&unknown);

    assert!(matches!(
        batch.try_build(),
        Err(BuildError::UnknownOrderingTarget {
            alias,
            operation: "abort_on_skip",
        }) if alias == "ghost"
    ));
}

#[test]
fn abort_on_skip_is_emitted_only_when_true() {
    let mut batch = Batch::new();
    let flagged = batch.insert("flagged", insert_op());
    let unflagged = batch.insert("unflagged", insert_op());
    batch.abort_on_skip(&flagged);

    let req = batch.build();
    assert!(ent(&req, &flagged).abort_on_skip);
    assert!(!ent(&req, &unflagged).abort_on_skip);

    // Wire round-trip keeps the flag only on the flagged entry.
    let bytes = shamir_query_types::wire::codec::wire_encode(&req).unwrap();
    let back: shamir_query_types::batch::BatchRequest =
        shamir_query_types::wire::codec::wire_decode(&bytes).unwrap();
    assert!(ent(&back, &flagged).abort_on_skip);
    assert!(!ent(&back, &unflagged).abort_on_skip);
}

#[test]
fn abort_on_skip_msgpack_matches_batch_request_serde() {
    let mut batch = Batch::new();
    batch.id(1);
    batch.transactional();
    let guarded = batch.insert("guarded", insert_op());
    batch
        .when(&guarded, filter::value_eq(1, 1))
        .abort_on_skip(&guarded);

    let request = batch.try_build().unwrap();
    let expected = shamir_query_types::wire::codec::wire_encode(&request).unwrap();
    assert_eq!(batch.to_msgpack().unwrap(), expected);
}
