use crate::read::filter::{Cond, Filter, FilterValue};
use crate::read::{
    AggFunc, AggregateField, At, GroupBy, NullsOrder, OrderBy, OrderByItem, OrderDirection,
    Pagination, ReadQuery, Select, SelectItem, Temporal,
};
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};
use crate::TableRef;
use serde::{Deserialize, Serialize};

fn nested_query() -> ReadQuery {
    let condition = Filter::IsNull {
        field: vec!["active".into()],
    };
    let predicate = Filter::Eq {
        field: vec!["status".into()],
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
fn read_query_nested_filter_cond_has_exact_numeric_and_named_bytes() {
    let value = nested_query();
    // ReadQuery fields 0=from, 1=select, 2=where. The nested condition is
    // Filter -> FilterValue::Cond -> Cond -> Filter, with every map expanded.
    const NUMERIC: &[u8] = &[
        0x83, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x01, 0x82, 0x00, 0x91, 0x00, 0x01, 0xc2,
        0x02, 0x81, 0x00, 0x82, 0x00, 0x91, 0xa6, b's', b't', b'a', b't', b'u', b's', 0x01, 0x81,
        0x0b, 0x81, 0x00, 0x83, 0x00, 0x81, 0x09, 0x81, 0x00, 0x91, 0xa6, b'a', b'c', b't', b'i',
        b'v', b'e', 0x01, 0x81, 0x05, 0xa5, b'r', b'e', b'a', b'd', b'y', 0x02, 0x00,
    ];
    const NAMED: &[u8] = &[
        0x83, 0xa4, b'f', b'r', b'o', b'm', 0xa5, b'u', b's', b'e', b'r', b's', 0xa6, b's', b'e',
        b'l', b'e', b'c', b't', 0x82, 0xa5, b'i', b't', b'e', b'm', b's', 0x91, 0x81, 0xa4, b't',
        b'y', b'p', b'e', 0xa3, b'a', b'l', b'l', 0xa8, b'd', b'i', b's', b't', b'i', b'n', b'c',
        b't', 0xc2, 0xa5, b'w', b'h', b'e', b'r', b'e', 0x83, 0xa2, b'o', b'p', 0xa2, b'e', b'q',
        0xa5, b'f', b'i', b'e', b'l', b'd', 0x91, 0xa6, b's', b't', b'a', b't', b'u', b's', 0xa5,
        b'v', b'a', b'l', b'u', b'e', 0x81, 0xa5, b'$', b'c', b'o', b'n', b'd', 0x83, 0xa2, b'i',
        b'f', 0x82, 0xa2, b'o', b'p', 0xa7, b'i', b's', b'_', b'n', b'u', b'l', b'l', 0xa5, b'f',
        b'i', b'e', b'l', b'd', 0x91, 0xa6, b'a', b'c', b't', b'i', b'v', b'e', 0xa4, b't', b'h',
        b'e', b'n', 0xa5, b'r', b'e', b'a', b'd', b'y', 0xa4, b'e', b'l', b's', b'e', 0xc0,
    ];

    assert_eq!(wire_encode(&value).unwrap(), NUMERIC);
    assert_eq!(wire_decode::<ReadQuery>(NUMERIC).unwrap(), value);
    let named = rmp_serde::to_vec_named(&value).unwrap();
    assert_eq!(named, NAMED);
    assert_eq!(rmp_serde::from_slice::<ReadQuery>(NAMED).unwrap(), value);
    assert!(!crate::wire::codec::is_wire_mode());
}

// ── smallest value ───────────────────────────────────────────────────────────

/// Smallest ReadQuery: only `from` and `select` are present; every optional
/// member (`where`/`group_by`/`order_by`/`pagination`/`count_total`/
/// `temporal`/`with_version`/`explain`) is skipped by its `skip_serializing_if`
/// rule but still advances its declaration index (read_query.rs:15-48).
fn smallest_query() -> ReadQuery {
    ReadQuery::new("users")
}

// Smallest numeric wire form, 15 bytes; recount 1: map header (1) + from entry
// (1 + 6 for a5"users") + select entry (1 + map header (1) + items entry
// (1 + 1 + 1 for All unit index) + distinct entry (1 + 1)) = 15;
// recount 2: 82 | 00 a5 users(5) | 01 82 | 00 91 00 | 01 c2 = 15 tokens.
const SMALLEST_NUMERIC: &[u8] = &[
    0x82, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x01, 0x82, 0x00, 0x91, 0x00, 0x01, 0xc2,
];

// Smallest named form, 47 bytes; recount: map2 header (1) + "from" key
// a4+4 (5) + "users" a5+5 (6) + "select" key a6+6 (7) + select map header
// 0x82 (1) + "items" key a5+5 (6) + items array 0x91 (1) + item map 0x81
// (1) + "type" key a4+4 (5) + "all" a3+3 (4) + "distinct" key a8+8 (9) +
// false 0xc2 (1) = 47. Identical to table_ref_tests.rs:11-14's
// READ_QUERY_NAMED.
const SMALLEST_NAMED: &[u8] = &[
    0x82, 0xa4, b'f', b'r', b'o', b'm', 0xa5, b'u', b's', b'e', b'r', b's', 0xa6, b's', b'e', b'l',
    b'e', b'c', b't', 0x82, 0xa5, b'i', b't', b'e', b'm', b's', 0x91, 0x81, 0xa4, b't', b'y', b'p',
    b'e', 0xa3, b'a', b'l', b'l', 0xa8, b'd', b'i', b's', b't', b'i', b'n', b'c', b't', 0xc2,
];

#[test]
fn read_query_smallest_has_exact_numeric_and_named_bytes() {
    let value = smallest_query();
    assert_eq!(wire_encode(&value).unwrap(), SMALLEST_NUMERIC);
    assert_eq!(wire_decode::<ReadQuery>(SMALLEST_NUMERIC).unwrap(), value);
    assert_eq!(rmp_serde::to_vec_named(&value).unwrap(), SMALLEST_NAMED);
    assert_eq!(
        rmp_serde::from_slice::<ReadQuery>(SMALLEST_NAMED).unwrap(),
        value
    );
}

// ── fully populated value ────────────────────────────────────────────────────

fn full_query() -> ReadQuery {
    ReadQuery {
        from: TableRef::with_repo("hot", "users"),
        select: Select {
            items: vec![
                SelectItem::Field {
                    path: vec!["id".into()],
                    alias: Some("k".into()),
                },
                SelectItem::Aggregate {
                    func: AggFunc::Sum,
                    field: AggregateField::Field(vec!["amount".into()]),
                    input: None,
                    alias: None,
                    distinct: true,
                },
                SelectItem::Function {
                    name: "strings/upper".into(),
                    args: vec![FilterValue::FieldRef {
                        path: vec!["name".into()],
                    }],
                    alias: None,
                },
            ],
            distinct: true,
        },
        r#where: Some(Filter::Eq {
            field: vec!["status".into()],
            value: FilterValue::Int(1),
        }),
        group_by: Some(GroupBy {
            fields: vec![vec!["region".into()]],
            having: Some(Filter::Eq {
                field: vec!["region".into()],
                value: FilterValue::String("eu".into()),
            }),
        }),
        order_by: Some(OrderBy {
            items: vec![OrderByItem {
                field: vec!["ts".into()],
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

// Fully populated numeric wire form, 162 bytes. Member ids are declaration
// order: from=0, select=1, where=2, group_by=3, order_by=4, pagination=5,
// count_total=6, temporal=7, with_version=8, explain=9.
//
// QueryValue slot encodings pinned by this frame (passthrough, identical in
// named mode): Int -> bare msgpack int (0x01); every FilterValue slot keeps
// its wire id map ({2: 1} Int, {5: "eu"} String, {7: {0: path}} FieldRef).
const FULL_NUMERIC: &[u8] = &[
    0x8a, // 10 present members
    // from = 0: TableRef::with_repo("hot","users") -> ["hot","users"]
    0x00, 0x92, 0xa3, b'h', b'o', b't', 0xa5, b'u', b's', b'e', b'r', b's', // 12
    // select = 1: Select {0: items, 1: distinct:true}
    0x01, 0x82, 0x00, 0x93, // items: array of 3
    // [0] Field{["id"], alias "k"}: {1:{0:["id"],1:"k"}} (11 bytes)
    0x81, 0x01, 0x82, 0x00, 0x91, 0xa2, b'i', b'd', 0x01, 0xa1, b'k',
    // [1] Aggregate{func Sum(1), field Field(["amount"]), distinct true}:
    // {2:{0:1,1:{0:["amount"]},4:true}} (19 bytes)
    0x81, 0x02, 0x83, 0x00, 0x01, 0x01, 0x81, 0x00, 0x91, 0xa6, b'a', b'm', b'o', b'u', b'n', b't',
    0x04, 0xc3,
    // [2] Function{"strings/upper", args [$ref ["name"]]}:
    // {5:{0:"strings/upper",1:[{7:{0:["name"]}}]}} (30 bytes)
    0x81, 0x05, 0x82, 0x00, 0xad, b's', b't', b'r', b'i', b'n', b'g', b's', b'/', b'u', b'p', b'p',
    b'e', b'r', 0x01, 0x91, 0x81, 0x07, 0x81, 0x00, 0x91, 0xa4, b'n', b'a', b'm', b'e', 0x01,
    0xc3, // distinct: true
    // where = 2: Filter::Eq{["status"], Int(1)} -> {0:{0:["status"],1:{2:1}}} (16)
    0x02, 0x81, 0x00, 0x82, 0x00, 0x91, 0xa6, b's', b't', b'a', b't', b'u', b's', 0x01, 0x81, 0x02,
    0x01, // group_by = 3: GroupBy {0: [["region"]], 1: Eq{["region"],{5:"eu"}}} (30)
    0x03, 0x82, 0x00, 0x91, 0x91, 0xa6, b'r', b'e', b'g', b'i', b'o', b'n', 0x01, 0x81, 0x00, 0x82,
    0x00, 0x91, 0xa6, b'r', b'e', b'g', b'i', b'o', b'n', 0x01, 0x81, 0x05, 0xa2, b'e', b'u',
    // order_by = 4: OrderBy {0: [item{0:["ts"],1:Desc(1),2:Last(1)}]} (13)
    0x04, 0x81, 0x00, 0x91, 0x83, 0x00, 0x91, 0xa2, b't', b's', 0x01, 0x01, 0x02, 0x01,
    // pagination = 5: Page{page:2, page_size:50} -> {1:{0:2,1:50}} (7)
    0x05, 0x81, 0x01, 0x82, 0x00, 0x02, 0x01, 0x32, // count_total = 6: true
    0x06, 0xc3, // temporal = 7: AsOf{at: Version(9)} -> {1:{0:{0:9}}} (7)
    0x07, 0x81, 0x01, 0x81, 0x00, 0x81, 0x00, 0x09, // with_version = 8: true
    0x08, 0xc3, // explain = 9: true
    0x09, 0xc3,
];

// Fully populated NAMED bytes, 432 bytes, hand-derived from the named serde
// of every member (internally tagged enums keep their string tags; plain
// structs keep declaration-order string keys; skipped members stay absent).
// Recount by segment: map10 header (1) + from entry (5 + 12) + select entry
// (7 + 147) + where entry (6 + 28) + group_by entry (9 + 54) + order_by
// entry (9 + 45) + pagination entry (11 + 28) + count_total entry (12 + 1)
// + temporal entry (9 + 25) + with_version entry (13 + 1) + explain entry
// (8 + 1) = 1+17+154+34+63+54+39+13+34+14+9 = 432.
const FULL_NAMED: &[u8] = &[
    0x8a, // 10 named members
    // "from": ["hot","users"]
    0xa4, b'f', b'r', b'o', b'm', 0x92, 0xa3, b'h', b'o', b't', 0xa5, b'u', b's', b'e', b'r',
    b's', // 17
    // "select": {"items": [...3 items...], "distinct": true} (154)
    0xa6, b's', b'e', b'l', b'e', b'c', b't', 0x82, 0xa5, b'i', b't', b'e', b'm', b's', 0x93,
    // {"type":"field","path":["id"],"alias":"k"} (29)
    0x83, 0xa4, b't', b'y', b'p', b'e', 0xa5, b'f', b'i', b'e', b'l', b'd', 0xa4, b'p', b'a', b't',
    b'h', 0x91, 0xa2, b'i', b'd', 0xa5, b'a', b'l', b'i', b'a', b's', 0xa1, b'k',
    // {"type":"aggregate","func":"sum","field":["amount"],"distinct":true} (49)
    0x84, 0xa4, b't', b'y', b'p', b'e', 0xa9, b'a', b'g', b'g', b'r', b'e', b'g', b'a', b't', b'e',
    0xa4, b'f', b'u', b'n', b'c', 0xa3, b's', b'u', b'm', 0xa5, b'f', b'i', b'e', b'l', b'd', 0x91,
    0xa6, b'a', b'm', b'o', b'u', b'n', b't', 0xa8, b'd', b'i', b's', b't', b'i', b'n', b'c', b't',
    0xc3, // {"type":"function","name":"strings/upper","args":[{"$ref":["name"]}]} (51)
    0x83, 0xa4, b't', b'y', b'p', b'e', 0xa8, b'f', b'u', b'n', b'c', b't', b'i', b'o', b'n', 0xa4,
    b'n', b'a', b'm', b'e', 0xad, b's', b't', b'r', b'i', b'n', b'g', b's', b'/', b'u', b'p', b'p',
    b'e', b'r', 0xa4, b'a', b'r', b'g', b's', 0x91, 0x81, 0xa4, 0x24, b'r', b'e', b'f', 0x91, 0xa4,
    b'n', b'a', b'm', b'e', 0xa8, b'd', b'i', b's', b't', b'i', b'n', b'c', b't',
    0xc3, // distinct: true
    // "where": {"op":"eq","field":["status"],"value":1} (28 + key 6)
    0xa5, b'w', b'h', b'e', b'r', b'e', 0x83, 0xa2, b'o', b'p', 0xa2, b'e', b'q', 0xa5, b'f', b'i',
    b'e', b'l', b'd', 0x91, 0xa6, b's', b't', b'a', b't', b'u', b's', 0xa5, b'v', b'a', b'l', b'u',
    b'e', 0x01, // "group_by": {"fields":[["region"]],"having":{...eq eu}} (54 + key 9)
    0xa8, b'g', b'r', b'o', b'u', b'p', b'_', b'b', b'y', 0x82, 0xa6, b'f', b'i', b'e', b'l', b'd',
    b's', 0x91, 0x91, 0xa6, b'r', b'e', b'g', b'i', b'o', b'n', 0xa6, b'h', b'a', b'v', b'i', b'n',
    b'g', 0x83, 0xa2, b'o', b'p', 0xa2, b'e', b'q', 0xa5, b'f', b'i', b'e', b'l', b'd', 0x91, 0xa6,
    b'r', b'e', b'g', b'i', b'o', b'n', 0xa5, b'v', b'a', b'l', b'u', b'e', 0xa2, b'e', b'u',
    // "order_by": {"items":[{"field":["ts"],"direction":"desc","nulls":"last"}]} (45 + key 9)
    0xa8, b'o', b'r', b'd', b'e', b'r', b'_', b'b', b'y', 0x81, 0xa5, b'i', b't', b'e', b'm', b's',
    0x91, 0x83, 0xa5, b'f', b'i', b'e', b'l', b'd', 0x91, 0xa2, b't', b's', 0xa9, b'd', b'i', b'r',
    b'e', b'c', b't', b'i', b'o', b'n', 0xa4, b'd', b'e', b's', b'c', 0xa5, b'n', b'u', b'l', b'l',
    b's', 0xa4, b'l', b'a', b's', b't',
    // "pagination": {"mode":"Page","page":2,"page_size":50} (28 + key 11)
    0xaa, b'p', b'a', b'g', b'i', b'n', b'a', b't', b'i', b'o', b'n', 0x83, 0xa4, b'm', b'o', b'd',
    b'e', 0xa4, b'P', b'a', b'g', b'e', 0xa4, b'p', b'a', b'g', b'e', 0x02, 0xa9, b'p', b'a', b'g',
    b'e', b'_', b's', b'i', b'z', b'e', 0x32, // "count_total": true
    0xab, b'c', b'o', b'u', b'n', b't', b'_', b't', b'o', b't', b'a', b'l', 0xc3,
    // "temporal": {"kind":"as_of","at":{"version":9}} (25 + key 9)
    0xa8, b't', b'e', b'm', b'p', b'o', b'r', b'a', b'l', 0x82, 0xa4, b'k', b'i', b'n', b'd', 0xa5,
    b'a', b's', b'_', b'o', b'f', 0xa2, b'a', b't', 0x81, 0xa7, b'v', b'e', b'r', b's', b'i', b'o',
    b'n', 0x09, // "with_version": true
    0xac, b'w', b'i', b't', b'h', b'_', b'v', b'e', b'r', b's', b'i', b'o', b'n', 0xc3,
    // "explain": true
    0xa7, b'e', b'x', b'p', b'l', b'a', b'i', b'n', 0xc3,
];

// Named-mode twins: plain serde structs mirroring every ReadQuery member and
// its skipped members, so `to_vec_named` byte equality is checked against an
// independently written schema (group_by_tests.rs style).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FullSelectTwin {
    items: Vec<FullItemTwin>,
    distinct: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum FullItemTwin {
    Field {
        path: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        alias: Option<String>,
    },
    Aggregate {
        func: AggFunc,
        field: AggregateField,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        alias: Option<String>,
        #[serde(default)]
        distinct: bool,
    },
    Function {
        name: String,
        #[serde(default)]
        args: Vec<FilterValue>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        alias: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FullGroupByTwin {
    fields: Vec<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    having: Option<Filter>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FullOrderByTwin {
    items: Vec<FullOrderItemTwin>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FullOrderItemTwin {
    field: Vec<String>,
    #[serde(default)]
    direction: OrderDirection,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    nulls: Option<NullsOrder>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(tag = "mode", deny_unknown_fields)]
enum FullPaginationTwin {
    Page {
        page: u64,
        page_size: u64,
    },
    #[default]
    None,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum FullTemporalTwin {
    AsOf { at: At },
}

impl Default for FullTemporalTwin {
    fn default() -> Self {
        FullTemporalTwin::AsOf { at: At::Version(0) }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FullQueryTwin {
    from: TableRef,
    select: FullSelectTwin,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    r#where: Option<Filter>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    group_by: Option<FullGroupByTwin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    order_by: Option<FullOrderByTwin>,
    #[serde(default, skip_serializing_if = "FullPaginationTwin::is_none")]
    pagination: FullPaginationTwin,
    #[serde(default, skip_serializing_if = "is_false_twin")]
    count_total: bool,
    #[serde(default, skip_serializing_if = "FullTemporalTwin::is_as_of_never")]
    temporal: FullTemporalTwin,
    #[serde(default, skip_serializing_if = "is_false_twin")]
    with_version: bool,
    #[serde(default, skip_serializing_if = "is_false_twin")]
    explain: bool,
}

fn is_false_twin(value: &bool) -> bool {
    !*value
}

impl FullPaginationTwin {
    fn is_none(value: &Self) -> bool {
        matches!(value, FullPaginationTwin::None)
    }
}

impl FullTemporalTwin {
    fn is_as_of_never(_: &Self) -> bool {
        false
    }
}

#[test]
fn read_query_fully_populated_has_exact_numeric_and_named_bytes() {
    let value = full_query();
    assert_eq!(wire_encode(&value).unwrap(), FULL_NUMERIC);
    assert_eq!(wire_decode::<ReadQuery>(FULL_NUMERIC).unwrap(), value);
    // Exact hand-derived named bytes (see FULL_NAMED below), asserted against
    // the real named serializer and named decoder — not merely twin equality.
    let named = rmp_serde::to_vec_named(&value).unwrap();
    assert_eq!(named, FULL_NAMED);
    assert_eq!(rmp_serde::from_slice::<ReadQuery>(&named).unwrap(), value);

    let twin = FullQueryTwin {
        from: TableRef::with_repo("hot", "users"),
        select: FullSelectTwin {
            items: vec![
                FullItemTwin::Field {
                    path: vec!["id".into()],
                    alias: Some("k".into()),
                },
                FullItemTwin::Aggregate {
                    func: AggFunc::Sum,
                    field: AggregateField::Field(vec!["amount".into()]),
                    alias: None,
                    distinct: true,
                },
                FullItemTwin::Function {
                    name: "strings/upper".into(),
                    args: vec![FilterValue::FieldRef {
                        path: vec!["name".into()],
                    }],
                    alias: None,
                },
            ],
            distinct: true,
        },
        r#where: Some(Filter::Eq {
            field: vec!["status".into()],
            value: FilterValue::Int(1),
        }),
        group_by: Some(FullGroupByTwin {
            fields: vec![vec!["region".into()]],
            having: Some(Filter::Eq {
                field: vec!["region".into()],
                value: FilterValue::String("eu".into()),
            }),
        }),
        order_by: Some(FullOrderByTwin {
            items: vec![FullOrderItemTwin {
                field: vec!["ts".into()],
                direction: OrderDirection::Desc,
                nulls: Some(NullsOrder::Last),
            }],
        }),
        pagination: FullPaginationTwin::Page {
            page: 2,
            page_size: 50,
        },
        count_total: true,
        temporal: FullTemporalTwin::AsOf { at: At::Version(9) },
        with_version: true,
        explain: true,
    };
    let named = rmp_serde::to_vec_named(&value).unwrap();
    assert_eq!(named, rmp_serde::to_vec_named(&twin).unwrap());
    assert_eq!(rmp_serde::from_slice::<ReadQuery>(&named).unwrap(), value);
    assert_eq!(
        rmp_serde::from_slice::<FullQueryTwin>(&named).unwrap(),
        twin
    );
    assert!(!crate::wire::codec::is_wire_mode());
}

// ── reject cases ─────────────────────────────────────────────────────────────

#[test]
fn read_query_rejects_unknown_member_after_valid_members() {
    // Smallest frame followed by unknown member id 10 (declared ids are 0..=9)
    // under deny_unknown_fields (read_query.rs:14).
    // 17 bytes; recount: map3 header (1) + SMALLEST_NUMERIC members (14) +
    // unknown key 0x0a + nil 0xc0 = 17.
    let bytes = [
        0x83, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x01, 0x82, 0x00, 0x91, 0x00, 0x01, 0xc2,
        0x0a, 0xc0,
    ];
    let error = wire_decode::<ReadQuery>(&bytes).expect_err("unknown ReadQuery member decoded");
    assert!(
        typed_error_contract::matches(&error, Expected::Decode),
        "{bytes:02x?}: {error:?}, expected Decode"
    );
    // StrictIdsError::Decode wraps the underlying rmp_serde error; its Display
    // prefixes "MessagePack decoding failed: {0}", so assert against the
    // nested E's exact serde message instead of the wrapper Display
    // (field_rule_tests.rs:645-648 style).
    match &error {
        StrictIdsError::Decode(rmp_serde::decode::Error::Syntax(message)) => {
            let exact = "invalid value: integer `10`, expected field index 0 <= i < 10";
            assert_eq!(message, exact, "{bytes:02x?}: {message:?} != {exact:?}");
        }
        other => {
            panic!("{bytes:02x?}: {other:?}, expected Decode(rmp_serde::decode::Error::Syntax(_))")
        }
    }
}

#[test]
fn read_query_rejects_positional_payload() {
    // A top-level array is refused: StrictIds::deserialize_struct only accepts
    // maps (strict_ids.rs deserialize_struct -> "StrictIds: positional struct
    // rejected").
    assert!(matches!(
        wire_decode::<ReadQuery>(&[0x91, 0xa5, b'u', b's', b'e', b'r', b's']),
        Err(StrictIdsError::PositionalStruct)
    ));
}

// Derive anchors: ReadQuery members and serde attrs are
// read/core/read_query.rs:13-48; TableRef wire forms are
// ops/table_ref.rs:55-71; Select/SelectItem ids are read/core/select.rs:20-28
// and select.rs:61-168 (pinned in tagged/select_item_tests.rs); Filter ids are
// read/filter/filter_enum.rs (pinned in filter/filter_tests.rs); FilterValue
// wire slots are read/filter/filter_value.rs:167-216 (Null=0, Bool=1, Int=2,
// Float=3, Binary=4, String=5, Array=6, FieldRef=7, QueryRef=8, FnCall=9,
// Expr=10, Cond=11, Param=12); GroupBy ids are read/clause/group_by.rs;
// OrderBy/OrderByItem ids are read/clause/order_by.rs:9-45; Pagination ids are
// read/clause/limit.rs (pinned in tagged/pagination_tests.rs); Temporal ids
// are read/clause/temporal.rs (pinned in tagged/temporal_tests.rs).
