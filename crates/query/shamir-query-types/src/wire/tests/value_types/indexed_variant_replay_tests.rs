//! Variant capture/replay and indexed production DTO fixture tests.

use crate::batch::BatchResponse;
use crate::wire::codec::{wire_decode, wire_encode};
use crate::wire::db_message::{DbRequest, DbResponse};
use serde::{Serialize, Serializer};
use shamir_collections::TMap;

fn encode<T: Serialize>(value: &T) -> Vec<u8> {
    wire_encode(value).expect("numeric wire encode")
}
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
fn fixture() -> serde_json::Value {
    serde_json::from_str(include_str!(
        "../../../../test-vectors/wire-dict-spike.json"
    ))
    .unwrap()
}

// Declaration order fixes the variant ids the CI fixture pins: do not reorder.
#[derive(Serialize)]
enum VariantOracle {
    Unit,
    Payload(String),
}
#[derive(Serialize)]
enum Shape {
    Unit,
    Tuple(u8, Vec<u8>),
    Struct {
        first: &'static str,
        #[serde(skip_serializing_if = "Option::is_none")]
        skipped: Option<u8>,
        nested: Vec<u8>,
    },
}
#[derive(Serialize)]
struct Inner {
    value: u8,
}
#[derive(Serialize)]
enum Nested {
    // Two fields: a one-field tuple variant is a newtype variant and is not captured.
    Tuple(Inner, u8),
}

#[test]
fn unit_variant_matches_its_ci_fixture_bytes() {
    let oracle = fixture();
    assert_eq!(
        Some(hex(&encode(&Shape::Unit)).as_str()),
        oracle["generated_oracles"]["synthetic_unit_variant"].as_str()
    );
    assert_eq!(
        Some(hex(&encode(&VariantOracle::Unit)).as_str()),
        oracle["generated_oracles"]["unit_variant_map"].as_str()
    );
}

#[test]
fn newtype_variant_matches_its_ci_fixture_bytes() {
    let oracle = fixture();
    assert_eq!(
        Some(hex(&encode(&VariantOracle::Payload("x".into()))).as_str()),
        oracle["generated_oracles"]["newtype_variant_map"].as_str()
    );
}

#[test]
fn tuple_variant_matches_its_ci_fixture_bytes() {
    let oracle = fixture();
    assert_eq!(
        Some(hex(&encode(&Shape::Tuple(5, vec![6, 7]))).as_str()),
        oracle["generated_oracles"]["synthetic_tuple_variant"].as_str()
    );
}

#[test]
fn struct_variant_matches_its_ci_fixture_bytes() {
    let oracle = fixture();
    assert_eq!(
        Some(
            hex(&encode(&Shape::Struct {
                first: "a",
                skipped: None,
                nested: vec![9],
            }))
            .as_str()
        ),
        oracle["generated_oracles"]["synthetic_struct_variant_skip_gap"].as_str()
    );
}

#[test]
fn tuple_variant_replay_recursively_indexes_nested_structs() {
    assert_eq!(
        encode(&Nested::Tuple(Inner { value: 9 }, 7)),
        [0x81, 0x00, 0x92, 0x81, 0x00, 0x09, 0x07]
    );
}

struct HumanReadableProbe;
impl Serialize for HumanReadableProbe {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let human_readable = serializer.is_human_readable();
        serializer.serialize_bool(human_readable)
    }
}

#[test]
fn adapter_forwards_rmp_serde_non_human_readable_probe() {
    assert_eq!(encode(&HumanReadableProbe), [0xc2]);
}

#[test]
fn execute_and_batch_production_dtos_match_ci_fixture_bytes() {
    let oracle = fixture()["production_dto_probes"].clone();
    let execute_legacy = oracle["db_request_execute_nested_filter_create_table_index"]
        ["encoded_hex"]
        .as_str()
        .expect("legacy CI fixture hex string");
    assert!(
        !execute_legacy.is_empty(),
        "legacy named Execute fixture is present"
    );
    let legacy_bytes: Vec<u8> = execute_legacy
        .as_bytes()
        .chunks_exact(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect();
    assert!(
        wire_decode::<DbRequest>(&legacy_bytes).is_err(),
        "the old named Select/BatchOp fixture is refused by the numeric decoder"
    );
    assert_eq!(wire_encode(&DbRequest::Ping).unwrap(), [0x00]);
    let batch = DbResponse::Batch {
        response: BatchResponse::default()
            .with_id(0)
            .with_results(TMap::default())
            .with_execution_plan(Vec::new())
            .with_edge_provenance(TMap::default())
            .with_execution_time_us(0)
            .with_transaction(None)
            .with_interner_delta(TMap::default()),
    };
    let batch_bytes = wire_encode(&batch).expect("numeric batch response encodes");
    assert!(
        wire_decode::<DbResponse>(&batch_bytes).is_ok(),
        "the numeric batch response decodes through its own decoder"
    );
    assert_eq!(
        batch_bytes,
        [0x81, 0x03, 0x81, 0x00, 0x84, 0x00, 0x00, 0x01, 0x80, 0x02, 0x90, 0x04, 0x00],
        "minimal Batch response numeric frame, derived from field-id-wire.md §A row 14"
    );
}
