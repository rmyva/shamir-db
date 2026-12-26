//! Cost of the index writes of one transaction on fjall, with a unique, a hash
//! and a full-text index: `tx_insert` adds the rows, `tx_update` changes every
//! indexed field of them.

use bench_scale_tool::Harness;
use shamir_engine::repo::{BoxRepoFactory, RepoInstance};
use shamir_engine::table::{TableConfig, TableManager};
use shamir_query_types::admin::CreateIndexOp;
use shamir_query_types::read::{FieldId, IdPath};
use shamir_tx::IsolationLevel;
use shamir_types::core::interner::InternerKey;
use shamir_types::types::common::new_map_wc;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;

const ROWS: usize = 100;

struct Fields {
    email: u64,
    city: u64,
    body: u64,
}

async fn field(table: &TableManager, name: &str) -> u64 {
    let interner = table.interner().get().await.unwrap();
    interner.touch_ind(name).unwrap().key().id()
}

fn record(fields: &Fields, round: usize, row: usize) -> InnerValue {
    let mut map = new_map_wc(3);
    let text = |value: String| InnerValue::Str(value);
    map.insert(
        InternerKey::new(fields.email),
        text(format!("u{round}-{row}@x")),
    );
    map.insert(
        InternerKey::new(fields.city),
        text(format!("city{round}-{}", row % 8)),
    );
    map.insert(
        InternerKey::new(fields.body),
        text(format!("word{round} word{} common", row % 16)),
    );
    InnerValue::Map(map)
}

async fn open(dir: &tempfile::TempDir) -> (RepoInstance, Fields) {
    let repo = RepoInstance::from_factory(
        "bench".into(),
        BoxRepoFactory::fjall_raw(dir.path().join("repo")),
        vec![TableConfig::new("t")],
    )
    .await
    .unwrap();
    let table = repo.get_table("t").await.unwrap();
    let fields = Fields {
        email: field(&table, "email").await,
        city: field(&table, "city").await,
        body: field(&table, "body").await,
    };
    table
        .create_unique_index("by_email", &["email"])
        .await
        .unwrap();
    table.create_index("by_city", &["city"]).await.unwrap();
    let path = IdPath::new(vec![FieldId::new(fields.body).unwrap()]).unwrap();
    let full_text = CreateIndexOp {
        create_index: "by_body".into(),
        table: "t".into(),
        fields: vec![path],
        unique: false,
        sorted: false,
        repo: "main".into(),
        index_type: Some("fts".into()),
        fts_tokenizer: Some("whitespace".into()),
        fts_language: None,
        functional_op: None,
        functional_args: None,
        vector_dim: None,
        vector_metric: None,
        vector_quantization: None,
        include: Vec::new(),
        if_not_exists: false,
    };
    table.create_index_v2(&full_text).await.unwrap();
    (repo, fields)
}

async fn insert_rows(repo: &RepoInstance, fields: &Fields) -> Vec<RecordId> {
    let table = repo.get_table("t").await.unwrap();
    let (mut tx, _guard) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    let mut rows = Vec::with_capacity(ROWS);
    for row in 0..ROWS {
        let value = record(fields, 0, row);
        rows.push(table.insert_tx(&value, Some(&mut tx)).await.unwrap());
    }
    repo.commit_tx(tx).await.unwrap();
    rows
}

async fn update_rows(repo: &RepoInstance, fields: &Fields, rows: &[RecordId]) {
    let table = repo.get_table("t").await.unwrap();
    let (mut tx, _guard) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    for (row, &id) in rows.iter().enumerate() {
        let value = record(fields, 1, row);
        assert!(table.update_tx(id, &value, Some(&mut tx)).await.unwrap());
    }
    repo.commit_tx(tx).await.unwrap();
}

fn main() {
    let mut h = Harness::new("index_write_cost", env!("CARGO_MANIFEST_DIR"));

    h.bench_batched_async(
        &format!("index_write_cost/tx_insert/{ROWS}"),
        || async {
            let dir = tempfile::tempdir().unwrap();
            let (repo, fields) = open(&dir).await;
            (repo, fields, dir)
        },
        |(repo, fields, dir)| async move {
            insert_rows(&repo, &fields).await;
            drop(repo);
            drop(dir);
        },
    );

    h.bench_batched_async(
        &format!("index_write_cost/tx_update/{ROWS}"),
        || async {
            let dir = tempfile::tempdir().unwrap();
            let (repo, fields) = open(&dir).await;
            let rows = insert_rows(&repo, &fields).await;
            (repo, fields, rows, dir)
        },
        |(repo, fields, rows, dir)| async move {
            update_rows(&repo, &fields, &rows).await;
            drop(repo);
            drop(dir);
        },
    );

    h.run();
}
