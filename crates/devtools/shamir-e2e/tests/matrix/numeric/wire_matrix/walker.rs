//! Raw-walker unit coverage for the numeric RAW-SERVER decode point:
//! `numeric::native_wire` must drain the production `auth_ok` frame —
//! a fixed 11-slot positional array whose tail slots (`rotation`,
//! `kdf_upgrade_required`, `dictionaries`) arrive as arbitrary msgpack
//! values — without leaving trailing bytes (field-id-dictionary-delivery
//! §1). The committed vectors are the production serializer's bytes;
//! the synthetic frames below cover the container/scalar markers the
//! dictionaries tail can legally carry (wide arrays, maps, BIN16,
//! ext, floats) and the walker's depth bound.

use crate::numeric::native_wire::decode_auth_ok_frame;

/// `include_str!` paths climb from `tests/matrix/numeric/wire_matrix/`
/// to the repo's `crates/` root, then into the connect test vectors.
const AUTH_OK_BASE: &[u8] =
    include_bytes!("../../../../../../net/shamir-connect/test-vectors/auth_ok_base.msgpack");
const AUTH_OK_HINTED: &[u8] =
    include_bytes!("../../../../../../net/shamir-connect/test-vectors/auth_ok_hinted.msgpack");

/// Production-serializer bytes: the base (no hints) `auth_ok` frame
/// drains to exactly the end of the slice.
#[test]
fn walker_drains_production_auth_ok_base_frame() {
    decode_auth_ok_frame(AUTH_OK_BASE).expect("base auth_ok frame fully consumed");
}

/// Production-serializer bytes with rotation + KDF-upgrade hint slots
/// filled: still no trailing bytes after the 11-slot array.
#[test]
fn walker_drains_production_auth_ok_hinted_frame() {
    decode_auth_ok_frame(AUTH_OK_HINTED).expect("hinted auth_ok frame fully consumed");
}

/// First 8 slots of a well-formed `auth_ok` (signature/pubkey/ids as
/// BIN, expiry + ticket scalars). The version slot is built as the
/// announced `[min, max]` fixarray (0x92) a server emits once it
/// announces its supported query-language range.
fn auth_ok_head() -> Vec<u8> {
    let mut bytes = vec![0x9b]; // fixarray(11)
    bytes.extend_from_slice(&[0xc4, 0x20]); // bin8, 32
    bytes.extend_from_slice(&[0x01u8; 32]); // server_signature
    bytes.extend_from_slice(&[0xc4, 0x20]); // bin8, 32
    bytes.extend_from_slice(&[0x02u8; 32]); // server_pub_key
    bytes.extend_from_slice(&[0xc4, 0x40]); // bin8, 64
    bytes.extend_from_slice(&[0x03u8; 64]); // identity_sig
    bytes.extend_from_slice(&[0xc4, 0x20]); // bin8, 32
    bytes.extend_from_slice(&[0x04u8; 32]); // session_id
    bytes.push(0x01); // expires_at_ns
    bytes.extend_from_slice(&[0xc4, 0x00]); // bin8, 0: resumption_ticket
    bytes.push(0x00); // resumption_expires_at_ns
    bytes.extend_from_slice(&[0x92, 0x05, 0x05]); // [min, max] = [5, 5]
    bytes
}

/// The legacy shape: a scalar version slot must still drain (a server
/// that does not announce, or the committed production vectors).
#[test]
fn walker_drains_scalar_query_version_slot() {
    let mut bytes = auth_ok_head();
    // Replace the announced [min, max] pair with the legacy scalar.
    let head_len = bytes.len();
    bytes.truncate(head_len - 3);
    bytes.push(0x00); // server_query_version scalar
    bytes.extend_from_slice(&[0xc0; 3]); // rotation, KDF hint, dictionaries
    decode_auth_ok_frame(&bytes).expect("scalar version slot drains");
}

/// The tail slots may carry the full marker set the server can emit:
/// wide array (0xdc) with a float64 and a BIN16 inside, a snapshot
/// fixmap (6 numeric keys: str, str, BIN16, uint, bool, pair array)
/// like a real `RepoDictionarySnapshot`, and an ext8 blob.
#[test]
fn walker_skips_wide_array_map_bin_and_ext_tail_slots() {
    let mut bytes = auth_ok_head();
    // slot 8: array16(2) { float64, bin16(4) }
    bytes.extend_from_slice(&[0xdc, 0x00, 0x02, 0xcb]);
    bytes.extend_from_slice(&1.5f64.to_be_bytes());
    bytes.extend_from_slice(&[0xc5, 0x00, 0x04, 0xaa, 0xbb, 0xcc, 0xdd]);
    // slot 9: fixmap(6) — snapshot shape
    bytes.push(0x86);
    bytes.extend_from_slice(&[0x00, 0xa4]);
    bytes.extend_from_slice(b"main"); // 0: database
    bytes.extend_from_slice(&[0x01, 0xa2]);
    bytes.extend_from_slice(b"r1"); // 1: repo
    bytes.extend_from_slice(&[0x02, 0xc4, 0x10]); // 2: BIN16 incarnation
    bytes.extend_from_slice(&[0x11u8; 16]);
    bytes.extend_from_slice(&[0x03, 0xcf, 0, 0, 0, 0, 0, 0, 0, 0x09]); // 3: watermark, uint64
    bytes.extend_from_slice(&[0x04, 0xc3]); // 4: complete = true
    bytes.extend_from_slice(&[0x05, 0x91, 0x92, 0xcc, 0xc8, 0xa1]); // 5: entries fixarray(1)
                                                                    // of pair fixarray(2), id uint8
    bytes.push(b'x'); // entry field name
                      // slot 10: ext8, type 0, 2-byte payload
    bytes.extend_from_slice(&[0xc7, 0x02, 0x00, 0xde, 0xad]);
    decode_auth_ok_frame(&bytes)
        .expect("walker consumes wide array, snapshot map, bin and ext tail slots");
}

/// The walker's depth bound refuses runaway nesting instead of
/// recursing forever: 20 nested fixarrays exceed the depth floor.
#[test]
fn walker_refuses_depth_beyond_bound() {
    let mut bytes = auth_ok_head();
    bytes.extend(std::iter::repeat_n(0x91, 20)); // 20 nested fixarray(1)
    bytes.push(0xc0); // nil innermost
    let error =
        decode_auth_ok_frame(&bytes).expect_err("20-deep nesting must trip the walker depth bound");
    assert!(error.contains("depth bound"), "unexpected error: {error}");
}
