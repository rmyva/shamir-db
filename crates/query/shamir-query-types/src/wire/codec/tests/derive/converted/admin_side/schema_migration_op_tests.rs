use serde::{Deserialize, Serialize};

use crate::admin::types::schema_migration::SchemaMigrationOp;
use crate::admin::types::{
    AddSchemaRuleOp, AlterFunctionOp, BindValidatorOp, CheckFunctionOp, CheckFunctionSpec,
    ConstraintsDto, CreateFunctionOp, CreateIndexOp, CreateTableOp, CreateValidatorOp,
    DropFunctionOp, DropIndexOp, DropTableOp, DropValidatorOp, FieldRuleDto, RemoveSchemaRuleOp,
    RenameFunctionOp, RenameIndexOp, RenameTableOp, RenameValidatorOp, SetTableSchemaOp,
    UnbindValidatorOp,
};
use crate::security::validator::WriteOp;
use crate::wire::codec::tests::derive::typed_error_contract;
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};

fn id_path(value: u64) -> crate::read::IdPath {
    crate::read::IdPath::new(vec![crate::read::FieldId::new(value).unwrap()]).unwrap()
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "operation", content = "payload", rename_all = "snake_case")]
enum SchemaMigrationOpTwin {
    CreateTable(Box<CreateTableOp>),
    DropTable(Box<DropTableOp>),
    RenameTable(Box<RenameTableOp>),
    CreateIndex(Box<CreateIndexOp>),
    DropIndex(Box<DropIndexOp>),
    RenameIndex(Box<RenameIndexOp>),
    SetTableSchema(Box<SetTableSchemaOp>),
    AddSchemaRule(Box<AddSchemaRuleOp>),
    RemoveSchemaRule(Box<RemoveSchemaRuleOp>),
    CreateFunction(Box<CreateFunctionOp>),
    DropFunction(Box<DropFunctionOp>),
    RenameFunction(Box<RenameFunctionOp>),
    CheckFunction(Box<CheckFunctionOp>),
    AlterFunction(Box<AlterFunctionOp>),
    CreateValidator(Box<CreateValidatorOp>),
    DropValidator(Box<DropValidatorOp>),
    RenameValidator(Box<RenameValidatorOp>),
    BindValidator(Box<BindValidatorOp>),
    UnbindValidator(Box<UnbindValidatorOp>),
}

const DECLARATION_ORDER: &[(u8, &str)] = &[
    (0, "CreateTable"),
    (1, "DropTable"),
    (2, "RenameTable"),
    (3, "CreateIndex"),
    (4, "DropIndex"),
    (5, "RenameIndex"),
    (6, "SetTableSchema"),
    (7, "AddSchemaRule"),
    (8, "RemoveSchemaRule"),
    (9, "CreateFunction"),
    (10, "DropFunction"),
    (11, "RenameFunction"),
    (12, "CheckFunction"),
    (13, "AlterFunction"),
    (14, "CreateValidator"),
    (15, "DropValidator"),
    (16, "RenameValidator"),
    (17, "BindValidator"),
    (18, "UnbindValidator"),
];

macro_rules! case {
    ($name:literal, $variant:ident, $payload:expr) => {{
        let payload = $payload;
        (
            $name,
            SchemaMigrationOp::$variant(Box::new(payload.clone())),
            SchemaMigrationOpTwin::$variant(Box::new(payload)),
        )
    }};
}

fn all_cases() -> Vec<(&'static str, SchemaMigrationOp, SchemaMigrationOpTwin)> {
    vec![
        case!(
            "CreateTable",
            CreateTable,
            CreateTableOp {
                create_table: "t".into(),
                repo: "r".into(),
                if_not_exists: false,
                retention: None,
                schema: None,
            }
        ),
        case!(
            "DropTable",
            DropTable,
            DropTableOp {
                drop_table: "t".into(),
                repo: "r".into(),
                hmac: None,
                if_exists: false,
                cascade: false,
            }
        ),
        case!(
            "RenameTable",
            RenameTable,
            RenameTableOp {
                rename_table: "t".into(),
                to: "u".into(),
                repo: "r".into(),
            }
        ),
        case!(
            "CreateIndex",
            CreateIndex,
            CreateIndexOp {
                create_index: "i".into(),
                table: "t".into(),
                fields: vec![],
                unique: false,
                sorted: false,
                repo: "r".into(),
                index_type: None,
                fts_tokenizer: None,
                fts_language: None,
                functional_op: None,
                functional_args: None,
                vector_dim: None,
                vector_metric: None,
                vector_quantization: None,
                include: vec![],
                if_not_exists: false,
            }
        ),
        case!(
            "DropIndex",
            DropIndex,
            DropIndexOp {
                drop_index: "i".into(),
                table: "t".into(),
                repo: "r".into(),
                hmac: None,
                if_exists: false,
                request_id: None,
            }
        ),
        case!(
            "RenameIndex",
            RenameIndex,
            RenameIndexOp {
                rename_index: "i".into(),
                to: "j".into(),
                table: "t".into(),
                repo: "r".into(),
                if_exists: false,
                request_id: None,
            }
        ),
        case!(
            "SetTableSchema",
            SetTableSchema,
            SetTableSchemaOp {
                set_table_schema: "t".into(),
                repo: "r".into(),
                schema: vec![],
                expected_version: None,
            }
        ),
        case!(
            "AddSchemaRule",
            AddSchemaRule,
            AddSchemaRuleOp {
                add_schema_rule: "t".into(),
                repo: "r".into(),
                rule: FieldRuleDto {
                    path: id_path(1),
                    r#type: "string".into(),
                    constraints: ConstraintsDto::default(),
                    keyset_safe: false,
                },
            }
        ),
        case!(
            "RemoveSchemaRule",
            RemoveSchemaRule,
            RemoveSchemaRuleOp {
                remove_schema_rule: "t".into(),
                repo: "r".into(),
                path: id_path(1),
            }
        ),
        case!(
            "CreateFunction",
            CreateFunction,
            CreateFunctionOp {
                create_function: "f".into(),
                source: None,
                wasm: None,
                replace: false,
                visibility: None,
                security: None,
                secret_grants: vec![],
                net_grants: vec![],
                lang: None,
                optimize: None,
                hmac: None,
            }
        ),
        case!(
            "DropFunction",
            DropFunction,
            DropFunctionOp {
                drop_function: "f".into(),
                if_exists: false,
                hmac: None,
            }
        ),
        case!(
            "RenameFunction",
            RenameFunction,
            RenameFunctionOp {
                rename_function: "f".into(),
                to: "g".into(),
            }
        ),
        case!(
            "CheckFunction",
            CheckFunction,
            CheckFunctionOp {
                check_function: CheckFunctionSpec {
                    lang: None,
                    wasm: None,
                    source: None,
                    optimize: None,
                },
            }
        ),
        case!(
            "AlterFunction",
            AlterFunction,
            AlterFunctionOp {
                alter_function: "f".into(),
                optimize: "n".into(),
            }
        ),
        case!(
            "CreateValidator",
            CreateValidator,
            CreateValidatorOp {
                create_validator: "v".into(),
                source: None,
                wasm: None,
                replace: false,
                hmac: None,
            }
        ),
        case!(
            "DropValidator",
            DropValidator,
            DropValidatorOp {
                drop_validator: "v".into(),
                if_exists: false,
                hmac: None,
            }
        ),
        case!(
            "RenameValidator",
            RenameValidator,
            RenameValidatorOp {
                rename_validator: "v".into(),
                to: "w".into(),
            }
        ),
        case!(
            "BindValidator",
            BindValidator,
            BindValidatorOp {
                bind_validator: "v".into(),
                db: "d".into(),
                repo: "r".into(),
                table: "t".into(),
                ops: vec![WriteOp::Insert],
                priority: 0,
            }
        ),
        case!(
            "UnbindValidator",
            UnbindValidator,
            UnbindValidatorOp {
                unbind_validator: "v".into(),
                db: "d".into(),
                repo: "r".into(),
                table: "t".into(),
            }
        ),
    ]
}

#[test]
fn schema_migration_rejects_function_and_validator_artifacts_in_wire_mode() {
    let function = SchemaMigrationOp::CreateFunction(Box::new(CreateFunctionOp {
        create_function: "f".into(),
        source: Some("module".into()),
        wasm: None,
        replace: false,
        visibility: None,
        security: None,
        secret_grants: vec![],
        net_grants: vec![],
        lang: None,
        optimize: None,
        hmac: None,
    }));
    let validator = SchemaMigrationOp::CreateValidator(Box::new(CreateValidatorOp {
        create_validator: "v".into(),
        source: None,
        wasm: Some("module".into()),
        replace: false,
        hmac: None,
    }));
    assert!(wire_encode(&function).is_err());
    assert!(wire_encode(&validator).is_err());

    let metadata_only = SchemaMigrationOp::CreateFunction(Box::new(CreateFunctionOp {
        create_function: "f".into(),
        source: None,
        wasm: None,
        replace: false,
        visibility: None,
        security: None,
        secret_grants: vec![],
        net_grants: vec![],
        lang: None,
        optimize: None,
        hmac: None,
    }));
    assert!(wire_encode(&metadata_only).is_ok());
}

#[test]
fn schema_migration_op_named_forms_are_refused_and_numeric_roundtrips_cover_all_variants() {
    let cases = all_cases();
    assert_eq!(cases.len(), DECLARATION_ORDER.len());
    for ((name, value, _twin), (index, expected_name)) in cases.iter().zip(DECLARATION_ORDER) {
        assert_eq!(name, expected_name);
        let named = rmp_serde::to_vec_named(value);
        assert!(wire_encode(value).is_ok(), "{name}: numeric serialization");
        if matches!(
            *name,
            "CreateTable" | "SetTableSchema" | "AddSchemaRule" | "RemoveSchemaRule"
        ) {
            if let Ok(named) = named {
                assert!(wire_decode::<SchemaMigrationOp>(&named).is_err(), "{name}");
            }
        }

        let numeric = wire_encode(value).unwrap();
        assert_eq!(&numeric[..2], &[0x81, *index], "{name}");
        assert_eq!(
            wire_decode::<SchemaMigrationOp>(&numeric).unwrap(),
            *value,
            "{name}"
        );
    }
}

fn assert_hand_oracle(
    value: &SchemaMigrationOp,
    twin: &SchemaMigrationOpTwin,
    numeric: &[u8],
    named: &[u8],
) {
    assert_eq!(wire_encode(value).unwrap(), numeric);
    assert_eq!(wire_decode::<SchemaMigrationOp>(numeric).unwrap(), *value);
    assert_eq!(rmp_serde::to_vec_named(value).unwrap(), named);
    assert_eq!(rmp_serde::to_vec_named(twin).unwrap(), named);
    assert_eq!(
        rmp_serde::from_slice::<SchemaMigrationOp>(named).unwrap(),
        *value
    );
}

#[test]
fn schema_migration_op_has_five_complete_numeric_and_named_oracles() {
    // CreateTable includes Retention and converted FieldRuleDto; CreateIndex includes QueryValue;
    // DropIndex/RenameIndex include RecordId; SetTableSchema/AddSchemaRule include converted FieldRuleDto;
    // BindValidator includes WriteOp. Retention, QueryValue, RecordId, and WriteOp remain
    // unconverted closed boundaries and are roundtrip-only.
    assert_hand_oracle(
        &SchemaMigrationOp::DropFunction(Box::new(DropFunctionOp {
            drop_function: "f".into(),
            if_exists: false,
            hmac: None,
        })),
        &SchemaMigrationOpTwin::DropFunction(Box::new(DropFunctionOp {
            drop_function: "f".into(),
            if_exists: false,
            hmac: None,
        })),
        &[0x81, 0x0a, 0x81, 0x00, 0xa1, b'f'],
        &[
            0x82, 0xa9, b'o', b'p', b'e', b'r', b'a', b't', b'i', b'o', b'n', 0xad, b'd', b'r',
            b'o', b'p', b'_', b'f', b'u', b'n', b'c', b't', b'i', b'o', b'n', 0xa7, b'p', b'a',
            b'y', b'l', b'o', b'a', b'd', 0x81, 0xad, b'd', b'r', b'o', b'p', b'_', b'f', b'u',
            b'n', b'c', b't', b'i', b'o', b'n', 0xa1, b'f',
        ],
    );
    assert_hand_oracle(
        &SchemaMigrationOp::RenameFunction(Box::new(RenameFunctionOp {
            rename_function: "f".into(),
            to: "g".into(),
        })),
        &SchemaMigrationOpTwin::RenameFunction(Box::new(RenameFunctionOp {
            rename_function: "f".into(),
            to: "g".into(),
        })),
        &[0x81, 0x0b, 0x82, 0x00, 0xa1, b'f', 0x01, 0xa1, b'g'],
        &[
            0x82, 0xa9, b'o', b'p', b'e', b'r', b'a', b't', b'i', b'o', b'n', 0xaf, b'r', b'e',
            b'n', b'a', b'm', b'e', b'_', b'f', b'u', b'n', b'c', b't', b'i', b'o', b'n', 0xa7,
            b'p', b'a', b'y', b'l', b'o', b'a', b'd', 0x82, 0xaf, b'r', b'e', b'n', b'a', b'm',
            b'e', b'_', b'f', b'u', b'n', b'c', b't', b'i', b'o', b'n', 0xa1, b'f', 0xa2, b't',
            b'o', 0xa1, b'g',
        ],
    );
    assert_hand_oracle(
        &SchemaMigrationOp::AlterFunction(Box::new(AlterFunctionOp {
            alter_function: "f".into(),
            optimize: "n".into(),
        })),
        &SchemaMigrationOpTwin::AlterFunction(Box::new(AlterFunctionOp {
            alter_function: "f".into(),
            optimize: "n".into(),
        })),
        &[0x81, 0x0d, 0x82, 0x00, 0xa1, b'f', 0x01, 0xa1, b'n'],
        &[
            0x82, 0xa9, b'o', b'p', b'e', b'r', b'a', b't', b'i', b'o', b'n', 0xae, b'a', b'l',
            b't', b'e', b'r', b'_', b'f', b'u', b'n', b'c', b't', b'i', b'o', b'n', 0xa7, b'p',
            b'a', b'y', b'l', b'o', b'a', b'd', 0x82, 0xae, b'a', b'l', b't', b'e', b'r', b'_',
            b'f', b'u', b'n', b'c', b't', b'i', b'o', b'n', 0xa1, b'f', 0xa8, b'o', b'p', b't',
            b'i', b'm', b'i', b'z', b'e', 0xa1, b'n',
        ],
    );
    assert_hand_oracle(
        &SchemaMigrationOp::RenameValidator(Box::new(RenameValidatorOp {
            rename_validator: "v".into(),
            to: "w".into(),
        })),
        &SchemaMigrationOpTwin::RenameValidator(Box::new(RenameValidatorOp {
            rename_validator: "v".into(),
            to: "w".into(),
        })),
        &[0x81, 0x10, 0x82, 0x00, 0xa1, b'v', 0x01, 0xa1, b'w'],
        &[
            0x82, 0xa9, b'o', b'p', b'e', b'r', b'a', b't', b'i', b'o', b'n', 0xb0, b'r', b'e',
            b'n', b'a', b'm', b'e', b'_', b'v', b'a', b'l', b'i', b'd', b'a', b't', b'o', b'r',
            0xa7, b'p', b'a', b'y', b'l', b'o', b'a', b'd', 0x82, 0xb0, b'r', b'e', b'n', b'a',
            b'm', b'e', b'_', b'v', b'a', b'l', b'i', b'd', b'a', b't', b'o', b'r', 0xa1, b'v',
            0xa2, b't', b'o', 0xa1, b'w',
        ],
    );
    assert_hand_oracle(
        &SchemaMigrationOp::UnbindValidator(Box::new(UnbindValidatorOp {
            unbind_validator: "v".into(),
            db: "d".into(),
            repo: "r".into(),
            table: "t".into(),
        })),
        &SchemaMigrationOpTwin::UnbindValidator(Box::new(UnbindValidatorOp {
            unbind_validator: "v".into(),
            db: "d".into(),
            repo: "r".into(),
            table: "t".into(),
        })),
        &[
            0x81, 0x12, 0x84, 0x00, 0xa1, b'v', 0x01, 0xa1, b'd', 0x02, 0xa1, b'r', 0x03, 0xa1,
            b't',
        ],
        &[
            0x82, 0xa9, b'o', b'p', b'e', b'r', b'a', b't', b'i', b'o', b'n', 0xb0, b'u', b'n',
            b'b', b'i', b'n', b'd', b'_', b'v', b'a', b'l', b'i', b'd', b'a', b't', b'o', b'r',
            0xa7, b'p', b'a', b'y', b'l', b'o', b'a', b'd', 0x84, 0xb0, b'u', b'n', b'b', b'i',
            b'n', b'd', b'_', b'v', b'a', b'l', b'i', b'd', b'a', b't', b'o', b'r', 0xa1, b'v',
            0xa2, b'd', b'b', 0xa1, b'd', 0xa4, b'r', b'e', b'p', b'o', 0xa1, b'r', 0xa5, b't',
            b'a', b'b', b'l', b'e', 0xa1, b't',
        ],
    );
}

#[test]
fn schema_migration_op_has_manual_typed_error_cases() {
    // The shared helper assumes a unit variant at id 0; this enum has no unit variant, so its
    // cases are explicit.
    let valid_payload = [0x82, 0x00, 0xa1, b't', 0x01, 0xa1, b'r'];
    let mut two_entries = vec![0x82, 0x00];
    two_entries.extend_from_slice(&valid_payload);
    two_entries.extend_from_slice(&[0x01, 0xc0]);
    let mut trailing = vec![0x81, 0x00];
    trailing.extend_from_slice(&valid_payload);
    trailing.push(0xff);
    let positional_rename_function = [0x81, 0x0b, 0x92, 0xa1, b'f', 0xa1, b'g'];
    assert!(matches!(
        wire_decode::<SchemaMigrationOp>(&positional_rename_function),
        Err(StrictIdsError::PositionalStruct)
    ));
    let cases: &[(&[u8], typed_error_contract::Expected)] = &[
        (
            &[0x81, 0x63, 0xc0],
            typed_error_contract::Expected::InvalidIdentifier,
        ),
        (&[0x80], typed_error_contract::Expected::InvalidShape),
        (&[0xc0], typed_error_contract::Expected::InvalidShape),
        (
            &[0x81, 0xa1, b'x', 0xc0],
            typed_error_contract::Expected::InvalidIdentifier,
        ),
        (
            &[0xd0, 0x00],
            typed_error_contract::Expected::InvalidIdentifier,
        ),
        (
            &[0x81, 0xd0, 0x00, 0x82, 0x00, 0xa1, b't', 0x01, 0xa1, b'r'],
            typed_error_contract::Expected::InvalidIdentifier,
        ),
        (&[0x00], typed_error_contract::Expected::InvalidShape),
        (
            &two_entries,
            typed_error_contract::Expected::MultipleEntries,
        ),
        (
            &[0x81, 0x00, 0xa1, b'x'],
            typed_error_contract::Expected::Decode,
        ),
        (&trailing, typed_error_contract::Expected::Decode),
    ];
    for &(bytes, expected) in cases {
        let error = wire_decode::<SchemaMigrationOp>(bytes).unwrap_err();
        assert!(
            typed_error_contract::matches(&error, expected),
            "{bytes:02x?} gave {error:?}, expected {expected:?}"
        );
    }
}
