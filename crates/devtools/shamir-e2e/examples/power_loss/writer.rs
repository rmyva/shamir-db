//! Child role that writes until the file system dies under it.

use std::path::PathBuf;
use std::process::ExitCode;

use crate::ledger::{Ledger, LedgerWriter, Plan};
use crate::store::Store;

pub const DATA: &str = "SHAMIR_POWER_LOSS_DATA";
pub const LEDGER: &str = "SHAMIR_POWER_LOSS_LEDGER";
pub const BUFFERED: &str = "SHAMIR_POWER_LOSS_BUFFERED";
pub const WARMUP: &str = "SHAMIR_POWER_LOSS_WARMUP";
/// Name of the repository to create after `go`; unset to keep writing.
pub const NEW_REPO: &str = "SHAMIR_POWER_LOSS_NEW_REPO";

pub const MAIN_REPO: &str = "main";
/// Operations after `go`; an armed fault must fire before they run out.
const LIMIT: u64 = 400;

pub fn main() -> ExitCode {
    let result = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|e| e.to_string())
        .and_then(|runtime| runtime.block_on(run()));
    match result {
        Ok(()) => println!("DONE"),
        Err(e) => eprintln!("power-loss writer stopped: {e}"),
    }
    // No shutdown and no destructors: the process just ends.
    std::process::exit(0)
}

struct Writer {
    store: Store,
    ledger: LedgerWriter,
    seed: u64,
    next: u64,
    buffered: bool,
}

impl Writer {
    async fn operation(&mut self, synced: bool) -> Result<(), String> {
        let id = self.next;
        self.next += 1;
        let mode = if synced { "synced" } else { "buffered" };
        self.ledger.line(&format!("op {id} {mode}"))?;
        let plan = Plan::new(self.seed, id);
        self.store.write(MAIN_REPO, &plan, synced).await?;
        if synced {
            self.ledger.line(&format!("ack {id}"))?;
        }
        Ok(())
    }
}

fn var(name: &str) -> Result<String, String> {
    std::env::var(name).map_err(|e| format!("{name}: {e}"))
}

async fn run() -> Result<(), String> {
    let data = PathBuf::from(var(DATA)?);
    let ledger_path = PathBuf::from(var(LEDGER)?);
    let seed = var(crate::orchestrator::SEED)?
        .parse()
        .map_err(|e| format!("seed: {e}"))?;
    let warmup: u64 = var(WARMUP)?.parse().map_err(|e| format!("warmup: {e}"))?;
    let known = Ledger::load(&ledger_path)?;
    let mut writer = Writer {
        store: Store::open(&data).await?,
        ledger: LedgerWriter::open(&ledger_path)?,
        seed,
        next: known.next_id(),
        buffered: std::env::var_os(BUFFERED).is_some(),
    };
    if !known.schema {
        writer.store.create_repo(MAIN_REPO).await?;
        writer.store.create_indexes(MAIN_REPO).await?;
        // A synced write on top of the DDL: from here the schema must survive.
        writer.operation(true).await?;
        writer.ledger.line("schema")?;
    }
    for _ in 0..warmup {
        writer.operation(!writer.buffered).await?;
    }
    println!("READY");
    let mut go = String::new();
    tokio::task::block_in_place(|| std::io::stdin().read_line(&mut go))
        .map_err(|e| format!("stdin: {e}"))?;
    if let Ok(repo) = std::env::var(NEW_REPO) {
        writer.ledger.line(&format!("repo {repo}"))?;
        writer.store.create_repo(&repo).await?;
        writer.store.write(&repo, &Plan::new(seed, 0), true).await?;
        writer.ledger.line(&format!("repoack {repo}"))?;
    } else {
        for _ in 0..LIMIT {
            writer.operation(!writer.buffered).await?;
        }
    }
    Ok(())
}
