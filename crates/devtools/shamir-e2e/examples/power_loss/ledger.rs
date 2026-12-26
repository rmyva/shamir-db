//! What was attempted and acknowledged, kept outside the tested file system,
//! and the seeded content of every operation.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::Path;

pub static TABLES: [&str; 2] = ["orders", "events"];
pub const TAGS: u64 = 5;

/// The rows of one operation: one row, with the same content, per table.
/// Two tables make it a transaction.
pub struct Plan {
    pub tables: &'static [&'static str],
    pub key: String,
    pub tag: String,
    pub pad: String,
}

impl Plan {
    pub fn new(seed: u64, id: u64) -> Self {
        // splitmix64
        let mut r = seed.wrapping_add(id.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        r = (r ^ (r >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        r = (r ^ (r >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        r ^= r >> 31;
        let tables: &'static [&'static str] = match r % 3 {
            0 => &TABLES[..1],
            1 => &TABLES[1..],
            _ => &TABLES,
        };
        Self {
            tables,
            key: format!("k{id}"),
            tag: format!("t{}", (r >> 8) % TAGS),
            pad: format!("{id}-{}", "x".repeat(((r >> 16) % 300) as usize)),
        }
    }
}

#[derive(Default)]
pub struct Ledger {
    pub schema: bool,
    /// Operation id -> written with the default (buffered) durability.
    pub ops: BTreeMap<u64, bool>,
    pub acked: BTreeSet<u64>,
    /// Found absent after a cut; must stay absent.
    pub lost: BTreeSet<u64>,
    /// Lost operations whose unique key was written again.
    pub reused: BTreeSet<u64>,
    /// Repositories asked for, and those whose row was acknowledged.
    pub repos: BTreeSet<String>,
    pub repos_acked: BTreeSet<String>,
}

impl Ledger {
    pub fn load(path: &Path) -> Result<Self, String> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(format!("read ledger: {e}")),
        };
        let mut ledger = Self::default();
        for line in text.lines() {
            let mut words = line.split(' ');
            let kind = words.next().unwrap_or_default();
            let arg = words.next().unwrap_or_default();
            let id = || {
                arg.parse::<u64>()
                    .map_err(|e| format!("ledger {line:?}: {e}"))
            };
            match kind {
                "schema" => ledger.schema = true,
                "op" => {
                    ledger.ops.insert(id()?, words.next() == Some("buffered"));
                }
                "ack" => {
                    ledger.acked.insert(id()?);
                }
                "lost" => {
                    ledger.lost.insert(id()?);
                }
                "reused" => {
                    ledger.reused.insert(id()?);
                }
                "repo" => {
                    ledger.repos.insert(arg.to_string());
                }
                "repoack" => {
                    ledger.repos_acked.insert(arg.to_string());
                }
                _ => return Err(format!("unknown ledger line {line:?}")),
            }
        }
        Ok(ledger)
    }

    pub fn next_id(&self) -> u64 {
        self.ops.keys().next_back().map_or(1, |id| id + 1)
    }
}

/// Appends ledger lines. The system's page cache survives the simulated cut,
/// so a plain write is enough.
pub struct LedgerWriter(File);

impl LedgerWriter {
    pub fn open(path: &Path) -> Result<Self, String> {
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .map(Self)
            .map_err(|e| format!("open ledger: {e}"))
    }

    pub fn line(&mut self, line: &str) -> Result<(), String> {
        self.0
            .write_all(format!("{line}\n").as_bytes())
            .map_err(|e| format!("write ledger: {e}"))
    }
}
