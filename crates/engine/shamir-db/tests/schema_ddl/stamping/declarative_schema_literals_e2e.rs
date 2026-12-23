//! What a rule was sent with is what the server stores and enforces; what it
//! cannot store is refused.

use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_builder::dict::FieldResolver;
use shamir_query_builder::write::{doc, insert};
use shamir_query_types::filter::{FilterExpr, FilterExprOp, FilterValue, FnCall};
use shamir_query_types::read::{BindingSlot, FieldTarget, IdPath, OpSlot};
use shamir_query_types::write::DVal;
use shamir_types::mpack;
use shamir_types::types::common::TMap;
use shamir_types::types::value::QueryValue;

use crate::record_names::{record_field_names, schema_get_receipt, SchemaGetReceipt};
use crate::record_util::record_doc;
use crate::scope_util::{field_scope, RepoScope};

const DB: &str = "testdb";
const TABLE: &str = "items";
const FIELDS: [&str; 4] = ["meta", "kind", "score", "big"];

async fn setup() -> (ShamirDb, RepoScope) {
    let db = ShamirDb::init_memory().await.unwrap();
    db.create_db(DB).await.expect("create_db");
    let mut b = Batch::new();
    b.id(1);
    b.create_repo("cr", ddl::create_repo("main").tables([TABLE]));
    db.execute(DB, &b.try_build().expect("batch request encoding"))
        .await
        .expect("create_repo");
    let scope = field_scope(&db, DB, "main", &FIELDS).await;
    (db, scope)
}

async fn set_rules(
    db: &ShamirDb,
    scope: &RepoScope,
    rules: Vec<ddl::FieldBuilder>,
) -> Result<(), String> {
    let rules: Vec<_> = rules
        .into_iter()
        .map(|rule| rule.build(scope.resolver.as_ref()).expect("build rule"))
        .collect();
    let mut b = Batch::new();
    b.id(2);
    b.scopes([scope.scope.clone()]);
    b.set_table_schema("ss", ddl::set_table_schema(TABLE).rules(rules));
    db.execute(DB, &b.try_build().expect("batch request encoding"))
        .await
        .map(drop)
        .map_err(|e| format!("{}: {e}", e.code().unwrap_or("uncoded")))
}

async fn stored(db: &ShamirDb) -> SchemaGetReceipt {
    let mut b = Batch::new();
    b.id(3);
    b.get_table_schema("gs", ddl::get_table_schema(TABLE));
    let response = db
        .execute(DB, &b.try_build().expect("batch request encoding"))
        .await
        .expect("get_table_schema");
    schema_get_receipt(&response.results[&OpSlot(0)].records[0])
}

async fn try_insert(db: &ShamirDb, record: QueryValue) -> Result<(), String> {
    let scope = field_scope(db, DB, "main", &record_field_names(&record)).await;
    let mut b = Batch::new();
    b.id(4);
    b.scopes([scope.scope.clone()]);
    b.try_insert(
        "ins",
        insert(TABLE).row(record_doc(&record, scope.resolver.as_ref())),
        scope.resolver.as_ref(),
    )
    .expect("insert builds");
    db.execute(DB, &b.try_build().expect("batch request encoding"))
        .await
        .map(drop)
        .map_err(|e| e.to_string())
}

#[tokio::test]
async fn a_map_in_one_of_is_stored_and_enforced() {
    let (db, scope) = setup().await;
    let kind = scope.resolver.field("kind").expect("field id");
    let mut member = TMap::default();
    member.insert(kind, DVal::String("a".into()));
    let members = vec![DVal::Map(member)];
    let rule = ddl::field(["meta"]).map().one_of(members.clone());
    set_rules(&db, &scope, vec![rule]).await.expect("set rules");

    assert_eq!(
        stored(&db).await.schema[0].constraints.one_of,
        Some(members)
    );
    try_insert(&db, mpack!({ "meta": { "kind": "a" } }))
        .await
        .expect("the listed map");
    for refused in [mpack!({ "meta": { "kind": "b" } }), mpack!({ "meta": {} })] {
        let error = try_insert(&db, refused).await.expect_err("not listed");
        assert!(error.contains("Validator rejected"), "{error}");
    }
}

#[tokio::test]
async fn a_u64_member_survives_a_later_rule_change() {
    let (db, scope) = setup().await;
    let members = vec![DVal::Uint(u64::MAX), DVal::Int(1)];
    let rule = ddl::field(["big"]).any().one_of(members.clone());
    set_rules(&db, &scope, vec![rule]).await.expect("set rules");

    let mut b = Batch::new();
    b.id(5);
    b.scopes([scope.scope.clone()]);
    b.try_add_schema_rule(
        "add",
        ddl::add_schema_rule(TABLE).rule(ddl::field(["score"]).int()),
        scope.resolver.as_ref(),
    )
    .expect("rule builds");
    db.execute(DB, &b.try_build().expect("batch request encoding"))
        .await
        .expect("add_schema_rule");

    assert_eq!(
        stored(&db).await.schema[0].constraints.one_of,
        Some(members)
    );
}

#[tokio::test]
async fn a_rule_without_a_stored_form_is_refused_and_changes_nothing() {
    let (db, scope) = setup().await;
    let meta = scope.resolver.field("meta").expect("field id");
    let reference = FilterValue::FieldRef {
        path: FieldTarget::Source(IdPath::new(vec![meta]).expect("path")),
    };
    let computed = FilterValue::FnCall {
        call: FnCall::Complex {
            name: "COALESCE".into(),
            args: vec![reference],
        },
    };
    let refused = [
        ddl::field(["score"]).int().default(computed),
        ddl::field(["score"]).int().min_f64(f64::NAN),
    ];
    for rule in refused {
        let error = set_rules(&db, &scope, vec![rule])
            .await
            .expect_err("no stored form");
        assert!(error.starts_with("bad_schema"), "{error}");
    }
    assert_eq!(stored(&db).await.schema_version, 0);
}

#[tokio::test]
async fn a_rule_nothing_can_enforce_is_refused_and_named() {
    let (db, scope) = setup().await;
    let score = || ddl::field(["score"]);
    let parameter = FilterValue::Param {
        slot: BindingSlot(0),
    };
    let expression = FilterValue::Expr {
        expr: FilterExpr::new(
            FilterExprOp::Add,
            vec![FilterValue::Int(1), FilterValue::Int(2)],
        ),
    };
    let unknown = FilterValue::FnCall {
        call: FnCall::Simple("app/nothing".into()),
    };
    let refused = [
        (score().string().max(5), "max"),
        (score().string().min(1), "min"),
        (score().int().len(2), "len"),
        (score().dec().max_len(2), "max_len"),
        (score().bool_type().min_len(2), "min_len"),
        (score().f64_type().unsigned(), "unsigned"),
        (score().int().format("email"), "format"),
        (score().any().array_of("int"), "array_of"),
        (score().map().compare(["big"], "<"), "compare"),
        (score().null_type().one_of([DVal::Int(1)]), "one_of"),
        (score().string().auto_now(), "auto_now"),
        (score().int().one_of(Vec::<DVal>::new()), "one_of"),
        (score().int().default(parameter), "parameter"),
        (score().int().default(expression), "$expr"),
        (score().int().default(unknown), "app/nothing"),
        (score().dec(), "type dec"),
        (score().set(), "type set"),
        (score().list().array_of("dec"), "type dec"),
    ];
    for (rule, named) in refused {
        let error = set_rules(&db, &scope, vec![rule])
            .await
            .expect_err("nothing enforces it");
        assert!(error.starts_with("bad_schema"), "{error}");
        assert!(error.contains("field 'score'"), "{error}");
        assert!(error.contains(named), "{error}");
    }
    assert_eq!(stored(&db).await.schema_version, 0);

    let mut b = Batch::new();
    b.id(6);
    b.scopes([scope.scope.clone()]);
    let rule = score()
        .string()
        .max(5)
        .build(scope.resolver.as_ref())
        .expect("build rule");
    b.create_table("ct", ddl::create_table("other").schema([rule]));
    let error = db
        .execute(DB, &b.try_build().expect("batch request encoding"))
        .await
        .expect_err("nothing enforces it");
    assert_eq!(error.code(), Some("bad_schema"), "{error}");
    assert!(!db.get_db(DB).unwrap().has_table("main", "other"));
}

#[tokio::test]
async fn a_big_integer_of_an_any_field_is_held_by_its_bounds() {
    let (db, scope) = setup().await;
    let rule = ddl::field(["big"]).any().max(100);
    set_rules(&db, &scope, vec![rule]).await.expect("set rules");

    let mut b = Batch::new();
    b.id(7);
    b.scopes([scope.scope.clone()]);
    b.try_insert(
        "ins",
        insert(TABLE).row(doc().set_dval("big", DVal::Uint(u64::MAX))),
        scope.resolver.as_ref(),
    )
    .expect("insert builds");
    let error = db
        .execute(DB, &b.try_build().expect("batch request encoding"))
        .await
        .expect_err("above the bound");
    assert!(error.to_string().contains("Validator rejected"), "{error}");
}
