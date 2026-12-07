//! Hostile FINISH inputs against the bounded wire parser.

use super::support::{
    arm_allocation_counting, assert_finish_full_value, assert_finish_refused,
    assert_finish_refused_ctx, canonical_finish, collected_allocation_bytes, field_value,
    finish_bin_fields, finish_seed, finish_seeds_one_bin_field_last, mutation_context,
    mutation_context_bytes, outer_map_entries, outer_map_value, prefix_context, run_case,
    run_case_ctx, Xorshift, FINISH_ID, FINISH_PROOF,
};
use crate::http_login::wire::{FinishRequest, WireError};
use serde_bytes::Bytes;

/// Input byte values used for every-offset replacement cases.
const REPLACEMENTS: [u8; 4] = [0x00, 0x7f, 0x80, 0xff];

#[derive(serde::Serialize)]
struct FinishBody<'a> {
    protocol_version: u8,
    handshake_id: &'a Bytes,
    client_proof: &'a Bytes,
}

/// Accepted control: the typed fixture serialized by the real named MessagePack
/// encoder decodes to the fixture values and matches the canonical bytes.
#[test]
fn finish_accepted_control_matches_named_encoder_and_canonical_bytes() {
    let seed = rmp_serde::to_vec_named(&FinishBody {
        protocol_version: 1,
        handshake_id: Bytes::new(&FINISH_ID),
        client_proof: Bytes::new(&FINISH_PROOF),
    })
    .expect("named finish encoding");
    assert_eq!(seed, canonical_finish(&FINISH_ID, &FINISH_PROOF));
    run_case("finish accepted control", &seed, || {
        let request = FinishRequest::parse(&seed).expect("accepted finish");
        assert_eq!(&request.handshake_id, &FINISH_ID);
        assert_eq!(&request.client_proof, &FINISH_PROOF);
    });
}

/// Empty and every proper prefix of the accepted seed is refused.
#[test]
fn finish_refuses_empty_and_every_proper_prefix() {
    let seed = finish_seed();
    for end in 0..seed.len() {
        let prefix = &seed[..end];
        let context = prefix_context("finish prefix", prefix, end);
        run_case_ctx("finish prefix", prefix, &context, || {
            assert_finish_refused_ctx(prefix, &context)
        });
    }
}

/// Byte replacements 00/7f/80/ff at every offset: refused, or decoded values
/// exactly equal to the mutated fixture (only the two 32-byte field bodies).
#[test]
fn finish_replacements_only_accept_exact_field_mutations() {
    let seed = finish_seed();
    let (id_field, proof_field) = finish_bin_fields(&seed);
    for byte in REPLACEMENTS {
        for offset in 0..seed.len() {
            if seed[offset] == byte {
                // No-op replacement: identical input, nothing new covered.
                continue;
            }
            let mut mutated = seed.clone();
            mutated[offset] = byte;
            let input = mutated.clone();
            let context = mutation_context("finish replacement", &input, offset, byte);
            run_case_ctx("finish replacement", &input, &context, || {
                let in_id =
                    offset >= id_field.body_at && offset < id_field.body_at + id_field.body_len;
                let in_proof = offset >= proof_field.body_at
                    && offset < proof_field.body_at + proof_field.body_len;
                match FinishRequest::parse(&input) {
                    Err(WireError::Invalid) => {}
                    Ok(request) => {
                        assert!(
                            in_id || in_proof,
                            "unexpected acceptance outside field bodies ({context})"
                        );
                        let (mut expected_id, mut expected_proof) = (FINISH_ID, FINISH_PROOF);
                        if in_id {
                            expected_id[offset - id_field.body_at] = byte;
                        } else {
                            expected_proof[offset - proof_field.body_at] = byte;
                        }
                        assert_finish_full_value(&request, &expected_id, &expected_proof, &context);
                    }
                }
            });
        }
    }
}

/// Rewritten map headers: exact field counts, one-above counts, fixed-map
/// maximum, and u16::MAX/u32::MAX counts parsed from the real header.
#[test]
fn finish_refuses_rewritten_headers_and_counts() {
    let seed = finish_seed();
    let outer = outer_map_value(&seed);
    // (name, input, affected offset, replacement bytes)
    let mut cases: Vec<(&str, Vec<u8>, usize, Vec<u8>)> = Vec::new();
    for header in [
        vec![0x82],                         // one below the exact 3-pair count
        vec![0x84],                         // one above
        vec![0x8f],                         // fixed-map maximum
        vec![0xde, 0xff, 0xff],             // map16 u16::MAX
        vec![0xdf, 0xff, 0xff, 0xff, 0xff], // map32 u32::MAX
    ] {
        let mut input = seed.clone();
        input.splice(outer.offset..outer.body_offset, header.clone());
        cases.push(("finish outer map header", input, outer.offset, header));
    }
    // One byte above the accepted seed length (also trips the 256-byte cap).
    let mut above = seed.clone();
    above.push(0x00);
    cases.push((
        "finish one above seed length",
        above,
        seed.len(),
        vec![0x00],
    ));
    for (name, input, offset, bytes) in cases {
        let input = input.clone();
        let context = mutation_context_bytes(name, &input, offset, &bytes);
        run_case_ctx(name, &input, &context, || {
            assert_finish_refused_ctx(&input, &context)
        });
    }
}

/// Declared bin-length preflight on both FINISH bin headers. Each seed is a
/// typed reordered fixture with the targeted bin field LAST in the map, so the
/// rewritten header declares more bytes than the truncated input carries while
/// every required map field is still present: only a parser honoring the
/// declared length refuses (one that ignores it would decode the intact body,
/// complete the map, and accept). Header/body ranges come from the structural
/// scanner; bin8 can declare up to 255, bin16 up to u16::MAX, and bin32 up to
/// u32::MAX. Inputs stay
/// well below the 256-byte whole-body cap.
#[test]
fn finish_refuses_declared_bin_lengths_beyond_available_body() {
    let (id_seed, proof_seed) = finish_seeds_one_bin_field_last();
    // Accepted decode controls: each unmutated reordered seed parses to the
    // full fixture values, so the mutations below cannot refuse merely because
    // a seed is malformed.
    run_case("finish id-last accepted control", &id_seed, || {
        let request = FinishRequest::parse(&id_seed).expect("reordered finish control");
        assert_finish_full_value(
            &request,
            &FINISH_ID,
            &FINISH_PROOF,
            "finish id-last control",
        );
    });
    run_case("finish proof-last accepted control", &proof_seed, || {
        let request = FinishRequest::parse(&proof_seed).expect("reordered finish control");
        assert_finish_full_value(
            &request,
            &FINISH_ID,
            &FINISH_PROOF,
            "finish proof-last control",
        );
    });
    let (id_field, _) = finish_bin_fields(&id_seed);
    let (_, proof_field) = finish_bin_fields(&proof_seed);
    for (name, seed, field) in [
        ("finish id declared length", &id_seed, id_field),
        ("finish proof declared length", &proof_seed, proof_field),
    ] {
        assert_eq!(
            field.body_at + field.body_len,
            seed.len(),
            "target bin body must end the reordered seed (no trailing map fields)"
        );
        let body = &seed[field.body_range()];
        for header in [
            vec![
                0xc4,
                u8::try_from(field.body_len + 1).expect("short declared length"),
            ],
            vec![0xc4, 0xff],
            vec![0xc5, 0xff, 0xff],
            vec![0xc6, 0xff, 0xff, 0xff, 0xff],
        ] {
            let mut input = seed[..field.header_at].to_vec();
            input.extend_from_slice(&header);
            input.extend_from_slice(body);
            let context = mutation_context_bytes(name, &input, field.header_at, &header);
            run_case_ctx(name, &input, &context, || {
                assert_finish_refused_ctx(&input, &context)
            });
        }
    }
}

/// Fixed-field widths, version bounds, trailing bytes, unknown keys.
#[test]
fn finish_refuses_width_trailing_and_key_violations() {
    let seed = finish_seed();
    let outer = outer_map_value(&seed);
    let (id_field, proof_field) = finish_bin_fields(&seed);
    // (name, input, affected/insertion offset, replacement bytes)
    let mut cases: Vec<(&str, Vec<u8>, usize, Vec<u8>)> = Vec::new();

    for (name, field) in [
        ("finish id width", id_field),
        ("finish proof width", proof_field),
    ] {
        for length in [0_usize, 31, 33] {
            let mut input = seed.clone();
            // Replace the parsed bin header (marker + length byte) wholesale
            // with a 0xc4 header of the mutated length, then the parsed body.
            input.splice(
                field.header_at..field.body_at,
                [0xc4, u8::try_from(length).expect("short bin length")],
            );
            input.splice(field.body_range(), std::iter::repeat_n(0x09, length));
            cases.push((
                name,
                input,
                field.header_at,
                vec![0xc4, u8::try_from(length).expect("short bin length")],
            ));
        }
    }
    // protocol_version 256 via a wide unsigned encoding.
    let mut wide = seed.clone();
    let version = field_value(&outer_map_entries(&seed), "protocol_version");
    wide.splice(version.offset..version.body_offset, [0xcd, 0x00, 0x01]);
    cases.push((
        "finish version 256",
        wide,
        version.offset,
        vec![0xcd, 0x00, 0x01],
    ));
    // Unknown key appended with a bumped pair count.
    let mut unknown = seed.clone();
    let key = b"unknown";
    let mut extra = vec![0xa0 | u8::try_from(key.len()).expect("key length")];
    extra.extend_from_slice(key);
    extra.push(0x01);
    unknown.extend_from_slice(&extra);
    unknown.splice(outer.offset..outer.body_offset, [0x84]);
    cases.push(("finish unknown key", unknown, seed.len(), extra));
    // Duplicate `handshake_id` key.
    let mut duplicate = seed.clone();
    let mut repeated = vec![0xa5, b'h', b'a', b'n', b'd', b's'];
    repeated.extend_from_slice(b"hake_id");
    repeated.extend_from_slice(&[0xc4, 32]);
    repeated.extend_from_slice(&FINISH_ID);
    duplicate.extend_from_slice(&repeated);
    duplicate.splice(outer.offset..outer.body_offset, [0x84]);
    cases.push(("finish duplicate key", duplicate, seed.len(), repeated));
    // Trailing bytes after an otherwise complete map.
    for tail in [[0xc0], [0x01]] {
        let mut trailing = seed.clone();
        trailing.extend_from_slice(&tail);
        cases.push(("finish trailing byte", trailing, seed.len(), tail.to_vec()));
    }
    for (name, input, offset, bytes) in cases {
        let input = input.clone();
        let context = mutation_context_bytes(name, &input, offset, &bytes);
        run_case_ctx(name, &input, &context, || {
            assert_finish_refused_ctx(&input, &context)
        });
    }
}

/// The 256-byte FINISH cap (`finish_request.rs` size check) refuses a padded
/// body, and the counting allocator shows the cap is enforced before
/// allocation work.
#[test]
fn finish_size_cap_enforced_before_allocation() {
    let seed = finish_seed();
    let mut oversized = seed.clone();
    oversized.resize(257, 0x00);
    run_case("finish oversized", &oversized, || {
        arm_allocation_counting();
        let verdict = FinishRequest::parse(&oversized);
        let allocated = collected_allocation_bytes();
        assert!(
            matches!(verdict, Err(crate::http_login::wire::WireError::Invalid)),
            "oversized finish accepted"
        );
        assert_eq!(
            allocated, 0,
            "oversized finish allocated {allocated} bytes before refusing; \
             documented cap: FinishRequest::parse 256-byte entry check \
             (finish_request.rs:14-16)"
        );
    });
}

/// Deterministic pseudo-random inputs are refused; the count is chosen to add
/// well under five seconds of test runtime.
#[test]
fn finish_refuses_deterministic_random_inputs() {
    let mut prng = Xorshift::new(0x2146_0002);
    for _ in 0..3_000_u64 {
        let length = 1 + prng.next_len(256);
        let input = prng.bytes(length);
        run_case("finish random", &input, || {
            assert_finish_refused(&input);
        });
    }
}
