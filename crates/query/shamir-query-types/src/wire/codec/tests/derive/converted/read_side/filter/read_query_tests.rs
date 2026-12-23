use crate::read::filter::{Cond, Filter, FilterValue};
use crate::read::{
    AggFunc, AggregateField, At, FieldId, FieldTarget, IdPath, NullsOrder, OrderByItem,
    OrderDirection, OutputSlot, Pagination, ReadQuery, Select, SelectItem, Temporal,
};
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};
use crate::TableRef;

fn nested_query() -> ReadQuery {
    let condition = Filter::IsNull {
        field: crate::read::FieldTarget::Source(
            IdPath::new(vec![FieldId::new(21).unwrap()]).unwrap(),
        ),
    };
    let predicate = Filter::Eq {
        field: crate::read::FieldTarget::Source(
            IdPath::new(vec![FieldId::new(2).unwrap()]).unwrap(),
        ),
        value: FilterValue::Cond {
            cond: Box::new(Cond::new(
                condition,
                FilterValue::String("ready".into()),
                FilterValue::Null,
            )),
        },
    };
    ReadQuery {
        from: "users".into(),
        select: Select::all(),
        r#where: Some(predicate),
        group_by: None,
        order_by: None,
        pagination: crate::read::Pagination::None,
        count_total: false,
        temporal: crate::read::Temporal::Latest,
        with_version: false,
        explain: false,
    }
}

#[test]
fn read_query_nested_filter_cond_has_exact_numeric_bytes_and_named_refusal() {
    let value = nested_query();
    // ReadQuery fields 0=from, 1=select, 2=where. The nested condition is
    // Filter -> FilterValue::Cond -> Cond -> Filter, with every map expanded.
    const NUMERIC: &[u8] = &[
        0x83, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x01, 0x82, 0x00, 0x91, 0x00, 0x01, 0xc2,
        0x02, 0x81, 0x00, 0x82, 0x00, 0x91, 0x02, 0x01, 0x81, 0x0b, 0x81, 0x00, 0x83, 0x00, 0x81,
        0x09, 0x81, 0x00, 0x91, 0x15, 0x01, 0x81, 0x05, 0xa5, b'r', b'e', b'a', b'd', b'y', 0x02,
        0x00,
    ];
    assert_eq!(wire_encode(&value).unwrap(), NUMERIC);
    assert_eq!(wire_decode::<ReadQuery>(NUMERIC).unwrap(), value);
    assert_eq!(rmp_serde::to_vec_named(&value).unwrap(), NUMERIC);
}

fn smallest_query() -> ReadQuery {
    ReadQuery::new("users")
}

// Hand-derived from the current encoders: ReadQuery members 0=from, 1=select
// (the remaining members are skipped when absent/false). `from` is a plain
// table string for the default repo; `select` is Select::all() = {0:[item],
// 1:distinct}, and SelectItem::All is the bare unit id 0.
const SMALLEST_NUMERIC: &[u8] = &[
    0x82, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x01, 0x82, 0x00, 0x91, 0x00, 0x01, 0xc2,
];
const SMALLEST_NAMED: &[u8] = &[
    0x82, 0xa4, b'f', b'r', b'o', b'm', 0xa5, b'u', b's', b'e', b'r', b's', 0xa6, b's', b'e', b'l',
    b'e', b'c', b't', 0x82, 0xa5, b'i', b't', b'e', b'm', b's', 0x91, 0x81, 0xa4, b't', b'y', b'p',
    b'e', 0xa3, b'a', b'l', b'l', 0xa8, b'd', b'i', b's', b't', b'i', b'n', b'c', b't', 0xc2,
];

fn populated_query() -> ReadQuery {
    ReadQuery {
        from: TableRef::with_repo("hot", "users"),
        select: Select {
            items: vec![
                SelectItem::Field {
                    path: FieldTarget::Source(IdPath::new(vec![FieldId::new(1).unwrap()]).unwrap()),
                    alias: OutputSlot(0),
                },
                SelectItem::Aggregate {
                    func: AggFunc::Sum,
                    field: AggregateField::Field(
                        IdPath::new(vec![FieldId::new(2).unwrap()]).unwrap(),
                    ),
                    input: None,
                    alias: OutputSlot(1),
                    distinct: true,
                },
                SelectItem::Function {
                    name: "strings/upper".into(),
                    args: vec![FilterValue::FieldRef {
                        path: FieldTarget::Source(
                            IdPath::new(vec![FieldId::new(1).unwrap()]).unwrap(),
                        ),
                    }],
                    alias: OutputSlot(2),
                },
            ],
            distinct: true,
        },
        r#where: Some(Filter::Eq {
            field: crate::read::FieldTarget::Source(
                IdPath::new(vec![FieldId::new(2).unwrap()]).unwrap(),
            ),
            value: FilterValue::Int(1),
        }),
        group_by: Some(crate::read::GroupBy {
            fields: vec![IdPath::new(vec![FieldId::new(3).unwrap()]).unwrap()],
            having: Some(Filter::Eq {
                field: crate::read::FieldTarget::Source(
                    IdPath::new(vec![FieldId::new(22).unwrap()]).unwrap(),
                ),
                value: FilterValue::String("eu".into()),
            }),
            output_slots: vec![OutputSlot(3)],
        }),
        order_by: Some(crate::read::OrderBy {
            items: vec![OrderByItem {
                field: FieldTarget::Source(IdPath::new(vec![FieldId::new(4).unwrap()]).unwrap()),
                direction: OrderDirection::Desc,
                nulls: Some(NullsOrder::Last),
            }],
        }),
        pagination: Pagination::Page {
            page: 2,
            page_size: 50,
        },
        count_total: true,
        temporal: Temporal::AsOf { at: At::Version(9) },
        with_version: true,
        explain: true,
    }
}

// Hand-derived from `populated_query` against the current encoders (design
// §§5–6, 10): ReadQuery emits all ten members 0..=9; from is the repo-qualified
// TableRef array [repo, table]; select is {0: items, 1: distinct} with
// Field={1:{0:path,1:slot}}, Aggregate={2:{0:func,1:{0:path},3:slot,4:distinct}}
// (absent input skipped) and Function={5:{0:name,1:args,2:slot}}; the where
// Eq is {0:{0:path},1:{2:Int}}; group_by is {0:[[path]],1:having,2:[slots]};
// order_by is {0:[{0:path,1:dir,2:nulls}]}; Page is {1:{0:page,1:page_size}};
// AsOf is {1:{0:{0:version}}}; the trailing bool members stay plain `c3`.
const POPULATED_NUMERIC: &[u8] = &[
    0x8a, // ten present ReadQuery members
    0x00, 0x92, 0xa3, b'h', b'o', b't', 0xa5, b'u', b's', b'e', b'r',
    b's', // from ["hot","users"]
    0x01, 0x82, 0x00, 0x93, // select {0:[3 items], 1:distinct}
    // Field: {1:{0:[1], 1:slot 0}}
    0x81, 0x01, 0x82, 0x00, 0x91, 0x01, 0x01, 0x00,
    // Aggregate Sum over [2]: {2:{0:1(Sum), 1:{0:[2]}, 3:slot 1, 4:true}}
    0x81, 0x02, 0x84, 0x00, 0x01, 0x01, 0x81, 0x00, 0x91, 0x02, 0x03, 0x01, 0x04, 0xc3,
    // Function strings/upper([1]): {5:{0:name, 1:[{7:{0:[1]}}], 2:slot 2}}
    0x81, 0x05, 0x83, 0x00, 0xad, b's', b't', b'r', b'i', b'n', b'g', b's', b'/', b'u', b'p', b'p',
    b'e', b'r', 0x01, 0x91, 0x81, 0x07, 0x81, 0x00, 0x91, 0x01, 0x02, 0x02, 0x01,
    0xc3, // select distinct = true
    // where Eq: {0:[2], 1:{2:1}}
    0x02, 0x81, 0x00, 0x82, 0x00, 0x91, 0x02, 0x01, 0x81, 0x02, 0x01,
    // group_by: {0:[[3]], 1:Eq{0:[22], 1:{5:"eu"}}, 2:[slot 3]}
    0x03, 0x83, 0x00, 0x91, 0x91, 0x03, 0x01, 0x81, 0x00, 0x82, 0x00, 0x91, 0x16, 0x01, 0x81, 0x05,
    0xa2, b'e', b'u', 0x02, 0x91, 0x03, // order_by: {0:[{0:[4], 1:desc, 2:last}]}
    0x04, 0x81, 0x00, 0x91, 0x83, 0x00, 0x91, 0x04, 0x01, 0x01, 0x02, 0x01,
    // pagination Page: {1:{0:2, 1:50}}
    0x05, 0x81, 0x01, 0x82, 0x00, 0x02, 0x01, 0x32, 0x06, 0xc3, // count_total
    0x07, 0x81, 0x01, 0x81, 0x00, 0x81, 0x00, 0x09, // temporal AsOf Version(9)
    0x08, 0xc3, // with_version
    0x09, 0xc3, // explain
];

#[test]
fn read_query_fully_populated_uses_current_numeric_encoding() {
    let value = populated_query();
    let numeric = wire_encode(&value).unwrap();
    assert_eq!(numeric, POPULATED_NUMERIC);
    assert_eq!(wire_decode::<ReadQuery>(&numeric).unwrap(), value);
    // The plain serializer emits the numeric encoding for the owned members
    // through the pagination member key. A plain serializer keeps the field names
    // of nested `Pagination`/`Temporal` payloads, so the tail is not pinned here.
    let plain = rmp_serde::to_vec_named(&value).unwrap();
    const PAGINATION_MEMBER: &[u8] = &[0x05, 0x81, 0x01, 0x82, 0x00, 0x02, 0x01, 0x32];
    let offset = POPULATED_NUMERIC
        .windows(PAGINATION_MEMBER.len())
        .rposition(|window| window == PAGINATION_MEMBER)
        .expect("pagination member offset");
    assert_eq!(&plain[..=offset], &POPULATED_NUMERIC[..=offset]);
}

#[test]
fn read_query_empty_has_exact_numeric_and_named_bytes() {
    let value = smallest_query();
    let numeric = wire_encode(&value).unwrap();
    assert_eq!(numeric, SMALLEST_NUMERIC);
    assert_eq!(wire_decode::<ReadQuery>(&numeric).unwrap(), value);
    assert_eq!(rmp_serde::to_vec_named(&value).unwrap(), SMALLEST_NUMERIC);
    assert!(rmp_serde::from_slice::<ReadQuery>(SMALLEST_NAMED).is_err());
}

#[test]
fn read_query_typed_refusals_reject_unknown_and_positional_inputs() {
    let unknown_id = [
        0x83, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x01, 0x82, 0x00, 0x91, 0x00, 0x01, 0xc2,
        0x0a, 0xc0,
    ];
    let error = wire_decode::<ReadQuery>(&unknown_id).expect_err("unknown ReadQuery field decoded");
    assert!(
        typed_error_contract::matches(&error, Expected::Decode),
        "{error:?}"
    );
    match &error {
        StrictIdsError::Decode(rmp_serde::decode::Error::Syntax(message)) => {
            assert_eq!(
                message,
                "ReadQuery member 10 at [10]: invalid value: integer `10`, expected field index 0 <= i < 10"
            );
        }
        other => panic!("{other:?}"),
    }
    let positional = [0x91, 0xa5, b'u', b's', b'e', b'r', b's'];
    assert!(matches!(
        wire_decode::<ReadQuery>(&positional),
        Err(StrictIdsError::PositionalStruct)
    ));
}
