//! Child role that reopens the data after a cut and checks it.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::process::ExitCode;

use crate::ledger::{Ledger, LedgerWriter, Plan, TABLES, TAGS};
use crate::store::{Row, Store};
use crate::writer::{DATA, LEDGER, MAIN_REPO};

/// New writes a reopened store has to accept.
const NEW_WRITES: u64 = 4;

pub fn main() -> ExitCode {
    let result = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|e| e.to_string())
        .and_then(|runtime| runtime.block_on(run()));
    let code = match result {
        Ok(()) => 0,
        Err(e) => {
            println!("POWER-LOSS VIOLATION: {e}");
            1
        }
    };
    std::process::exit(code)
}

type Tables = BTreeMap<&'static str, BTreeMap<String, Row>>;

async fn scan(store: &Store) -> Result<Tables, String> {
    let mut tables = Tables::new();
    for table in TABLES {
        let mut rows = BTreeMap::new();
        for row in store.read(MAIN_REPO, table, None).await?.0 {
            let key = row.key.clone();
            if rows.insert(key.clone(), row).is_some() {
                return Err(format!("{table}: row {key} twice"));
            }
        }
        tables.insert(table, rows);
    }
    Ok(tables)
}

/// Whether all rows of operation `id` are there (`true`) or none (`false`).
fn presence(seed: u64, id: u64, tables: &Tables) -> Result<bool, String> {
    let plan = Plan::new(seed, id);
    let mut found = 0;
    for table in plan.tables {
        if let Some(row) = tables[table].get(&plan.key) {
            if row.tag != plan.tag || row.pad != plan.pad {
                return Err(format!("{table}: row {} is damaged: {row:?}", plan.key));
            }
            found += 1;
        }
    }
    match found {
        0 => Ok(false),
        n if n == plan.tables.len() => Ok(true),
        _ => Err(format!("operation {id} is there in part")),
    }
}

async fn check_indexes(store: &Store, tables: &Tables) -> Result<(), String> {
    for table in TABLES {
        for tag in (0..TAGS).map(|t| format!("t{t}")) {
            let expected: BTreeSet<&Row> =
                tables[table].values().filter(|r| r.tag == tag).collect();
            let (rows, index) = store.read(MAIN_REPO, table, Some(("tag", &tag))).await?;
            let got: BTreeSet<&Row> = rows.iter().collect();
            if got != expected || rows.len() != expected.len() {
                return Err(format!(
                    "{table}: index says {} rows for {tag}, the scan {}",
                    rows.len(),
                    expected.len()
                ));
            }
            let wanted = format!("{table}_tag");
            if !expected.is_empty() && index.as_deref() != Some(wanted.as_str()) {
                return Err(format!("{table}: {wanted} not used, but {index:?}"));
            }
        }
    }
    for (key, row) in &tables[TABLES[0]] {
        let rows = store
            .read(MAIN_REPO, TABLES[0], Some(("key", key)))
            .await?
            .0;
        if rows != std::slice::from_ref(row) {
            return Err(format!(
                "orders_key disagrees with the scan for {key}: {rows:?}"
            ));
        }
    }
    Ok(())
}

async fn run() -> Result<(), String> {
    let var = |name: &str| std::env::var(name).map_err(|e| format!("{name}: {e}"));
    let ledger_path = PathBuf::from(var(LEDGER)?);
    let seed: u64 = var(crate::orchestrator::SEED)?
        .parse()
        .map_err(|e| format!("seed: {e}"))?;
    let ledger = Ledger::load(&ledger_path)?;
    let store = Store::open(&PathBuf::from(var(DATA)?)).await?;
    let tables = scan(&store).await?;

    let mut known = BTreeSet::new();
    let mut first_absent = None;
    let (mut survived, mut lost) = (Vec::new(), Vec::new());
    for (&id, &buffered) in &ledger.ops {
        let plan = Plan::new(seed, id);
        known.insert(plan.key.clone());
        if ledger.reused.contains(&id) {
            let row = tables[TABLES[0]].get(&plan.key);
            if !row.is_some_and(|r| r.tag == plan.tag && r.pad == plan.pad) {
                return Err(format!("key {} written again is lost: {row:?}", plan.key));
            }
            if tables[TABLES[1]].contains_key(&plan.key) {
                return Err(format!("operation {id} came back after it was lost"));
            }
            continue;
        }
        let present = presence(seed, id, &tables)?;
        if ledger.acked.contains(&id) {
            if !present {
                return Err(format!("acknowledged synced operation {id} is lost"));
            }
        } else if ledger.lost.contains(&id) {
            if present {
                return Err(format!("operation {id} came back after it was lost"));
            }
        } else if present {
            if let (true, Some(gap)) = (buffered, first_absent) {
                return Err(format!(
                    "not a prefix: operation {id} is there, {gap} before it is not"
                ));
            }
            survived.push(id);
        } else {
            first_absent.get_or_insert(id);
            lost.push(id);
        }
    }
    for (table, rows) in &tables {
        if let Some(key) = rows.keys().find(|key| !known.contains(*key)) {
            return Err(format!("{table}: row {key} was never written"));
        }
    }
    check_indexes(&store, &tables).await?;
    if let Some(row) = tables[TABLES[0]].values().next() {
        let duplicate = Plan {
            tables: &TABLES[..1],
            key: row.key.clone(),
            tag: row.tag.clone(),
            pad: row.pad.clone(),
        };
        if store.write(MAIN_REPO, &duplicate, false).await.is_ok() {
            return Err(format!("orders_key accepts {} twice", duplicate.key));
        }
    }

    // The unique key of a lost write is free.
    let again = lost
        .iter()
        .chain(&ledger.lost)
        .filter(|id| !ledger.reused.contains(*id))
        .map(|&id| (id, Plan::new(seed, id)))
        .find(|(_, plan)| plan.tables.contains(&TABLES[0]));
    if let Some((id, plan)) = again {
        let plan = Plan {
            tables: &TABLES[..1],
            ..plan
        };
        store
            .write(MAIN_REPO, &plan, true)
            .await
            .map_err(|e| format!("lost key {} is still taken: {e}", plan.key))?;
        LedgerWriter::open(&ledger_path)?.line(&format!("reused {id}"))?;
    }

    // New writes, synced: they also make what recovery restored durable.
    let mut writer = LedgerWriter::open(&ledger_path)?;
    let first = ledger.next_id();
    for id in first..first + NEW_WRITES {
        writer.line(&format!("op {id} synced"))?;
        store
            .write(MAIN_REPO, &Plan::new(seed, id), true)
            .await
            .map_err(|e| format!("write after reopen: {e}"))?;
        writer.line(&format!("ack {id}"))?;
    }
    let tables = scan(&store).await?;
    for id in first..first + NEW_WRITES {
        if !presence(seed, id, &tables)? {
            return Err(format!("write after reopen {id} is not readable"));
        }
    }
    check_indexes(&store, &tables).await?;

    // Repositories: acknowledged ones are whole; the others can be finished.
    for repo in &ledger.repos {
        let plan = Plan::new(seed, 0);
        if !ledger.repos_acked.contains(repo) {
            store
                .create_repo(repo)
                .await
                .map_err(|e| format!("finish creation of {repo}: {e}"))?;
            let present = !store.read(repo, plan.tables[0], None).await?.0.is_empty();
            if !present {
                store
                    .write(repo, &plan, true)
                    .await
                    .map_err(|e| format!("write into {repo}: {e}"))?;
            }
            writer.line(&format!("repoack {repo}"))?;
        }
        for table in plan.tables {
            let rows = store.read(repo, table, None).await?.0;
            if rows.len() != 1 || rows[0].pad != plan.pad {
                return Err(format!(
                    "{repo}.{table}: acknowledged row is lost: {rows:?}"
                ));
            }
        }
    }

    for id in survived {
        writer.line(&format!("ack {id}"))?;
    }
    for id in lost {
        writer.line(&format!("lost {id}"))?;
    }
    Ok(())
}
