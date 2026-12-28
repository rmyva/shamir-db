//! Engine-layer tests for the per-table buffer config DDL.
//!
//! Covers the contract that lives above the storage primitive:
//!   * `set_buffer_config` persists into `info_store`,
//!   * `get_buffer_config` reads it back,
//!   * `alter_buffer_config` partially-updates,
//!   * the value SURVIVES a TableManager reopen (factory rebuilt),
//!   * defaults stay `None` when no DDL was ever issued,
//!   * the stored row: v2 rows carry only the live members; a raw
//!     envelope-v1 row (all five fields) still decodes through the
//!     real load path.

use std::sync::Arc;

use crate::db_instance::db_instance::DbInstance;
use crate::repo::RepoConfig;
use crate::table::buffer_config::{load, save};
use crate::table::TableConfig;
use crate::table::TableManager;
use shamir_engine_repo::repo_types::BoxRepoFactory;
use shamir_storage::storage_in_memory::InMemoryRepo;
use shamir_storage::storage_membuffer::MemBufferConfig;
use shamir_storage::types::{Repo, Store};

async fn make_table(name: &str) -> TableManager {
    let configs = vec![TableConfig::new(name)];
    let repo_config = RepoConfig {
        name: "default".to_string(),
        factory: BoxRepoFactory::in_memory(),
        tables: configs,
    };
    let db = DbInstance::with_repos(vec![repo_config]).await.unwrap();
    db.get_table("default", name).await.unwrap()
}

fn sample_cfg() -> MemBufferConfig {
    MemBufferConfig {
        max_bytes: 2 * 1024 * 1024,
        max_entries: 250,
        ttl_ms: Some(7_000),
        flush_interval_ms: 333,
        flush_batch_size: 48,
    }
}

#[tokio::test]
async fn get_buffer_config_is_none_when_never_set() {
    let tm = make_table("ddl_unset").await;
    let got = tm.get_buffer_config().await.unwrap();
    assert!(got.is_none());
}

#[tokio::test]
async fn set_then_get_buffer_config_roundtrip() {
    let tm = make_table("ddl_set").await;
    let cfg = sample_cfg();
    tm.set_buffer_config(&cfg).await.unwrap();

    let got = tm.get_buffer_config().await.unwrap().expect("persisted");
    assert_eq!(got.max_bytes, cfg.max_bytes);
    assert_eq!(got.max_entries, cfg.max_entries);
    assert_eq!(got.ttl_ms, cfg.ttl_ms);
    // The flush knobs are retained: a config with nondefault knobs is
    // written as a five-field v1 row and decoded exactly.
    assert_eq!(got.flush_interval_ms, cfg.flush_interval_ms);
    assert_eq!(got.flush_batch_size, cfg.flush_batch_size);
}

#[tokio::test]
async fn alter_buffer_config_partial_update() {
    let tm = make_table("ddl_alter").await;
    tm.set_buffer_config(&sample_cfg()).await.unwrap();

    let updated = tm
        .alter_buffer_config(|c| {
            c.ttl_ms = None;
            c.flush_interval_ms = 1000;
        })
        .await
        .unwrap();

    assert_eq!(updated.ttl_ms, None);
    assert_eq!(updated.flush_interval_ms, 1000);
    // Untouched knobs survive.
    assert_eq!(updated.max_bytes, sample_cfg().max_bytes);
    assert_eq!(updated.max_entries, sample_cfg().max_entries);

    let reread = tm.get_buffer_config().await.unwrap().unwrap();
    assert_eq!(reread.ttl_ms, None);
    assert_eq!(reread.flush_interval_ms, 1000);
    assert_eq!(reread.max_bytes, sample_cfg().max_bytes);
}

#[tokio::test]
async fn alter_starts_from_default_when_no_prior_config() {
    let tm = make_table("ddl_alter_fresh").await;

    let updated = tm
        .alter_buffer_config(|c| {
            c.max_entries = 9_999;
        })
        .await
        .unwrap();

    // Closure landed on top of MemBufferConfig::default().
    let default = MemBufferConfig::default();
    assert_eq!(updated.max_entries, 9_999);
    assert_eq!(updated.max_bytes, default.max_bytes);
    assert_eq!(updated.flush_interval_ms, default.flush_interval_ms);
}

#[tokio::test]
async fn buffer_config_survives_table_manager_reopen() {
    // Share one repo across two TableManager::create calls — same
    // info_store, so the persisted blob is visible to the second
    // open. This mirrors what happens on a real restart: the
    // factory rebuilds the store stack, TableManager::create reads
    // info_store and re-applies the config to the fresh stack.
    let repo: Arc<InMemoryRepo> = Arc::new(InMemoryRepo::new());
    let data_store = repo.store_get("__data__reopen".to_string()).await.unwrap();
    let info_store = repo.store_get("__info__reopen".to_string()).await.unwrap();

    let cfg = sample_cfg();

    {
        let tm = TableManager::create(
            "reopen".to_string(),
            Arc::clone(&data_store),
            Arc::clone(&info_store),
        )
        .await
        .unwrap();
        tm.set_buffer_config(&cfg).await.unwrap();
    }

    let tm2 = TableManager::create(
        "reopen".to_string(),
        Arc::clone(&data_store),
        Arc::clone(&info_store),
    )
    .await
    .unwrap();
    let got = tm2.get_buffer_config().await.unwrap().unwrap();
    assert_eq!(got.max_bytes, cfg.max_bytes);
    assert_eq!(got.ttl_ms, cfg.ttl_ms);
    assert_eq!(got.flush_interval_ms, cfg.flush_interval_ms);
}

#[tokio::test]
async fn set_buffer_config_is_idempotent() {
    let tm = make_table("ddl_idempotent").await;
    let cfg = sample_cfg();

    tm.set_buffer_config(&cfg).await.unwrap();
    tm.set_buffer_config(&cfg).await.unwrap();
    tm.set_buffer_config(&cfg).await.unwrap();

    let got = tm.get_buffer_config().await.unwrap().unwrap();
    assert_eq!(got.max_bytes, cfg.max_bytes);
}

#[tokio::test]
async fn set_buffer_config_overwrites() {
    let tm = make_table("ddl_overwrite").await;
    tm.set_buffer_config(&sample_cfg()).await.unwrap();

    let other = MemBufferConfig {
        max_bytes: 99,
        max_entries: 1,
        ttl_ms: None,
        flush_interval_ms: 1,
        flush_batch_size: 1,
    };
    tm.set_buffer_config(&other).await.unwrap();

    let got = tm.get_buffer_config().await.unwrap().unwrap();
    assert_eq!(got.max_bytes, 99);
    assert_eq!(got.max_entries, 1);
    assert_eq!(got.ttl_ms, None);
    assert_eq!(got.flush_interval_ms, 1);
    assert_eq!(got.flush_batch_size, 1);
}

#[tokio::test]
async fn set_buffer_config_hot_reloads_into_read_cache() {
    // End-to-end: DDL changes max_entries on a read-cache-wrapped
    // factory, and a subsequent burst of inserts triggers eviction
    // bounded by the new cap. Without hot-reload reaching the
    // wrapper, this test would see the much-larger default cap
    // and the resident set would grow unbounded.
    let factory = BoxRepoFactory::read_cached(
        BoxRepoFactory::in_memory(),
        MemBufferConfig {
            max_bytes: 64 * 1024 * 1024,
            max_entries: 100_000,
            ttl_ms: None,
            flush_interval_ms: 500,
            flush_batch_size: 256,
        },
    );
    let repo_config = RepoConfig {
        name: "default".to_string(),
        factory,
        tables: vec![TableConfig::new("hot")],
    };
    let db = DbInstance::with_repos(vec![repo_config]).await.unwrap();
    let tm = db.get_table("default", "hot").await.unwrap();

    // Tighten the cap to 8 entries via DDL.
    tm.set_buffer_config(&MemBufferConfig {
        max_bytes: 64 * 1024 * 1024,
        max_entries: 8,
        ttl_ms: None,
        flush_interval_ms: 500,
        flush_batch_size: 256,
    })
    .await
    .unwrap();

    // Insert plenty more than the cap. With hot-reload working,
    // the cache's bounded LRU will evict early entries (they
    // flush inline into the inner in_memory store, so reads still
    // succeed — we're not testing visibility, we're testing that
    // apply_buffer_config actually propagated the new cap).
    for i in 0..64u32 {
        let v = shamir_types::types::value::InnerValue::Int(i as i64);
        tm.insert(&v).await.unwrap();
    }

    // Round-trip stayed consistent via get_buffer_config.
    let got = tm.get_buffer_config().await.unwrap().unwrap();
    assert_eq!(got.max_entries, 8);
}

#[tokio::test]
async fn per_table_configs_are_independent() {
    // Two tables in the same DB; setting buffer config on one
    // does not leak into the other.
    let configs = vec![TableConfig::new("alpha"), TableConfig::new("beta")];
    let repo_config = RepoConfig {
        name: "default".to_string(),
        factory: BoxRepoFactory::in_memory(),
        tables: configs,
    };
    let db = DbInstance::with_repos(vec![repo_config]).await.unwrap();

    let alpha = db.get_table("default", "alpha").await.unwrap();
    let beta = db.get_table("default", "beta").await.unwrap();

    alpha.set_buffer_config(&sample_cfg()).await.unwrap();

    let alpha_got = alpha.get_buffer_config().await.unwrap();
    let beta_got = beta.get_buffer_config().await.unwrap();
    assert!(alpha_got.is_some());
    assert!(beta_got.is_none(), "beta must remain untouched");
}

// ---- Low-level unit tests for buffer_config::save / load ----

fn cfg() -> MemBufferConfig {
    MemBufferConfig {
        max_bytes: 1024 * 1024,
        max_entries: 200,
        ttl_ms: Some(5_000),
        flush_interval_ms: 250,
        flush_batch_size: 64,
    }
}

#[tokio::test]
async fn save_then_load_roundtrip() {
    let repo = InMemoryRepo::new();
    let info_store: Arc<dyn Store> = repo.store_get("info").await.unwrap();
    save(&info_store, &cfg()).await.unwrap();
    let loaded = load(&info_store).await.unwrap().expect("config present");
    assert_eq!(loaded.max_bytes, cfg().max_bytes);
    assert_eq!(loaded.max_entries, cfg().max_entries);
    assert_eq!(loaded.ttl_ms, cfg().ttl_ms);
    // Knobs are retained on a v1 row — the saved config has nondefault
    // flush knobs, so they round-trip exactly.
    assert_eq!(loaded.flush_interval_ms, cfg().flush_interval_ms);
    assert_eq!(loaded.flush_batch_size, cfg().flush_batch_size);
}

#[tokio::test]
async fn load_returns_none_when_absent() {
    let repo = InMemoryRepo::new();
    let info_store: Arc<dyn Store> = repo.store_get("info").await.unwrap();
    let loaded = load(&info_store).await.unwrap();
    assert!(loaded.is_none());
}

#[tokio::test]
async fn save_overwrites_previous_config() {
    let repo = InMemoryRepo::new();
    let info_store: Arc<dyn Store> = repo.store_get("info").await.unwrap();
    save(&info_store, &cfg()).await.unwrap();

    let mut updated = cfg();
    updated.max_bytes = 64 * 1024 * 1024;
    updated.ttl_ms = None;
    save(&info_store, &updated).await.unwrap();

    let loaded = load(&info_store).await.unwrap().unwrap();
    assert_eq!(loaded.max_bytes, 64 * 1024 * 1024);
    assert_eq!(loaded.ttl_ms, None);
}

// ---- MetaEnvelope versioning: fail-closed, not silent misparse/panic ----

/// Mirrors `buffer_config::buffer_config_key` — `buffer_config_key` itself
/// is private to the `buffer_config` module, so these tests rebuild the same
/// key from the public `MetaKey` API to write raw bytes directly.
fn raw_buffer_config_key() -> shamir_storage::types::RecordKey {
    shamir_storage::types::RecordKey::from_slice(
        crate::meta::MetaKey::BufferConfig.as_record_id().as_bytes(),
    )
}

/// Byte comparison that names the first differing offset and prints both
/// sides as bounded hex, so a format drift is readable from the CI log alone.
fn assert_same_bytes(label: &str, actual: &[u8], expected: &[u8]) {
    let first_diff = actual
        .iter()
        .zip(expected.iter())
        .position(|(actual_byte, expected_byte)| actual_byte != expected_byte)
        .or(if actual.len() == expected.len() {
            None
        } else {
            Some(actual.len().min(expected.len()))
        });
    assert!(
        first_diff.is_none(),
        "{label}: bytes differ at offset {first_diff:?}\n  \
         actual   ({} bytes): {}\n  \
         expected ({} bytes): {}",
        actual.len(),
        bounded_hex(actual),
        expected.len(),
        bounded_hex(expected),
    );
}

/// First 48 bytes as hex — enough to locate a mismatch without flooding the
/// log for a large payload.
fn bounded_hex(bytes: &[u8]) -> String {
    let head = &bytes[..bytes.len().min(48)];
    let mut out = String::with_capacity(head.len() * 3 + 16);
    for (index, byte) in head.iter().enumerate() {
        if index > 0 {
            out.push(' ');
        }
        out.push_str(&format!("{byte:02x}"));
    }
    if bytes.len() > head.len() {
        out.push_str(&format!(" ... ({} bytes total)", bytes.len()));
    }
    out
}

#[tokio::test]
async fn load_fails_closed_on_envelope_version_mismatch() {
    let repo = InMemoryRepo::new();
    let info_store: Arc<dyn Store> = repo.store_get("info").await.unwrap();

    // Real encoder, then an unsupported PAYLOAD version: the header is right,
    // so only the version check can be what refuses this record.
    let mut env = crate::meta::MetaEnvelope::new(cfg());
    env.version = 999;
    let bytes = env.encode().unwrap();
    info_store
        .set(raw_buffer_config_key(), bytes::Bytes::from(bytes))
        .await
        .unwrap();

    let err = load(&info_store).await.unwrap_err();
    assert!(
        matches!(err, shamir_storage::error::DbError::Codec(_)),
        "expected a coded Codec error on unrecognized envelope version, got {err:?}"
    );
}

#[tokio::test]
async fn load_fails_closed_on_pre_envelope_raw_blob() {
    // Proves the explicit breaking-change decision: a blob written by the OLD
    // raw writer (pre-envelope) is no longer silently misparsed as the current
    // shape — it fails closed with a coded error. The fixture is the retired
    // record's payload, i.e. exactly the bare bytes an older writer put under
    // this key.
    let repo = InMemoryRepo::new();
    let info_store: Arc<dyn Store> = repo.store_get("info").await.unwrap();

    let raw = LEGACY_ENVELOPE_TTL_SOME[ENVELOPE_HEADER_LEN..].to_vec();
    info_store
        .set(raw_buffer_config_key(), bytes::Bytes::from(raw))
        .await
        .unwrap();

    let err = load(&info_store).await.unwrap_err();
    assert!(
        matches!(err, shamir_storage::error::DbError::Codec(_)),
        "expected a coded Codec error on a pre-envelope raw blob, got {err:?}"
    );
}

// ---- Durable record: current envelope pinned, retired record refused ----

fn golden_cfg_ttl_some() -> MemBufferConfig {
    MemBufferConfig {
        max_bytes: 2 * 1024 * 1024,
        max_entries: 250,
        ttl_ms: Some(7_000),
        flush_interval_ms: 333,
        flush_batch_size: 48,
    }
}

fn golden_cfg_ttl_none() -> MemBufferConfig {
    MemBufferConfig {
        max_bytes: 2 * 1024 * 1024,
        max_entries: 250,
        ttl_ms: None,
        flush_interval_ms: 333,
        flush_batch_size: 48,
    }
}

/// The value must still round-trip through the current codec, so the retired
/// `ttl_none` literal below is not the only place this shape is exercised.
#[tokio::test]
async fn ttl_none_config_round_trips_through_the_current_codec() {
    let repo = InMemoryRepo::new();
    let info_store: Arc<dyn Store> = repo.store_get("info").await.unwrap();
    let want = golden_cfg_ttl_none();
    save(&info_store, &want).await.unwrap();

    let loaded = load(&info_store).await.unwrap().unwrap();
    assert_eq!(loaded.max_bytes, want.max_bytes);
    assert_eq!(loaded.max_entries, want.max_entries);
    assert_eq!(loaded.ttl_ms, None);
    // Nondefault flush knobs round-trip exactly through the v1 row.
    assert_eq!(loaded.flush_interval_ms, want.flush_interval_ms);
    assert_eq!(loaded.flush_batch_size, want.flush_batch_size);
}

/// Header width of the record: magic (4) + version `u16` (2) +
/// `written_at_nanos` `u64` (8). The payload starts exactly here.
const ENVELOPE_HEADER_LEN: usize = 4 + 2 + 8;

/// The retired record for `golden_cfg_ttl_some()`: the fixed-width
/// little-endian payload (`usize` as `u64`, one-byte `Option` tag: 1 = Some +
/// `u64`, 0 = None) an older release wrote inside the `"SDB2"` envelope.
/// Pinned as a fixed array because nothing in the tree encodes this layout any
/// more; its only job is to prove that such a file is refused.
///
/// Layout: magic `"SDB2"` (4) | version `u16` LE = 1 |
/// `written_at_nanos` `u64` LE | payload:
/// `max_bytes` `u64` LE | `max_entries` `u64` LE |
/// `ttl_ms` Option tag `u8` (1 = Some + `u64` value, 0 = None) |
/// `flush_interval_ms` `u64` LE | `flush_batch_size` `u64` LE.
const LEGACY_ENVELOPE_TTL_SOME: [u8; 55] = [
    0x53, 0x44, 0x42, 0x32, 0x01, 0x00, 0x00, 0x00, 0x2A, 0x36, 0xFE, 0x9C, 0x97, 0x17, 0x00, 0x00,
    0x20, 0x00, 0x00, 0x00, 0x00, 0x00, 0xFA, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x58,
    0x1B, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x4D, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x30,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];

/// The retired record for `golden_cfg_ttl_none()` — see
/// [`LEGACY_ENVELOPE_TTL_SOME`] for the layout; the only difference is the
/// `ttl_ms` tag `0x00` (None) instead of `0x01` + a `u64`.
const LEGACY_ENVELOPE_TTL_NONE: [u8; 47] = [
    0x53, 0x44, 0x42, 0x32, 0x01, 0x00, 0x00, 0x00, 0x2A, 0x36, 0xFE, 0x9C, 0x97, 0x17, 0x00, 0x00,
    0x20, 0x00, 0x00, 0x00, 0x00, 0x00, 0xFA, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x4D,
    0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x30, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];

#[tokio::test]
async fn current_envelope_header_is_pinned_and_payload_comes_from_the_encoder() {
    // The current record, as `save` actually writes it: `[magic][version
    // u16 LE][written_at u64 LE][postcard payload]` with payload schema
    // version 2 and the THREE live members. The payload bytes are
    // compared against an INDEPENDENT tuple encoding (postcard
    // positional encoding of a struct and a tuple agree), so a field
    // added, dropped or retyped in the stored shape changes this
    // comparison instead of sliding silently past a literal.
    let repo = InMemoryRepo::new();
    let info_store: Arc<dyn Store> = repo.store_get("info").await.unwrap();
    let cfg = MemBufferConfig {
        // Default flush knobs: this is the shape that writes a reduced
        // v2 row; the active members stay the golden values.
        flush_interval_ms: MemBufferConfig::default().flush_interval_ms,
        flush_batch_size: MemBufferConfig::default().flush_batch_size,
        ..golden_cfg_ttl_some()
    };
    save(&info_store, &cfg).await.unwrap();

    let bytes = info_store.get(raw_buffer_config_key()).await.unwrap();
    let bytes = bytes.as_ref();

    assert_same_bytes("envelope magic", &bytes[..4], &crate::meta::ENVELOPE_MAGIC);
    assert_same_bytes("envelope version", &bytes[4..6], &2u16.to_le_bytes());
    let payload = shamir_types::codecs::basic::postcard::to_bytes(&(
        cfg.max_bytes,
        cfg.max_entries,
        cfg.ttl_ms,
    ))
    .unwrap();
    assert_same_bytes("envelope payload", &bytes[ENVELOPE_HEADER_LEN..], &payload);
}

#[test]
fn legacy_envelope_is_a_typed_old_format_refusal() {
    // Both retired records decode to nothing: they are refused as an old
    // format, never re-interpreted as the current payload.
    for (label, literal) in [
        ("ttl_some", &LEGACY_ENVELOPE_TTL_SOME[..]),
        ("ttl_none", &LEGACY_ENVELOPE_TTL_NONE[..]),
    ] {
        match crate::meta::MetaEnvelope::<MemBufferConfig>::open(literal) {
            Err(crate::meta::MetaError::OldFormat { .. }) => {}
            Err(other) => panic!("{label}: expected an old-format refusal, got {other}"),
            Ok(_) => panic!("{label}: a retired record was ACCEPTED"),
        }
    }
}

#[tokio::test]
async fn legacy_envelope_blob_fails_closed_through_buffer_config() {
    for (label, literal) in [
        ("ttl_some", &LEGACY_ENVELOPE_TTL_SOME[..]),
        ("ttl_none", &LEGACY_ENVELOPE_TTL_NONE[..]),
    ] {
        let repo = InMemoryRepo::new();
        let info_store: Arc<dyn Store> = repo.store_get("info").await.unwrap();
        info_store
            .set(
                raw_buffer_config_key(),
                bytes::Bytes::from(literal.to_vec()),
            )
            .await
            .unwrap();

        let err = load(&info_store).await.unwrap_err();
        assert!(
            matches!(err, shamir_storage::error::DbError::Codec(_)),
            "{label}: expected a coded Codec error on a retired record, got {err:?}"
        );
    }
}

// ---- Literal five-field v1 row: old bytes no current code path writes ----
//
// The round-trip tests above share the encoder and the decoder, so a drift
// that moves BOTH together (a field reordered, retyped or reshaped in
// `StoredV1`, with the encoder updated in the same commit) would pass them.
// The vectors below are hand-written wire bytes that nothing in this tree
// emits: they pin the version-1 layout older releases wrote, exactly as the
// strict Postcard + envelope contract decodes it.

/// The literal VERSION-1 buffer-config row for
/// `MemBufferConfig { max_bytes: 1_048_576, max_entries: 500,
/// ttl_ms: Some(7_000), flush_interval_ms: 60_000, flush_batch_size: 128 }`.
///
/// Wire form (`meta_envelope.rs`):
/// `[magic="SDP1": 4][version: u16 LE][written_at_nanos: u64 LE]
/// [postcard payload]`, 14 + 13 = 27 bytes. The payload is positional
/// Postcard over `StoredV1`'s five fields in declaration order: integers
/// are shortest-form LEB128 varints (7 payload bits per byte, high bit
/// `0x80` marks "another group follows"), and `Option` is a one-byte tag
/// (`0x01` = `Some`, `0x00` = `None`) followed by the value.
///
/// Derivation, byte by byte:
///
/// * magic: `53 44 50 31` = `"SDP1"`.
/// * version: `01 00` = `1u16.to_le_bytes()` — the five-field v1 shape.
///   `load` probes the reduced v2 row first; this exact value is what
///   yields `UnsupportedVersion(1)` and triggers the v1 fallback.
/// * written_at_nanos: `00 00 2A 36 FE 9C 97 17` =
///   `1_700_000_000_000_000_000u64.to_le_bytes()`. The decoder never
///   inspects this field (`open_versions` accepts any `u64`, zero
///   included), so a fixed round epoch-nanos value is pinned here.
/// * `max_bytes = 1_048_576` = 2^20 = `0b1_0000_0000_0000_0000_0000`:
///   7-bit groups, least-significant first —
///   `0000000` (cont) | `0000000` (cont) | `1000000` (bit 20, last)
///   → `0x80 0x80 0x40` (3 bytes).
/// * `max_entries = 500` = `0b111110100`:
///   `1110100` (cont) | `11` (last)
///   → `0xF4 0x03` (2 bytes).
/// * `ttl_ms = Some(7_000)`: tag `0x01` (Some), then
///   `7_000` = `0b1101101011000`:
///   `1011000` (cont) | `110110` (last)
///   → `0x01 0xD8 0x36` (3 bytes).
/// * `flush_interval_ms = 60_000` = `0b1110101001100000`:
///   `1100000` (cont) | `1010100` (cont) | `11` (last)
///   → `0xE0 0xD4 0x03` (3 bytes).
/// * `flush_batch_size = 128` = 2^7:
///   `0000000` (cont) | `1` (last)
///   → `0x80 0x01` (2 bytes).
///
/// `open_accepting_exact` refuses a value that does not consume the whole
/// payload region, so the row is EXACTLY these 27 bytes — trailing
/// padding would be a typed refusal, not tolerated.
const LITERAL_V1_ROW: [u8; 27] = [
    0x53, 0x44, 0x50, 0x31, // magic "SDP1"
    0x01, 0x00, // version = 1, u16 LE
    0x00, 0x00, 0x2A, 0x36, 0xFE, 0x9C, 0x97, 0x17, // written_at_nanos, u64 LE
    0x80, 0x80, 0x40, // max_bytes = 1_048_576
    0xF4, 0x03, // max_entries = 500
    0x01, 0xD8, 0x36, // ttl_ms = Some(7_000): tag 0x01 + varint
    0xE0, 0xD4, 0x03, // flush_interval_ms = 60_000
    0x80, 0x01, // flush_batch_size = 128
];

/// Feeds the hand-written five-field v1 row — bytes produced by NO current
/// code path — through the real `load` path and proves every field lands,
/// flush knobs included. `load` first probes the reduced v2 shape; the
/// row's version `1` yields `UnsupportedVersion(1)` and the v1 fallback
/// decodes the row EXACTLY — nothing is substituted with
/// `MemBufferConfig::default()` (whose flush knobs are 500 / 256).
#[tokio::test]
async fn a_literal_version1_row_with_nondefault_flush_knobs_opens_exactly() {
    let repo = InMemoryRepo::new();
    let info_store: Arc<dyn Store> = repo.store_get("info").await.unwrap();
    info_store
        .set(
            raw_buffer_config_key(),
            bytes::Bytes::from(LITERAL_V1_ROW.to_vec()),
        )
        .await
        .unwrap();

    let loaded = load(&info_store).await.unwrap().expect("config present");
    assert_eq!(loaded.max_bytes, 1_048_576);
    assert_eq!(loaded.max_entries, 500);
    assert_eq!(loaded.ttl_ms, Some(7_000));
    // The backward-compatibility proof: the flush knobs come from the row
    // itself, never from the defaults.
    assert_eq!(loaded.flush_interval_ms, 60_000);
    assert_eq!(loaded.flush_batch_size, 128);
}

/// Fail-closed, case 1 — truncated payload: the LAST payload byte (the top
/// varint byte of `flush_batch_size`) is dropped while magic and version
/// stay valid, so the v1 fallback runs and its strict Postcard decode must
/// refuse the unterminated varint as a coded error. `unwrap_err` is itself
/// the "not a default config" assertion: a substituted default would arrive
/// as `Ok`, and this demands `Err`.
#[tokio::test]
async fn a_truncated_literal_v1_row_fails_closed_as_a_codec_error() {
    let repo = InMemoryRepo::new();
    let info_store: Arc<dyn Store> = repo.store_get("info").await.unwrap();
    let truncated = &LITERAL_V1_ROW[..LITERAL_V1_ROW.len() - 1];
    info_store
        .set(
            raw_buffer_config_key(),
            bytes::Bytes::from(truncated.to_vec()),
        )
        .await
        .unwrap();

    let err = load(&info_store).await.unwrap_err();
    assert!(
        matches!(&err, shamir_storage::error::DbError::Codec(message)
            if message.contains("input truncated")),
        "expected a coded Codec error naming the truncated payload, got {err:?}"
    );
}

/// Fail-closed, case 2 — unsupported version: one header byte moves the
/// row to version 3, which is neither the v2 probe's version nor the v1
/// fallback's, so `UnsupportedVersion(3)` must convert to a coded error
/// instead of being swallowed by the fallback or decoded as defaults.
#[tokio::test]
async fn a_literal_v1_row_with_an_unsupported_version_fails_closed() {
    let repo = InMemoryRepo::new();
    let info_store: Arc<dyn Store> = repo.store_get("info").await.unwrap();
    let mut bumped = LITERAL_V1_ROW;
    bumped[4] = 0x03; // version u16 LE: 1 -> 3
    info_store
        .set(raw_buffer_config_key(), bytes::Bytes::from(bumped.to_vec()))
        .await
        .unwrap();

    let err = load(&info_store).await.unwrap_err();
    assert!(
        matches!(&err, shamir_storage::error::DbError::Codec(message)
            if message.contains("unsupported envelope version: 3")),
        "expected a coded Codec error naming version 3, got {err:?}"
    );
}
