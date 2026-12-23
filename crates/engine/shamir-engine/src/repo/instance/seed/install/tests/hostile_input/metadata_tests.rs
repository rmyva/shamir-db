use super::super::helpers::inventory;
use super::super::helpers::receipt;
use super::harness::{
    harness, harness_async, replaced, store, without_write_time, Xorshift, INVENTORY_CAP,
    INVENTORY_KEY, RECEIPT_CAP, RECEIPT_KEY, TABLE_COUNT_CAP,
};
use crate::meta::MetaEnvelope;
use crate::repo::SeedInstallState;
use crate::repo::SeedReceipt;
use crate::repo::SeedTable;
use bytes::Bytes;
use shamir_collections::TFxSet;
use shamir_storage::error::DbError;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::RecordKey;
use shamir_storage::types::Store;
use std::sync::Arc;

/// Producer through the crate's own writer: the install state's stored bytes,
/// so a fixture is the real record rather than a hand-built approximation.
async fn stored_state(state: &SeedInstallState) -> Vec<u8> {
    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    state.save(&store).await.expect("seed state save");
    store
        .get(RecordKey::from_slice(RECEIPT_KEY))
        .await
        .expect("stored bytes")
        .to_vec()
}

/// The stored bytes of `state` reload to `state` — the stability oracle for a
/// mutated-but-accepted record (no write-time or envelope-layout assumption).
async fn reloads_to(input: &[u8], state: &SeedInstallState, name: &str) {
    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    store
        .set(
            RecordKey::from_slice(RECEIPT_KEY),
            Bytes::from(input.to_vec()),
        )
        .await
        .expect("set");
    let reloaded = SeedInstallState::load(&store).await;
    assert_eq!(
        reloaded.ok().flatten().as_ref(),
        Some(state),
        "{name}: accepted record must reload to the same state"
    );
}

fn receipt_validations() -> Vec<(&'static str, SeedReceipt)> {
    let mut cases = Vec::new();
    let mut bad_len = receipt();
    bad_len.artifact_digest = "a".repeat(63);
    cases.push(("receipt-short-digest", bad_len));
    let mut upper = receipt();
    upper.schema_digest = "F".repeat(64);
    cases.push(("receipt-uppercase-digest", upper));
    let mut long_db = receipt();
    long_db.source_db = "d".repeat(4097);
    cases.push(("receipt-long-db", long_db));
    let mut zero = receipt();
    zero.source_version = 0;
    cases.push(("receipt-zero-version", zero));
    let mut max = receipt();
    max.source_version = u64::MAX;
    cases.push(("receipt-max-version", max));
    let mut base = receipt();
    base.local_baseline = 2;
    cases.push(("receipt-baseline", base));
    cases
}

#[test]
fn receipt_validate_refuses_mutated_fields() {
    for (name, value) in receipt_validations() {
        let outcome = harness(name, &[], 4096, || value.validate());
        assert!(
            matches!(outcome, Err(DbError::Codec(_))),
            "{name}: mutated receipt must be a typed Codec refusal, got {outcome:?}",
        );
    }
}

async fn receipt_case(store: Arc<dyn Store>, name: &str, input: &[u8]) {
    let owned = Bytes::from(input.to_vec());
    harness_async(name, input, async move {
        let _ = store.set(RecordKey::from_slice(RECEIPT_KEY), owned).await;
        // Required-refusal inputs: both the load and require_complete gate
        // must refuse with typed Codec errors.
        let loaded = SeedInstallState::load(&store).await;
        assert!(
            matches!(loaded, Err(DbError::Codec(_))),
            "{name}: hostile receipt must be a typed Codec load refusal, got {loaded:?}",
        );
        let gate = SeedInstallState::require_complete(&store, true).await;
        assert!(
            matches!(gate, Err(DbError::Codec(_))),
            "{name}: refused receipt must leave the install state incomplete \
             with a typed Codec error, got {gate:?}",
        );
    })
    .await;
}

// Arbitrary replacements/random inputs may legitimately be a canonical
// envelope: accept ONLY Err(Codec) or Ok(Some(state)); on Ok the state must
// re-encode to exactly the input bytes, the embedded receipt must validate,
// and require_complete must refuse with typed Storage (a valid Complete hits
// the recovery-floor gate because this fresh test store holds no committed
// tx / replication floors). Ok(None), other error kinds, panic, or a
// non-canonical roundtrip all fail.
async fn receipt_case_lenient(store: Arc<dyn Store>, name: &str, input: &[u8]) {
    let owned = Bytes::from(input.to_vec());
    harness_async(name, input, async move {
        let _ = store.set(RecordKey::from_slice(RECEIPT_KEY), owned).await;
        let loaded = SeedInstallState::load(&store).await;
        match loaded {
            Err(DbError::Codec(_)) => {
                let gate = SeedInstallState::require_complete(&store, true).await;
                assert!(
                    matches!(gate, Err(DbError::Codec(_))),
                    "{name}: malformed receipt must gate as typed Codec error, got {gate:?}",
                );
            }
            Err(error) => panic!("{name}: only typed Codec refusals are accepted, got {error:?}"),
            Ok(None) => panic!("{name}: mutated receipt must not load as absent"),
            Ok(Some(state)) => {
                let reencoded = stored_state(&state).await;
                reloads_to(&reencoded, &state, name).await;
                match &state {
                    SeedInstallState::Complete(receipt)
                    | SeedInstallState::Installing(receipt) => {
                        assert!(
                            receipt.validate().is_ok(),
                            "{name}: embedded receipt must validate",
                        );
                    }
                }
                let gate = SeedInstallState::require_complete(&store, true).await;
                match &state {
                    SeedInstallState::Complete(_) => assert!(
                        matches!(&gate, Err(DbError::Storage(message)) if message.contains("floors")),
                        "{name}: valid Complete without progress floors must gate with the \
                         typed fresh-store Storage refusal, got {gate:?}",
                    ),
                    SeedInstallState::Installing(_) => assert!(
                        matches!(&gate, Err(DbError::Storage(message)) if message.contains("incomplete")),
                        "{name}: Installing state must gate as incomplete Storage refusal, got {gate:?}",
                    ),
                }
            }
        }
    })
    .await;
}

pub(super) fn metadata_inputs(
    valid: &[u8],
    random_cases: usize,
    seed: u64,
) -> Vec<(String, Vec<u8>)> {
    let mut cases: Vec<(String, Vec<u8>)> = (0..valid.len())
        .map(|cut| (format!("prefix-{cut}"), valid[..cut].to_vec()))
        .collect();
    for offset in 0..valid.len() {
        for byte in [0x00u8, 0xff, 0x7f, 0x80] {
            // Skip no-op replacements.
            if valid[offset] == byte {
                continue;
            }
            cases.push((
                format!("replace-{offset}-{byte:#04x}"),
                replaced(valid, offset, byte),
            ));
        }
    }
    let mut rng = Xorshift(seed);
    for index in 0..random_cases {
        cases.push((format!("random-{index}"), rng.bytes(96)));
    }
    cases
}

#[tokio::test]
async fn seed_receipt_metadata_refuses_cuts_and_replacements() {
    let store = store().await;
    let valid = stored_state(&SeedInstallState::Complete(receipt())).await;
    let cases = metadata_inputs(&valid, 50, 0x2132_0002);
    for (name, input) in &cases {
        // Proper prefixes stay strict; replacements/random accept canonical Ok.
        if name.starts_with("prefix-") {
            receipt_case(store.clone(), name, input).await;
        } else {
            receipt_case_lenient(store.clone(), name, input).await;
        }
    }
    // Byte-identical canonical input must load back as the exact state.
    let _ = store
        .set(
            RecordKey::from_slice(RECEIPT_KEY),
            Bytes::from(valid.clone()),
        )
        .await;
    let loaded = SeedInstallState::load(&store)
        .await
        .expect("canonical receipt envelope must load");
    assert_eq!(
        loaded,
        Some(SeedInstallState::Complete(receipt())),
        "canonical receipt must load back as the exact Complete state",
    );
    // Declared-length inflation: the 32 KiB metadata budget refuses first.
    let oversized = vec![0x20u8; RECEIPT_CAP + 1];
    receipt_case(store.clone(), "receipt-over-cap", &oversized).await;
    // A valid envelope carrying a mutated receipt fails typed validation.
    let mut bad = receipt();
    bad.schema_digest = "z".repeat(64);
    let mutated = stored_state(&SeedInstallState::Complete(bad)).await;
    receipt_case(store.clone(), "receipt-mutated-state", &mutated).await;
}

// Expectations: Refuse for strict malformed prefixes, duplicate names and
// over-cap counts; AnyCanonical for replacement/random mutations; Exact for
// the valid count boundary. Hostile input is NEVER pre-decoded here.
enum InventoryExpect {
    Refuse,
    AnyCanonical,
    Exact(Vec<SeedTable>),
}

async fn inventory_case(
    store: Arc<dyn Store>,
    name: &str,
    input: &[u8],
    expected: InventoryExpect,
) {
    let owned = Bytes::from(input.to_vec());
    harness_async(name, input, async move {
        let _ = store.set(RecordKey::from_slice(INVENTORY_KEY), owned).await;
        let loaded = SeedTable::load_inventory(&store).await;
        match expected {
            InventoryExpect::Refuse => {
                assert!(
                    matches!(loaded, Err(DbError::Codec(_))),
                    "{name}: hostile inventory metadata must be a typed Codec refusal, got {loaded:?}",
                );
            }
            InventoryExpect::AnyCanonical => match loaded {
                Err(DbError::Codec(_)) => {}
                Err(error) => panic!("{name}: only typed Codec refusals are accepted, got {error:?}"),
                Ok(tables) => {
                    let reencoded = MetaEnvelope::new(tables.clone())
                        .encode()
                        .unwrap_or_else(|e| panic!("{name}: inventory re-encode failed: {e}"));
                    assert_eq!(
                        without_write_time(&reencoded),
                        without_write_time(input),
                        "{name}: loaded inventory must re-encode to the input bytes (write time aside)",
                    );
                    assert!(
                        tables.len() <= TABLE_COUNT_CAP,
                        "{name}: loaded inventory must respect the {TABLE_COUNT_CAP} table cap",
                    );
                    let mut seen = TFxSet::default();
                    assert!(
                        tables.iter().all(|table| seen.insert(table.name.as_str())),
                        "{name}: loaded inventory must be duplicate-free",
                    );
                }
            },
            // Success only for the known canonical at-cap case.
            InventoryExpect::Exact(expected) => {
                let tables =
                    loaded.unwrap_or_else(|e| panic!("{name}: in-budget inventory must load: {e:?}"));
                assert_eq!(
                    tables, expected,
                    "{name}: loaded inventory must equal the encoded table list",
                );
                assert_eq!(
                    tables.len(),
                    TABLE_COUNT_CAP,
                    "{name}: at-cap inventory must carry exactly {TABLE_COUNT_CAP} tables",
                );
                for (index, table) in tables.iter().enumerate() {
                    assert_eq!(
                        table.name,
                        format!("t{index}"),
                        "{name}: table name mismatch"
                    );
                    assert_eq!(table.live_records, 0, "{name}: live_records mismatch");
                }
            }
        }
    })
    .await;
}

#[tokio::test]
async fn seed_inventory_metadata_refuses_cuts_and_replacements() {
    let store = store().await;
    let valid = MetaEnvelope::new(inventory()).encode().unwrap();
    let cases = metadata_inputs(&valid, 50, 0x2132_0003);
    for (name, input) in &cases {
        // Proper prefixes stay strict; replacements/random accept canonical Ok.
        let expectation = if name.starts_with("prefix-") {
            InventoryExpect::Refuse
        } else {
            InventoryExpect::AnyCanonical
        };
        inventory_case(store.clone(), name, input, expectation).await;
    }
    // Duplicate names are refused even inside a well-formed envelope.
    let duplicate = MetaEnvelope::new(vec![
        SeedTable {
            name: "dup".into(),
            live_records: 0,
        },
        SeedTable {
            name: "dup".into(),
            live_records: 0,
        },
    ])
    .encode()
    .unwrap();
    inventory_case(
        store.clone(),
        "inventory-duplicate-names",
        &duplicate,
        InventoryExpect::Refuse,
    )
    .await;
    // Count budget: 65_536 tables (the cap) still load; 65_537 refuse.
    let at_cap: Vec<SeedTable> = (0..TABLE_COUNT_CAP)
        .map(|index| SeedTable {
            name: format!("t{index}"),
            live_records: 0,
        })
        .collect();
    let encoded_cap = MetaEnvelope::new(at_cap.clone()).encode().unwrap();
    assert!(
        encoded_cap.len() <= INVENTORY_CAP,
        "at-cap inventory must stay within the 64 MiB metadata budget",
    );
    inventory_case(
        store.clone(),
        "inventory-count-at-cap",
        &encoded_cap,
        InventoryExpect::Exact(at_cap.clone()),
    )
    .await;
    let over_cap: Vec<SeedTable> = (0..=TABLE_COUNT_CAP)
        .map(|index| SeedTable {
            name: format!("t{index}"),
            live_records: 0,
        })
        .collect();
    let encoded_over = MetaEnvelope::new(over_cap).encode().unwrap();
    inventory_case(
        store,
        "inventory-count-over-cap",
        &encoded_over,
        InventoryExpect::Refuse,
    )
    .await;
}
