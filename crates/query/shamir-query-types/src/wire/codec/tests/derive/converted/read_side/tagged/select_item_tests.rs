use crate::filter::FilterValue;
use crate::read::{AggFunc, AggregateField, SelectExpr, SelectItem};
use crate::wire::codec::tests::derive::typed_error_contract;
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};
use serde::{Deserialize, Serialize};

fn deserialize_aggregate_input<'de, D>(deserializer: D) -> Result<Option<FilterValue>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    FilterValue::deserialize(deserializer).map(Some)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
enum SelectExprValueTwin {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum SelectExprTwin {
    Add {
        left: Box<SelectExprTwin>,
        right: Box<SelectExprTwin>,
    },
    Sub {
        left: Box<SelectExprTwin>,
        right: Box<SelectExprTwin>,
    },
    Mul {
        left: Box<SelectExprTwin>,
        right: Box<SelectExprTwin>,
    },
    Div {
        left: Box<SelectExprTwin>,
        right: Box<SelectExprTwin>,
    },
    Field {
        path: Vec<String>,
    },
    Literal {
        value: SelectExprValueTwin,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum SelectItemTwin {
    All,
    Field {
        path: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        alias: Option<String>,
    },
    Aggregate {
        func: AggFunc,
        field: AggregateField,
        #[serde(
            default,
            deserialize_with = "deserialize_aggregate_input",
            skip_serializing_if = "Option::is_none"
        )]
        input: Option<FilterValue>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        alias: Option<String>,
        #[serde(default)]
        distinct: bool,
    },
    CountAll {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        alias: Option<String>,
    },
    AggregateFn {
        name: String,
        field: AggregateField,
        #[serde(
            default,
            deserialize_with = "deserialize_aggregate_input",
            skip_serializing_if = "Option::is_none"
        )]
        input: Option<FilterValue>,
        #[serde(default)]
        args: Vec<FilterValue>,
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
    #[serde(rename = "expr")]
    Expression {
        expr: SelectExprTwin,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        alias: Option<String>,
    },
}

#[test]
fn select_item_supported_variants_have_exact_numeric_and_named_bytes() {
    let cases = [
        (SelectItem::All, SelectItemTwin::All, vec![0x00]),
        (
            SelectItem::Field {
                path: vec!["catalog".to_string(), "orders".to_string()],
                alias: None,
            },
            SelectItemTwin::Field {
                path: vec!["catalog".to_string(), "orders".to_string()],
                alias: None,
            },
            vec![
                0x81, 0x01, 0x81, 0x00, 0x92, 0xa7, b'c', b'a', b't', b'a', b'l', b'o', b'g', 0xa6,
                b'o', b'r', b'd', b'e', b'r', b's',
            ],
        ),
        (
            SelectItem::Field {
                path: vec!["catalog".to_string(), "orders".to_string()],
                alias: Some("order_label".to_string()),
            },
            SelectItemTwin::Field {
                path: vec!["catalog".to_string(), "orders".to_string()],
                alias: Some("order_label".to_string()),
            },
            vec![
                0x81, 0x01, 0x82, 0x00, 0x92, 0xa7, b'c', b'a', b't', b'a', b'l', b'o', b'g', 0xa6,
                b'o', b'r', b'd', b'e', b'r', b's', 0x01, 0xab, b'o', b'r', b'd', b'e', b'r', b'_',
                b'l', b'a', b'b', b'e', b'l',
            ],
        ),
        (
            SelectItem::Expression {
                expr: SelectExpr::Literal {
                    value: crate::read::SelectExprValue::Int(5),
                },
                alias: None,
            },
            SelectItemTwin::Expression {
                expr: SelectExprTwin::Literal {
                    value: SelectExprValueTwin::Int(5),
                },
                alias: None,
            },
            vec![
                0x81, 0x06, 0x81, 0x00, 0x81, 0x05, 0x81, 0x00, 0x81, 0x02, 0x05,
            ],
        ),
        (
            SelectItem::Expression {
                expr: SelectExpr::Field {
                    path: vec!["x".to_string()],
                },
                alias: None,
            },
            SelectItemTwin::Expression {
                expr: SelectExprTwin::Field {
                    path: vec!["x".to_string()],
                },
                alias: None,
            },
            vec![
                0x81, 0x06, 0x81, 0x00, 0x81, 0x04, 0x81, 0x00, 0x91, 0xa1, b'x',
            ],
        ),
        (
            SelectItem::Expression {
                expr: SelectExpr::Field {
                    path: vec!["x".to_string()],
                },
                alias: Some("lbl".to_string()),
            },
            SelectItemTwin::Expression {
                expr: SelectExprTwin::Field {
                    path: vec!["x".to_string()],
                },
                alias: Some("lbl".to_string()),
            },
            vec![
                0x81, 0x06, 0x82, 0x00, 0x81, 0x04, 0x81, 0x00, 0x91, 0xa1, b'x', 0x01, 0xa3, b'l',
                b'b', b'l',
            ],
        ),
        (
            SelectItem::CountAll { alias: None },
            SelectItemTwin::CountAll { alias: None },
            vec![0x81, 0x03, 0x80],
        ),
        (
            SelectItem::CountAll {
                alias: Some("total_rows".to_string()),
            },
            SelectItemTwin::CountAll {
                alias: Some("total_rows".to_string()),
            },
            vec![
                0x81, 0x03, 0x81, 0x00, 0xaa, b't', b'o', b't', b'a', b'l', b'_', b'r', b'o', b'w',
                b's',
            ],
        ),
    ];

    for (value, twin, golden) in cases {
        let named = rmp_serde::to_vec_named(&value).unwrap();
        assert_eq!(named, rmp_serde::to_vec_named(&twin).unwrap());
        assert_eq!(rmp_serde::from_slice::<SelectItem>(&named).unwrap(), value);
        assert_eq!(wire_encode(&value).unwrap(), golden);
        assert_eq!(wire_decode::<SelectItem>(&golden).unwrap(), value);
    }

    let expression_literal = SelectItem::Expression {
        expr: SelectExpr::Literal {
            value: crate::read::SelectExprValue::Int(5),
        },
        alias: None,
    };
    assert_eq!(
        rmp_serde::to_vec_named(&expression_literal).unwrap(),
        [
            0x82, 0xa4, b't', b'y', b'p', b'e', 0xa4, b'e', b'x', b'p', b'r', 0xa4, b'e', b'x',
            b'p', b'r', 0x82, 0xa2, b'o', b'p', 0xa7, b'l', b'i', b't', b'e', b'r', b'a', b'l',
            0xa5, b'v', b'a', b'l', b'u', b'e', 0x05,
        ]
    );

    // Literal named string-key map: {"type":"field","path":["catalog","orders"]}.
    assert_eq!(
        rmp_serde::to_vec_named(&SelectItem::Field {
            path: vec!["catalog".to_string(), "orders".to_string()],
            alias: None,
        })
        .unwrap(),
        [
            0x82, 0xa4, b't', b'y', b'p', b'e', 0xa5, b'f', b'i', b'e', b'l', b'd', 0xa4, b'p',
            b'a', b't', b'h', 0x92, 0xa7, b'c', b'a', b't', b'a', b'l', b'o', b'g', 0xa6, b'o',
            b'r', b'd', b'e', b'r', b's',
        ]
    );
}

#[test]
fn select_item_follows_the_shared_typed_error_contract() {
    // SelectItem has unit id 0 (All) and payload id 1 (Field), as required by the helper.
    typed_error_contract::assert_cases::<SelectItem>("SelectItem");
}

#[test]
fn select_item_rejects_unknown_and_positional_field_payloads() {
    // Field declares ids 0 (path) and 1 (alias); id 2 is unknown and denied.
    let unknown_field = [0x81, 0x01, 0x82, 0x00, 0x90, 0x02, 0xc0];
    assert!(matches!(
        wire_decode::<SelectItem>(&unknown_field),
        Err(StrictIdsError::Decode(_))
    ));

    // Positional arrays are rejected instead of the indexed payload map.
    let positional = [0x81, 0x01, 0x92, 0x90, 0xc0];
    assert!(matches!(
        wire_decode::<SelectItem>(&positional),
        Err(StrictIdsError::PositionalStruct)
    ));
}

// Aggregate is excluded because it contains AggFunc, AggregateField and FilterValue payloads;
// AggregateFn is excluded because it contains AggregateField and FilterValue; Function is excluded
// because its args contain FilterValue. Expression/Field and Expression/Literal are covered;
// remaining closed boundaries are unchanged. No successful named/numeric oracle or round-trip is
// made through the excluded unconverted payloads.
