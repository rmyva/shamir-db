//! What the reply half writes, the request half reads back to the same bytes:
//! records over all kinds of values.

use shamir_query_types::read::{QueryRecord, QueryResult};
use shamir_query_types::wire::codec::wire_encode;
use shamir_query_types::wire::preflight::decode_db_request;
use shamir_query_types::write::DVal;

use crate::json::{self, tagged, Place, Tagged};
use crate::parse;
use crate::tests::cases::{hex, names_for, request_of, MAIN_NAMES};
use crate::tests::replies::support::{batch_with, rendered};

/// A deterministic stream of numbers (splitmix64), so a failure comes again.
pub(in crate::tests) struct Numbers(pub(in crate::tests) u64);

impl Numbers {
    fn number(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        mixed ^ (mixed >> 31)
    }

    pub(in crate::tests) fn below(&mut self, limit: usize) -> usize {
        (self.number() % limit as u64) as usize
    }

    fn one_of<T: Copy>(&mut self, items: &[T]) -> T {
        items[self.below(items.len())]
    }
}

/// Every name of the dictionary; two of them look like a tag or an expression.
const NAMES: [&str; 14] = [
    "id", "name", "age", "email", "address", "tags", "total", "body", "$fn", "$i64", "_version",
    "_ts", "city", "zip",
];

/// Integers around every limit of the form and of the wire.
const INTEGERS: [i64; 16] = [
    0,
    -1,
    127,
    128,
    -32,
    -33,
    65_535,
    65_536,
    (1 << 53) - 1,
    1 << 53,
    -(1 << 53) + 1,
    -(1 << 53),
    1 << 62,
    i64::MAX,
    i64::MIN,
    i64::MIN + 1,
];

const FLOATS: [f64; 14] = [
    0.0,
    -0.0,
    5.0,
    -7.0,
    0.1,
    1.5e-300,
    1e21,
    1e300,
    9_007_199_254_740_993.0,
    f64::MAX,
    f64::MIN_POSITIVE,
    5e-324,
    f64::EPSILON,
    -123_456.789,
];

const TEXTS: [&str; 9] = [
    "",
    "a",
    "$fn",
    "\"\\/\u{8}\u{c}\n\r\t\u{1}\u{7f}",
    "\u{fc}\u{20ac}\u{1f600}",
    "\u{2028}\u{2029}",
    "{\"$i64\": \"1\"}",
    "null",
    "9007199254740993",
];

pub(in crate::tests) fn value(numbers: &mut Numbers, depth: usize) -> DVal {
    // Containers only while there is depth left.
    let kinds = if depth == 0 { 9 } else { 12 };
    match numbers.below(kinds) {
        0 => DVal::Null,
        1 => DVal::Bool(numbers.below(2) == 0),
        2 => DVal::Int(numbers.one_of(&INTEGERS)),
        3 => DVal::Int(numbers.number() as i64),
        4 => DVal::Uint((1 << 63) | numbers.number()),
        5 => DVal::Float(numbers.one_of(&FLOATS)),
        6 => {
            let value = f64::from_bits(numbers.number());
            DVal::Float(if value.is_finite() { value } else { 0.5 })
        }
        7 => {
            let len = numbers.below(5);
            DVal::Binary((0..len).map(|_| numbers.number() as u8).collect())
        }
        8 => DVal::String(numbers.one_of(&TEXTS).to_owned()),
        9 => {
            let len = numbers.below(4);
            DVal::Array((0..len).map(|_| value(numbers, depth - 1)).collect())
        }
        _ => record(numbers, depth - 1),
    }
}

fn record(numbers: &mut Numbers, depth: usize) -> DVal {
    let len = numbers.below(4);
    let fields = (0..len).map(|_| {
        let name = numbers.one_of(&NAMES);
        (MAIN_NAMES.field(name), value(numbers, depth))
    });
    DVal::Map(fields.collect())
}

/// The text of the one record in the reply to a read.
fn text_of(row: DVal) -> String {
    let reply = batch_with(QueryResult::records_only(vec![QueryRecord::Full(
        row, None,
    )]));
    let text = rendered(&request_of(r#"{"a": {"from": "users"}}"#), &reply).unwrap();
    let (_, text) = text.split_once(r#""records":["#).unwrap();
    let (text, _) = text.split_once(r#"]}},"execution_plan":"#).unwrap();
    text.to_owned()
}

/// `bytes` stand in the request `entry`, which the server takes.
pub(super) fn check(entry: &str, bytes: &[u8]) {
    let request = parse(request_of(&format!("{{\"a\": {entry}}}")).as_bytes())
        .unwrap_or_else(|error| panic!("{error}\n{entry}"));
    let encoded = request
        .encode(&names_for(request.wanted()))
        .unwrap_or_else(|error| panic!("{error}\n{entry}"));
    assert!(
        encoded.windows(bytes.len()).any(|part| part == bytes),
        "{entry}\n{}\nis not in\n{}",
        hex(bytes),
        hex(&encoded)
    );
    decode_db_request(&encoded).unwrap_or_else(|error| panic!("{error}\n{entry}"));
}

#[test]
fn a_record_that_is_read_and_written_again() {
    let numbers = &mut Numbers(2834);
    for _ in 0..2_000 {
        let row = record(numbers, 4);
        let bytes = wire_encode(&row).unwrap();
        let entry = format!(
            r#"{{"insert_into": "users", "values": [{}]}}"#,
            text_of(row)
        );
        check(&entry, &bytes);
    }
}

/// Each value of the lists alone, so every kind is there for certain.
#[test]
fn every_kind_of_value_is_read_and_written_again() {
    let integers = INTEGERS.into_iter().map(DVal::Int);
    let floats = FLOATS.into_iter().map(DVal::Float);
    let texts = TEXTS.into_iter().map(|text| DVal::String(text.to_owned()));
    let mut values: Vec<DVal> = integers.chain(floats).chain(texts).collect();
    values.extend([
        DVal::Null,
        DVal::Bool(false),
        DVal::Bool(true),
        DVal::Uint(1 << 63),
        DVal::Uint(u64::MAX),
        DVal::Binary(Vec::new()),
        DVal::Binary((0..=255).collect()),
        DVal::Array(Vec::new()),
        DVal::Map(std::iter::empty().collect()),
    ]);
    // Each name alone and beside another one: some would read as a tag.
    for name in NAMES {
        let other = if name == "age" { "name" } else { "age" };
        let field = |name: &str| (MAIN_NAMES.field(name), DVal::String("NOW".to_owned()));
        values.push(DVal::Map([field(name)].into_iter().collect()));
        values.push(DVal::Map([field(name), field(other)].into_iter().collect()));
    }
    for value in values {
        let row = DVal::Map([(MAIN_NAMES.field("body"), value)].into_iter().collect());
        let bytes = wire_encode(&row).unwrap();
        let entry = format!(
            r#"{{"insert_into": "users", "values": [{}]}}"#,
            text_of(row)
        );
        check(&entry, &bytes);
    }
}

/// Floats a record cannot hold are still written so that they can be read.
#[test]
fn floats_that_are_no_numbers() {
    for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let field = [(MAIN_NAMES.field("body"), DVal::Float(value))];
        let text = text_of(DVal::Map(field.into_iter().collect()));
        let json = json::parse(text.as_bytes()).unwrap();
        let body = json.get("body").unwrap();
        let Some(Tagged::Float(read)) = tagged(body, &Place::ROOT).unwrap() else {
            panic!("{text}");
        };
        assert!(read == value || (read.is_nan() && value.is_nan()), "{text}");
    }
}
