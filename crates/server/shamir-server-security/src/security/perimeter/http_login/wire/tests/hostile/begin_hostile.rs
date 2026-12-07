//! Hostile BEGIN inputs against the bounded wire parser.

use super::super::fixtures::{
    begin as encode_begin, fields as begin_fields, pair as encode_pair, valid_begin, BeginFields,
};
use super::support::{
    arm_allocation_counting, assert_begin_full_value, assert_begin_matches_fixture,
    assert_begin_refused, assert_begin_refused_ctx, begin_nonce_field, begin_seed,
    begin_seed_nonce_last, begin_seed_with_databases, begin_user_field, collected_allocation_bytes,
    field_value, map_entries_at, mutation_context, mutation_context_bytes, outer_map_entries,
    outer_map_value, prefix_context, run_case, run_case_ctx, Xorshift, BEGIN_NONCE,
};
use crate::http_login::wire::{BeginRequest, WireError};

/// Input byte values used for every-offset replacement cases.
const REPLACEMENTS: [u8; 4] = [0x00, 0x7f, 0x80, 0xff];

/// Accepted control: the named encoder's output decodes to the typed fixture
/// values and equals the crate fixture's canonical byte encoding.
#[test]
fn begin_accepted_control_matches_named_encoder_and_fixture() {
    let seed = begin_seed();
    // The fixture producer's valid control carries the same typed values as the
    // named seed (label "http-login"), so the canonical-byte comparison agrees.
    let canonical = valid_begin();
    assert_eq!(
        seed, canonical,
        "named encoder diverges from canonical fixture bytes"
    );
    run_case("begin accepted control", &seed, || {
        assert_begin_matches_fixture(&seed, &BEGIN_NONCE);
    });
    // The allowlist variant must decode to its two sorted database names.
    let scoped = begin_seed_with_databases(&["db-a", "db-b"]);
    run_case("begin accepted allowlist control", &scoped, || {
        let request = BeginRequest::parse(&scoped).expect("allowlist begin");
        // Every decoded field (user, nonce, label, mode, channels and both
        // database names) must equal the allowlist seed, not just the scope.
        assert_begin_full_value(
            &request,
            &BEGIN_NONCE,
            Some(&["db-a", "db-b"]),
            "begin accepted allowlist control",
        );
    });
}

/// Declared bin-length preflight on the BEGIN `client_nonce` header. The seed
/// is a typed reordered fixture with `client_nonce` LAST in the map, so the
/// rewritten header declares more bytes than the truncated input carries while
/// every required map field is still present: only a parser honoring the
/// declared length refuses here (one that ignores it would decode the intact
/// body, complete the map, and accept). The header/body ranges come from the
/// structural scanner; bin8 can declare up to 255, bin16 up to u16::MAX, and
/// bin32 up to u32::MAX.
#[test]
fn begin_refuses_declared_bin_lengths_beyond_available_body() {
    let seed = begin_seed_nonce_last();
    // Accepted decode control: the unmutated reordered seed parses to every
    // expected fixture value, so the mutation below cannot refuse merely
    // because the seed is malformed.
    run_case("begin nonce-last accepted control", &seed, || {
        let request = BeginRequest::parse(&seed).expect("reordered begin control");
        assert_begin_full_value(&request, &BEGIN_NONCE, None, "begin nonce-last control");
    });
    let nonce_field = begin_nonce_field(&seed);
    assert_eq!(
        nonce_field.body_at + nonce_field.body_len,
        seed.len(),
        "nonce body must end the reordered seed (no trailing map fields)"
    );
    let body = &seed[nonce_field.body_range()];
    for (name, header) in [
        (
            "begin nonce declared one above body",
            vec![
                0xc4,
                u8::try_from(nonce_field.body_len + 1).expect("short declared length"),
            ],
        ),
        ("begin nonce bin8 maximum declared length", vec![0xc4, 0xff]),
        (
            "begin nonce bin16 u16::MAX declared length",
            vec![0xc5, 0xff, 0xff],
        ),
        (
            "begin nonce bin32 u32::MAX declared length",
            vec![0xc6, 0xff, 0xff, 0xff, 0xff],
        ),
    ] {
        let mut input = seed[..nonce_field.header_at].to_vec();
        input.extend_from_slice(&header);
        input.extend_from_slice(body);
        let context = mutation_context_bytes(name, &input, nonce_field.header_at, &header);
        run_case_ctx(name, &input, &context, || {
            assert_begin_refused_ctx(&input, &context)
        });
    }
}

/// Empty and every proper prefix of the accepted seed is refused.
#[test]
fn begin_refuses_empty_and_every_proper_prefix() {
    let seed = begin_seed();
    for end in 0..seed.len() {
        let prefix = &seed[..end];
        let context = prefix_context("begin prefix", prefix, end);
        run_case_ctx("begin prefix", prefix, &context, || {
            assert_begin_refused_ctx(prefix, &context)
        });
    }
}

/// Byte replacements 00/7f/80/ff at every offset of one seed: refused with
/// the typed error, or the whole decoded value equals the seed with only the
/// corresponding nonce body byte changed. No-op replacements (seed byte equal
/// to the replacement) are skipped.
fn replacements_checked(name: &str, seed: &[u8], databases: Option<&[&str]>) {
    let nonce_field = begin_nonce_field(seed);
    for byte in REPLACEMENTS {
        for (offset, current) in seed.iter().enumerate() {
            if *current == byte {
                continue;
            }
            let mut mutated = seed.to_vec();
            mutated[offset] = byte;
            let input = mutated.clone();
            let context = mutation_context(name, &input, offset, byte);
            run_case_ctx(name, &input, &context, || {
                match BeginRequest::parse(&input) {
                    Err(WireError::Invalid) => {}
                    Ok(request) => {
                        let in_nonce = offset >= nonce_field.body_at
                            && offset < nonce_field.body_at + nonce_field.body_len;
                        assert!(
                            in_nonce,
                            "unexpected acceptance outside the nonce body ({context})"
                        );
                        let mut expected = BEGIN_NONCE;
                        expected[offset - nonce_field.body_at] = byte;
                        assert_begin_full_value(&request, &expected, databases, &context);
                    }
                }
            });
        }
    }
}

/// Byte replacements on the canonical seed.
#[test]
fn begin_replacements_only_accept_exact_nonce_mutations() {
    replacements_checked("begin replacement", &begin_seed(), None);
}

/// The allowlist seed gets the same coverage: every proper prefix refused,
/// and every non-no-op byte replacement refused or equal to the allowlist
/// seed with exactly one nonce body byte changed.
#[test]
fn begin_allowlist_prefixes_and_replacements() {
    let seed = begin_seed_with_databases(&["db-a", "db-b"]);
    for end in 0..seed.len() {
        let prefix = &seed[..end];
        let context = prefix_context("begin allowlist prefix", prefix, end);
        run_case_ctx("begin allowlist prefix", prefix, &context, || {
            assert_begin_refused_ctx(prefix, &context)
        });
    }
    replacements_checked(
        "begin allowlist replacement",
        &seed,
        Some(&["db-a", "db-b"]),
    );
}

/// Rewritten map/array headers: exact field counts, one-above counts, maximum
/// fixed and wide markers, and u16::MAX/u32::MAX counts.
#[test]
fn begin_refuses_rewritten_headers_and_counts() {
    let seed = begin_seed();
    let outer = outer_map_value(&seed);
    let entries = outer_map_entries(&seed);
    let token_value = field_value(&entries, "token");
    let scoped = begin_seed_with_databases(&["db-a", "db-b"]);

    // (name, input, affected offset, replacement bytes)
    let mut cases: Vec<(&str, Vec<u8>, usize, Vec<u8>)> = Vec::new();
    for header in [
        vec![0x86],                         // one above the exact 5-pair count
        vec![0x84],                         // one below
        vec![0x8f],                         // fixed-map maximum
        vec![0xde, 0xff, 0xff],             // map16 u16::MAX
        vec![0xdf, 0xff, 0xff, 0xff, 0xff], // map32 u32::MAX
    ] {
        let mut input = seed.clone();
        input.splice(outer.offset..outer.body_offset, header.clone());
        cases.push(("begin outer map header", input, outer.offset, header));
    }
    for header in [
        vec![0x85], // one above the exact 4-pair token map
        vec![0x83], // one below
        vec![0x8f], // fixed-map maximum
        vec![0xde, 0xff, 0xff],
        vec![0xdf, 0xff, 0xff, 0xff, 0xff],
    ] {
        let mut input = seed.clone();
        input.splice(token_value.offset..token_value.body_offset, header.clone());
        cases.push(("begin token map header", input, token_value.offset, header));
    }
    let scoped_entries = outer_map_entries(&scoped);
    let databases_value = field_value(
        &map_entries_at(&scoped, &field_value(&scoped_entries, "token")),
        "databases",
    );
    for header in [
        vec![0x93],                         // one above the exact 2-element array
        vec![0x91],                         // one below
        vec![0x9f],                         // fixed-array maximum
        vec![0xdc, 0xff, 0xff],             // array16 u16::MAX
        vec![0xdd, 0xff, 0xff, 0xff, 0xff], // array32 u32::MAX
        vec![0xdc, 0x00, 0x04],             // array16 exactly at the accepted maximum
    ] {
        let mut input = scoped.clone();
        input.splice(
            databases_value.offset..databases_value.body_offset,
            header.clone(),
        );
        cases.push((
            "begin database array header",
            input,
            databases_value.offset,
            header,
        ));
    }
    for (name, input, offset, bytes) in cases {
        let input = input.clone();
        let context = mutation_context_bytes(name, &input, offset, &bytes);
        run_case_ctx(name, &input, &context, || {
            assert_begin_refused_ctx(&input, &context)
        });
    }
}

/// Nesting beyond the documented reader depth of 3 (`reader.rs` depth check).
#[test]
fn begin_refuses_nesting_beyond_documented_depth() {
    // The token map's "label" value is a nested-array chain; the outer parse
    // walks it at depths 2..n, so depth 4 must be refused outright.
    let deep = |extra: usize| {
        let mut token = Vec::new();
        encode_pair(&mut token, "label", &nested_arrays(extra));
        encode_pair(
            &mut token,
            "mode",
            &[0xa9, b'r', b'e', b'a', b'd', b'_', b'o', b'n', b'l', b'y'],
        );
        encode_pair(&mut token, "channels", &[0xa4, b'r', b'e', b's', b't']);
        encode_pair(&mut token, "databases", &[0xc0]);
        let mut head = vec![0x84];
        head.extend_from_slice(&token);
        let data = begin_fields();
        encode_begin(BeginFields {
            token: &head,
            ..data
        })
    };
    for extra in [3_usize, 4, 12] {
        let input = deep(extra);
        run_case("begin nesting depth", &input, || {
            assert_begin_refused(&input)
        });
    }
}

fn nested_arrays(depth: usize) -> Vec<u8> {
    let mut out = vec![0x01_u8];
    for _ in 0..depth {
        out.insert(0, 0x91);
    }
    out
}

/// Fixed-field widths, trailing bytes, unknown keys and duplicate keys.
#[test]
fn begin_refuses_width_trailing_and_key_violations() {
    let seed = begin_seed();
    let outer = outer_map_value(&seed);
    let entries = outer_map_entries(&seed);
    let nonce_field = begin_nonce_field(&seed);
    let user_field = begin_user_field(&seed);
    // (name, input, affected/insertion offset, replacement bytes)
    let mut cases: Vec<(&str, Vec<u8>, usize, Vec<u8>)> = Vec::new();

    for length in [0_usize, 31, 33] {
        let mut input = seed.clone();
        // Replace the parsed bin header (marker plus length byte) wholesale
        // with a 0xc4 header of the mutated length, then the parsed body.
        input.splice(
            nonce_field.header_at..nonce_field.body_at,
            [0xc4, u8::try_from(length).expect("short bin length")],
        );
        input.splice(nonce_field.body_range(), std::iter::repeat_n(0x01, length));
        cases.push((
            "begin nonce width",
            input,
            nonce_field.header_at,
            vec![0xc4, u8::try_from(length).expect("short bin length")],
        ));
    }
    // protocol_version 256 via a wide unsigned encoding.
    let mut wide = seed.clone();
    let version = field_value(&entries, "protocol_version");
    wide.splice(version.offset..version.body_offset, [0xcd, 0x00, 0x01]);
    cases.push((
        "begin version 256",
        wide,
        version.offset,
        vec![0xcd, 0x00, 0x01],
    ));
    // binding_mode 4 (single-byte header rewrite at the parsed offset).
    let mut binding = seed.clone();
    let binding_value = field_value(&entries, "binding_mode");
    binding[binding_value.offset] = 0x04;
    cases.push(("begin binding 4", binding, binding_value.offset, vec![0x04]));
    // All-zero client nonce.
    let mut zeroed = seed.clone();
    zeroed[nonce_field.body_range()].fill(0x00);
    cases.push((
        "begin all-zero nonce",
        zeroed,
        nonce_field.body_at,
        vec![0x00],
    ));
    // 256-byte username: rewrite the parsed string header to str16 with a
    // declared length of 256 and exactly 256 body bytes, so the case targets
    // the username bound specifically.
    let mut long_user = seed[..user_field.header_at].to_vec();
    long_user.extend_from_slice(&[0xda, 0x01, 0x00]);
    long_user.extend(std::iter::repeat_n(b'a', 256));
    long_user.extend_from_slice(&seed[user_field.body_at + user_field.body_len..]);
    cases.push((
        "begin user 256 bytes",
        long_user,
        user_field.header_at,
        vec![0xda, 0x01, 0x00],
    ));
    // Empty username.
    let mut empty_user = seed.clone();
    empty_user.splice(
        user_field.header_at..user_field.body_at + user_field.body_len,
        [0xa0_u8],
    );
    cases.push((
        "begin empty user",
        empty_user,
        user_field.header_at,
        vec![0xa0],
    ));
    // Unknown key appended with a bumped pair count.
    let mut unknown = seed.clone();
    let mut extra = Vec::new();
    encode_pair(&mut extra, "unknown", &[0x01]);
    unknown.extend_from_slice(&extra);
    unknown.splice(outer.offset..outer.body_offset, [0x86]);
    cases.push(("begin unknown key", unknown, seed.len(), extra));
    // Duplicate `user` key.
    let mut duplicate = seed.clone();
    let mut repeated = Vec::new();
    encode_pair(&mut repeated, "user", &[0xa5, b'a', b'l', b'i', b'b', b'e']);
    duplicate.extend_from_slice(&repeated);
    duplicate.splice(outer.offset..outer.body_offset, [0x86]);
    cases.push(("begin duplicate key", duplicate, seed.len(), repeated));
    // Trailing bytes after an otherwise complete map.
    for tail in [[0xc0], [0x01], [0xa0]] {
        let mut trailing = seed.clone();
        trailing.extend_from_slice(&tail);
        cases.push(("begin trailing byte", trailing, seed.len(), tail.to_vec()));
    }
    // One byte above the accepted seed length is still a trailing byte.
    let mut above = seed.clone();
    above.push(0x00);
    cases.push(("begin one above seed length", above, seed.len(), vec![0x00]));

    for (name, input, offset, bytes) in cases {
        let input = input.clone();
        let context = mutation_context_bytes(name, &input, offset, &bytes);
        run_case_ctx(name, &input, &context, || {
            assert_begin_refused_ctx(&input, &context)
        });
    }
}

/// The 4,096-byte BEGIN cap (`begin_request.rs` size check) refuses a padded
/// body, and the counting allocator shows the cap is enforced before
/// allocation work.
#[test]
fn begin_size_cap_enforced_before_allocation() {
    let seed = begin_seed();
    let mut oversized = seed.clone();
    oversized.resize(4097, 0x00);
    run_case("begin oversized", &oversized, || {
        arm_allocation_counting();
        let verdict = BeginRequest::parse(&oversized);
        let allocated = collected_allocation_bytes();
        assert!(
            matches!(verdict, Err(crate::http_login::wire::WireError::Invalid)),
            "oversized begin accepted"
        );
        assert_eq!(
            allocated, 0,
            "oversized begin allocated {allocated} bytes before refusing; \
             documented cap: BeginRequest::parse 4096-byte entry check \
             (begin_request.rs:19-21)"
        );
    });
}

/// Deterministic pseudo-random inputs are refused (or, for a genuine oracle
/// break, fail loudly); the count is chosen to add well under five seconds.
#[test]
fn begin_refuses_deterministic_random_inputs() {
    let mut prng = Xorshift::new(0x2146_0001);
    for _ in 0..3_000_u64 {
        let length = 1 + prng.next_len(4096);
        let input = prng.bytes(length);
        run_case("begin random", &input, || {
            assert_begin_refused(&input);
        });
    }
}
