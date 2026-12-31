//! Databases, repositories, tables, indexes, schemas, functions, validators,
//! dictionaries and history.

use std::num::NonZeroU64;
use std::rc::Rc;

use shamir_query_builder::ddl;
use shamir_query_builder::dict::FieldResolver;
use shamir_query_builder::write::literal_dval;
use shamir_query_types::admin::{
    BufferConfigDto, BufferConfigPatch, FkAction, PurgeScope, Retention,
};
use shamir_query_types::write::DVal;
use shamir_query_types::{
    DurabilityOverride, ReplicationServe, RetentionOverflow, WalCommitTier, WriteOp,
};

use super::app::{App, Rows, Way};
use crate::{builder, QueryValue, RecordId};

pub(super) fn rows<W: Way>(app: &App<W>) -> Rows<W> {
    [
        databases(app),
        tables(app),
        lists(app),
        indexes(app),
        schemas(app),
        functions(app),
        validators(app),
        history(app),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// 01 02 .. 10, the incarnation and the record key of the corpus.
pub(super) fn sixteen() -> [u8; 16] {
    std::array::from_fn(|index| index as u8 + 1)
}

pub(super) fn path(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

fn databases<W: Way>(app: &App<W>) -> Rows<W> {
    let durability = DurabilityOverride {
        wal_commit: Some(WalCommitTier::Buffered),
        on_wal_retention_exceeded: Some(RetentionOverflow::RefuseWrites),
        replication_serve: Some(ReplicationServe::Durable),
        changelog_retention_max_age_secs: NonZeroU64::new(3600),
        changelog_retention_max_bytes: NonZeroU64::new(1 << 63),
        ..DurabilityOverride::default()
    };
    let drop_db = ddl::drop_db("archive").hmac(W::TAG);
    let drop_repo = ddl::drop_repo("staging").hmac(W::TAG);
    vec![
        (
            "create_db",
            app.op(ddl::create_db("archive").if_not_exists().build()),
        ),
        (
            "drop_db",
            app.op(drop_db.cascade().if_exists().build().unwrap()),
        ),
        (
            "rename_db",
            app.op(ddl::rename_db("archive", "old").build()),
        ),
        (
            "create_repo with the defaults",
            app.op(ddl::create_repo("staging").build()),
        ),
        ("drop_repo", app.op(drop_repo.if_exists().build().unwrap())),
        (
            "rename_repo",
            app.op(ddl::rename_repo("staging", "preview").build()),
        ),
        (
            "alter_repo",
            app.op(ddl::alter_repo("main").durability(Some(durability)).build()),
        ),
        ("describe_repo", app.op(ddl::describe_repo("main").build())),
    ]
}

fn tables<W: Way>(app: &App<W>) -> Rows<W> {
    let config = BufferConfigDto {
        max_bytes: 4096,
        max_entries: 32,
        ttl_ms: Some(1000),
    };
    // An explicit null clears the limit; a left-out one stays.
    let patch = BufferConfigPatch {
        max_bytes: None,
        max_entries: Some(64),
        ttl_ms: Some(None),
    };
    let one_member = BufferConfigPatch {
        max_bytes: Some(8192),
        max_entries: None,
        ttl_ms: None,
    };
    let retention = Retention {
        max_age_secs: None,
        max_count: Some(10),
        min_count: None,
    };
    let email = ddl::field(["email"]).string().required().max_len(255);
    let email = email.build(&app.main).unwrap();
    let create = ddl::create_table("users").if_not_exists();
    let create = create.retention(retention).schema([email]);
    let drop = ddl::drop_table("users").repo("second").hmac(W::TAG);
    let rename = || app.op(ddl::rename_table("users", "people").build());
    let alter = |patch| app.op(ddl::alter_buffer_config("users", patch).build());
    vec![
        (
            "create_table",
            app.with(|batch| {
                batch.create_table_scoped("a", create, &app.main);
            }),
        ),
        (
            "create_table without a schema",
            app.op(ddl::create_table("users").repo("second").build()),
        ),
        ("drop_table", app.op(drop.cascade().build().unwrap())),
        ("rename_table", rename()),
        ("rename_table without a repository", rename()),
        (
            "describe_table",
            app.op(ddl::describe_table("users").build()),
        ),
        (
            "set_buffer_config",
            app.op(ddl::set_buffer_config("users", config).build()),
        ),
        (
            "get_buffer_config",
            app.op(ddl::get_buffer_config("users").build()),
        ),
        ("alter_buffer_config", alter(patch)),
        ("alter_buffer_config of one member", alter(one_member)),
    ]
}

fn lists<W: Way>(app: &App<W>) -> Rows<W> {
    let folders = ddl::list_function_folders().parent("reports");
    vec![
        ("list_databases", app.op(ddl::list_databases())),
        ("list_repos", app.op(ddl::list_repos())),
        (
            "list_tables",
            app.op(ddl::list_tables().repo("second").build()),
        ),
        ("list_indexes", app.op(ddl::list_indexes("users").build())),
        ("list_users", app.op(ddl::list_users())),
        (
            "list_functions",
            app.op(ddl::list_functions().folder("reports").build()),
        ),
        (
            "list_functions of every folder",
            app.op(ddl::list_functions().build()),
        ),
        (
            "list_validators of the server",
            app.op(ddl::list_all_validators()),
        ),
        ("list_function_folders", app.op(folders.build())),
    ]
}

fn indexes<W: Way>(app: &App<W>) -> Rows<W> {
    let request: RecordId = "8DfbjXLth7APvt3qQPgtf".parse().unwrap();
    let args = vec![
        DVal::Int(7),
        DVal::Float(1.5),
        DVal::String("x".to_owned()),
        DVal::Null,
        DVal::Bool(true),
    ];
    let by_city = ddl::create_index("by_city", "users");
    let by_city = by_city.fields([path(&["address", "city"]), path(&["email"])]);
    let by_total = ddl::create_index("by_total", "orders").field("total");
    let by_total = by_total.repo("second").index_type("functional");
    let by_total = by_total.functional_op("mod").functional_args(args);
    let by_embedding = ddl::create_index("by_embedding", "notes").field("embedding");
    let by_embedding = by_embedding.index_type("vector").vector_dim(3);
    let by_embedding = by_embedding.vector_metric("cosine");
    let by_body = ddl::create_index("by_body", "notes").field("body");
    let by_body = by_body.index_type("fts").fts_tokenizer("unicode");
    let by_age = ddl::create_index("by_age", "users").field("age").sorted();
    let included = [path(&["name"]), path(&["address", "city"])];
    let index = |index: ddl::CreateIndex, scope: &Rc<dyn FieldResolver>| {
        app.with(|batch| {
            batch.try_create_index("a", index, scope).unwrap();
        })
    };
    let drop = ddl::drop_index("by_city", "users").hmac(W::TAG);
    let rename = ddl::rename_index("users", "by_city", "city");
    vec![
        ("create_index", index(by_city.unique(), &app.main)),
        (
            "create_index on a function",
            index(by_total.if_not_exists(), &app.second),
        ),
        (
            "create_index for vectors",
            index(by_embedding.vector_quantization("sq8"), &app.main),
        ),
        (
            "create_index for words",
            index(by_body.fts_language("english"), &app.main),
        ),
        (
            "create_index with more fields",
            index(by_age.include(included), &app.main),
        ),
        (
            "drop_index",
            app.op(drop.if_exists().request_id(request).build().unwrap()),
        ),
        (
            "rename_index",
            app.op(rename.if_exists().request_id(request).build()),
        ),
    ]
}

fn schemas<W: Way>(app: &App<W>) -> Rows<W> {
    let email = ddl::field(["email"]).string().required().min_len(3);
    let tags = ddl::field(["tags"]).list().array_of("string").len(3);
    let rules = [email, tags.scalar("text/known")];
    let rules = rules.map(|rule| rule.build(&app.main).unwrap());
    let replace = ddl::set_table_schema("users").rules(rules);
    let city = QueryValue::Map([("city".to_owned(), "Z".into())].into_iter().collect());
    let one_of = [
        DVal::Int(1),
        DVal::String("x".to_owned()),
        literal_dval(&city, &app.main).unwrap(),
    ];
    let zip = ddl::field(["address", "zip"]).int().nullable().unsigned();
    let zip = zip.min(0).max_f64(99_999.5).one_of(one_of).default(7);
    let zip = zip.format("email").compare(["total"], ">=");
    let (cascade, set_null) = (FkAction::Cascade, FkAction::SetNull);
    let zip = zip.foreign_key_with_actions("cities", "id", cascade, set_null);
    let created = ddl::field(["created_at"]).int().auto_now();
    let created = created.default(builder::val::func_simple("NOW"));
    let total = ddl::field(["total"]).any();
    let add = |rule: ddl::FieldBuilder| {
        app.with(|batch| {
            let add = ddl::add_schema_rule("users").rule(rule);
            batch.try_add_schema_rule("a", add, &app.main).unwrap();
        })
    };
    vec![
        (
            "set_table_schema",
            app.with(|batch| {
                batch.set_table_schema_scoped("a", replace.expected_version(3), &app.main);
            }),
        ),
        ("add_schema_rule", add(zip.unique().auto_now_add())),
        (
            "add_schema_rule with a computed default",
            add(created.foreign_key("days", "id")),
        ),
        (
            "add_schema_rule without an action",
            add(total.foreign_key_on_delete("totals", "id", FkAction::NoAction)),
        ),
        (
            "remove_schema_rule",
            app.with(|batch| {
                let remove = ddl::remove_schema_rule("users", ["address", "city"]);
                let remove = remove.repo("second");
                batch
                    .try_remove_schema_rule("a", remove, &app.second)
                    .unwrap();
            }),
        ),
        (
            "get_table_schema",
            app.op(ddl::get_table_schema("users").build()),
        ),
    ]
}

fn functions<W: Way>(app: &App<W>) -> Rows<W> {
    let create = ddl::create_function("text/slug").replace().hmac(W::TAG);
    let create = create.source("shamir", "return 1").optimize("now");
    let create = create.visibility("public").security("definer");
    let create = create.secret_grants(["key"]).net_grants(["example.com"]);
    let module = ddl::create_function("text/slug").wasm("AGFzbQ==");
    let drop = ddl::drop_function("text/slug").hmac(W::TAG);
    let check = ddl::check_function().source("shamir", "return 1");
    let (daily, old) = (["reports", "daily"], ["reports", "old"]);
    vec![
        ("create_function", app.op(create.build().unwrap())),
        (
            "create_function from a module",
            app.op(module.lang("wasm").build().unwrap()),
        ),
        ("drop_function", app.op(drop.if_exists().build().unwrap())),
        (
            "rename_function",
            app.op(ddl::rename_function("text/slug", "text/slug2")),
        ),
        (
            "describe_function",
            app.op(ddl::describe_function("text/slug")),
        ),
        ("export_function", app.op(ddl::export_function("text/slug"))),
        (
            "check_function",
            app.op(check.optimize("auto").build().unwrap()),
        ),
        (
            "alter_function",
            app.op(ddl::alter_function("text/slug", "never")),
        ),
        (
            "create_function_folder",
            app.op(ddl::create_function_folder(daily)),
        ),
        (
            "rename_function_folder",
            app.op(ddl::rename_function_folder(daily, old)),
        ),
    ]
}

fn validators<W: Way>(app: &App<W>) -> Rows<W> {
    let create = ddl::create_validator("check").replace().hmac(W::TAG);
    let create = create.source("shamir", "return true");
    let drop = ddl::drop_validator("check").hmac(W::TAG);
    let bind = ddl::bind_validator("check", "users").db("app").ops([
        WriteOp::Insert,
        WriteOp::Update,
        WriteOp::Upsert,
        WriteOp::Delete,
    ]);
    let unbind = ddl::unbind_validator("check", "users").db("app");
    vec![
        ("create_validator", app.op(create.build().unwrap())),
        ("drop_validator", app.op(drop.if_exists().build().unwrap())),
        (
            "rename_validator",
            app.op(ddl::rename_validator("check", "check2")),
        ),
        ("bind_validator", app.op(bind.priority(1600).build())),
        ("unbind_validator", app.op(unbind.build())),
        (
            "list_validators",
            app.op(ddl::list_validators("users").db("app").build()),
        ),
    ]
}

fn history<W: Way>(app: &App<W>) -> Rows<W> {
    let dump = ddl::interner_dump().since(2).incarnation(sixteen());
    let touch = ddl::interner_touch(["age"]).incarnation(sixteen());
    let purge = |scope| {
        let purge = ddl::purge_history("users", scope).hmac(W::TAG);
        app.op(purge.build().unwrap())
    };
    let retain = |retention| {
        let retain = ddl::set_retention("users", retention).hmac(W::TAG);
        app.op(retain.build().unwrap())
    };
    let at_least_one = Retention {
        max_age_secs: Some((1 << 53) + 1),
        max_count: None,
        min_count: Some(1),
    };
    let changes = ddl::changes_since(7).limit(25).incarnations();
    vec![
        ("interner_dump", app.op(dump.build())),
        (
            "interner_dump of everything",
            app.op(ddl::interner_dump().build()),
        ),
        ("interner_touch", app.op(touch.build())),
        (
            "purge_history",
            purge(PurgeScope::OlderThanAge { age_secs: 3600 }),
        ),
        (
            "purge_history before a time",
            purge(PurgeScope::OlderThan {
                timestamp: 1_700_000_000_000,
            }),
        ),
        ("set_retention", retain(at_least_one)),
        (
            "set_retention to the present only",
            retain(Retention::current_only()),
        ),
        ("changes_since", app.op(changes.build())),
        (
            "changes_since the last version",
            app.op(ddl::changes_since(u64::MAX).build()),
        ),
    ]
}

/// A rule that stores null, which no row of the corpus has.
pub(super) fn more<W: Way>(app: &App<W>) -> Rows<W> {
    let rule = ddl::field(["score"]).any().nullable();
    let rule = rule.default(builder::val::null());
    vec![(
        "add_schema_rule with the default null",
        app.with(|batch| {
            let add = ddl::add_schema_rule("users").rule(rule);
            batch.try_add_schema_rule("a", add, &app.main).unwrap();
        }),
    )]
}
