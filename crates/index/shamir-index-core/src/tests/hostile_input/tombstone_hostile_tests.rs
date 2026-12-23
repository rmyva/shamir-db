//! Hostile-input tests for index2 tombstone decoders. DROP is emitted by
//! `add_to_dropping_index2`; RENAME by `add_to_renaming_index2`. Both are one
//! `[magic | postcard(entries)]` blob since #2208; the legacy bodies the seeds
//! never produce are fixed pre-#2208 fixtures and must be REFUSED.

use bytes::Bytes;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::Store;
use shamir_types::codecs::basic::postcard::{from_bytes, to_bytes};
use shamir_types::types::record_id::RecordId;
use std::future::Future;
use std::sync::Arc;

use crate::persistence::{
    add_to_dropping_index2, add_to_renaming_index2, load_dropping_index2, load_renaming_index2,
};
use crate::tests::hostile_input::case::{assert_case, DbErrorKind};
use crate::tests::hostile_input::mutate::{
    for_each_prefix, for_each_replacement, overwrite_varint, VARINT_MAX_U32, VARINT_TWO,
};
use crate::tests::hostile_input::rng::{Xorshift64Star, SEED_TOMBSTONE_RANDOM};

type DropEntries = Vec<(u32, String, Option<String>)>;
type RenameEntries = Vec<(u32, String, String, Option<String>)>;
const RANDOM_CASES: usize = 20_000;

/// Pinned structural facts of the two tombstone generations (#2208).
const DROP_MAGIC: &[u8; 4] = b"IDD1";
const RENAME_MAGIC: &[u8; 4] = b"IDR1";

/// Decode ceiling for the canonical-byte comparisons; every fixture is smaller.
const MAX_BYTES: usize = 64 * 1024;

/// What the pre-#1204 writer produced for
/// `vec![(13u32, "legacy_drop".to_string(), Some("legacy-op".to_string()))]`,
/// byte for byte: bincode 1.3 fixint (`u64` LE sequence length, `u32` LE id,
/// `u64` LE `String` length then its bytes, one-byte `Option` tag).
const LEGACY_DROP_ENTRIES: &[u8] = &[
    0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // sequence length = 1
    0x0d, 0x00, 0x00, 0x00, // id = 13 (u32 LE)
    0x0b, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // name length = 11
    b'l', b'e', b'g', b'a', b'c', b'y', b'_', b'd', b'r', b'o', b'p', // "legacy_drop"
    0x01, // Some
    0x09, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // op_id length = 9
    b'l', b'e', b'g', b'a', b'c', b'y', b'-', b'o', b'p', // "legacy-op"
];

/// The steady-state blob every completed DROP left behind pre-#1204:
/// `bincode(Vec::<(u32, String, Option<String>)>::new())` — an eight-byte zero
/// sequence length and nothing else.
const LEGACY_DROP_EMPTY: &[u8] = &[0x00; 8];

/// What the pre-#1204 writer produced for
/// `vec![(3u32, "a".to_string(), "b".to_string(), Some("op-3".to_string()))]`.
const LEGACY_RENAME_ENTRIES: &[u8] = &[
    0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // sequence length = 1
    0x03, 0x00, 0x00, 0x00, // id = 3 (u32 LE)
    0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // old_name length = 1
    b'a', // "a"
    0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // new_name length = 1
    b'b', // "b"
    0x01, // Some
    0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // op_id length = 4
    b'o', b'p', b'-', b'3', // "op-3"
];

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

/// The body of a current-generation blob: everything after the magic.
fn body<'a>(name: &str, magic: &[u8; 4], input: &'a [u8]) -> &'a [u8] {
    input.strip_prefix(magic.as_slice()).unwrap_or_else(|| {
        panic!(
            "{name}: input is not a current-generation blob ({} byte(s), first {} byte(s) {:?})",
            input.len(),
            input.len().min(magic.len()),
            &input[..input.len().min(magic.len())]
        )
    })
}

/// Compare an accepted decode's re-encoding with the accepted body directly,
/// never with a separately serialized byte slice of a different value.
fn assert_canonical_acceptance<T: serde::Serialize>(
    name: &str,
    magic: &[u8; 4],
    input: &[u8],
    entries: &T,
) {
    let encoded = to_bytes(entries).unwrap();
    assert!(
        encoded == body(name, magic, input),
        "{name}: accepted decode is not canonical; input={}",
        crate::tests::hostile_input::case::hex_prefix(input)
    );
}

/// An ACCEPTED mutation must be self-consistent: the accepted body's own decode
/// through the shared helper is the value the production decoder returned, and
/// re-encoding that value decodes back to it.
///
/// Deliberately NOT byte-canonical: `Postcard` accepts non-minimal varints, so a
/// single-byte mutation may leave a valid but non-canonical body; what must never
/// happen is a different value per decoder or a lossy re-encode.
fn assert_value_stable<T>(name: &str, magic: &[u8; 4], input: &[u8], entries: &T)
where
    T: serde::Serialize + serde::de::DeserializeOwned + PartialEq + std::fmt::Debug,
{
    let decoded: T = from_bytes(body(name, magic, input), MAX_BYTES).unwrap_or_else(|error| {
        panic!("{name}: an accepted body must decode through the shared helper: {error}")
    });
    assert_eq!(
        &decoded, entries,
        "{name}: the shared helper and the production decoder disagree"
    );
    let re_encoded = to_bytes(entries).unwrap();
    let (again, rest) = postcard::take_from_bytes::<T>(&re_encoded).unwrap();
    assert_eq!(&again, entries, "{name}: re-encode is not value-stable");
    assert!(
        rest.is_empty(),
        "{name}: re-encode left {} trailing byte(s)",
        rest.len()
    );
}

/// Width of the vector length prefix (a Postcard varint) in actual seed bytes.
fn count_prefix_len(input: &[u8], magic: &[u8; 4]) -> usize {
    let payload = body("count prefix", magic, input);
    let (_count, tail) = postcard::take_from_bytes::<u32>(payload).expect("count prefix");
    payload.len() - tail.len()
}

/// Offset window of the length prefix inside the whole blob.
fn count_window(input: &[u8], magic: &[u8; 4]) -> std::ops::Range<usize> {
    let start = magic.len();
    start..start + count_prefix_len(input, magic)
}

#[test]
fn production_writer_round_trips() {
    let store = new_store();
    let drop = seed_drop(&store);
    assert_eq!(&drop[..4], DROP_MAGIC, "DROP tombstone magic");
    let entries = load_drop(&store).unwrap();
    assert_eq!(
        entries,
        vec![(7, "idx_a".to_string(), Some("op-1".to_string()))]
    );
    assert_canonical_acceptance("drop control", DROP_MAGIC, &drop, &entries);
    let rename = seed_rename(&store);
    assert_eq!(&rename[..4], RENAME_MAGIC, "RENAME tombstone magic");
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
    assert_canonical_acceptance("rename control", RENAME_MAGIC, &rename, &entries);
}

/// The pre-#1204 unversioned `bincode(Vec<..>)` body — and with it the steady
/// state empty blob every completed DROP left on disk — is an unsupported old
/// format since #2208: typed refusal, never a decode.
#[test]
fn legacy_unversioned_bodies_are_refused() {
    let store = new_store();
    write_store(&store, drop_key(), LEGACY_DROP_ENTRIES);
    let result = assert_case("legacy-unversioned-drop", None, LEGACY_DROP_ENTRIES, || {
        load_drop(&store)
    });
    assert!(
        result.refused_as(&[DbErrorKind::Codec]),
        "legacy unversioned DROP body must be a typed Codec refusal: {}",
        result.diagnostic("decode")
    );

    write_store(&store, drop_key(), LEGACY_DROP_EMPTY);
    let result = assert_case("legacy-empty-drop", None, LEGACY_DROP_EMPTY, || {
        load_drop(&store)
    });
    assert!(
        result.refused_as(&[DbErrorKind::Codec]),
        "legacy empty DROP body must be a typed Codec refusal: {}",
        result.diagnostic("decode")
    );

    write_store(&store, rename_key(), LEGACY_RENAME_ENTRIES);
    let result = assert_case(
        "legacy-unversioned-rename",
        None,
        LEGACY_RENAME_ENTRIES,
        || load_rename(&store),
    );
    assert!(
        result.refused_as(&[DbErrorKind::Codec]),
        "legacy unversioned RENAME body must be a typed Codec refusal: {}",
        result.diagnostic("decode")
    );
}

#[test]
fn mutation_matrix_replacements_and_prefixes() {
    let store = new_store();
    for (is_drop, seed) in [
        (true, seed_drop(&new_store())),
        (false, seed_rename(&new_store())),
    ] {
        let magic = if is_drop { DROP_MAGIC } else { RENAME_MAGIC };
        let key = if is_drop { drop_key() } else { rename_key() };
        let window = count_window(&seed, magic);
        for_each_replacement(&seed, |offset, byte, mutated| {
            let name = format!(
                "{}-replace@{offset}={byte:#04x}",
                if is_drop { "drop" } else { "rename" }
            );
            write_store(&store, key.clone(), &mutated);
            let result = if is_drop {
                assert_case(&name, Some((offset, Some(byte))), &mutated, || {
                    load_drop(&store)
                })
            } else {
                assert_case(&name, Some((offset, Some(byte))), &mutated, || {
                    load_rename(&store)
                })
            };
            if window.contains(&offset) {
                // A count other than the real one over-reads EOF or leaves
                // trailing bytes; both are typed Codec refusals.
                assert!(
                    result.refused_as(&[DbErrorKind::Codec]),
                    "{name}: count-prefix mutation must be a typed Codec refusal; {}",
                    result.diagnostic("decode")
                );
                return;
            }
            if result.accepted() {
                // An accepted mutation must be value-stable in both decoders.
                if is_drop {
                    let entries = load_drop(&store).unwrap();
                    assert_value_stable(&name, DROP_MAGIC, &mutated, &entries);
                } else {
                    let entries = load_rename(&store).unwrap();
                    assert_value_stable(&name, RENAME_MAGIC, &mutated, &entries);
                }
            } else {
                assert!(
                    result.refused_as(&[DbErrorKind::Codec]),
                    "{name}: refusal must be typed Codec; {}",
                    result.diagnostic("decode")
                );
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
                // Documented tolerant path: an absent/empty value means "no
                // in-progress operations".
                assert!(
                    result.accepted(),
                    "{name}: empty tombstone should be accepted: {}",
                    result.diagnostic("decode")
                );
            } else {
                assert!(
                    result.refused_as(&[DbErrorKind::Codec]),
                    "{name}: prefix must be a typed Codec refusal: {}",
                    result.diagnostic("decode")
                );
            }
        });
    }
}

/// `load_renaming_index2` decodes the whole body strictly, so a RENAME
/// tombstone with a trailing byte is refused with the typed `DbError::Codec`
/// variant.
#[test]
fn rename_tombstone_trailing_bytes_strictly_refused() {
    let store = new_store();
    let seed = seed_rename(&store);
    let mut trailing = seed.clone();
    trailing.push(0xff);
    write_store(&store, rename_key(), &trailing);
    let result = assert_case("rename-trailing", None, &trailing, || load_rename(&store));
    assert!(
        result.refused_as(&[DbErrorKind::Codec]),
        "rename trailing bytes must refuse: {}",
        result.diagnostic("decode")
    );
}

/// Same for the DROP lane: the strict Postcard helper refuses a suffix instead
/// of decoding the prefix.
#[test]
fn drop_tombstone_trailing_bytes_strictly_refused() {
    let store = new_store();
    let seed = seed_drop(&store);
    let mut trailing = seed.clone();
    trailing.push(0xff);
    write_store(&store, drop_key(), &trailing);
    let result = assert_case("drop-trailing-strict-refusal", None, &trailing, || {
        load_drop(&store)
    });
    assert!(
        result.refused_as(&[DbErrorKind::Codec]),
        "DROP tombstone trailing bytes must be a typed Codec refusal: {}",
        result.diagnostic("decode")
    );
}

/// A declared count of `2` (one entry too many) and of `u32::MAX` both over-read
/// the body. serde's `cautious` preallocation cap keeps the max case inside the
/// counting-allocator budget, so the refusal is observable rather than an
/// unrun band.
#[test]
fn inflated_count_prefixes_refuse_typed() {
    let store = new_store();
    let drop = seed_drop(&store);
    for (name, varint) in [
        ("drop-count-two", VARINT_TWO.as_slice()),
        ("drop-count-max", VARINT_MAX_U32.as_slice()),
    ] {
        let mut hostile = drop.clone();
        overwrite_varint(&mut hostile, DROP_MAGIC.len(), varint);
        write_store(&store, drop_key(), &hostile);
        let result = assert_case(name, None, &hostile, || load_drop(&store));
        assert!(
            result.refused_as(&[DbErrorKind::Codec]),
            "{name}: inflated DROP count must be a typed Codec refusal: {}",
            result.diagnostic("decode")
        );
    }

    let rename = seed_rename(&store);
    for (name, varint) in [
        ("rename-count-two", VARINT_TWO.as_slice()),
        ("rename-count-max", VARINT_MAX_U32.as_slice()),
    ] {
        let mut hostile = rename.clone();
        overwrite_varint(&mut hostile, RENAME_MAGIC.len(), varint);
        write_store(&store, rename_key(), &hostile);
        let result = assert_case(name, None, &hostile, || load_rename(&store));
        assert!(
            result.refused_as(&[DbErrorKind::Codec]),
            "{name}: inflated RENAME count must be a typed Codec refusal: {}",
            result.diagnostic("decode")
        );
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
    let entries: RenameEntries =
        from_bytes(body("rename control", RENAME_MAGIC, &other), MAX_BYTES).unwrap();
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
        let mut bytes = DROP_MAGIC.to_vec();
        bytes.extend_from_slice(&to_bytes(&entries).unwrap());
        write_store(&store, drop_key(), &bytes);
        let name = format!("tombstone-random-{index}");
        let result = assert_case(&name, None, &bytes, || load_drop(&store));
        match (&result.error, result.accepted()) {
            (Some(_), _) => assert!(
                result.refused_as(&[DbErrorKind::Codec]),
                "{name}: typed Codec refusal expected; {}",
                result.input_diagnostic
            ),
            (None, true) => {
                let decoded = load_drop(&store).unwrap();
                assert_canonical_acceptance(&name, DROP_MAGIC, &bytes, &decoded);
            }
            (None, false) => panic!("{name}: invalid result; {}", result.input_diagnostic),
        }
    }
}
