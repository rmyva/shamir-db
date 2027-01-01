use std::fs::{self, File};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use shamir_db::access::{Actor, ResourceMeta};
use shamir_db::engine::db_instance::logical_export::MaintenanceGate;
use shamir_db::engine::repo::{BoxRepo, BoxRepoFactory, RepoConfig};
use shamir_db::{DbError, ShamirDb, SystemStoreConfig};
use shamir_query_builder::batch::Batch;
use shamir_query_builder::filter;
use shamir_query_builder::{doc, write};
use shamir_sync::format_stamp::EpochPolicy;
use shamir_sync::replication_seed::{verify_dump_file, DumpReader, LogicalValue, PortableItem};
use shamir_types::types::value::QueryValue;
use tokio::runtime::{Builder, Runtime};
use tokio_util::sync::CancellationToken;

use super::super::projection::LEFT_OUT;
use super::super::{
    export, write_live_export, ExportObserver, ExportProgress, LiveExport, LogicalExportArgs,
    SecuritySource,
};
use crate::logical_import::{
    import, preflight_between_passes_for_test, LogicalImportArgs, LogicalImportError,
};
use crate::tests::boot::format_stamp::support::{write_newer_stamp, DirSnapshot};

fn runtime() -> Runtime {
    Builder::new_current_thread().enable_all().build().unwrap()
}

/// System-setting payload for the dump fixture (plain string-keyed values;
/// the system store is not field-intered).
fn setting_value(mode: i64) -> QueryValue {
    let mut map = shamir_types::types::common::new_map();
    map.insert("owner".to_string(), QueryValue::Int(0));
    map.insert("mode".to_string(), QueryValue::Int(mode));
    QueryValue::Map(map)
}

/// Live dictionary resolver (`main.rows` fields) and scope fence for the
/// fixture repo, built the public write-admission way.
async fn main_scope(
    home: &ShamirDb,
) -> (
    std::rc::Rc<dyn shamir_query_builder::dict::FieldResolver>,
    shamir_query_types::read::ScopeTable,
) {
    use shamir_query_builder::dict::LocalFieldDictionary;
    use shamir_query_types::read::FieldId;
    let db = home.get_db("app").expect("db exists");
    let repo = db.get_repo("main").expect("repo exists");
    let permit = repo.write_domain().admit().await.expect("write admission");
    let fence = repo
        .dictionary_incarnation_admitted(&permit)
        .await
        .expect("dictionary fence");
    let mgr = repo.repo_interner().await.expect("repo interner");
    let interner = mgr.get().await.expect("interner");
    let mut dict = LocalFieldDictionary::new();
    for field in ["value", "list", "live"] {
        let key = interner
            .touch_ind(field)
            .unwrap_or_else(|e| panic!("interner touch {field:?}: {e}"))
            .into_key();
        let id = FieldId::new(key.id()).expect("nonzero field id");
        dict.touch(field, id).expect("dictionary touch failed");
    }
    let scope = shamir_query_types::read::ScopeTable {
        repo: "main".to_string(),
        incarnation: fence.incarnation.to_vec(),
    };
    (std::rc::Rc::new(dict), scope)
}

fn args(output: &Path) -> LogicalExportArgs {
    LogicalExportArgs {
        db: "app".into(),
        output: output.into(),
        repo: Some("main".into()),
        table: Some("rows".into()),
        schema_only: false,
        include_artifacts: false,
    }
}

pub(super) async fn fixture(root: &Path, strings: bool) -> bool {
    let home = ShamirDb::init(SystemStoreConfig::Fjall(root.join("shamir_db_meta.redb")))
        .await
        .unwrap();
    home.create_db("app").await.unwrap();
    home.system_store()
        .save_setting("root_meta", &setting_value(0o700))
        .await
        .unwrap();
    home.system_store()
        .save_setting("fn_namespace_meta", &setting_value(0o750))
        .await
        .unwrap();
    home.add_repo(
        "app",
        RepoConfig::new("main", BoxRepoFactory::fjall_raw(root.join("data"))),
    )
    .await
    .unwrap();
    home.add_table("app", "main", "rows", false).await.unwrap();
    let scope = main_scope(&home).await;
    let mut batch = Batch::new();
    batch.scopes([scope.1.clone()]);
    if strings {
        batch
            .try_insert(
                "put",
                write::Insert::with_repo("main", "rows").row(doc! {
                    "value" => "ambiguous",
                    "list" => vec![
                        shamir_query_types::filter::FilterValue::Int(1),
                        shamir_query_types::filter::FilterValue::String("two".into()),
                    ],
                }),
                scope.0.as_ref(),
            )
            .expect("insert builder");
    } else {
        batch
            .try_insert(
                "put",
                write::Insert::with_repo("main", "rows")
                    .row(doc! { "value" => 42_i64, "live" => true }),
                scope.0.as_ref(),
            )
            .expect("insert builder");
    }
    home.execute("app", &batch.build()).await.unwrap();
    let mut deleted = Batch::new();
    deleted.scopes([scope.1.clone()]);
    deleted
        .try_insert(
            "put_deleted",
            write::Insert::with_repo("main", "rows").row(doc! { "value" => 99_i64 }),
            scope.0.as_ref(),
        )
        .expect("insert builder");
    home.execute("app", &deleted.build()).await.unwrap();
    let mut deletion = Batch::new();
    deletion.scopes([scope.1.clone()]);
    deletion.op(
        "delete",
        write::Delete::with_repo("main", "rows")
            .where_(filter::eq(scope.0.as_ref(), "value", 99_i64).expect("filter"))
            .build()
            .unwrap(),
    );
    home.execute("app", &deletion.build()).await.unwrap();
    home.flush_all_waiting().await.unwrap();
    matches!(
        home.get_db("app")
            .unwrap()
            .get_repo("main")
            .unwrap()
            .seed_backing_repo(),
        BoxRepo::Fjall(_)
    )
}

fn no_stage(root: &Path) {
    assert!(!fs::read_dir(root).unwrap().any(|e| e
        .unwrap()
        .file_name()
        .to_string_lossy()
        .starts_with(".logical-export-")));
}

#[test]
fn fjall_raw_export_import_reopens_as_cached_fjall() {
    let dir = tempfile::tempdir().unwrap();
    assert!(
        runtime().block_on(fixture(dir.path(), false)),
        "raw Fjall fixture"
    );
    let source = runtime()
        .block_on(ShamirDb::init(SystemStoreConfig::Fjall(
            dir.path().join("shamir_db_meta.redb"),
        )))
        .unwrap();
    assert!(matches!(
        source
            .get_db("app")
            .unwrap()
            .get_repo("main")
            .unwrap()
            .seed_backing_repo(),
        BoxRepo::Fjall(_)
    ));
    drop(source);
    let artifact = dir.path().join("raw.dump");
    runtime()
        .block_on(export(
            dir.path(),
            &args(&artifact),
            CancellationToken::new(),
        ))
        .unwrap();
    let target = dir.path().join("imported");
    runtime()
        .block_on(import(
            LogicalImportArgs {
                input: artifact,
                target: target.clone(),
                schema_only: false,
                as_db: None,
            },
            CancellationToken::new(),
        ))
        .unwrap();
    runtime().block_on(async {
        let reopened = ShamirDb::init(SystemStoreConfig::Fjall(target.join("shamir_db_meta.redb")))
            .await
            .unwrap();
        let row = reopened
            .system_store()
            .load_repository_record("app", "main")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            row.get("engine").and_then(QueryValue::as_str),
            Some("fjall")
        );
        let repo = reopened.get_db("app").unwrap().get_repo("main").unwrap();
        assert!(matches!(repo.seed_backing_repo(), BoxRepo::ReadCached(_)));
        drop(reopened);
    });
}

#[test]
fn offline_writes_real_verified_container_and_never_replaces() {
    let dir = tempfile::tempdir().unwrap();
    runtime().block_on(fixture(dir.path(), false));
    let output = dir.path().join("dump.mpack");
    let options = args(&output);
    let report = runtime()
        .block_on(export(dir.path(), &options, CancellationToken::new()))
        .unwrap();
    assert_eq!(report.sections, 12);
    assert_eq!(report.header.scope.repository.as_deref(), Some("main"));
    assert_eq!(verify_dump_file(&output).unwrap(), report);
    let mut reader = DumpReader::new(File::open(&output).unwrap()).unwrap();
    let mut records = Vec::new();
    let mut setting_acls = Vec::new();
    while let Some(item) = reader.next_item().unwrap() {
        match item {
            PortableItem::Record(row) => records.push(row),
            PortableItem::Acl(acl) if acl.resource.object.is_some() => {
                setting_acls.push(acl.resource.object.unwrap())
            }
            _ => {}
        }
    }
    assert_eq!(setting_acls, ["fn_namespace_meta", "root_meta"]);
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].repository, "main");
    assert_eq!(records[0].table, "rows");
    assert!(!records[0].raw_key.is_empty());
    drop(reader);
    let before = fs::read(&output).unwrap();
    assert!(runtime()
        .block_on(export(dir.path(), &options, CancellationToken::new()))
        .is_err());
    assert_eq!(fs::read(&output).unwrap(), before);
    no_stage(dir.path());
    let mut corrupt = before;
    let index = corrupt.len() / 2;
    corrupt[index] ^= 1;
    let bad = dir.path().join("corrupt");
    fs::write(&bad, corrupt).unwrap();
    assert!(verify_dump_file(bad).is_err());
}

#[test]
fn legacy_portability_refused_database_name_loads_dumps_and_can_be_dropped() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shamir_db_meta.redb");
    runtime().block_on(async {
        let home = ShamirDb::init(SystemStoreConfig::Fjall(path.clone()))
            .await
            .unwrap();
        let mut fields = shamir_types::types::common::new_map();
        fields.insert("name".into(), QueryValue::Str("CON.txt".into()));
        fields.insert(
            "identity".into(),
            QueryValue::Str(
                shamir_db::shamir_db::system_store::DatabaseIdentity::new().to_string(),
            ),
        );
        fields.insert("created_at".into(), QueryValue::Int(0));
        home.system_store()
            .save_database(
                "CON.txt",
                &QueryValue::Map(fields),
                &ResourceMeta::owned_enforced(Actor::System),
            )
            .await
            .unwrap();
        home.flush_all_waiting().await.unwrap();
        drop(home);
    });

    runtime().block_on(async {
        let reopened = ShamirDb::init(SystemStoreConfig::Fjall(path.clone()))
            .await
            .unwrap();
        assert!(reopened.get_db("CON.txt").is_some());
        assert!(reopened.list_dbs().iter().any(|name| name == "CON.txt"));
        assert!(reopened
            .system_store()
            .load_database("CON.txt")
            .await
            .unwrap()
            .is_some());
        reopened
            .add_repo(
                "CON.txt",
                RepoConfig::new(
                    "main",
                    BoxRepoFactory::fjall_raw(dir.path().join("legacy-data")),
                ),
            )
            .await
            .unwrap();
        reopened
            .add_table("CON.txt", "main", "rows", false)
            .await
            .unwrap();
        reopened.flush_all_waiting().await.unwrap();
    });

    let output = dir.path().join("legacy-dump.mpack");
    let mut options = args(&output);
    options.db = "CON.txt".into();
    let report = runtime()
        .block_on(export(dir.path(), &options, CancellationToken::new()))
        .unwrap();
    assert_eq!(report.header.scope.repository.as_deref(), Some("main"));
    assert_eq!(verify_dump_file(&output).unwrap(), report);

    runtime().block_on(async {
        let reopened = ShamirDb::init(SystemStoreConfig::Fjall(path))
            .await
            .unwrap();
        assert!(reopened.remove_db("CON.txt").await.unwrap());
        assert!(reopened.get_db("CON.txt").is_none());
    });
}

#[test]
fn locked_directory_is_refused_before_catalogue_open() {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("dump");
    let lock = crate::maintenance_lock::acquire(dir.path()).unwrap();
    let error = runtime()
        .block_on(export(dir.path(), &args(&output), CancellationToken::new()))
        .unwrap_err();
    assert!(!error
        .to_string()
        .contains("source catalogue does not exist"));
    assert!(!output.exists());
    no_stage(dir.path());
    drop(lock);
    let _released = crate::maintenance_lock::acquire(dir.path()).unwrap();
}

#[test]
fn import_preflight_rejects_valid_different_artifact_swapped_between_passes() {
    let original_dir = tempfile::tempdir().unwrap();
    let replacement_dir = tempfile::tempdir().unwrap();
    runtime().block_on(fixture(original_dir.path(), false));
    runtime().block_on(fixture(replacement_dir.path(), false));
    let original = original_dir.path().join("source.dump");
    let replacement = replacement_dir.path().join("different.dump");
    runtime()
        .block_on(export(
            original_dir.path(),
            &args(&original),
            CancellationToken::new(),
        ))
        .unwrap();
    let mut replacement_args = args(&replacement);
    replacement_args.schema_only = true;
    runtime()
        .block_on(export(
            replacement_dir.path(),
            &replacement_args,
            CancellationToken::new(),
        ))
        .unwrap();
    assert_ne!(
        fs::read(&original).unwrap(),
        fs::read(&replacement).unwrap()
    );
    let input = original_dir.path().join("input.dump");
    fs::copy(&original, &input).unwrap();
    let source = replacement.clone();
    let destination = input.clone();
    // The other direction: the header of the first pass says schema-only, the
    // second pass reads records.
    let reverse = original_dir.path().join("reverse.dump");
    fs::copy(&replacement, &reverse).unwrap();
    let (full, reverse_target) = (original.clone(), reverse.clone());
    let error = preflight_between_passes_for_test(
        &reverse,
        &LogicalImportArgs {
            input: reverse.clone(),
            target: original_dir.path().join("not-published"),
            schema_only: true,
            as_db: None,
        },
        &CancellationToken::new(),
        move || {
            fs::copy(full, reverse_target).unwrap();
        },
    )
    .expect_err("swap from schema-only to full must be refused");
    assert!(matches!(error, LogicalImportError::InputChanged), "{error}");
    let error = preflight_between_passes_for_test(
        &input,
        &LogicalImportArgs {
            input: input.clone(),
            target: original_dir.path().join("not-published"),
            schema_only: false,
            as_db: None,
        },
        &CancellationToken::new(),
        move || {
            fs::copy(source, destination).unwrap();
        },
    )
    .expect_err("swap between verifier and inventory must be refused");
    assert!(matches!(error, LogicalImportError::InputChanged), "{error}");
}

#[test]
fn import_retry_compares_the_publication_epoch_with_the_target_stamp() {
    let dir = tempfile::tempdir().unwrap();
    runtime().block_on(fixture(dir.path(), false));
    let artifact = dir.path().join("dump.mpack");
    runtime()
        .block_on(export(
            dir.path(),
            &args(&artifact),
            CancellationToken::new(),
        ))
        .unwrap();
    let target = dir.path().join("imported");
    let import_args = LogicalImportArgs {
        input: artifact,
        target: target.clone(),
        schema_only: false,
        as_db: None,
    };
    runtime()
        .block_on(import(import_args.clone(), CancellationToken::new()))
        .unwrap();
    let path = target.join(".logical-import-receipt.json");
    let mut receipt: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let current = receipt["format_epoch"].as_u64().unwrap();

    receipt["format_epoch"] = (current + 1).into();
    fs::write(&path, serde_json::to_vec(&receipt).unwrap()).unwrap();
    let error = runtime()
        .block_on(import(import_args.clone(), CancellationToken::new()))
        .expect_err("a publication later than the stamp is refused");
    assert!(
        matches!(&error, LogicalImportError::Receipt(m) if m.contains("publication at format epoch")),
        "{error}"
    );

    receipt["format_epoch"] = current.saturating_sub(1).into();
    fs::write(&path, serde_json::to_vec(&receipt).unwrap()).unwrap();
    let report = runtime()
        .block_on(import(import_args, CancellationToken::new()))
        .expect("an earlier publication epoch is right after an upgrade");
    assert!(!report.published);
}

#[test]
fn import_retry_refuses_matching_receipt_with_newer_stamp() {
    let dir = tempfile::tempdir().unwrap();
    runtime().block_on(fixture(dir.path(), false));
    let artifact = dir.path().join("dump.mpack");
    runtime()
        .block_on(export(
            dir.path(),
            &args(&artifact),
            CancellationToken::new(),
        ))
        .unwrap();
    let target = dir.path().join("imported");
    let import_args = LogicalImportArgs {
        input: artifact,
        target: target.clone(),
        schema_only: false,
        as_db: None,
    };
    runtime()
        .block_on(import(import_args.clone(), CancellationToken::new()))
        .expect("initial import creates matching receipt");
    let lock = crate::maintenance_lock::acquire(&target).expect("hold target lock");
    let before = DirSnapshot::take(&target);
    let error = runtime()
        .block_on(import(import_args.clone(), CancellationToken::new()))
        .expect_err("retry refuses a contended target");
    assert!(matches!(error, LogicalImportError::Lock(_)), "{error}");
    before.assert_unchanged(&target);
    drop(lock);

    write_newer_stamp(&target);

    let before = DirSnapshot::take(&target);
    let error = runtime()
        .block_on(import(import_args, CancellationToken::new()))
        .expect_err("retry refuses a matching receipt with a newer format stamp");

    let newer = EpochPolicy::compiled().current.saturating_add(1);
    assert!(
        matches!(
            &error,
            LogicalImportError::Receipt(message) if message.contains(&format!("format epoch {newer}"))
        ),
        "{error}"
    );
    before.assert_unchanged(&target);
}

#[test]
fn stored_strings_and_lists_export_with_stored_tags_then_schema_only_succeeds() {
    let dir = tempfile::tempdir().unwrap();
    runtime().block_on(fixture(dir.path(), true));
    let output = dir.path().join("dump.mpack");
    let options = args(&output);
    let report = runtime()
        .block_on(export(dir.path(), &options, CancellationToken::new()))
        .unwrap();
    assert_eq!(verify_dump_file(&output).unwrap(), report);
    let mut reader = DumpReader::new(File::open(&output).unwrap()).unwrap();
    let mut records = Vec::new();
    while let Some(item) = reader.next_item().unwrap() {
        if let PortableItem::Record(row) = item {
            records.push(row.value);
        }
    }
    assert_eq!(records.len(), 1);
    assert_eq!(
        records[0],
        LogicalValue::Map(vec![
            ("value".into(), LogicalValue::Str("ambiguous".into())),
            (
                "list".into(),
                LogicalValue::List(vec![LogicalValue::Int(1), LogicalValue::Str("two".into()),])
            ),
        ])
    );
    drop(reader);
    // The exporter refuses to replace an existing output by design, so the
    // schema-only pass writes to its own fresh path.
    let schema_output = dir.path().join("schema.mpack");
    let mut options = args(&schema_output);
    options.schema_only = true;
    let report = runtime()
        .block_on(export(dir.path(), &options, CancellationToken::new()))
        .unwrap();
    assert!(report.header.scope.schema_only);
    no_stage(dir.path());
}

#[test]
fn cancelled_attempt_and_unsupported_flags_never_publish() {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("dump");
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert!(runtime()
        .block_on(export(dir.path(), &args(&output), cancel))
        .unwrap_err()
        .to_string()
        .contains("cancelled"));
    let mut options = args(&output);
    options.include_artifacts = true;
    assert!(runtime()
        .block_on(export(dir.path(), &options, CancellationToken::new()))
        .unwrap_err()
        .to_string()
        .contains("include-artifacts"));
    assert!(!output.exists());
    no_stage(dir.path());
}

#[derive(Default)]
struct Notices(Mutex<Vec<&'static str>>);

impl ExportObserver for Notices {
    fn on_export_progress(&self, event: ExportProgress) {
        if let ExportProgress::LeftOut(what) = event {
            self.0.lock().unwrap().push(what);
        }
    }
}

#[tokio::test]
async fn export_reports_what_it_leaves_out() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().to_path_buf();
    let home = ShamirDb::init(SystemStoreConfig::Fjall(
        data_dir.join("shamir_db_meta.redb"),
    ))
    .await
    .unwrap();
    home.create_db("app").await.unwrap();
    let db = home.get_db("app").unwrap();
    let options = LogicalExportArgs {
        db: "app".into(),
        output: data_dir.join("dump.mpack"),
        repo: None,
        table: None,
        schema_only: false,
        include_artifacts: false,
    };
    let notices = Arc::new(Notices::default());
    let observer = Arc::clone(&notices);
    let owned = home.clone();
    MaintenanceGate::default()
        .with_freeze(move |guard| {
            Box::pin(async move {
                let reader = owned
                    .system_store()
                    .capture_logical_export(&db, guard)
                    .await?;
                let cancel = CancellationToken::new();
                write_live_export(LiveExport {
                    reader: &reader,
                    security: SecuritySource::OfflineDataDir(&data_dir),
                    args: &options,
                    epoch: None,
                    live: false,
                    cancel: &cancel,
                    deadline: Instant::now() + Duration::from_secs(60),
                    observer: &*observer,
                    on_publish: None,
                    offline_home: None,
                })
                .await
                .map_err(|e| DbError::Validation(format!("{e:#}")))
            })
        })
        .await
        .unwrap();
    assert_eq!(*notices.0.lock().unwrap(), [LEFT_OUT]);
}

/// An access entry the dump has no place for stops the export instead of
/// disappearing from it.
#[test]
fn an_access_setting_without_a_dump_form_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    runtime().block_on(async {
        let home = ShamirDb::init(SystemStoreConfig::Fjall(
            dir.path().join("shamir_db_meta.redb"),
        ))
        .await
        .unwrap();
        home.create_db("app").await.unwrap();
        home.system_store()
            .save_setting("activity_view_meta", &setting_value(0o700))
            .await
            .unwrap();
        home.flush_all_waiting().await.unwrap();
    });
    let output = dir.path().join("dump.mpack");
    let options = LogicalExportArgs {
        repo: None,
        table: None,
        ..args(&output)
    };
    let error = runtime()
        .block_on(export(dir.path(), &options, CancellationToken::new()))
        .unwrap_err();
    assert!(
        format!("{error:#}").contains("activity_view_meta"),
        "{error:#}"
    );
    assert!(!output.exists());
    no_stage(dir.path());
}
