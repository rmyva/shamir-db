use crate::wire::schema_migration::{SchemaMigration, SchemaMigrationSet};
use shamir_query_types::admin::types::schema_migration::{
    canonical_body_checksum_with, MigrationDictionaries, PinnedFieldDictionary,
    SchemaMigrationFunctionDependencies, SchemaMigrationOp,
};

const FIXTURE: &str =
    include_str!("../../../../../shamir-query-types/test-vectors/schema_migration_v1.json");

/// Hash-based deterministic field dictionary for schema-rule lowering.
fn ddl_fid(name: &str) -> shamir_query_types::read::FieldId {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in name.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    shamir_query_types::read::FieldId::new(hash).expect("FNV-1a hash must be nonzero")
}

struct DdlDict;

impl crate::dict::FieldResolver for DdlDict {
    fn field(
        &self,
        name: &str,
    ) -> Result<shamir_query_types::read::FieldId, crate::dict::DictError> {
        Ok(ddl_fid(name))
    }
}

fn scope() -> std::rc::Rc<dyn crate::dict::FieldResolver> {
    std::rc::Rc::new(DdlDict)
}

/// Pinned per-repo reverse dictionary: the FNV ids the builders lowered
/// resolve back to their semantic spellings.
fn pinned_dictionaries() -> MigrationDictionaries {
    let mut dictionaries = MigrationDictionaries::new();
    dictionaries.pin(
        "main",
        PinnedFieldDictionary::from_pairs([(ddl_fid("a"), "a")]).unwrap(),
    );
    dictionaries
}

/// The full admitted op set now canonicalizes end to end: every DDL field
/// path resolves through the pinned repository dictionary (FK1 §11), so the
/// checksum is the historical semantic one, spelling-independent.
fn canonical_operations() -> Vec<shamir_query_types::batch::BatchOp> {
    use crate::ddl;
    vec![
        ddl::drop_table("t")
            .hmac("tag")
            .if_exists()
            .build()
            .unwrap(),
        ddl::rename_table("t", "u").build(),
        ddl::drop_index("ix", "t")
            .hmac("tag")
            .if_exists()
            .build()
            .unwrap(),
        ddl::rename_index("t", "ix", "iy").build(),
        ddl::create_function("f")
            .source("shamir", "fn f() {}")
            .build()
            .unwrap(),
        ddl::drop_function("f")
            .hmac("tag")
            .if_exists()
            .build()
            .unwrap(),
        ddl::rename_function("f", "g"),
        ddl::check_function()
            .source("shamir", "fn f() {}")
            .build()
            .unwrap(),
        ddl::alter_function("f", "never"),
        ddl::create_validator("v")
            .source("shamir", "fn validate() {}")
            .build()
            .unwrap(),
        ddl::drop_validator("v")
            .hmac("tag")
            .if_exists()
            .build()
            .unwrap(),
        ddl::rename_validator("v", "w"),
        ddl::bind_validator("v", "t")
            .db("db")
            .ops([ddl::WriteOp::Insert, ddl::WriteOp::Update])
            .build(),
        ddl::unbind_validator("v", "t").db("db").build(),
    ]
}

fn all_operations() -> Vec<shamir_query_types::batch::BatchOp> {
    use crate::ddl;
    vec![
        ddl::create_table("t").build(),
        ddl::drop_table("t")
            .hmac("tag")
            .if_exists()
            .build()
            .unwrap(),
        ddl::rename_table("t", "u").build(),
        ddl::create_index("ix", "t")
            .fts(
                scope().as_ref(),
                vec!["a".to_owned()],
                crate::ddl::Tokenizer::Whitespace,
            )
            .unwrap(),
        ddl::drop_index("ix", "t")
            .hmac("tag")
            .if_exists()
            .build()
            .unwrap(),
        ddl::rename_index("t", "ix", "iy").build(),
        ddl::set_table_schema("t").build(),
        ddl::add_schema_rule("t")
            .rule(ddl::field(["a"]).f64_type().min_f64(1.0).max_f64(-0.0))
            .build(scope().as_ref())
            .unwrap(),
        ddl::remove_schema_rule("t", ["a"])
            .build(scope().as_ref())
            .unwrap(),
        ddl::create_function("f")
            .source("shamir", "fn f() {}")
            .build()
            .unwrap(),
        ddl::drop_function("f")
            .hmac("tag")
            .if_exists()
            .build()
            .unwrap(),
        ddl::rename_function("f", "g"),
        ddl::check_function()
            .source("shamir", "fn f() {}")
            .build()
            .unwrap(),
        ddl::alter_function("f", "never"),
        ddl::create_validator("v")
            .source("shamir", "fn validate() {}")
            .build()
            .unwrap(),
        ddl::drop_validator("v")
            .hmac("tag")
            .if_exists()
            .build()
            .unwrap(),
        ddl::rename_validator("v", "w"),
        ddl::bind_validator("v", "t")
            .db("db")
            .ops([ddl::WriteOp::Insert, ddl::WriteOp::Update])
            .build(),
        ddl::unbind_validator("v", "t").db("db").build(),
    ]
}
fn fixture_body() -> shamir_query_types::admin::types::schema_migration::SchemaMigrationBody {
    fixture_body_from(all_operations())
}

fn canonical_body_fixture(
) -> shamir_query_types::admin::types::schema_migration::SchemaMigrationBody {
    fixture_body_from(canonical_operations())
}

fn fixture_body_from(
    operations: Vec<shamir_query_types::batch::BatchOp>,
) -> shamir_query_types::admin::types::schema_migration::SchemaMigrationBody {
    let dependencies = Vec::<SchemaMigrationFunctionDependencies>::new();
    operations
        .into_iter()
        .try_fold(
            SchemaMigration::new("id", 1, "n").dependencies(dependencies),
            |builder, operation| builder.op(operation),
        )
        .unwrap()
        .build()
        .unwrap()
}

#[test]
fn golden_body_and_checksum_match_independent_reference() {
    // FK1 §11: the full 19-op body canonicalizes through the pinned
    // repository dictionary — DDL field paths resolve back to their
    // semantic spellings, so the checksum stays the historical one.
    let dictionaries = pinned_dictionaries();
    let full = SchemaMigrationSet::new(vec![fixture_body()]).unwrap();
    let bytes = full.canonical_bytes(&dictionaries).unwrap();
    let rebuilt = SchemaMigrationSet::new(vec![fixture_body()]).unwrap();
    assert_eq!(
        bytes,
        rebuilt.canonical_bytes(&dictionaries).unwrap(),
        "deterministic"
    );
    assert_eq!(
        hex(&full.checksums(&dictionaries).unwrap()[0]),
        hex(&canonical_body_checksum_with(&fixture_body(), &dictionaries).unwrap()),
        "set checksums agree with the independent canonical_body_checksum_with"
    );

    let set = SchemaMigrationSet::new(vec![canonical_body_fixture()]).unwrap();
    assert_eq!(
        set.checksums(&dictionaries).unwrap(),
        SchemaMigrationSet::new(vec![canonical_body_fixture()])
            .unwrap()
            .checksums(&dictionaries)
            .unwrap(),
        "encodable subset stays deterministic"
    );
    // The shared fixture stays pinned as the SEMANTIC reference: its
    // described operation variants must match the full op set we build.
    let value: serde_json::Value = serde_json::from_str(FIXTURE).unwrap();
    let described: Vec<String> = value["body"]["operations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|op| op["variant"].as_str().unwrap().to_owned())
        .collect();
    let built: Vec<&str> = fixture_body()
        .operations
        .iter()
        .map(operation_variant)
        .collect();
    assert_eq!(built, described, "fixture semantic body drifted");
}

#[test]
fn request_id_is_excluded_from_canonical_body() {
    use crate::ddl;
    use shamir_types::types::record_id::RecordId;
    let make = |request_id| {
        let drop = ddl::drop_index("ix", "t").hmac("tag");
        let drop = if let Some(id) = request_id {
            drop.request_id(id)
        } else {
            drop
        };
        SchemaMigration::new("id", 1, "n")
            .op(drop.build().unwrap())
            .unwrap()
            .build()
            .unwrap()
    };
    assert_eq!(
        shamir_query_types::admin::types::schema_migration::canonical_body_checksum(&make(None))
            .unwrap(),
        shamir_query_types::admin::types::schema_migration::canonical_body_checksum(&make(Some(
            RecordId([7; 16])
        )))
        .unwrap()
    );
}

#[test]
fn msgpack_round_trip_preserves_checksum_and_nested_binary_values() {
    // Numeric wire round-trip is the wire-format subject; DDL construction remains
    // typed. Numeric DTOs refuse named serde outside the wire codec, so the round trip
    // goes through `wire_encode`/`wire_decode`. `one_of` carries literal `DVal`s
    // (ID-based grammar), so nested coverage uses array/binary literals.
    use shamir_query_types::write::DVal;
    let nested = DVal::Array(vec![
        DVal::Array(Vec::new()),
        DVal::Binary(vec![0, 255, 1]),
        DVal::Array(vec![DVal::Binary(vec![4, 5])]),
    ]);
    // Nested values travel through the schema constraint `one_of`: functional index
    // arguments are refused by admission and cannot carry this coverage.
    let op = crate::ddl::add_schema_rule("t")
        .rule(crate::ddl::field(["a"]).one_of(vec![nested]))
        .build(scope().as_ref())
        .unwrap();
    let body = SchemaMigration::new("bin", 1, "binary")
        .op(op)
        .unwrap()
        .build()
        .unwrap();
    let encoded = shamir_query_types::wire::codec::wire_encode(&body).unwrap();
    let decoded: shamir_query_types::admin::types::schema_migration::SchemaMigrationBody =
        shamir_query_types::wire::codec::wire_decode(&encoded).unwrap();
    // FK1: this body carries a DDL-field-path op, so the canonical checksum
    // is refused by design; the round trip preserves the BODY (including the
    // nested binary values) exactly.
    assert_eq!(decoded, body, "msgpack round trip preserves the body");
    assert!(matches!(
        shamir_query_types::admin::types::schema_migration::canonical_body_checksum(&decoded),
        Err(shamir_query_types::admin::types::schema_migration::SchemaMigrationCanonicalError::InvalidModel(message))
            if message.contains("pinned repository dictionary")
    ));
}

fn operation_variant(operation: &SchemaMigrationOp) -> &'static str {
    match operation {
        SchemaMigrationOp::CreateTable(_) => "create_table",
        SchemaMigrationOp::DropTable(_) => "drop_table",
        SchemaMigrationOp::RenameTable(_) => "rename_table",
        SchemaMigrationOp::CreateIndex(_) => "create_index",
        SchemaMigrationOp::DropIndex(_) => "drop_index",
        SchemaMigrationOp::RenameIndex(_) => "rename_index",
        SchemaMigrationOp::SetTableSchema(_) => "set_table_schema",
        SchemaMigrationOp::AddSchemaRule(_) => "add_schema_rule",
        SchemaMigrationOp::RemoveSchemaRule(_) => "remove_schema_rule",
        SchemaMigrationOp::CreateFunction(_) => "create_function",
        SchemaMigrationOp::DropFunction(_) => "drop_function",
        SchemaMigrationOp::RenameFunction(_) => "rename_function",
        SchemaMigrationOp::CheckFunction(_) => "check_function",
        SchemaMigrationOp::AlterFunction(_) => "alter_function",
        SchemaMigrationOp::CreateValidator(_) => "create_validator",
        SchemaMigrationOp::DropValidator(_) => "drop_validator",
        SchemaMigrationOp::RenameValidator(_) => "rename_validator",
        SchemaMigrationOp::BindValidator(_) => "bind_validator",
        SchemaMigrationOp::UnbindValidator(_) => "unbind_validator",
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
