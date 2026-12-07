//! Hostile-input tests for index2 tombstone decoders. DROP is emitted by
//! `add_to_dropping_index2`; RENAME by `add_to_renaming_index2`. The unversioned
//! DROP lane is a legacy bincode fixture, not a production writer output.

use bincode::Options;
use bytes::Bytes;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::Store;
use shamir_types::types::record_id::RecordId;
use std::future::Future;
use std::sync::Arc;

use crate::persistence::{
    add_to_dropping_index2, add_to_renaming_index2, load_dropping_index2, load_renaming_index2,
};
use crate::tests::hostile_input::case::assert_case;
use crate::tests::hostile_input::mutate::{for_each_prefix, for_each_replacement, inflate_u64_le};
use crate::tests::hostile_input::rng::{Xorshift64Star, SEED_TOMBSTONE_RANDOM};

type DropEntries = Vec<(u32, String, Option<String>)>;
type RenameEntries = Vec<(u32, String, String, Option<String>)>;
const RANDOM_CASES: usize = 20_000;
const DROP_VERSION_BYTE: u8 = 0x81;

fn drop_key() -> Bytes {
    RecordId::system("_m.idx.drop").to_bytes()
}
fn rename_key() -> Bytes {
    RecordId::system("_m.idx.ren").to_bytes()
}
fn new_store() -> Arc<dyn Store> {
    Arc::new(InMemoryStore::new())
}
fn block<T>(fut: impl Future<Output = T>) -> T {
    futures::executor::block_on(fut)
}

fn seed_drop(store: &Arc<dyn Store>) -> Vec<u8> {
    block(add_to_dropping_index2(
        7,
        "idx_a".to_string(),
        Some("op-1".to_string()),
        store,
    ))
    .unwrap();
    block(store.get(drop_key().into())).unwrap().to_vec()
}
fn seed_rename(store: &Arc<dyn Store>) -> Vec<u8> {
    block(add_to_renaming_index2(
        9,
        "old_name".to_string(),
        "new_name".to_string(),
        Some("op-2".to_string()),
        store,
    ))
    .unwrap();
    block(store.get(rename_key().into())).unwrap().to_vec()
}
fn write_store(store: &Arc<dyn Store>, key: Bytes, bytes: &[u8]) {
    block(store.set(key.into(), Bytes::from(bytes.to_vec()))).unwrap();
}
fn load_drop(store: &Arc<dyn Store>) -> Result<DropEntries, shamir_storage::error::DbError> {
    block(load_dropping_index2(store))
}
fn load_rename(store: &Arc<dyn Store>) -> Result<RenameEntries, shamir_storage::error::DbError> {
    block(load_renaming_index2(store))
}

/// Compare the re-encoding directly with the raw bytes (or version-stripped
/// production DROP body), not with a separately serialized byte slice.
fn assert_canonical_acceptance<T: serde::Serialize>(name: &str, input: &[u8], entries: &T) {
    let encoded = bincode::serialize(entries).unwrap();
    let matches =
        encoded == input || (input.first() == Some(&DROP_VERSION_BYTE) && encoded == input[1..]);
    assert!(
        matches,
        "{name}: accepted decode is not canonical; input={}",
        crate::tests::hostile_input::case::hex_prefix(input)
    );
}

/// Parse the fixed-int bincode Vec count prefix from actual seed bytes.
fn parse_vec_count_offset(bytes: &[u8], versioned: bool) -> usize {
    let start = if versioned {
        assert_eq!(bytes.first(), Some(&DROP_VERSION_BYTE));
        1
    } else {
        0
    };
    let mut cursor = std::io::Cursor::new(&bytes[start..]);
    let _: u64 = bincode::DefaultOptions::new()
        .with_fixint_encoding()
        .deserialize_from(&mut cursor)
        .unwrap();
    start + cursor.position() as usize
}
fn inflate_count(bytes: &mut [u8], versioned: bool, count: u64) {
    inflate_u64_le(bytes, parse_vec_count_offset(bytes, versioned), count);
}

#[test]
fn production_writer_round_trips() {
    let store = new_store();
    let drop = seed_drop(&store);
    assert_eq!(drop[0], DROP_VERSION_BYTE);
    let entries = load_drop(&store).unwrap();
    assert_eq!(
        entries,
        vec![(7, "idx_a".to_string(), Some("op-1".to_string()))]
    );
    assert_canonical_acceptance("drop control", &drop, &entries);
    let rename = seed_rename(&store);
    let entries = load_rename(&store).unwrap();
    assert_eq!(
        entries,
        vec![(
            9,
            "old_name".to_string(),
            "new_name".to_string(),
            Some("op-2".to_string())
        )]
    );
    assert_canonical_acceptance("rename control", &rename, &entries);
}

#[test]
fn accepted_legacy_unversioned_drop_fixture() {
    let store = new_store();
    let expected: DropEntries =
        vec![(13, "legacy_drop".to_string(), Some("legacy-op".to_string()))];
    // Explicit legacy fixture: bincode serialization of the tuple vector,
    // not a claim about a current production writer.
    let bytes = bincode::serialize(&expected).unwrap();
    write_store(&store, drop_key(), &bytes);
    let entries = block(load_dropping_index2(&store)).unwrap();
    assert_eq!(entries, expected);
    assert_canonical_acceptance("legacy unversioned DROP fixture", &bytes, &entries);
}

#[test]
fn mutation_matrix_replacements_prefixes_and_trailing_red_oracle() {
    let store = new_store();
    for (is_drop, seed) in [
        (true, seed_drop(&new_store())),
        (false, seed_rename(&new_store())),
    ] {
        let key = if is_drop { drop_key() } else { rename_key() };
        let count_offset = parse_vec_count_offset(&seed, is_drop);
        for_each_replacement(&seed, |offset, byte, mutated| {
            let unsafe_count = count_offset <= offset
                && offset < count_offset + 8
                && (crate::tests::hostile_input::mutate::blind_unsafe_bincode_count(
                    &mutated,
                    count_offset,
                ) || u64::from_le_bytes(
                    mutated[count_offset..count_offset + 8].try_into().unwrap(),
                ) > crate::tests::hostile_input::mutate::MAX_BLIND_BINCODE_COUNT);
            if unsafe_count {
                eprintln!("unrun {} count=1 replacement offset={offset} byte={byte:#04x}: exact reason: hostile Vec allocation band cannot safely execute; input={}", if is_drop { "DROP" } else { "RENAME" }, crate::tests::hostile_input::case::hex_prefix(&mutated));
                return;
            }
            write_store(&store, key.clone(), &mutated);
            let name = format!(
                "{}-replace@{offset}={byte:#04x}",
                if is_drop { "drop" } else { "rename" }
            );
            if is_drop {
                let result = assert_case(&name, Some((offset, Some(byte))), &mutated, || {
                    load_drop(&store)
                });
                if result.accepted() {
                    assert_canonical_acceptance(&name, &mutated, &load_drop(&store).unwrap());
                } else {
                    assert!(
                        result.refused(),
                        "{name}: bad outcome {}",
                        result.diagnostic("decode")
                    );
                }
            } else {
                let result = assert_case(&name, Some((offset, Some(byte))), &mutated, || {
                    load_rename(&store)
                });
                if result.accepted() {
                    assert_canonical_acceptance(&name, &mutated, &load_rename(&store).unwrap());
                } else {
                    assert!(
                        result.refused(),
                        "{name}: bad outcome {}",
                        result.diagnostic("decode")
                    );
                }
            }
        });
        for_each_prefix(&seed, |kept, mutated| {
            write_store(&store, key.clone(), &mutated);
            let name = format!("{}-prefix@{kept}", if is_drop { "drop" } else { "rename" });
            let result = if is_drop {
                assert_case(&name, Some((kept, None)), &mutated, || load_drop(&store))
            } else {
                assert_case(&name, Some((kept, None)), &mutated, || load_rename(&store))
            };
            if mutated.is_empty() {
                assert!(
                    result.accepted(),
                    "{name}: empty tombstone should be accepted: {}",
                    result.diagnostic("decode")
                );
            } else {
                assert!(
                    result.refused(),
                    "{name}: prefix must refuse: {}",
                    result.diagnostic("decode")
                );
            }
        });
    }
    let seed = seed_rename(&new_store());
    let mut trailing = seed.clone();
    trailing.push(0xff);
    write_store(&store, rename_key(), &trailing);
    let result = assert_case("rename-trailing", None, &trailing, || load_rename(&store));
    assert!(
        result.refused(),
        "rename trailing bytes must refuse: {}",
        result.diagnostic("decode")
    );
}

#[test]
fn count_headers_and_unrun_hazardous_bands() {
    let store = new_store();
    let drop = seed_drop(&store);
    let mut over = drop.clone();
    inflate_count(&mut over, true, 2);
    write_store(&store, drop_key(), &over);
    let result = assert_case("drop-count-plus-one", None, &over, || load_drop(&store));
    assert!(
        result.refused(),
        "DROP count +1 must refuse: {}",
        result.diagnostic("decode")
    );
    let rename = seed_rename(&store);
    let mut over = rename.clone();
    inflate_count(&mut over, false, 2);
    write_store(&store, rename_key(), &over);
    let result = assert_case("rename-count-plus-one", None, &over, || load_rename(&store));
    assert!(
        result.refused(),
        "RENAME count +1 must refuse: {}",
        result.diagnostic("decode")
    );
    for (name, bytes, versioned) in [("drop-max", &drop, true), ("rename-max", &rename, false)] {
        let mut hostile = bytes.clone();
        inflate_count(&mut hostile, versioned, u64::MAX);
        eprintln!("unrun {name}: count=1 u64::MAX; exact reason: allocation abort cannot safely be observed; input={}", crate::tests::hostile_input::case::hex_prefix(&hostile));
    }
}

#[test]
fn refusal_keeps_stored_bytes_and_control_remains_readable() {
    let store = new_store();
    let original = seed_drop(&store);
    let mut hostile = original.clone();
    hostile[0] = 0;
    write_store(&store, drop_key(), &hostile);
    assert!(load_drop(&store).is_err());
    assert_eq!(
        block(store.get(drop_key().into())).unwrap().as_ref(),
        hostile.as_slice()
    );
    let other = seed_rename(&store);
    let entries: RenameEntries = bincode::deserialize(&other).unwrap();
    assert_eq!(load_rename(&store).unwrap(), entries);
}

#[test]
fn random_structured_entries_have_canonical_acceptance() {
    let store = new_store();
    let mut rng = Xorshift64Star::new(SEED_TOMBSTONE_RANDOM);
    for index in 0..RANDOM_CASES {
        let mut entries = Vec::new();
        let mut name = [0u8; 12];
        rng.fill_bytes(&mut name);
        entries.push((
            (rng.next_u64() & 65535) as u32,
            name.iter()
                .map(|b| char::from(b' ' + (b % 64)))
                .collect::<String>(),
            Some("op".to_string()),
        ));
        let entries: DropEntries = entries;
        let mut bytes = vec![DROP_VERSION_BYTE];
        bytes.extend(bincode::serialize(&entries).unwrap());
        write_store(&store, drop_key(), &bytes);
        let name = format!("tombstone-random-{index}");
        let result = assert_case(&name, None, &bytes, || load_drop(&store));
        match (&result.error, result.accepted()) {
            (Some(error), _) => assert!(
                error.starts_with("system:_m.idx.drop"),
                "{name}: typed error expected: {error}; {}",
                result.input_diagnostic
            ),
            (None, true) => {
                let decoded = load_drop(&store).unwrap();
                assert_canonical_acceptance(&name, &bytes, &decoded);
            }
            (None, false) => panic!("{name}: invalid result; {}", result.input_diagnostic),
        }
    }
}
