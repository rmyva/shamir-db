use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{json, Value};

use crate::admin::{
    AlterFunctionOp, CheckFunctionOp, CreateFunctionOp, DescribeFunctionOp, ExportFunctionOp,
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

#[test]
fn network_wire_refuses_function_artifacts_but_allows_metadata_only_ops() {
    let metadata = DescribeFunctionOp {
        describe_function: "my_fn".to_owned(),
    };
    assert!(wire_encode(&metadata).is_ok());
    assert!(wire_encode(&ExportFunctionOp {
        export_function: "my_fn".to_owned(),
    })
    .is_ok());

    let create = CreateFunctionOp {
        create_function: "my_fn".to_owned(),
        source: Some("pub fn shamir_call() {}".to_owned()),
        wasm: None,
        replace: false,
        visibility: None,
        security: None,
        secret_grants: Vec::new(),
        net_grants: Vec::new(),
        lang: None,
        optimize: None,
        hmac: None,
    };
    let metadata_create = CreateFunctionOp {
        source: None,
        wasm: None,
        ..create.clone()
    };
    assert!(wire_encode(&metadata_create).is_ok());
    assert!(wire_encode(&create).is_err());
    assert!(wire_decode::<CreateFunctionOp>(&[0x82, 0x00, 0xa1, b'f', 0x01, 0xa1, b'x']).is_err());

    let check_metadata = CheckFunctionOp {
        check_function: crate::admin::CheckFunctionSpec {
            lang: Some("rust".to_owned()),
            wasm: None,
            source: None,
            optimize: None,
        },
    };
    assert!(wire_encode(&check_metadata).is_ok());
    let check = CheckFunctionOp {
        check_function: crate::admin::CheckFunctionSpec {
            lang: Some("rust".to_owned()),
            wasm: None,
            source: Some("module".to_owned()),
            optimize: None,
        },
    };
    assert!(wire_encode(&check).is_err());

    let validator = crate::admin::CreateValidatorOp {
        create_validator: "v_age".to_owned(),
        source: Some("pub fn validate() {}".to_owned()),
        wasm: None,
        replace: false,
        hmac: None,
    };
    let validator_metadata = crate::admin::CreateValidatorOp {
        source: None,
        wasm: None,
        ..validator.clone()
    };
    assert!(wire_encode(&validator_metadata).is_ok());
    assert!(wire_encode(&validator).is_err());
    assert!(wire_encode(&crate::admin::BindValidatorOp {
        bind_validator: "v_age".to_owned(),
        db: "testdb".to_owned(),
        repo: "main".to_owned(),
        table: "users".to_owned(),
        ops: vec![crate::security::validator::WriteOp::Insert],
        priority: 0,
    })
    .is_ok());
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
        BatchOp::CheckFunction(CheckFunctionOp {
            check_function: crate::admin::CheckFunctionSpec {
                lang: None,
                wasm: Some("AGFzbQ==".to_string()),
                source: None,
                optimize: None,
            },
        }),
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
