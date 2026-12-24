//! Authorization-time repo dictionary snapshots (field-id-dictionary-
//! delivery §1, §5; lane 2 / task #2333).
//!
//! At every authorization the session layer must attach, per AUTHORIZED
//! repo of the principal, the snapshot entry
//! `{database, repo, Inc, watermark, complete, entries}` in the lane-1
//! `RepoDictionarySnapshot` form. This module is the snapshot reader: it
//! enumerates the databases and repos whose dictionary the actor may read
//! (the rule of the admin-interner dump path), reads each live repo's admitted
//! dictionary, applies the
//! response frame budget split (`complete=false`, entries omitted — never
//! truncate-and-claim completeness) and returns the lane-1 DTOs.
//!
//! Deliberately stateless: snapshots are computed fresh on every call, so
//! a repo granted to the principal mid-session is learned only at the
//! next authorization (or an explicit op-60 dump) — no server push.
//!
//! ACL semantics: an unauthorized repo is skipped SILENTLY — the reply
//! carries no dictionary for it and never reveals that it exists (owner
//! decision: only authorized repos are included). A repo read error is
//! logged and the repo omitted; the client bootstraps such a repo with
//! control op 60 exactly as a cold client does.

use std::sync::Arc;

use shamir_connect::common::types::limits::MAX_PRE_AUTH_FRAME;
use shamir_connect::common::wire::RepoDictionarySnapshot;
use shamir_db::access::Actor;
use shamir_db::engine::db_instance::db_instance::DbInstance;
use shamir_db::ShamirDb;
use shamir_transport_tcp::MAX_FRAME_SIZE_DEFAULT;

/// Grant frame bytes besides the dictionary snapshots: the key-login grant
/// echoes username, key id and audience of a hello capped at the pre-login
/// frame; every other member, the dictionaries array header included, is
/// fixed-size.
pub const GRANT_ENVELOPE_RESERVE_BYTES: usize = MAX_PRE_AUTH_FRAME + 1024;

/// Wire bytes the dictionary snapshots of one grant may take.
pub const DICTIONARY_FRAME_BUDGET: usize = MAX_FRAME_SIZE_DEFAULT - GRANT_ENVELOPE_RESERVE_BYTES;

/// Exact MessagePack width of the shortest positive uint encoding for
/// `value` (fixint, uint8, uint16, uint32 or uint64).
fn uint_wire_bytes(value: u64) -> usize {
    match value {
        0..=0x7f => 1,
        0x80..=0xff => 2,
        0x100..=0xffff => 3,
        0x1_0000..=0xffff_ffff => 5,
        _ => 9,
    }
}

/// Exact MessagePack header width of a str of `len` bytes (fixstr, str8,
/// str16 or str32).
fn str_header_bytes(len: usize) -> usize {
    match len {
        0..=31 => 1,
        32..=255 => 2,
        256..=65535 => 3,
        _ => 5,
    }
}

/// Exact MessagePack header width of an array of `len` elements (fixarray,
/// array16 or array32).
fn array_header_bytes(len: usize) -> usize {
    match len {
        0..=15 => 1,
        16..=65535 => 3,
        _ => 5,
    }
}

/// Exact wire bytes of one `[F, name]` entry: fixarray(2) pair header,
/// minimal uint id, str header and UTF-8 payload.
fn entry_wire_bytes(id: u64, name: &str) -> usize {
    1 + uint_wire_bytes(id) + str_header_bytes(name.len()) + name.len()
}

/// Exact MessagePack wire bytes of one snapshot outside its entry list:
/// fixmap(6) header (1) + six fixint member keys 0..=5 (6) + member 2
/// bin8 Inc header (2) + 16 payload bytes + member 4 bool (1), plus the
/// database/repo strings, watermark uint and entries array header.
fn snapshot_fixed_wire_bytes(
    database: &str,
    repo: &str,
    watermark: u64,
    entry_count: usize,
) -> usize {
    1 + 6
        + (2 + 16)
        + 1
        + str_header_bytes(database.len())
        + database.len()
        + str_header_bytes(repo.len())
        + repo.len()
        + uint_wire_bytes(watermark)
        + array_header_bytes(entry_count)
}

/// Exact wire bytes of a complete or incomplete snapshot (complete=true and
/// complete=false booleans are both one byte; incomplete carries no entries).
fn snapshot_wire_bytes(snapshot: &RepoDictionarySnapshot) -> usize {
    snapshot_fixed_wire_bytes(
        &snapshot.database,
        &snapshot.repo,
        snapshot.watermark,
        snapshot.entries.len(),
    ) + snapshot
        .entries
        .iter()
        .map(|(id, name)| entry_wire_bytes(*id, name))
        .sum::<usize>()
}

/// Published dictionary read returned by `repo_snapshot`. `entries` is
/// `None` when the repo's dictionary did not fit the remaining budget, so
/// the caller emits `complete=false` without ever cloning the full list.
struct SnapshotRead {
    incarnation: [u8; 16],
    watermark: u64,
    entries: Option<Vec<(u64, String)>>,
}

/// Snapshot reader over one live `ShamirDb`. Stateless.
pub struct DictionarySnapshotService {
    db: Arc<ShamirDb>,
}

impl DictionarySnapshotService {
    /// Build a reader over the server's database handle.
    pub fn new(db: Arc<ShamirDb>) -> Self {
        Self { db }
    }

    /// Build the authorization-time dictionary snapshot set for `actor`.
    ///
    /// For every (database, repo) pair whose dictionary the actor may read
    /// (`ShamirDb::authorize_dictionary_read`), one snapshot is
    /// produced; entries are id-ascending and the contiguous watermark `W`
    /// of the live incarnation `Inc` is reported. The snapshots together take
    /// at most `frame_budget_bytes` (exact MessagePack wire sizes): every
    /// repo's header is reserved first, and a repo whose full entry list does
    /// not fit in what is left is emitted with `complete=false, entries=[]` —
    /// `Inc` and `W` stay accurate and the client bootstraps via control op
    /// 60. A repo whose header does not fit is left out (op 60 as well). An
    /// empty dictionary is `complete=true, W=0, entries=[]`.
    pub async fn snapshots_for(
        &self,
        actor: &Actor,
        frame_budget_bytes: usize,
    ) -> Vec<RepoDictionarySnapshot> {
        // Bytes no header has claimed; an entry list spends only these.
        let mut unclaimed = frame_budget_bytes;
        let mut readable = Vec::new();
        // One memo and one read of the table catalogue for the whole login.
        let mut pass = self.db.dictionary_pass();
        for database in self.db.list_dbs() {
            let Some(db) = self.db.get_db(&database) else {
                continue;
            };
            for repo in db.list_repos() {
                // ACL: no existence leak — an unauthorized repo simply
                // produces no snapshot at all.
                if pass.authorize_read(actor, &database, &repo).await.is_err() {
                    continue;
                }
                // The widest watermark: the header fits whatever is read.
                let header = snapshot_fixed_wire_bytes(&database, &repo, u64::MAX, 0);
                let Some(rest) = unclaimed.checked_sub(header) else {
                    tracing::warn!(
                        database = %database,
                        repo = %repo,
                        "auth dictionary snapshot header exceeds the reply frame budget; \
                         omitting the repo (client will bootstrap via op 60)"
                    );
                    continue;
                };
                unclaimed = rest;
                readable.push((database.clone(), repo, header));
            }
        }

        let mut out = Vec::with_capacity(readable.len());
        for (database, repo, header) in readable {
            let budget = unclaimed + header;
            let read = match self.db.get_db(&database) {
                Some(db) => self.repo_snapshot(&db, &database, &repo, budget).await,
                None => None,
            };
            let Some(read) = read else {
                unclaimed = budget;
                continue;
            };
            let snapshot = match read.entries {
                Some(entries) => RepoDictionarySnapshot {
                    database,
                    repo,
                    incarnation: read.incarnation,
                    watermark: read.watermark,
                    complete: true,
                    entries,
                },
                None => {
                    // Never truncate-and-claim completeness: omit the
                    // entries, keep Inc and W accurate (delivery §1).
                    tracing::warn!(
                        database = %database,
                        repo = %repo,
                        "auth dictionary snapshot exceeded the reply frame budget; \
                         emitting complete=false (client will bootstrap via op 60)"
                    );
                    RepoDictionarySnapshot {
                        database,
                        repo,
                        incarnation: read.incarnation,
                        watermark: read.watermark,
                        complete: false,
                        entries: Vec::new(),
                    }
                }
            };
            // `repo_snapshot` fits the entries into `budget`, and a snapshot
            // without entries is no wider than its reserved header.
            unclaimed = budget.saturating_sub(snapshot_wire_bytes(&snapshot));
            out.push(snapshot);
        }
        out
    }

    /// Read one authorized repo's admitted dictionary at the current
    /// instant under `budget_bytes`: admission-bound incarnation fence plus
    /// the budget-checked reverse snapshot (the same Read path as the
    /// admin-interner dump). The wire-size estimate is exact by
    /// construction, matching compact MessagePack encoding. Returns `None`
    /// when the repo vanished mid-enumeration or a read failed — the
    /// caller omits the repo (client falls back to op 60).
    async fn repo_snapshot(
        &self,
        db: &DbInstance,
        database: &str,
        repo: &str,
        budget_bytes: usize,
    ) -> Option<SnapshotRead> {
        let repo_handle = db.get_repo(repo)?;
        let permit = repo_handle.write_domain().admit().await.ok()?;
        let fence = repo_handle
            .dictionary_incarnation_admitted(&permit)
            .await
            .ok()?;
        let mgr = repo_handle.repo_interner().await.ok()?;
        let interner = mgr.get().await.ok()?;
        let (snapshot, watermark) = interner
            .dictionary_snapshot_within(
                0,
                budget_bytes,
                entry_wire_bytes,
                |watermark, entry_count| {
                    snapshot_fixed_wire_bytes(database, repo, watermark, entry_count)
                },
            )
            .ok()?;
        let entries: Option<Vec<(u64, String)>> = snapshot.map(|snapshot| {
            snapshot
                .entries
                .into_iter()
                .map(|(key, name)| (key.id(), name.as_str().to_owned()))
                .collect()
        });
        let entry_count = entries.as_ref().map_or(0, |entries| entries.len());
        tracing::trace!(
            database = %database,
            repo = %repo,
            watermark,
            entries = entry_count,
            "auth dictionary snapshot read"
        );
        Some(SnapshotRead {
            incarnation: fence.incarnation,
            watermark,
            entries,
        })
    }
}
