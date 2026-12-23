//! Fixed-width 16-byte `GetRecord` key: wire round trip and decoder refusal.

use shamir_query_builder::wire::admin::get_record;
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::DbRequest;
use shamir_types::types::record_id::RecordId;

/// The wire key is a FIXED 16-byte record id (msgpack `bin`): a
/// builder-built `GetRecord` survives a full msgpack round trip with
/// its key bytes intact, and the `RecordId` type itself refuses
/// wrong-sized byte slices at construction (the "typed-key size cap" —
/// a malformed key is a typed refusal at decode time, never a scan).
#[test]
fn get_record_wire_key_is_fixed_16_bytes_and_round_trips() {
    let key = RecordId([0x5A; 16]);
    let req = get_record("app", "main", "items", key, [0u8; 16]);
    let bytes = wire_encode(&req).expect("encode GetRecord");
    let decoded: DbRequest = wire_decode(&bytes).expect("decode GetRecord");
    match decoded {
        DbRequest::GetRecord {
            scopes,
            db,
            repo,
            table,
            key: got,
        } => {
            assert_eq!(scopes.len(), 1, "builder stamps exactly one repo scope");
            assert_eq!(
                (db.as_str(), repo.as_str(), table.as_str()),
                ("app", "main", "items")
            );
            assert_eq!(
                got.as_bytes(),
                &[0x5A; 16],
                "fixed 16-byte key must round-trip"
            );
        }
        other => panic!("expected GetRecord, got {other:?}"),
    }

    // Typed-key size cap: 15 and 17 bytes are refused at the type level.
    assert!(RecordId::try_from_bytes(&[0u8; 15]).is_none());
    assert!(RecordId::try_from_bytes(&[0u8; 17]).is_none());
    assert!(RecordId::try_from_bytes(&[0u8; 16]).is_some());
}

/// A 17-byte key is refused by the ACTUAL msgpack decoder (`rmp_serde`
/// from_slice over `DbRequest`): the fixed-width `ByteArray<16>` codec
/// is a typed decode error, not a truncated/re-sized id.
#[test]
fn get_record_17_byte_key_is_a_decoder_error() {
    let request = get_record("app", "main", "items", RecordId([0x5A; 16]), [0u8; 16]);
    let bytes = wire_encode(&request).expect("encode GetRecord");

    // Locate the key: bin8 header (0xC4, 0x10) followed by 16 x 0x5A.
    let start = bytes
        .windows(3)
        .position(|w| w == [0xC4, 0x10, 0x5A])
        .expect("bin8-encoded 16-byte key present");
    let mut malformed = bytes.clone();
    malformed[start + 1] = 0x11; // bin8 length 0x10 -> 0x11 (17)
    malformed.insert(start + 2 + 16, 0x5A); // one extra key byte

    let decoded: Result<DbRequest, _> = wire_decode(&malformed);
    assert!(
        decoded.is_err(),
        "a 17-byte key must fail the fixed-width decode, got {decoded:?}"
    );
}
