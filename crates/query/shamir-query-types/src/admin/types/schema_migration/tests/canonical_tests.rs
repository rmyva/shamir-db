use crate::admin::types::schema_migration::canonical::{
    canonical_body, canonical_body_checksum, canonical_query_value, canonical_value,
};
#[cfg(feature = "crypto")]
use crate::admin::types::schema_migration::canonical::{
    canonical_body_checksum_before_field_ids, canonical_body_checksum_with,
    journaled_body_checksum_with, MigrationDictionaries, PinnedFieldDictionary,
};
use crate::admin::types::schema_migration::{
    SchemaMigrationBody, SchemaMigrationFunctionDependencies, SchemaMigrationMetadata,
    SchemaMigrationOp,
};
#[cfg(feature = "crypto")]
use crate::admin::types::{
    AddSchemaRuleOp, ConstraintsDto, CreateTableOp, FieldRuleDto, FkAction, ForeignKeyDto,
};
#[cfg(feature = "crypto")]
use crate::filter::FilterValue;
#[cfg(feature = "crypto")]
use crate::ops::write::DVal;
#[cfg(feature = "crypto")]
use crate::read::{FieldId, IdPath};
use shamir_collections::new_map;
use shamir_types::types::value::QueryValue;

fn empty_body() -> SchemaMigrationBody {
    SchemaMigrationBody {
        metadata: SchemaMigrationMetadata {
            id: "seed".to_owned(),
            ordinal: 1,
            display_name: "Initial schema".to_owned(),
            canonical_version: 1,
        },
        function_dependencies: Vec::new(),
        operations: Vec::new(),
    }
}

#[cfg(feature = "crypto")]
#[test]
fn function_dependency_order_does_not_affect_checksum() {
    let mut left = empty_body();
    left.function_dependencies = vec![
        SchemaMigrationFunctionDependencies {
            function: "f".to_owned(),
            depends_on: vec!["b".to_owned(), "a".to_owned()],
        },
        SchemaMigrationFunctionDependencies {
            function: "g".to_owned(),
            depends_on: vec!["z".to_owned()],
        },
    ];
    let mut right = left.clone();
    right.function_dependencies.reverse();
    right.function_dependencies[1].depends_on.reverse();
    assert_eq!(
        canonical_body_checksum(&left).unwrap(),
        canonical_body_checksum(&right).unwrap()
    );
}

#[cfg(feature = "crypto")]
#[test]
fn canonical_body_uses_metadata_and_ordered_operation_sequence() {
    let first = empty_body();
    let mut different_name = empty_body();
    different_name.metadata.id = "changed".to_owned();
    assert_ne!(
        canonical_body(&first).unwrap(),
        canonical_body(&different_name).unwrap()
    );
    assert_ne!(
        canonical_body(&first).unwrap(),
        canonical_body_checksum(&first).unwrap()
    );
    assert_eq!(canonical_body_checksum(&first).unwrap().len(), 32);
}

#[cfg(feature = "crypto")]
#[test]
fn canonical_encoding_preserves_source_bytes_and_operation_order() {
    let mut first = empty_body();
    first
        .operations
        .push(SchemaMigrationOp::CreateFunction(Box::new(
            crate::admin::types::CreateFunctionOp {
                create_function: "f".to_owned(),
                source: Some("source\n".to_owned()),
                wasm: None,
                replace: false,
                visibility: None,
                security: None,
                secret_grants: Vec::new(),
                net_grants: Vec::new(),
                lang: None,
                optimize: None,
                hmac: None,
            },
        )));
    let mut line_ending = first.clone();
    let SchemaMigrationOp::CreateFunction(function) = &mut line_ending.operations[0] else {
        unreachable!()
    };
    function.source = Some("source\r\n".to_owned());
    assert_ne!(
        canonical_body_checksum(&first).unwrap(),
        canonical_body_checksum(&line_ending).unwrap()
    );
}

#[cfg(feature = "crypto")]
#[test]
fn canonical_maps_ignore_insertion_order_while_lists_keep_effect_order() {
    let mut forward = new_map();
    forward.insert("a".to_owned(), QueryValue::Int(1));
    forward.insert("b".to_owned(), QueryValue::Int(2));
    let mut reverse = new_map();
    reverse.insert("b".to_owned(), QueryValue::Int(2));
    reverse.insert("a".to_owned(), QueryValue::Int(1));
    assert_eq!(
        canonical_value(&QueryValue::Map(forward)).unwrap(),
        canonical_value(&QueryValue::Map(reverse)).unwrap()
    );

    let left = QueryValue::List(vec![QueryValue::Int(1), QueryValue::Int(2)]);
    let right = QueryValue::List(vec![QueryValue::Int(2), QueryValue::Int(1)]);
    assert_ne!(
        canonical_value(&left).unwrap(),
        canonical_value(&right).unwrap()
    );
}

#[cfg(feature = "crypto")]
#[test]
fn migration_body_msgpack_round_trips_nested_admitted_values_and_checksum() {
    // Serde round-trip is the wire-format subject; query construction remains typed.
    let mut body = empty_body();
    let field = crate::read::FieldId::new(17).unwrap();
    let mut nested_map = shamir_types::types::common::TMap::default();
    nested_map.insert(field, crate::ops::write::DVal::String("é".to_owned()));
    let nested_values = vec![crate::ops::write::DVal::Array(vec![
        crate::ops::write::DVal::Null,
        crate::ops::write::DVal::Bool(true),
        crate::ops::write::DVal::Int(17),
        crate::ops::write::DVal::Float(1.5),
        crate::ops::write::DVal::Binary(vec![0, 255, 1]),
        crate::ops::write::DVal::Map(nested_map),
    ])];
    // Nested admitted values survive the wire through the schema constraint `one_of`;
    // `functional_args` are refused by admission and must not carry round-trip coverage.
    body.operations
        .push(SchemaMigrationOp::AddSchemaRule(Box::new(
            crate::admin::types::AddSchemaRuleOp {
                add_schema_rule: "items".to_owned(),
                repo: "main".to_owned(),
                rule: crate::admin::types::FieldRuleDto {
                    path: crate::read::IdPath::new(vec![crate::read::FieldId::new(1).unwrap()])
                        .unwrap(),
                    r#type: "any".to_owned(),
                    constraints: crate::admin::types::ConstraintsDto {
                        one_of: Some(nested_values),
                        ..Default::default()
                    },
                    keyset_safe: false,
                },
            },
        )));
    assert!(canonical_body_checksum(&body).is_err());
    let encoded = crate::wire::codec::wire_encode(&body).unwrap();
    let decoded: SchemaMigrationBody = crate::wire::codec::wire_decode(&encoded).unwrap();
    assert_eq!(decoded, body);
    assert!(canonical_body_checksum(&decoded).is_err());
}

#[cfg(feature = "crypto")]
#[test]
fn server_computed_schema_flags_do_not_change_canonical_checksum() {
    let mut safe = empty_body();
    let mut rule = crate::admin::types::FieldRuleDto {
        path: crate::read::IdPath::new(vec![crate::read::FieldId::new(1).unwrap()]).unwrap(),
        r#type: "int".to_owned(),
        constraints: Default::default(),
        keyset_safe: false,
    };
    safe.operations
        .push(SchemaMigrationOp::CreateTable(Box::new(
            crate::admin::types::CreateTableOp {
                create_table: "items".to_owned(),
                repo: "main".to_owned(),
                if_not_exists: false,
                retention: None,
                schema: Some(vec![rule.clone()]),
            },
        )));
    assert!(safe.validate().is_ok());
    assert!(canonical_body_checksum(&safe).is_err());
    rule.keyset_safe = true;
    let mut computed = safe.clone();
    let SchemaMigrationOp::CreateTable(operation) = &mut computed.operations[0] else {
        unreachable!()
    };
    operation.schema = Some(vec![rule]);
    assert!(computed.validate().is_ok());
    assert!(canonical_body_checksum(&computed).is_err());
}

#[cfg(feature = "crypto")]
#[test]
fn canonical_body_rejects_unknown_version() {
    let mut body = empty_body();
    body.metadata.canonical_version = 2;
    assert!(matches!(
        canonical_body(&body),
        Err(
            crate::admin::types::schema_migration::SchemaMigrationCanonicalError::UnknownVersion(2)
        )
    ));
}

#[test]
fn query_value_literals_are_canonically_encodable() {
    let value = QueryValue::List(vec![QueryValue::Str("x".to_owned())]);
    assert!(canonical_query_value(&value).is_ok());
}

/// A field-free create_table encodes with NO pinned dictionary and its
/// checksum equals the value the independent stdlib reference script
/// (`test-vectors/schema_migration_v1_reference.py`) computes over the
/// same neutral descriptor — the dictionary is consulted lazily, only
/// when an id-addressed path must resolve.
#[cfg(feature = "crypto")]
#[test]
fn field_free_create_table_checksums_without_any_dictionary_pin() {
    let mut body = empty_body();
    body.metadata.id = "field_free".to_owned();
    body.metadata.display_name = "Field-free create table".to_owned();
    body.operations
        .push(SchemaMigrationOp::CreateTable(Box::new(
            crate::admin::types::CreateTableOp {
                create_table: "t".to_owned(),
                repo: "main".to_owned(),
                if_not_exists: false,
                retention: None,
                schema: None,
            },
        )));
    assert!(body.validate().is_ok());
    let checksum = canonical_body_checksum(&body).unwrap();
    const REFERENCE_HEX: &str = "15f5240430dbf153e24a68c09ea137356ec0feed5e4c7fb68180bed2af3736d8";
    let mut hex = String::new();
    for byte in checksum {
        hex.push_str(&format!("{byte:02x}"));
    }
    assert_eq!(hex, REFERENCE_HEX);
}

/// An operation that carries an id-addressed path against an unpinned repo
/// still refuses closed; the same operation encodes once the repo's
/// reverse dictionary is pinned (FK1 §11).
#[cfg(feature = "crypto")]
#[test]
fn path_bearing_operation_refuses_unpinned_and_encodes_pinned() {
    use crate::admin::types::schema_migration::{MigrationDictionaries, PinnedFieldDictionary};
    let mut body = empty_body();
    body.operations
        .push(SchemaMigrationOp::RemoveSchemaRule(Box::new(
            crate::admin::types::RemoveSchemaRuleOp {
                remove_schema_rule: "items".to_owned(),
                repo: "main".to_owned(),
                path: crate::read::IdPath::new(vec![crate::read::FieldId::new(3).unwrap()])
                    .unwrap(),
            },
        )));
    assert!(matches!(
        canonical_body_checksum(&body),
        Err(crate::admin::types::schema_migration::SchemaMigrationCanonicalError::InvalidModel(
            message,
        )) if message.contains("pinned repository dictionary")
    ));
    let mut dictionaries = MigrationDictionaries::new();
    dictionaries.pin(
        "main",
        PinnedFieldDictionary::from_pairs([(crate::read::FieldId::new(3).unwrap(), "qty")])
            .unwrap(),
    );
    assert!(
        crate::admin::types::schema_migration::canonical_body_checksum_with(&body, &dictionaries,)
            .is_ok()
    );
}

// Frozen: computed by the encoder of commit 282c6e1d3^, before field ids.
#[cfg(feature = "crypto")]
const OLD_DEFAULTS: &str = "706c680f444522077c942ca6bdfdb9360868bd2efc87708c927668e0fc61a563";
#[cfg(feature = "crypto")]
const OLD_CONSTRAINTS: &str = "a671f820c031275b4165bf728d36ca72741661db6ec7f0185efa05a7fd4bde28";
// The same bodies with defaults in the current form.
#[cfg(feature = "crypto")]
const NEW_DEFAULTS: &str = "e4010e14a42358e2a4a5dcd33431bf178651ff0256b7b9bad0eba3f421557b4b";

#[cfg(feature = "crypto")]
const OLD_NAMES: [&str; 10] = [
    "title",
    "blob",
    "tags",
    "parent_id",
    "code",
    "state",
    "extra",
    "id",
    "b",
    "a",
];

#[cfg(feature = "crypto")]
fn old_id(name: &str) -> FieldId {
    let position = OLD_NAMES.iter().position(|known| *known == name).unwrap();
    FieldId::new(position as u64 + 1).unwrap()
}

#[cfg(feature = "crypto")]
fn old_dictionaries() -> MigrationDictionaries {
    let mut dictionaries = MigrationDictionaries::new();
    let pairs = OLD_NAMES.map(|name| (old_id(name), name));
    dictionaries.pin("main", PinnedFieldDictionary::from_pairs(pairs).unwrap());
    dictionaries
}

#[cfg(feature = "crypto")]
fn old_rule(name: &str, r#type: &str, constraints: ConstraintsDto) -> FieldRuleDto {
    FieldRuleDto {
        path: IdPath::new(vec![old_id(name)]).unwrap(),
        r#type: r#type.to_owned(),
        constraints,
        keyset_safe: false,
    }
}

#[cfg(feature = "crypto")]
fn old_body(operations: Vec<SchemaMigrationOp>) -> SchemaMigrationBody {
    let mut body = empty_body();
    body.metadata.id = "old-001".to_owned();
    body.metadata.display_name = "old defaults".to_owned();
    body.operations = operations;
    body
}

#[cfg(feature = "crypto")]
fn old_create_table(name: &str, rules: Vec<FieldRuleDto>) -> SchemaMigrationOp {
    SchemaMigrationOp::CreateTable(Box::new(CreateTableOp {
        create_table: name.to_owned(),
        repo: "main".to_owned(),
        if_not_exists: false,
        retention: None,
        schema: Some(rules),
    }))
}

#[cfg(feature = "crypto")]
fn defaulted(value: FilterValue) -> ConstraintsDto {
    ConstraintsDto {
        default: Some(value),
        ..Default::default()
    }
}

#[cfg(feature = "crypto")]
fn old_defaults_body(title: &str) -> SchemaMigrationBody {
    old_body(vec![
        old_create_table(
            "old_items",
            vec![
                old_rule(
                    "title",
                    "string",
                    defaulted(FilterValue::String(title.to_owned())),
                ),
                old_rule("blob", "bin", defaulted(FilterValue::Binary(vec![1, 2, 3]))),
            ],
        ),
        SchemaMigrationOp::AddSchemaRule(Box::new(AddSchemaRuleOp {
            add_schema_rule: "old_items".to_owned(),
            repo: "main".to_owned(),
            rule: old_rule(
                "tags",
                "list",
                defaulted(FilterValue::Array(vec![
                    FilterValue::String("new".to_owned()),
                    FilterValue::String("draft".to_owned()),
                ])),
            ),
        })),
    ])
}

#[cfg(feature = "crypto")]
fn old_constraints_body() -> SchemaMigrationBody {
    let foreign_key = ForeignKeyDto {
        ref_table: "old_parent".to_owned(),
        ref_field: IdPath::new(vec![old_id("id")]).unwrap(),
        on_delete: FkAction::Cascade,
        on_update: FkAction::NoAction,
    };
    let mut nested = shamir_types::types::common::TMap::default();
    nested.insert(old_id("b"), DVal::Int(1));
    nested.insert(old_id("a"), DVal::Array(vec![DVal::Bool(true)]));
    old_body(vec![old_create_table(
        "old_child",
        vec![
            old_rule(
                "parent_id",
                "int",
                ConstraintsDto {
                    foreign_key: Some(foreign_key),
                    ..Default::default()
                },
            ),
            old_rule(
                "code",
                "string",
                ConstraintsDto {
                    unique: Some(true),
                    ..Default::default()
                },
            ),
            old_rule(
                "state",
                "string",
                ConstraintsDto {
                    one_of: Some(vec![
                        DVal::String("open".to_owned()),
                        DVal::String("closed".to_owned()),
                    ]),
                    default: Some(FilterValue::String("open".to_owned())),
                    ..Default::default()
                },
            ),
            old_rule(
                "extra",
                "map",
                ConstraintsDto {
                    one_of: Some(vec![DVal::Map(nested)]),
                    ..Default::default()
                },
            ),
        ],
    )])
}

#[cfg(feature = "crypto")]
fn hex(checksum: [u8; 32]) -> String {
    checksum.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(feature = "crypto")]
#[test]
fn the_form_before_field_ids_matches_the_frozen_checksums() {
    let pins = old_dictionaries();
    let defaults = old_defaults_body("untitled");
    assert_eq!(
        hex(canonical_body_checksum_before_field_ids(&defaults, &pins).unwrap()),
        OLD_DEFAULTS
    );
    // The current form is unchanged and differs for these literals.
    assert_eq!(
        hex(canonical_body_checksum_with(&defaults, &pins).unwrap()),
        NEW_DEFAULTS
    );
    assert_eq!(
        hex(journaled_body_checksum_with(&defaults, &pins).unwrap()),
        NEW_DEFAULTS
    );
    assert_ne!(
        hex(canonical_body_checksum_before_field_ids(&old_defaults_body("other"), &pins).unwrap()),
        OLD_DEFAULTS
    );

    let constraints = old_constraints_body();
    assert!(canonical_body_checksum_with(&constraints, &pins).is_err());
    assert_eq!(
        hex(journaled_body_checksum_with(&constraints, &pins).unwrap()),
        OLD_CONSTRAINTS
    );
}
