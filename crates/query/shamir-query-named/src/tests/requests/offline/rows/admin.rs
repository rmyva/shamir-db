//! Users, rights, replication, backups, activity and migrations.

use shamir_query_builder::{
    application_schema_plan, application_schema_status, apply_application_schema_migration,
    cancel_cursor_admin, cancel_request, cancel_tx, ddl, list_activity, list_shape_stats,
    reset_shape_stats, SchemaMigration,
};
use shamir_query_types::admin::types::{
    SchemaMigrationApplyRequest, SchemaMigrationFunctionDependencies, SchemaMigrationPlanRequest,
    SchemaMigrationPredecessor, SchemaMigrationStatusRequest, SchemaMigrationSubmission,
    SchemaMigrationTarget,
};
use shamir_query_types::admin::{
    ActivityKind, ActivityScope, GroupRef, ListActivityReq, ListShapeStatsReq, ReplDirection,
    ReplMode, RequestExecId, ResetShapeStatsReq, ResourceRef, Retention,
};
use shamir_query_types::batch::BatchOp;
use shamir_query_types::wire::CursorId;
use shamir_query_types::WriteOp;

use super::app::{App, Rows};
use crate::UNSIGNED;

pub(super) fn rows(app: &App) -> Rows {
    [
        users(app),
        rights(app),
        groups(app),
        replication(app),
        node(app),
        activity(app),
        migrations(app),
    ]
    .into_iter()
    .flatten()
    .collect()
}

fn users(app: &App) -> Rows {
    let alice = ddl::create_user("alice", "not-a-secret").hmac(UNSIGNED);
    let alice = alice.roles(["reader"]).database("app");
    let bob = ddl::create_user("bob", "not-a-secret").hmac(UNSIGNED);
    let drop = ddl::drop_user("alice").hmac(UNSIGNED).if_exists();
    let grant = ddl::grant_role("writer", "alice").hmac(UNSIGNED);
    let revoke = ddl::revoke_role("writer", "alice").hmac(UNSIGNED);
    vec![
        ("create_user", app.op(alice.build().unwrap())),
        ("create_user without roles", app.op(bob.build().unwrap())),
        ("drop_user", app.op(drop.build().unwrap())),
        ("grant_role", app.op(grant.build().unwrap())),
        ("revoke_role", app.op(revoke.build().unwrap())),
    ]
}

fn rights(app: &App) -> Rows {
    let chmod = |resource: ResourceRef, mode| {
        let chmod = ddl::chmod(resource, mode).hmac(UNSIGNED);
        app.op(chmod.build().unwrap())
    };
    let chgrp = |group| {
        let chgrp = ddl::chgrp(ddl::res::store("app", "main"), group).hmac(UNSIGNED);
        app.op(chgrp.build().unwrap())
    };
    let chown = ddl::chown(ddl::res::database("app"), u64::MAX).hmac(UNSIGNED);
    let daily = ddl::res::function_folder(["reports", "daily"]);
    let tree = ddl::access_tree();
    vec![
        (
            "chmod",
            chmod(ddl::res::table("app", "main", "users"), 0o640),
        ),
        (
            "chmod of a Database",
            chmod(ddl::res::database("app"), 0o755),
        ),
        (
            "chmod of a Store",
            chmod(ddl::res::store("app", "main"), 0o755),
        ),
        (
            "chmod of a Function",
            chmod(ddl::res::function("text/slug"), 0o755),
        ),
        ("chmod of a FunctionFolder", chmod(daily, 0o755)),
        (
            "chmod of a FunctionNamespace",
            chmod(ddl::res::function_namespace(), 0o755),
        ),
        ("chmod of a Compiler", chmod(ddl::res::compiler(), 0o755)),
        ("chown", app.op(chown.build().unwrap())),
        ("chgrp", chgrp(Some(4))),
        ("chgrp to no group", chgrp(None)),
        ("access_tree", app.op(tree.depth(2).db("app").build())),
        (
            "access_tree of the server",
            app.op(ddl::access_tree().build()),
        ),
    ]
}

fn groups(app: &App) -> Rows {
    let operators = || GroupRef::Name {
        name: "operators".to_owned(),
    };
    let fourth = || GroupRef::Id { id: 4 };
    let create = ddl::create_group("operators").hmac(UNSIGNED);
    let drop = ddl::drop_group(operators()).hmac(UNSIGNED).if_exists();
    let rename = ddl::rename_group(fourth(), "operators").hmac(UNSIGNED);
    let add = ddl::add_group_member(operators(), 17).hmac(UNSIGNED);
    let remove = ddl::remove_group_member(fourth(), (1 << 53) + 1).hmac(UNSIGNED);
    vec![
        ("create_group", app.op(create.build().unwrap())),
        ("drop_group", app.op(drop.build().unwrap())),
        ("rename_group", app.op(rename.build().unwrap())),
        ("add_group_member", app.op(add.build().unwrap())),
        ("remove_group_member", app.op(remove.build().unwrap())),
    ]
}

fn replication(app: &App) -> Rows {
    let main = || ddl::repl_scope("app").repo("main");
    let profile = ddl::replication_profile("edge")
        .stream(main().build(), ReplDirection::Pull, ReplMode::ReadOnly)
        .stream(
            main().table("users").build(),
            ReplDirection::Push,
            ReplMode::ReadWrite,
        )
        .stream(
            ddl::repl_scope("logs").build(),
            ReplDirection::Both,
            ReplMode::ReadWrite,
        );
    let drop_profile = ddl::drop_replication_profile("edge").hmac(UNSIGNED);
    let publication = ddl::publication("app_main").scope(main().build());
    let drop_publication = ddl::drop_publication("app_main").hmac(UNSIGNED);
    let upstream = "leader.example.com:8443";
    let subscription = ddl::paused_subscription("edge_1", upstream, "app_main", "edge");
    let drop_subscription = ddl::drop_subscription("edge_1").hmac(UNSIGNED);
    let drop_subscription = drop_subscription.confirm_quarantine();
    let alter = || ddl::alter_subscription("edge_1");
    vec![
        ("create_replication_profile", app.op(profile.build())),
        (
            "drop_replication_profile",
            app.op(drop_profile.build().unwrap()),
        ),
        ("create_publication", app.op(publication.build())),
        (
            "drop_publication",
            app.op(drop_publication.build().unwrap()),
        ),
        ("create_subscription", app.op(subscription)),
        (
            "drop_subscription",
            app.op(drop_subscription.build().unwrap()),
        ),
        (
            "alter_subscription",
            app.op(alter().set_profile("edge2").build().unwrap()),
        ),
        (
            "alter_subscription to pause",
            app.op(alter().pause().build().unwrap()),
        ),
        (
            "alter_subscription to resume",
            app.op(alter().resume().build().unwrap()),
        ),
        ("list_publications", app.op(ddl::list_publications())),
        ("list_subscriptions", app.op(ddl::list_subscriptions())),
        ("replication_status", app.op(ddl::replication_status())),
        (
            "list_journal_holds",
            app.op(ddl::list_journal_holds("main")),
        ),
        (
            "cancel_journal_hold",
            app.op(ddl::cancel_journal_hold("main", "hold-7")),
        ),
    ]
}

fn node(app: &App) -> Rows {
    let export = ddl::start_export("app").repo("main").table("users");
    let export = export.schema_only(true).include_artifacts(true);
    vec![
        ("start_backup", app.op(ddl::start_backup("nightly"))),
        ("backup_status", app.op(ddl::backup_status())),
        ("cancel_backup", app.op(ddl::cancel_backup())),
        ("start_export", app.op(export.build())),
        (
            "start_export of the database",
            app.op(ddl::start_export("app").build()),
        ),
        ("export_status", app.op(ddl::export_status())),
        ("cancel_export", app.op(ddl::cancel_export())),
    ]
}

fn activity(app: &App) -> Rows {
    let of = |kind| {
        app.op(list_activity(ListActivityReq {
            scope: ActivityScope::All,
            kind,
            limit: None,
            continuation: None,
        }))
    };
    let own = ListActivityReq {
        scope: ActivityScope::Own,
        kind: ActivityKind::All,
        limit: Some(20),
        continuation: Some("page-2".to_owned()),
    };
    let shapes = ListShapeStatsReq {
        repo: "main".to_owned(),
        limit: Some(10),
    };
    let reset = ResetShapeStatsReq {
        repo: "main".to_owned(),
    };
    vec![
        ("list_activity", app.op(list_activity(own))),
        ("list_activity of sessions", of(ActivityKind::Sessions)),
        ("list_activity of requests", of(ActivityKind::Requests)),
        (
            "list_activity of transactions",
            of(ActivityKind::Transactions),
        ),
        ("list_activity of cursors", of(ActivityKind::Cursors)),
        ("cancel_request", app.op(cancel_request(RequestExecId(77)))),
        ("cancel_tx", app.op(cancel_tx(u64::MAX))),
        (
            "cancel_cursor_admin",
            app.op(cancel_cursor_admin(CursorId(12))),
        ),
        ("list_shape_stats", app.op(list_shape_stats(shapes))),
        ("reset_shape_stats", app.op(reset_shape_stats(reset))),
    ]
}

/// Every step a plan of the corpus has. A builder that wants a tag gets one, and
/// a migration has no place for it.
fn steps() -> Vec<BatchOp> {
    let retention = Retention {
        max_age_secs: None,
        max_count: Some(10),
        min_count: None,
    };
    let create = ddl::create_table("users").if_not_exists();
    let drop = ddl::drop_table("old").hmac(UNSIGNED).if_exists();
    let drop_index = ddl::drop_index("by_city", "users").hmac(UNSIGNED);
    let slug = ddl::create_function("text/slug").source("shamir", "return 1");
    let trim = ddl::drop_function("text/trim").hmac(UNSIGNED);
    let check = ddl::check_function().source("shamir", "return 1");
    let validator = ddl::create_validator("check").source("shamir", "return true");
    let old_check = ddl::drop_validator("old_check").hmac(UNSIGNED);
    let bind = ddl::bind_validator("check", "users").db("app");
    vec![
        create.retention(retention).build(),
        drop.cascade().build().unwrap(),
        ddl::rename_table("people", "persons")
            .repo("second")
            .build(),
        drop_index.if_exists().build().unwrap(),
        ddl::rename_index("users", "by_age", "age").build(),
        ddl::set_table_schema("users").build(),
        slug.build().unwrap(),
        trim.if_exists().build().unwrap(),
        ddl::rename_function("text/a", "text/b"),
        check.build().unwrap(),
        ddl::alter_function("text/slug", "now"),
        validator.build().unwrap(),
        old_check.if_exists().build().unwrap(),
        ddl::rename_validator("a", "b"),
        bind.ops([WriteOp::Insert]).priority(10).build(),
        ddl::unbind_validator("check", "users").db("app").build(),
    ]
}

fn migrations(app: &App) -> Rows {
    let target = SchemaMigrationTarget {
        database_identity: "8DfbjXLth7APvt3qQPgtf".parse().unwrap(),
    };
    let dependencies = SchemaMigrationFunctionDependencies {
        function: "text/slug".to_owned(),
        depends_on: vec!["text/trim".to_owned()],
    };
    let first = SchemaMigration::new("m1", 1, "first").dependencies(vec![dependencies]);
    let first = steps()
        .into_iter()
        .fold(first, |migration, step| migration.op(step).unwrap());
    let first = SchemaMigrationSubmission::new(&first.build().unwrap(), [5; 32]);
    let second = SchemaMigration::new("m2", 2, "second").build().unwrap();
    let checksum = std::array::from_fn(|index| index as u8 + 1);
    let second = SchemaMigrationSubmission::new(&second, checksum);
    let status = SchemaMigrationStatusRequest {
        protocol_version: 1,
        target,
    };
    let plan = SchemaMigrationPlanRequest {
        protocol_version: 1,
        target,
        expected_predecessor: SchemaMigrationPredecessor {
            migration_id: None,
            ordinal: 0,
            checksum: [0; 32],
        },
        migrations: vec![first],
    };
    let apply = SchemaMigrationApplyRequest {
        protocol_version: 1,
        target,
        expected_predecessor: SchemaMigrationPredecessor {
            migration_id: Some("m1".to_owned()),
            ordinal: 1,
            checksum: [5; 32],
        },
        expected_fence_generation: 4,
        migration: second,
    };
    vec![
        (
            "application_schema_status",
            app.op(application_schema_status(status)),
        ),
        (
            "application_schema_plan",
            app.op(application_schema_plan(plan)),
        ),
        (
            "application_schema_apply",
            app.op(apply_application_schema_migration(apply)),
        ),
    ]
}
