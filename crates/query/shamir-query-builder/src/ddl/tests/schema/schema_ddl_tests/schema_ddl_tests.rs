//! Tests for Database, Repository, Table, Index, Buffer config DDL constructors,
//! and `create_db` with `if_not_exists`.

use std::num::NonZeroU32;
use std::rc::Rc;

use crate::ddl;
use crate::write::BuilderError;
use shamir_query_types::admin::{
    BufferConfigDto, BufferConfigPatch, CreateIndexOp, FkAction, ForeignKeyDto,
};
use shamir_query_types::batch::BatchOp;
use shamir_query_types::durability::{
    DurabilityOverride, ReplicationServe, RetentionOverflow, WalCommitTier,
};
use shamir_query_types::wire::codec::{wire_decode, wire_encode};

use shamir_types::mpack;

use crate::ddl::tests::helpers::{expect_variant, roundtrip};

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

fn scope() -> Rc<dyn crate::dict::FieldResolver> {
    Rc::new(DdlDict)
}

fn id_path(segments: &[&str]) -> shamir_query_types::read::IdPath {
    shamir_query_types::read::IdPath::new(segments.iter().map(|s| ddl_fid(s)).collect())
        .expect("nonempty path")
}

// ============================================================================
// Database DDL
// ============================================================================

#[test]
fn create_db_wire() {
    let op = ddl::create_db("mydb").build();
    let d = expect_variant!(roundtrip(&op), CreateDb);
    assert_eq!(d.create_db, "mydb");
    assert!(!d.if_not_exists);
    assert!(op.is_admin());
}

#[test]
fn drop_db_no_hmac() {
    let op = ddl::drop_db("mydb").hmac("abc123").build().unwrap();
    let d = expect_variant!(roundtrip(&op), DropDb);
    assert_eq!(d.drop_db, "mydb");
    assert!(!d.cascade);
    assert!(!d.if_exists);
    assert_eq!(d.hmac.as_deref(), Some("abc123"));
}

#[test]
fn drop_db_with_hmac() {
    let op = ddl::drop_db("mydb").hmac("abc123").build().unwrap();
    let d = expect_variant!(roundtrip(&op), DropDb);
    assert_eq!(d.drop_db, "mydb");
    assert_eq!(d.hmac.as_deref(), Some("abc123"));
}

// ============================================================================
// Repository DDL
// ============================================================================

#[test]
fn create_repo_minimal() {
    let op = ddl::create_repo("hot_cache").build();
    let r = expect_variant!(roundtrip(&op), CreateRepo);
    assert_eq!(r.create_repo, "hot_cache");
    assert_eq!(r.engine, None);
    assert!(r.tables.is_empty());
    assert!(op.is_admin());
}

#[test]
fn create_repo_full() {
    let op = ddl::create_repo("hot_cache")
        .engine("in_memory")
        .tables(["sessions", "tokens"])
        .build();
    let r = expect_variant!(roundtrip(&op), CreateRepo);
    assert_eq!(r.create_repo, "hot_cache");
    assert_eq!(r.engine.as_deref(), Some("in_memory"));
    assert_eq!(r.tables, vec!["sessions".to_string(), "tokens".to_string()]);
}

/// F-43 (#851) — `RepoEngine` typed variants must produce the same wire
/// `engine` string as the equivalent raw `&str`, and both call styles must
/// compile against the existing `.engine(impl Into<String>)` signature. The
/// variant set here mirrors the real server engine-match arms in
/// `handle_create_repo` (`in_memory`, `fjall`, `hybrid`).
#[test]
fn create_repo_typed_repo_engine_matches_raw_string() {
    // Each typed variant must serialize to the SAME wire value as its raw
    // string counterpart.
    for (typed, raw) in [
        (ddl::RepoEngine::InMemory, "in_memory"),
        (ddl::RepoEngine::Fjall, "fjall"),
        (ddl::RepoEngine::Hybrid, "hybrid"),
    ] {
        let typed_op = ddl::create_repo("r").engine(typed.clone()).build();
        let raw_op = ddl::create_repo("r").engine(raw).build();
        assert_eq!(
            typed_op, raw_op,
            "RepoEngine::{typed:?} should serialize identically to the raw string {raw:?}"
        );
        let j = roundtrip(&typed_op);
        let r = expect_variant!(&j, CreateRepo);
        assert_eq!(
            r.engine.as_deref(),
            Some(raw),
            "wire engine mismatch for {typed:?}"
        );
    }

    let other_op = ddl::create_repo("r")
        .engine(ddl::RepoEngine::Other("future_engine".to_string()))
        .build();
    let raw_future = ddl::create_repo("r").engine("future_engine").build();
    assert_eq!(other_op, raw_future);
    let r = expect_variant!(roundtrip(&other_op), CreateRepo);
    assert_eq!(r.engine.as_deref(), Some("future_engine"));

    // And the default (no engine set) is still absent on the wire.
    let none_op = ddl::create_repo("r").build();
    let r = expect_variant!(roundtrip(&none_op), CreateRepo);
    assert_eq!(r.engine, None, "engine must be absent when not set");
}

/// S5c-X PR1b — `create_repo(..).durability(..)` carries the sparse override
/// on the op, survives the msgpack wire round trip (through the `BatchOp`
/// key-dispatch decode), and is absent when not set.
#[test]
fn create_repo_with_durability() {
    let override_dto = DurabilityOverride {
        wal_commit: Some(WalCommitTier::Synced),
        wal_retention_max_bytes: Some(std::num::NonZeroU64::new(4096).unwrap()),
        on_wal_retention_exceeded: Some(RetentionOverflow::DeclareGap),
        replication_serve: Some(ReplicationServe::Durable),
        ..Default::default()
    };
    let op = ddl::create_repo("hot_cache")
        .durability(override_dto)
        .build();

    let BatchOp::CreateRepo(cr) = &op else {
        panic!("create_repo(..).build() must yield BatchOp::CreateRepo");
    };
    assert_eq!(cr.durability, Some(override_dto));

    let j = roundtrip(&op);
    let r = expect_variant!(&j, CreateRepo);
    let d = r.durability.as_ref().expect("durability must survive");
    assert_eq!(d.wal_commit, Some(WalCommitTier::Synced));
    assert_eq!(
        d.wal_retention_max_bytes,
        Some(std::num::NonZeroU64::new(4096).unwrap())
    );
    assert_eq!(
        d.on_wal_retention_exceeded,
        Some(RetentionOverflow::DeclareGap)
    );
    assert_eq!(d.replication_serve, Some(ReplicationServe::Durable));

    // Without `.durability(..)` the key must be absent on the wire.
    let plain_op = ddl::create_repo("hot_cache").build();
    let plain = expect_variant!(roundtrip(&plain_op), CreateRepo);
    assert_eq!(
        plain.durability, None,
        "durability must be absent when not set"
    );
}

/// S5c-X PR1b — the `alter_repo` builder produces `BatchOp::AlterRepo`, the
/// msgpack round trip decodes back through the `"alter_repo"` dispatch key,
/// and the named JSON decode (serde_json is a dev-dependency here) is
/// refused, proving the custom `BatchOp::Deserialize` stays numeric-only
/// for the new variant.
#[test]
fn alter_repo_builder_round_trip() {
    let override_dto = DurabilityOverride {
        wal_commit: Some(WalCommitTier::Buffered),
        wal_retention_max_bytes: None,
        on_wal_retention_exceeded: Some(RetentionOverflow::RefuseWrites),
        replication_serve: Some(ReplicationServe::CompletedReseed),
        ..Default::default()
    };
    let op = ddl::alter_repo("main")
        .durability(Some(override_dto))
        .build();

    let BatchOp::AlterRepo(alter) = &op else {
        panic!("alter_repo(..).build() must yield BatchOp::AlterRepo");
    };
    assert_eq!(alter.alter_repo, "main");
    assert_eq!(alter.durability, Some(override_dto));
    assert!(op.is_admin(), "AlterRepo must classify as admin DDL");
    assert!(op.is_write(), "AlterRepo must classify as a write");

    // msgpack round trip exercises the AlterRepo decode arm.
    let back = roundtrip(&op);
    let alter2 = expect_variant!(&back, AlterRepo);
    assert_eq!(alter2.alter_repo, "main");
    assert_eq!(alter2.durability, Some(override_dto));

    // FK1: the named JSON decode surface is removed — BatchOp now serializes
    // numeric map keys (JSON strings), so the decode is refused instead.
    let json = serde_json::to_string(&op).expect("numeric keys encode as JSON strings");
    assert!(
        serde_json::from_str::<BatchOp>(&json).is_err(),
        "named JSON decode must be refused: {json}"
    );
}

#[test]
fn drop_repo_wire() {
    let op = ddl::drop_repo("temp").hmac("ff00").build().unwrap();
    let r = expect_variant!(roundtrip(&op), DropRepo);
    assert_eq!(r.drop_repo, "temp");
    assert!(!r.cascade);
    assert!(!r.if_exists);
    assert_eq!(r.hmac.as_deref(), Some("ff00"));
}

// ============================================================================
// Table DDL
// ============================================================================

#[test]
fn create_table_default_repo() {
    let op = ddl::create_table("products").build();
    let t = expect_variant!(roundtrip(&op), CreateTable);
    assert_eq!(t.create_table, "products");
    assert_eq!(t.repo, "main");
    assert!(!t.if_not_exists);
    assert!(op.is_admin());
}

#[test]
fn create_table_custom_repo() {
    let op = ddl::create_table("products").repo("hot").build();
    let t = expect_variant!(roundtrip(&op), CreateTable);
    assert_eq!(t.create_table, "products");
    assert_eq!(t.repo, "hot");
}

#[test]
fn drop_table_default() {
    let op = ddl::drop_table("users").hmac("ff00").build().unwrap();
    let t = expect_variant!(roundtrip(&op), DropTable);
    assert_eq!(t.drop_table, "users");
    assert_eq!(t.repo, "main");
    assert!(!t.if_exists);
    assert!(!t.cascade);
    assert_eq!(t.hmac.as_deref(), Some("ff00"));
}

#[test]
fn drop_table_with_hmac() {
    let op = ddl::drop_table("users")
        .hmac("ff00")
        .repo("cold")
        .build()
        .unwrap();
    let t = expect_variant!(roundtrip(&op), DropTable);
    assert_eq!(t.drop_table, "users");
    assert_eq!(t.repo, "cold");
    assert_eq!(t.hmac.as_deref(), Some("ff00"));
}

/// Wire-mode msgpack round trip for ops carrying numeric `IdPath` fields
/// (`FieldId` refuses named-mode encoding); returns the typed op back.
fn wire_roundtrip(op: &BatchOp) -> BatchOp {
    let bytes = wire_encode(op).expect("wire encode");
    wire_decode(&bytes).expect("wire decode")
}

fn unwrap_create_index(op: BatchOp) -> CreateIndexOp {
    match op {
        BatchOp::CreateIndex(op) => op,
        other => panic!("expected BatchOp::CreateIndex, got {other:?}"),
    }
}

fn unwrap_add_schema_rule(op: BatchOp) -> shamir_query_types::admin::AddSchemaRuleOp {
    match op {
        BatchOp::AddSchemaRule(op) => op,
        other => panic!("expected BatchOp::AddSchemaRule, got {other:?}"),
    }
}

// ============================================================================
// Index DDL (typed constructors — field paths lower through `scope()`)
// ============================================================================

#[test]
fn create_index_regular() {
    let op = ddl::create_index("name_idx", "users")
        .hash(scope().as_ref(), vec![vec!["name".to_string()]])
        .unwrap();
    let back = unwrap_create_index(wire_roundtrip(&op));
    assert_eq!(back.create_index, "name_idx");
    assert_eq!(back.table, "users");
    assert_eq!(back.fields, vec![id_path(&["name"])]);
    assert!(!back.unique);
    assert!(!back.sorted);
    assert_eq!(back.repo, "main");
    assert!(op.is_admin());
}

#[test]
fn create_index_unique() {
    let op = ddl::create_index("email_idx", "users")
        .unique_index(scope().as_ref(), vec![vec!["email".to_string()]])
        .unwrap();
    let back = unwrap_create_index(wire_roundtrip(&op));
    assert_eq!(back.create_index, "email_idx");
    assert!(back.unique);
    assert_eq!(back.fields, vec![id_path(&["email"])]);
}

#[test]
fn create_index_fts() {
    let op = ddl::create_index("body_fts", "posts")
        .fts_with_language(
            scope().as_ref(),
            vec!["body".to_string()],
            crate::ddl::Tokenizer::Unicode,
            Some("en".to_string()),
        )
        .unwrap();
    let back = unwrap_create_index(wire_roundtrip(&op));
    assert_eq!(back.index_type.as_deref(), Some("fts"));
    assert_eq!(back.fts_tokenizer.as_deref(), Some("unicode"));
    assert_eq!(back.fts_language.as_deref(), Some("en"));
    assert_eq!(back.fields, vec![id_path(&["body"])]);
}

#[test]
fn create_index_vector() {
    let op = ddl::create_index("embed_idx", "docs")
        .vector(
            scope().as_ref(),
            vec!["embedding".to_string()],
            NonZeroU32::new(128).unwrap(),
            crate::ddl::Metric::Cosine,
            crate::ddl::Quantization::Off,
        )
        .unwrap();
    let back = unwrap_create_index(wire_roundtrip(&op));
    assert_eq!(back.index_type.as_deref(), Some("vector"));
    assert_eq!(back.vector_dim, Some(128));
    assert_eq!(back.vector_metric.as_deref(), Some("cosine"));
    assert_eq!(back.fields, vec![id_path(&["embedding"])]);
    // No quantization → field absent (back-compat with pre-#411 clients).
    assert!(back.vector_quantization.is_none());
}

/// V5.2 (#411) — `.vector_quantization("sq8")` builder method produces a
/// wire op with the field set.
#[test]
fn create_index_vector_with_sq8_quantization() {
    let op = ddl::create_index("embed_idx", "docs")
        .vector(
            scope().as_ref(),
            vec!["embedding".to_string()],
            NonZeroU32::new(128).unwrap(),
            crate::ddl::Metric::Cosine,
            crate::ddl::Quantization::Sq8,
        )
        .unwrap();
    let back = unwrap_create_index(wire_roundtrip(&op));
    assert_eq!(back.vector_quantization.as_deref(), Some("sq8"));
}

#[test]
fn create_index_functional() {
    let op = ddl::create_index("lower_name", "users")
        .functional(scope().as_ref(), vec!["name".to_string()], "lower")
        .unwrap();
    let back = unwrap_create_index(wire_roundtrip(&op));
    assert_eq!(back.index_type.as_deref(), Some("functional"));
    assert_eq!(back.functional_op.as_deref(), Some("lower"));
    assert_eq!(back.fields, vec![id_path(&["name"])]);
}

/// Builder `.functional_args(vec![...])` accepts `QueryValue` args and they
/// survive a msgpack round-trip with the correct scalar shapes.
#[test]
fn create_index_functional_with_args() {
    let op = ddl::create_index("mod_price", "items")
        .functional_with_args(
            scope().as_ref(),
            vec!["price".to_string()],
            "mod",
            vec![
                shamir_query_types::write::DVal::Int(10),
                shamir_query_types::write::DVal::String("base".to_string()),
            ],
        )
        .unwrap();
    let back = unwrap_create_index(wire_roundtrip(&op));
    assert_eq!(back.functional_op.as_deref(), Some("mod"));
    assert_eq!(back.fields, vec![id_path(&["price"])]);
    // Integer arg must survive the wire round trip as a scalar (not null, not string).
    let args = back
        .functional_args
        .expect("functional_args must be present");
    assert_eq!(args.len(), 2);
    assert_eq!(
        args,
        vec![
            shamir_query_types::write::DVal::Int(10),
            shamir_query_types::write::DVal::String("base".to_string()),
        ]
    );
}

/// When `functional_args` is not set, the field must be absent in the wire encoding.
#[test]
fn create_index_functional_args_absent_when_none() {
    let op = ddl::create_index("lower_name", "users")
        .functional(scope().as_ref(), vec!["name".to_string()], "lower")
        .unwrap();
    let back = unwrap_create_index(wire_roundtrip(&op));
    assert!(
        back.functional_args.is_none(),
        "functional_args must be absent when not set, got: {:?}",
        back.functional_args
    );
}

#[test]
fn create_index_sorted() {
    let op = ddl::create_index("price_sorted", "products")
        .sorted_index(scope().as_ref(), vec!["price".to_string()])
        .unwrap();
    let back = unwrap_create_index(wire_roundtrip(&op));
    assert!(back.sorted);
    assert!(!back.unique);
    assert_eq!(back.fields, vec![id_path(&["price"])]);
}

#[test]
fn create_index_sorted_with_include() {
    let op = ddl::create_index("score_sorted", "users")
        .sorted_with_include(
            scope().as_ref(),
            vec!["score".to_string()],
            vec![vec!["email".to_string()], vec!["name".to_string()]],
        )
        .unwrap();
    let back = unwrap_create_index(wire_roundtrip(&op));
    assert!(back.sorted);
    assert_eq!(back.fields, vec![id_path(&["score"])]);
    assert_eq!(back.include, vec![id_path(&["email"]), id_path(&["name"])]);
    // `include` must be absent when empty (skip_serializing_if).
    let op_no_include = ddl::create_index("score_sorted2", "users")
        .sorted_index(scope().as_ref(), vec!["score".to_string()])
        .unwrap();
    let back_no_include = unwrap_create_index(wire_roundtrip(&op_no_include));
    assert!(
        back_no_include.include.is_empty(),
        "empty include should be omitted from the wire encoding"
    );
}

#[test]
fn drop_index_wire() {
    let op = ddl::drop_index("name_idx", "users")
        .hmac("dead")
        .build()
        .unwrap();
    let i = expect_variant!(roundtrip(&op), DropIndex);
    assert_eq!(i.drop_index, "name_idx");
    assert_eq!(i.table, "users");
    assert_eq!(i.repo, "main");
    assert!(!i.if_exists);
    assert_eq!(i.hmac.as_deref(), Some("dead"));
}

#[test]
fn drop_index_with_hmac() {
    let op = ddl::drop_index("email_idx", "users")
        .hmac("dead")
        .build()
        .unwrap();
    let i = expect_variant!(roundtrip(&op), DropIndex);
    assert_eq!(i.hmac.as_deref(), Some("dead"));
}

// ============================================================================
// Buffer config DDL
// ============================================================================

#[test]
fn set_buffer_config_wire() {
    let cfg = BufferConfigDto {
        max_bytes: 1024,
        max_entries: 100,
        ttl_ms: Some(5000),
        flush_interval_ms: 500,
        flush_batch_size: 50,
    };
    let op = ddl::set_buffer_config("users", cfg).build();
    let b = expect_variant!(roundtrip(&op), SetBufferConfig);
    assert_eq!(b.set_buffer_config, "users");
    assert_eq!(b.repo, "main");
    assert_eq!(b.config.max_bytes, 1024);
    assert_eq!(b.config.ttl_ms, Some(5000));
}

#[test]
fn get_buffer_config_wire() {
    let op = ddl::get_buffer_config("users").build();
    let b = expect_variant!(roundtrip(&op), GetBufferConfig);
    assert_eq!(b.get_buffer_config, "users");
    assert_eq!(b.repo, "main");
}

#[test]
fn alter_buffer_config_wire() {
    let patch = BufferConfigPatch {
        max_bytes: Some(2048),
        ..Default::default()
    };
    let op = ddl::alter_buffer_config("users", patch)
        .repo("cold")
        .build();
    let b = expect_variant!(roundtrip(&op), AlterBufferConfig);
    assert_eq!(b.alter_buffer_config, "users");
    assert_eq!(b.repo, "cold");
    assert_eq!(b.patch.max_bytes, Some(2048));
}

// ============================================================================
// create_db with if_not_exists
// ============================================================================

#[test]
fn create_db_if_not_exists_wire() {
    let op = ddl::create_db("newdb").if_not_exists().build();
    let d = expect_variant!(roundtrip(&op), CreateDb);
    assert_eq!(d.create_db, "newdb");
    assert!(d.if_not_exists);
    assert!(op.is_admin());
}

// ============================================================================
// FieldBuilder constraints — one_of
// ============================================================================

/// `one_of` values survive a msgpack round-trip with the correct scalar shapes.
#[test]
fn field_one_of_wire() {
    let op = ddl::add_schema_rule("users")
        .rule(ddl::field(["status"]).string().one_of(vec![
            shamir_query_types::write::DVal::String("active".to_string()),
            shamir_query_types::write::DVal::String("archived".to_string()),
        ]))
        .build(scope().as_ref())
        .unwrap();
    let back = unwrap_add_schema_rule(wire_roundtrip(&op));
    assert_eq!(
        back.rule.constraints.one_of,
        Some(vec![
            shamir_query_types::write::DVal::String("active".to_string()),
            shamir_query_types::write::DVal::String("archived".to_string()),
        ])
    );
}

/// `one_of` is absent from the wire encoding when not set.
#[test]
fn field_one_of_absent_when_none() {
    let op = ddl::add_schema_rule("users")
        .rule(ddl::field(["status"]).string())
        .build(scope().as_ref())
        .unwrap();
    let back = unwrap_add_schema_rule(wire_roundtrip(&op));
    assert!(
        back.rule.constraints.one_of.is_none(),
        "one_of must be absent when not set, got: {:?}",
        back.rule.constraints.one_of
    );
}

// ============================================================================
// FieldBuilder constraints — default (Phase ②.4b — surface only)
// ============================================================================

/// `.default(Int(5))` emits a top-level `"default": 5` on the wire (mirrors
/// how `one_of` travels). Surface only — INSERT-path stamp is ②.4c, not here.
#[test]
fn field_default_int_wire() {
    let op = ddl::add_schema_rule("users")
        .rule(ddl::field(["count"]).int().default(mpack!(5)))
        .build(scope().as_ref())
        .unwrap();
    let back = unwrap_add_schema_rule(wire_roundtrip(&op));
    assert_eq!(back.rule.constraints.default, Some(mpack!(5).into()));
}

/// `.default(Str(...))` carries the string shape (any QueryValue variant).
#[test]
fn field_default_str_wire() {
    let op = ddl::add_schema_rule("users")
        .rule(ddl::field(["role"]).string().default(mpack!("guest")))
        .build(scope().as_ref())
        .unwrap();
    let back = unwrap_add_schema_rule(wire_roundtrip(&op));
    assert_eq!(back.rule.constraints.default, Some(mpack!("guest").into()));
}

/// `default` is absent from the wire encoding when not set (additive —
/// rules written before ②.4b keep their byte-identical shape).
#[test]
fn field_default_absent_when_none() {
    let op = ddl::add_schema_rule("users")
        .rule(ddl::field(["status"]).string())
        .build(scope().as_ref())
        .unwrap();
    let back = unwrap_add_schema_rule(wire_roundtrip(&op));
    assert!(
        back.rule.constraints.default.is_none(),
        "default must be absent when not set, got: {:?}",
        back.rule.constraints.default
    );
}

// ============================================================================
// FieldBuilder type-tag setters — set / null_type
// ============================================================================

/// `.set()` produces the `"set"` type tag in the wire encoding.
#[test]
fn field_set_type_tag_wire() {
    let op = ddl::add_schema_rule("users")
        .rule(ddl::field(["tags"]).set())
        .build(scope().as_ref())
        .unwrap();
    let r = expect_variant!(roundtrip(&op), AddSchemaRule);
    assert_eq!(r.rule.r#type, "set");
}

/// `.null_type()` produces the `"null"` type tag in the wire encoding.
#[test]
fn field_null_type_tag_wire() {
    let op = ddl::add_schema_rule("users")
        .rule(ddl::field(["erased"]).null_type())
        .build(scope().as_ref())
        .unwrap();
    let r = expect_variant!(roundtrip(&op), AddSchemaRule);
    assert_eq!(r.rule.r#type, "null");
}

/// `add_schema_rule(...).build()` with no `.rule(...)` returns Err (formerly a
/// panic via `.expect`).
#[test]
fn add_schema_rule_without_rule_returns_err() {
    let err = ddl::add_schema_rule("users")
        .build(scope().as_ref())
        .unwrap_err();
    assert_eq!(err, BuilderError::MissingRule);
}

// ============================================================================
// Foreign-key builder (Phase C2 / D / ②.2a)
// ============================================================================

/// `foreign_key(...)` sets `on_delete = Restrict` (safe-by-default) and
/// `on_update = NoAction` (additive — existing FK callers keep current
/// behavior). Regression: adding the `on_update` field must not change the
/// observable wire shape for plain FKs.
#[test]
fn foreign_key_defaults_on_delete_restrict_on_update_no_action() {
    let rule = ddl::field(["parent_id"])
        .int()
        .foreign_key("parent", "id")
        .build(scope().as_ref())
        .unwrap();
    assert_eq!(
        rule.constraints.foreign_key,
        Some(ForeignKeyDto {
            ref_table: "parent".to_string(),
            ref_field: id_path(&["id"]),
            on_delete: FkAction::Restrict,
            on_update: FkAction::NoAction,
        })
    );
}

/// `foreign_key_on_delete(...)` sets `on_update = NoAction` (additive).
#[test]
fn foreign_key_on_delete_sets_on_update_no_action() {
    let rule = ddl::field(["parent_id"])
        .int()
        .foreign_key_on_delete("parent", "id", FkAction::Cascade)
        .build(scope().as_ref())
        .unwrap();
    assert_eq!(
        rule.constraints.foreign_key,
        Some(ForeignKeyDto {
            ref_table: "parent".to_string(),
            ref_field: id_path(&["id"]),
            on_delete: FkAction::Cascade,
            on_update: FkAction::NoAction,
        })
    );
}

/// `foreign_key_on_update(...)` (Phase ②.2a) sets `on_delete = Restrict`
/// (safe-by-default) and `on_update` from the argument.
#[test]
fn foreign_key_on_update_sets_on_delete_restrict() {
    let rule = ddl::field(["parent_id"])
        .int()
        .foreign_key_on_update("parent", "id", FkAction::Cascade)
        .build(scope().as_ref())
        .unwrap();
    assert_eq!(
        rule.constraints.foreign_key,
        Some(ForeignKeyDto {
            ref_table: "parent".to_string(),
            ref_field: id_path(&["id"]),
            on_delete: FkAction::Restrict,
            on_update: FkAction::Cascade,
        })
    );
}

/// `foreign_key_with_actions(...)` (Phase ②.2a) sets both actions explicitly.
#[test]
fn foreign_key_with_actions_sets_both() {
    let rule = ddl::field(["parent_id"])
        .int()
        .foreign_key_with_actions("parent", "id", FkAction::SetNull, FkAction::Cascade)
        .build(scope().as_ref())
        .unwrap();
    assert_eq!(
        rule.constraints.foreign_key,
        Some(ForeignKeyDto {
            ref_table: "parent".to_string(),
            ref_field: id_path(&["id"]),
            on_delete: FkAction::SetNull,
            on_update: FkAction::Cascade,
        })
    );
}
