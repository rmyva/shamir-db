use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{json, Value};

use crate::admin::types::schema_migration::{
    SchemaMigrationBody, SchemaMigrationMetadata, SchemaMigrationOp,
};
use crate::admin::{
    AlterFunctionOp, CheckFunctionOp, CheckFunctionSpec, CreateFunctionOp, CreateValidatorOp,
    DescribeFunctionOp, ExportFunctionOp,
};
use crate::batch::BatchOp;
use crate::wire::codec::{wire_decode, wire_encode};

// Serde round-trip tests: the wire format is the subject, so JSON literals are used directly.

fn assert_round_trip<T: Serialize + DeserializeOwned>(wire: Value) {
    let op: T = serde_json::from_value(wire.clone()).expect("decode op");
    assert_eq!(serde_json::to_value(&op).expect("encode op"), wire);
}

fn assert_rejected<T: DeserializeOwned>(wire: Value) {
    assert!(serde_json::from_value::<T>(wire).is_err());
}

fn assert_wire_round_trip<T>(value: &T)
where
    T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug,
{
    let bytes = wire_encode(value).expect("encode artifact op");
    let back: T = wire_decode(&bytes).expect("decode artifact op");
    assert_eq!(&back, value);
}

fn create_function(source: Option<&str>, wasm: Option<&str>) -> CreateFunctionOp {
    CreateFunctionOp {
        create_function: "my_fn".to_owned(),
        source: source.map(str::to_owned),
        wasm: wasm.map(str::to_owned),
        replace: false,
        visibility: None,
        security: None,
        secret_grants: Vec::new(),
        net_grants: Vec::new(),
        lang: None,
        optimize: None,
        hmac: None,
    }
}

fn check_function(source: Option<&str>, wasm: Option<&str>) -> CheckFunctionOp {
    CheckFunctionOp {
        check_function: CheckFunctionSpec {
            lang: None,
            wasm: wasm.map(str::to_owned),
            source: source.map(str::to_owned),
            optimize: None,
        },
    }
}

fn create_validator(source: Option<&str>, wasm: Option<&str>) -> CreateValidatorOp {
    CreateValidatorOp {
        create_validator: "v_age".to_owned(),
        lang: source.map(|_| "shamir".to_owned()),
        source: source.map(str::to_owned),
        wasm: wasm.map(str::to_owned),
        replace: false,
        hmac: None,
    }
}

#[test]
fn network_wire_carries_function_and_validator_artifacts() {
    for (source, wasm) in [
        (Some("pub fn shamir_call() {}"), None),
        (None, Some("AGFzbQ==")),
    ] {
        assert_wire_round_trip(&create_function(source, wasm));
        assert_wire_round_trip(&check_function(source, wasm));
        assert_wire_round_trip(&create_validator(source, wasm));
    }
    let decoded: CreateFunctionOp = wire_decode(&[0x82, 0x00, 0xa1, b'f', 0x01, 0xa1, b'x'])
        .expect("artifact-bearing frame decodes");
    assert_eq!(decoded.source.as_deref(), Some("x"));
}

#[test]
fn network_wire_carries_artifacts_inside_a_migration_body() {
    assert_wire_round_trip(&SchemaMigrationBody {
        metadata: SchemaMigrationMetadata {
            id: "m".to_owned(),
            ordinal: 1,
            display_name: "m".to_owned(),
            canonical_version: 1,
        },
        function_dependencies: Vec::new(),
        operations: vec![
            SchemaMigrationOp::CheckFunction(Box::new(check_function(None, Some("AGFzbQ==")))),
            SchemaMigrationOp::CreateFunction(Box::new(create_function(Some("source"), None))),
            SchemaMigrationOp::CreateValidator(Box::new(create_validator(None, Some("AGFzbQ==")))),
        ],
    });
}

#[test]
fn describe_function_round_trips() {
    assert_round_trip::<DescribeFunctionOp>(json!({
        "describe_function": "my_fn"
    }));
}

#[test]
fn export_function_round_trips() {
    assert_round_trip::<ExportFunctionOp>(json!({
        "export_function": "my_fn"
    }));
}

#[test]
fn check_function_round_trips() {
    assert_round_trip::<CheckFunctionOp>(json!({
        "check_function": {
            "wasm": "AGFzbQ=="
        }
    }));
    assert_round_trip::<CheckFunctionOp>(json!({
        "check_function": {
            "lang": "rust",
            "source": "pub fn shamir_call() {}",
            "optimize": "now"
        }
    }));
    assert_round_trip::<CheckFunctionOp>(json!({
        "check_function": {}
    }));
}

#[test]
fn alter_function_round_trips() {
    assert_round_trip::<AlterFunctionOp>(json!({
        "alter_function": "my_fn",
        "optimize": "never"
    }));
}

#[test]
fn new_function_ops_reject_unknown_fields() {
    assert_rejected::<DescribeFunctionOp>(json!({
        "describe_function": "my_fn",
        "typo": true
    }));
    assert_rejected::<ExportFunctionOp>(json!({
        "export_function": "my_fn",
        "typo": true
    }));
    assert_rejected::<CheckFunctionOp>(json!({
        "check_function": {},
        "typo": true
    }));
    assert_rejected::<AlterFunctionOp>(json!({
        "alter_function": "my_fn",
        "optimize": "now",
        "typo": true
    }));
}

#[test]
fn check_function_spec_rejects_unknown_fields() {
    assert_rejected::<CheckFunctionOp>(json!({
        "check_function": {
            "wasm": "AGFzbQ==",
            "typo": true
        }
    }));
}

#[test]
fn alter_function_requires_optimize() {
    assert_rejected::<AlterFunctionOp>(json!({
        "alter_function": "my_fn"
    }));
}

#[test]
fn create_function_lang_and_optimize_round_trip() {
    assert_round_trip::<CreateFunctionOp>(json!({
        "create_function": "my_fn",
        "wasm": "AGFzbQ==",
        "replace": false,
        "lang": "wasm",
        "optimize": "never"
    }));
}

#[test]
fn create_function_without_lang_and_optimize_omits_them() {
    let op: CreateFunctionOp = serde_json::from_value(json!({
        "create_function": "my_fn",
        "wasm": "AGFzbQ=="
    }))
    .expect("decode create_function");
    assert_eq!(op.lang, None);
    assert_eq!(op.optimize, None);
    let encoded = serde_json::to_value(&op).expect("encode create_function");
    let map = encoded.as_object().expect("object");
    assert!(!map.contains_key("lang"));
    assert!(!map.contains_key("optimize"));
}

#[test]
fn batch_op_picks_the_variant_for_each_new_key() {
    // Typed request DTOs (the named JSON surface is removed); the wire
    // parity claim is now a numeric round-trip equality.
    let cases = [
        BatchOp::DescribeFunction(DescribeFunctionOp {
            describe_function: "my_fn".to_string(),
        }),
        BatchOp::ExportFunction(ExportFunctionOp {
            export_function: "my_fn".to_string(),
        }),
        BatchOp::CheckFunction(check_function(None, Some("AGFzbQ=="))),
        BatchOp::AlterFunction(AlterFunctionOp {
            alter_function: "my_fn".to_string(),
            optimize: "now".to_string(),
        }),
    ];
    for op in cases {
        let bytes = wire_encode(&op).expect("encode batch op");
        let back: BatchOp = wire_decode(&bytes).expect("decode batch op");
        assert_eq!(back, op);
        let matched = matches!(
            (&op,),
            (BatchOp::DescribeFunction(_),)
                | (BatchOp::ExportFunction(_),)
                | (BatchOp::CheckFunction(_),)
                | (BatchOp::AlterFunction(_),)
        );
        assert!(matched, "wrong variant for {op:?}");
    }
}

#[test]
fn new_function_ops_classify_write_and_admin() {
    // Typed request DTOs (the named JSON surface is removed).
    for op in [
        BatchOp::DescribeFunction(DescribeFunctionOp {
            describe_function: "my_fn".to_string(),
        }),
        BatchOp::ExportFunction(ExportFunctionOp {
            export_function: "my_fn".to_string(),
        }),
        BatchOp::CheckFunction(CheckFunctionOp {
            check_function: crate::admin::CheckFunctionSpec {
                lang: None,
                wasm: None,
                source: None,
                optimize: None,
            },
        }),
    ] {
        assert!(op.is_admin());
        assert!(!op.is_write());
    }
    let alter: BatchOp = BatchOp::AlterFunction(AlterFunctionOp {
        alter_function: "my_fn".to_string(),
        optimize: "now".to_string(),
    });
    assert!(alter.is_admin());
    assert!(alter.is_write());
}

#[test]
fn function_and_validator_ops_refuse_named_wire_bytes() {
    let create_function = rmp_serde::to_vec_named(&json!({
        "create_function": "my_fn",
        "replace": false
    }))
    .unwrap();
    assert!(
        wire_decode::<CreateFunctionOp>(&create_function).is_err(),
        "named CreateFunctionOp frame is refused by the numeric wire decoder"
    );

    let check_spec = rmp_serde::to_vec_named(&json!({
        "lang": "rust",
        "optimize": "now"
    }))
    .unwrap();
    assert!(
        wire_decode::<crate::admin::CheckFunctionSpec>(&check_spec).is_err(),
        "named CheckFunctionSpec frame is refused by the numeric wire decoder"
    );

    let check_function = rmp_serde::to_vec_named(&json!({
        "check_function": {
            "lang": "rust"
        }
    }))
    .unwrap();
    assert!(
        wire_decode::<CheckFunctionOp>(&check_function).is_err(),
        "named CheckFunctionOp frame is refused by the numeric wire decoder"
    );

    let create_validator = rmp_serde::to_vec_named(&json!({
        "create_validator": "v_age",
        "replace": false
    }))
    .unwrap();
    assert!(
        wire_decode::<crate::admin::CreateValidatorOp>(&create_validator).is_err(),
        "named CreateValidatorOp frame is refused by the numeric wire decoder"
    );
}
