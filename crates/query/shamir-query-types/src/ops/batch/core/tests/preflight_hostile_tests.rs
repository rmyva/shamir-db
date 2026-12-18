//! Hostile-input tests for the untrusted-bytes numeric request entrance
//! `decode_db_request` (task #2166, brief 302). Every mutation is
//! asserted against a PRECISE expected error class (numeric raw-depth,
//! numeric cap, strict typed decode, or sniff), with declared-count
//! truncation distinguished from actual over-cap collections; a documented `Ok`
//! whose decoded value is verified is asserted for acceptances.

use crate::read::OpSlot;
use crate::wire::preflight::numeric_caps::{
    validate_numeric_request_caps, AliasCollection, NumericPreflightError,
};
use crate::wire::preflight::RequestDecodeError;
use crate::wire::DbRequest;
use rmp_serde::decode::Error as RmpError;

use shamir_types::types::value::QueryValue;

use super::preflight_harness::{
    compact_seed, compact_seed_with_bin, decode_typed, decoded_execute_matches, diag,
    dup_queries_wire, find_numeric_collection, find_numeric_value_pos, full_seed,
    inflate_collection, inflate_numeric_string_len, is_cap_refusal, nested_dup_queries_wire,
    over_cap_return_only_wire, reencode_matches, request_seed, seed_cases, stable_under_reencode,
    strbin_header_at, watched, StrBinKind, Xorshift, CAP,
};

/// The mutation byte table from the brief.
const REPLACEMENTS: [u8; 4] = [0x00, 0xff, 0x7f, 0x80];

/// Replacement stride for seeds LONGER than 512 bytes: strictly greater
/// than 512, per the brief. Seeds of at most 512 bytes use every offset.
const LONG_SEED_STRIDE: usize = 513;

/// Seeds at most this long get single-byte replacements at EVERY offset.
const FULL_SWEEP_MAX_LEN: usize = 512;

/// Pseudo-random hostile inputs: deterministic N chosen so the suite stays
/// near the brief's ~5-second budget.
const RANDOM_CASES: usize = 2000;

/// Fixed PRNG seed for the random sweep.
const RANDOM_SEED: u64 = 0x2166_3025_59c9;

/// Unwrap any refused verdict (preflight or typed decode), failing with
/// full diagnostics on acceptance.
pub(super) fn refused<T, E: std::fmt::Debug>(case: &str, bytes: &[u8], verdict: Result<T, E>) -> E {
    match verdict {
        Ok(_) => panic!(
            "expected a typed refusal, got Ok: {}",
            diag(case, None, None, bytes)
        ),
        Err(err) => err,
    }
}

fn is_queries_cap_refusal(error: &RequestDecodeError) -> bool {
    matches!(
        error,
        RequestDecodeError::NumericCaps(NumericPreflightError::AliasCapExceeded(
            AliasCollection::Queries
        ))
    )
}

fn is_return_only_cap_refusal(error: &RequestDecodeError) -> bool {
    matches!(
        error,
        RequestDecodeError::NumericCaps(NumericPreflightError::AliasCapExceeded(
            AliasCollection::ReturnOnly
        ))
    )
}

/// Each single-byte replacement and pseudo-random input is checked against
/// the explicitly documented refusal classes for the numeric entrance.
/// The size invariant excludes both the 1000-entry cap and
/// `MAX_RAW_WIRE_DEPTH = 256` from these sweep inputs.
fn assert_sweep_refusal_class(case: &str, err: &RequestDecodeError, bytes: &[u8]) {
    assert!(
        bytes.len() < CAP + 1,
        "sweep input must be shorter than CAP + 1 = {} bytes: {}",
        CAP + 1,
        diag(case, None, None, bytes),
    );
    assert!(
        bytes.len() < crate::wire::preflight::raw_cursor::MAX_RAW_WIRE_DEPTH,
        "sweep input cannot reach MAX_RAW_WIRE_DEPTH: {}",
        diag(case, None, None, bytes),
    );
    match err {
        RequestDecodeError::NumericDepth(
            crate::wire::preflight::raw_cursor::RawCursorError::Truncated,
        ) => {}
        RequestDecodeError::NumericDepth(
            crate::wire::preflight::raw_cursor::RawCursorError::Malformed,
        ) => {}
        RequestDecodeError::NumericDepth(
            crate::wire::preflight::raw_cursor::RawCursorError::DepthExceeded,
        ) => unreachable!(
            "MAX_RAW_WIRE_DEPTH is unreachable in this sweep: {}",
            diag(case, None, None, bytes)
        ),
        // The named path can legitimately be selected for random data: the
        // root sniff classifies ANY map whose FIRST key marker is a fixstr
        // (0xa0..=0xbf) or str8/16/32 (root_sniff.rs) as Named, and a random
        // tiny body frequently starts with such bytes. Permit the named
        // non-cap classes, but NEVER a named cap error (checked by the
        // dedicated `is_cap_refusal` predicate on the nested Rmp error) and
        // never a named DepthExceeded (same <256-byte invariant).
        RequestDecodeError::NamedDepth(
            crate::wire::preflight::raw_cursor::RawCursorError::DepthExceeded,
        ) => unreachable!(
            "MAX_RAW_WIRE_DEPTH is unreachable in this sweep: {}",
            diag(case, None, None, bytes)
        ),
        RequestDecodeError::NamedDepth(_) => {}
        RequestDecodeError::NamedPreflight(error) | RequestDecodeError::NamedDecode(error) => {
            assert!(
                !is_cap_refusal(error),
                "cap refusal impossible for this sweep: {err:?}: {}",
                diag(case, None, None, bytes)
            );
        }
        // NumericCaps carries BOTH the cap class and raw structural classes
        // the walk classifies before typed decode (Malformed/Truncated, e.g.
        // a mutated root header declaring a second root entry). Only the cap
        // class is impossible for this sweep.
        RequestDecodeError::NumericCaps(NumericPreflightError::AliasCapExceeded(_)) => {
            panic!(
                "cap refusal impossible for this sweep: {err:?}: {}",
                diag(case, None, None, bytes)
            )
        }
        RequestDecodeError::NumericCaps(_) => {}
        RequestDecodeError::Sniff(_) | RequestDecodeError::NumericDecode(_) => {}
    }
}

/// Agreement oracle for an ACCEPTED verdict: the typed decoder must agree —
/// either a typed Ok whose decoded value is stable under re-encoding
/// (decoded values compared field-by-field, canonical bytes separately), or
/// a typed refusal. Every decode runs under its own named watchdog.
fn assert_accepted_agreement(case: &str, bytes: &[u8]) {
    let typed = watched(&format!("{case}/typed"), bytes, decode_typed);
    match typed {
        Ok(_) => assert!(
            watched(&format!("{case}/stability"), bytes, stable_under_reencode),
            "an accepted verdict must decode to a value stable under re-encode: {}",
            diag(case, None, None, bytes),
        ),
        Err(err) => match &err {
            // A cap error on the direct fields after a preflight ACCEPTANCE
            // means the preflight and the typed decoder disagree about the
            // capped collections — always a failure.
            RmpError::Syntax(msg) if msg.contains("decode cap") => panic!(
                "preflight accepted but the typed decoder cap-refused (disagreement), \
                 got {err:?}: {}",
                diag(case, None, None, bytes),
            ),
            // Specifically permitted non-cap classes, each an explicit arm
            // with its documented reason.
            RmpError::InvalidMarkerRead(_) | RmpError::InvalidDataRead(_) => {} // structural
            // Non-cap `Syntax` is a DOCUMENTED SEMANTIC DTO refusal, not a
            // structural disagreement: serde `custom` errors raised by the
            // DTO's own typed-domain checks (unknown isolation/durability/
            // visibility strings, `deny_unknown_fields`, enum-string
            // refusals) surface through rmp-serde as `Syntax`. The cap case
            // is separately excluded above; only this semantic class is
            // permitted here.
            RmpError::Syntax(_) => {}          // semantic
            RmpError::DepthLimitExceeded => {} // nesting
            RmpError::LengthMismatch(_) | RmpError::TypeMismatch(_) => {} // shape
            RmpError::OutOfRange | RmpError::Utf8Error(_) | RmpError::Uncategorized(_) => {}
        },
    }
}

#[test]
fn q302_seed_control_preflight_decoded_value_canonical_bytes_and_stability() {
    for (name, seed, producer) in seed_cases() {
        let ok = watched(name, &seed, |bytes| {
            crate::wire::preflight::decode_db_request(bytes).map(|_| ())
        });
        assert!(
            ok.is_ok(),
            "a semantically correct numeric request seed must pass preflight: {}",
            diag(name, None, None, &seed),
        );
        assert!(
            watched(&format!("{name}/value"), &seed, move |bytes| {
                decoded_execute_matches(bytes, &producer)
            }),
            "seed must decode to the actual producer DbRequest value: {}",
            diag(name, None, None, &seed),
        );
        assert!(
            watched(&format!("{name}/canonical"), &seed, reencode_matches),
            "seed must be canonical numeric wire bytes: {}",
            diag(name, None, None, &seed),
        );
        assert!(
            watched(&format!("{name}/stability"), &seed, stable_under_reencode),
            "seed must be stable under numeric decode/encode/decode: {}",
            diag(name, None, None, &seed),
        );
    }
}

/// Self-check for the structural locator: on a real producer seed carrying
/// the capped collections, `find_collection` must locate each one by
/// PARSING the MessagePack structure (never scanning raw bytes), with the
/// correct container kind and declared count. Retired tombstone members
/// 11/12 (design FK1 §B) are never emitted, so the third map is `limits`.
#[test]
fn q302_structural_locator_self_check_on_producer_seed() {
    let seed = full_seed();
    let queries = find_numeric_collection(&seed, &[2, 2, 7]).unwrap_or_else(|| {
        panic!(
            "batch.queries must be located by structural parse: {}",
            diag("q302_locator/queries", None, None, &seed)
        )
    });
    assert!(queries.is_map, "batch.queries must parse as a map");
    assert_eq!(
        queries.declared, 2,
        "producer queries map declares 2 entries"
    );
    let return_only = find_numeric_collection(&seed, &[2, 2, 9]).unwrap_or_else(|| {
        panic!(
            "batch.return_only must be located by structural parse: {}",
            diag("q302_locator/return_only", None, None, &seed)
        )
    });
    assert!(
        !return_only.is_map,
        "batch.return_only must parse as an array"
    );
    assert_eq!(
        return_only.declared, 2,
        "producer return_only declares 2 items"
    );
    let limits = find_numeric_collection(&seed, &[2, 2, 10]).unwrap_or_else(|| {
        panic!(
            "batch.limits must be located by structural parse: {}",
            diag("q302_locator/limits", None, None, &seed)
        )
    });
    assert!(limits.is_map, "batch.limits must parse as a map");
    assert_eq!(
        limits.declared, 10,
        "producer limits declares the ten default limit members"
    );
    assert!(
        find_numeric_collection(&seed, &[2, 2, 11]).is_none()
            && find_numeric_collection(&seed, &[2, 2, 12]).is_none(),
        "retired members 11/12 must never appear on the numeric wire"
    );
}

#[test]
fn q302_empty_input_typed_refusal_and_repeatable_no_state() {
    let err = refused(
        "q302_empty_input",
        &[],
        watched("q302_empty_input", &[], |bytes| {
            crate::wire::preflight::decode_db_request(bytes).map(|_| ())
        }),
    );
    assert!(
        matches!(
            err,
            RequestDecodeError::Sniff(
                crate::wire::preflight::root_sniff::RootSniffError::EmptyBody,
            )
        ),
        "empty input must be classified by the root sniff, got {err:?}"
    );
    // State oracle: `decode_db_request` is a pure byte function;
    // there is no externally observable state (nothing published, no
    // reservation, no state machine), so the available oracles are an
    // identical repeated refusal and continued usability on valid bytes.
    // The post-refusal repeat also decodes under a named watchdog.
    let again = refused(
        "q302_empty_input/repeat",
        &[],
        watched("q302_empty_input/repeat", &[], |bytes| {
            crate::wire::preflight::decode_db_request(bytes).map(|_| ())
        }),
    );
    assert!(
        std::mem::discriminant(&err) == std::mem::discriminant(&again),
        "repeated empty-input calls must give the same error variant"
    );
    let valid = request_seed();
    assert!(
        watched("q302_empty_input/after_refusal", &valid, |bytes| {
            crate::wire::preflight::decode_db_request(bytes).map(|_| ())
        })
        .is_ok(),
        "the preflight must stay usable after a refusal: {}",
        diag("q302_empty_input/after_refusal", None, None, &valid),
    );
}

#[test]
fn q302_every_proper_prefix_terminates_typed() {
    let mut cases = 0;
    for (name, seed, _producer) in seed_cases() {
        // 0..seed.len() covers exactly the PROPER prefixes; the full input
        // is never fed to this sweep.
        for end in 0..seed.len() {
            let prefix = &seed[..end];
            let case = format!("{name}/prefix/off={end}");
            let verdict = watched(&case, prefix, |bytes| {
                crate::wire::preflight::decode_db_request(bytes).map(|_| ())
            });
            match verdict {
                Ok(()) => panic!(
                    "a proper prefix of a canonical single-value encoding cannot be a \
                     complete value and must be refused: {}",
                    diag(&case, None, None, prefix)
                ),
                Err(err) => match &err {
                    // An incomplete root header is rejected by sniff; once
                    // sniff can classify the root, the raw walk catches EOF.
                    RequestDecodeError::Sniff(
                        crate::wire::preflight::root_sniff::RootSniffError::EmptyBody
                        | crate::wire::preflight::root_sniff::RootSniffError::TruncatedHeader,
                    )
                    | RequestDecodeError::NumericDepth(
                        crate::wire::preflight::raw_cursor::RawCursorError::Truncated,
                    ) => {}
                    other => panic!(
                        "proper prefix must be refused by sniff or raw truncation, \
                         got {other:?}: {}",
                        diag(&case, None, None, prefix)
                    ),
                },
            }
            cases += 1;
        }
    }
    assert!(cases > 0, "prefix sweep must run cases");
}

#[test]
fn q302_single_byte_replacements_terminate_and_agree_with_typed_decode() {
    let mut cases = 0;
    for (name, seed, _producer) in seed_cases() {
        let stride = if seed.len() <= FULL_SWEEP_MAX_LEN {
            1
        } else {
            LONG_SEED_STRIDE
        };
        for offset in (0..seed.len()).step_by(stride) {
            for byte in REPLACEMENTS {
                if seed[offset] == byte {
                    continue; // a "flip" that does not change the byte
                }
                let mut mutated = seed.clone();
                mutated[offset] = byte;
                let case = format!("{name}/replace/off={offset}/byte={byte:#04x}");
                let verdict = watched(&case, &mutated, |bytes| {
                    crate::wire::preflight::decode_db_request(bytes).map(|_| ())
                });
                match verdict {
                    Ok(()) => assert_accepted_agreement(&case, &mutated),
                    Err(err) => assert_sweep_refusal_class(&case, &err, &mutated),
                }
                cases += 1;
            }
        }
    }
    assert!(cases > 0, "replacement sweep must run cases");
}

/// declared-length inflation uses the request entrance; BIN8's unknown
/// numeric member is structurally valid but unsupported by typed decode.
///
/// Targets are structurally located in COMPACT VALID request producers
/// (`compact_seed` / `compact_seed_with_bin`, real DTO encodings whose
/// empty late fields make the selected values short-tailed), never
/// raw-scanned:
/// - str8/str16/str32 target the live Execute `db` string (member 1);
///   every rewritten declared length = remaining+1 runs exactly one byte
///   past end-of-input, so the raw walk reports `Truncated` regardless of
///   the target's position.
/// - bin16/bin32 target `batch.id` carrying a real encoder-emitted bin
///   payload (`QueryValue::Bin` → `serialize_bytes` → bin16/bin32);
///   declared = remaining+1 fits u16/u32 because the compact producer keeps
///   the tail after `id` far below 65535 bytes.
/// - bin8 targets `tail_bin`, a REAL request-level unknown key appended as
///   the LAST wire pair of a compact valid seed
///   ([`compact_seed_with_bin8_tail`]): the seed's root map header is
///   parsed, its declared count is raised by one, and the pair body of an
///   encoder-serialized one-entry `TMap<String, QueryValue>` with value
///   `QueryValue::Bin` (real encoder-emitted bin8, 16 bytes) is appended.
///   The preflight recognizes the real `batch` and skips the final unknown
///   `tail_bin` via `IgnoredAny`, reaching the bin8 value at end-of-input,
///   so declared = remaining+1 = 17 fits bin8's u8 width exactly.
///
/// Every exercised case asserts the SELF-CHECK that the parsed (real
/// marker parsing via `strbin_header_at`) rewritten header declares a
/// length STRICTLY GREATER than the remaining body bytes.
#[test]
fn q302_string_and_bin_declared_length_inflation_refused_structurally() {
    // Validity control: the compact producers are real requests the
    // preflight accepts before any rewrite.
    let str_body = compact_seed();
    assert!(
        watched("q302_strlen/valid_control", &str_body, |bytes| {
            crate::wire::preflight::decode_db_request(bytes).map(|_| ())
        })
        .is_ok(),
        "the compact valid producer must pass the preflight: {}",
        diag("q302_strlen/valid_control", None, None, &str_body),
    );
    let bin16_body = compact_seed_with_bin(1024); // encoder emits bin16 (>255)
    let bin32_body = compact_seed_with_bin(65_536 + 8); // encoder emits bin32 (>65535)
                                                        // The appended-tail bin8 producer is itself a valid request the
                                                        // preflight accepts before any rewrite (real `batch` recognized, the
                                                        // final unknown `tail_bin` skipped via `IgnoredAny`).
                                                        // Numeric Execute extension member 3. Keep it final so the structural
                                                        // preflight reaches its BIN8 value after the batch member.
    let execute_header = find_numeric_collection(&str_body, &[2]).expect("Execute payload map");
    let new_declared = execute_header
        .declared
        .checked_add(1)
        .and_then(|declared| u32::try_from(declared).ok())
        .expect("Execute member count fits u32");
    let mut bin8_body = inflate_collection(&str_body, &execute_header, new_declared)
        .expect("increase numeric Execute member count");
    rmp::encode::write_uint(&mut bin8_body, 3).expect("encode unknown numeric member id");
    bin8_body.extend_from_slice(
        &crate::wire::codec::wire_encode(&QueryValue::Bin(vec![0xa5; 16]))
            .expect("encode BIN8 value"),
    );
    assert!(
        watched("q302_strlen/bin8_raw_valid", &bin8_body, |bytes| {
            validate_numeric_request_caps(bytes)
        })
        .is_ok(),
        "standalone raw+numeric preflight must structurally accept the unknown member: {}",
        diag("q302_strlen/bin8_raw_valid", None, None, &bin8_body),
    );
    let bin8_sniffed = watched(
        "q302_strlen/bin8_numeric_decode_refusal",
        &bin8_body,
        |bytes| crate::wire::preflight::decode_db_request(bytes).map(|_| ()),
    );
    assert!(
        matches!(bin8_sniffed, Err(RequestDecodeError::NumericDecode(_))),
        "the request entrance must reach strict numeric decode and refuse the unknown member: {bin8_sniffed:?}"
    );
    // The retired members 11/12 are never emitted, so the inflated STR is
    // the live Execute `db` string (member 1): admitted, always present,
    // and a real string value on the wire.
    for (name, body, path, kind) in [
        ("str8", &str_body, &[2u64, 1][..], StrBinKind::Str8),
        ("str16", &str_body, &[2u64, 1][..], StrBinKind::Str16),
        ("str32", &str_body, &[2u64, 1][..], StrBinKind::Str32),
        ("bin8", &bin8_body, &[2u64, 3][..], StrBinKind::Bin8),
        ("bin16", &bin16_body, &[2u64, 2, 0][..], StrBinKind::Bin16),
        ("bin32", &bin32_body, &[2u64, 2, 0][..], StrBinKind::Bin32),
    ] {
        let pos = find_numeric_value_pos(body, path).expect("target value located structurally");
        let inflated = inflate_numeric_string_len(body, path, kind)
            .expect("declared length must fit the selected header width");
        // SELF-CHECK: parse the rewritten header back out of the output
        // bytes (real marker parsing) and require declared > remaining.
        let (declared, hdr_len) = strbin_header_at(&inflated, pos).unwrap_or_else(|| {
            panic!(
                "rewritten header must parse: {}",
                diag(&format!("q302_strlen/{name}"), None, None, &inflated)
            )
        });
        let remaining_after = inflated.len() - pos - hdr_len;
        assert!(
            declared > remaining_after as u64,
            "rewritten {name} header must declare {declared} > {remaining_after} remaining \
             bytes: {}",
            diag(&format!("q302_strlen/{name}"), None, None, &inflated),
        );
        let case = format!("q302_strlen/{name}");
        let err = refused(
            &case,
            &inflated,
            watched(&case, &inflated, |bytes| {
                crate::wire::preflight::decode_db_request(bytes).map(|_| ())
            }),
        );
        assert!(
            matches!(
                err,
                RequestDecodeError::NumericDepth(
                    crate::wire::preflight::raw_cursor::RawCursorError::Truncated
                )
            ),
            "a declared string/binary length beyond the remaining bytes must be a \
             truncated-wire InvalidDataRead refusal, got {err:?}: {}",
            diag(&case, None, None, &inflated),
        );
        let typed = refused(
            &format!("{case}/typed"),
            &inflated,
            watched(&format!("{case}/typed"), &inflated, decode_typed),
        );
        if name == "bin8" {
            assert!(
                matches!(typed, RmpError::Syntax(_)),
                "typed numeric Execute decoder must reject the unknown member id, got {typed:?}: {}",
                diag(&case, None, None, &inflated),
            );
        } else {
            assert!(
                matches!(typed, RmpError::InvalidDataRead(_)),
                "typed decode must refuse the inflated length with InvalidDataRead, got {typed:?}: {}",
                diag(&case, None, None, &inflated),
            );
        }
    }
}

#[test]
fn q302_huge_duplicate_map_and_alias_array_terminate_fast() {
    let huge = 100_000;
    let dup = dup_queries_wire(huge);
    let err = refused(
        "q302_dup_map_100k",
        &dup,
        watched("q302_dup_map_100k", &dup, |bytes| {
            crate::wire::preflight::decode_db_request(bytes).map(|_| ())
        }),
    );
    assert!(
        is_queries_cap_refusal(&err),
        "expected the cap refusal, got {err:?}: {}",
        diag("q302_dup_map_100k", None, None, &dup),
    );
    // Agreement oracle for the duplicate-map case: the top-level
    // `BatchRequest.queries` is `TMap<OpSlot, QueryEntry>` WITHOUT a
    // `capped_map` visitor (only `return_only` and `interner_epochs` are
    // capped in batch_request.rs), and TMap's own deserialize COLLAPSES
    // duplicate keys. The typed decode therefore accepts the hostile wire
    // and yields ONE collapsed query — this is exactly why the raw
    // preflight cap is the network boundary (see also the nested-batch
    // note in decode_caps.rs). The refusal assertion belongs ONLY to the
    // numeric `decode_db_request` entrance above.
    let typed = watched("q302_dup_map_100k/typed", &dup, decode_typed);
    let DbRequest::Execute { batch, .. } = typed.unwrap_or_else(|err| {
        panic!(
            "typed decode collapses the huge duplicate-key queries map and accepts: {err:?}: {}",
            diag("q302_dup_map_100k/typed", None, None, &dup),
        )
    }) else {
        panic!("q302_dup_map_100k/typed must decode to DbRequest::Execute");
    };
    assert_eq!(
        batch.queries.len(),
        1,
        "all 100k duplicate wire keys collapse to a single slot: {}",
        diag("q302_dup_map_100k/typed", None, None, &dup),
    );
    assert!(
        batch.queries.contains_key(&OpSlot(1)),
        "the surviving collapsed key must be the duplicated OpSlot(1): {}",
        diag("q302_dup_map_100k/typed", None, None, &dup),
    );

    let array = over_cap_return_only_wire(huge);
    let err = refused(
        "q302_alias_array_100k",
        &array,
        watched("q302_alias_array_100k", &array, |bytes| {
            crate::wire::preflight::decode_db_request(bytes).map(|_| ())
        }),
    );
    assert!(
        is_return_only_cap_refusal(&err),
        "expected the cap refusal, got {err:?}: {}",
        diag("q302_alias_array_100k", None, None, &array),
    );
    // Agreement oracle for the alias-array refusal: decode_caps.rs
    // SeqCollector (:112-123) refuses the over-cap sequence too.
    let typed = refused(
        "q302_alias_array_100k/typed",
        &array,
        watched("q302_alias_array_100k/typed", &array, decode_typed),
    );
    assert!(
        is_cap_refusal(&typed),
        "typed refusal must be the cap error, got {typed:?}: {}",
        diag("q302_alias_array_100k/typed", None, None, &array),
    );

    // Exactly-at-cap duplicate control: the raw preflight counts WIRE
    // entries and accepts; the typed decode then collapses duplicates
    // (documented in decode_caps.rs:49-51), so this is the documented
    // divergence, not a defect. The typed decode runs under the watchdog.
    let at_cap = dup_queries_wire(CAP);
    let ok = watched("q302_dup_map_at_cap", &at_cap, |bytes| {
        crate::wire::preflight::decode_db_request(bytes).map(|_| ())
    });
    assert!(
        ok.is_ok(),
        "exactly CAP duplicate wire entries pass the preflight: {}",
        diag("q302_dup_map_at_cap", None, None, &at_cap),
    );
    assert!(
        watched("q302_dup_map_at_cap/typed", &at_cap, decode_typed).is_ok(),
        "typed decode collapses the at-cap duplicates and accepts: {}",
        diag("q302_dup_map_at_cap/typed", None, None, &at_cap),
    );
}

/// Nested duplicate-alias behavior (decode_caps.rs:11-16,
/// ops/batch/ops/batch_op.rs:398-425): an actual request whose NESTED
/// sub-batch carries 1001 identical wire keys. The raw preflight walks
/// Shape::Op → "batch" → Shape::Batch → queries and rejects at its raw
/// wire counter (1001 > 1000). Typed decoding buffers the nested `BatchOp`
/// through `QueryValue` (batch_op.rs:398-425), whose STRICT map decode
/// (shamir-types value.rs insert_strict) refuses a duplicate key outright —
/// the buffering window can never collapse duplicates into an accepted
/// value, so preflight and typed decode AGREE on refusal (different error
/// classes: cap vs duplicate-key `Syntax`).
#[test]
fn q302_nested_duplicate_alias_preflight_and_typed_decode_both_refuse() {
    let wire = nested_dup_queries_wire(CAP + 1);
    let case = "q302_nested_dup_1001";
    let err = refused(
        case,
        &wire,
        watched(case, &wire, |bytes| {
            crate::wire::preflight::decode_db_request(bytes).map(|_| ())
        }),
    );
    assert!(
        is_queries_cap_refusal(&err),
        "the preflight must reject the nested duplicates at its raw wire counter, \
         got {err:?}: {}",
        diag(case, None, None, &wire),
    );
    // Typed decode: the buffered QueryValue's strict map decode refuses
    // the duplicate key before any collapse — the refusal must be the
    // duplicate-key Syntax error, NOT a cap error (the typed cap is not
    // what fires here; asserting the precise class keeps the agreement
    // oracle meaningful).
    let typed_err = refused(
        &format!("{case}/typed"),
        &wire,
        watched(&format!("{case}/typed"), &wire, decode_typed),
    );
    assert!(
        matches!(typed_err, RmpError::Syntax(_)),
        "the typed refusal must be the strict duplicate-key error, not the \
         typed cap (preflight and typed decode disagree otherwise): {typed_err:?}: {}",
        diag(case, None, None, &wire),
    );
    let RmpError::Syntax(msg) = &typed_err else {
        panic!(
            "the duplicate-key refusal must surface as Syntax: {typed_err:?}: {}",
            diag(case, None, None, &wire)
        );
    };
    assert!(
        msg.contains("duplicate map key"),
        "the typed refusal must name the duplicate key (insert_strict): {typed_err:?}: {}",
        diag(case, None, None, &wire),
    );
}

#[test]
fn q302_pseudo_random_inputs_each_under_named_watchdog() {
    let mut rng = Xorshift::new(RANDOM_SEED);
    let mut cases = 0;
    for i in 0..RANDOM_CASES {
        let len = usize::try_from(rng.next_u64() % 96).expect("bounded length") + 1;
        let mut bytes = vec![0u8; len];
        rng.fill(&mut bytes);
        let case = format!("q302_random/case={i}");
        // Each pseudo-random input runs under its OWN watchdog with its own
        // diagnostic; N is deterministic (fixed seed, fixed length rule).
        let verdict = watched(&case, &bytes, |input| {
            crate::wire::preflight::decode_db_request(input).map(|_| ())
        });
        match verdict {
            Err(err) => assert_sweep_refusal_class(&case, &err, &bytes),
            Ok(()) => assert_accepted_agreement(&case, &bytes),
        }
        cases += 1;
    }
    assert_eq!(
        cases, RANDOM_CASES,
        "the deterministic sweep must be complete"
    );
}

/// Trailing bytes are rejected by the numeric entrance's whole-body raw walk
/// as malformed before caps or typed decode; the standalone combined
/// raw+numeric-caps validator likewise rejects trailing bytes. The trailing
/// value is generated by this crate's serializer.
#[test]
fn q302_trailing_bytes_are_left_to_the_entrance_raw_walk() {
    let seed = request_seed();
    let mut with_trailing = seed.clone();
    let trailing = crate::wire::codec::wire_encode(&QueryValue::Null)
        .expect("this crate's serializer produces the trailing value");
    with_trailing.extend_from_slice(&trailing);
    let raw_preflight = watched(
        "q302_trailing_bytes_raw_preflight",
        &with_trailing,
        validate_numeric_request_caps,
    );
    assert!(
        matches!(raw_preflight, Err(NumericPreflightError::Malformed)),
        "standalone numeric caps validator must reject trailing data as malformed, got {raw_preflight:?}"
    );
    let entrance = watched("q302_trailing_bytes_entrance", &with_trailing, |bytes| {
        crate::wire::preflight::decode_db_request(bytes).map(|_| ())
    });
    assert!(
        matches!(
            entrance,
            Err(RequestDecodeError::NumericDepth(
                crate::wire::preflight::raw_cursor::RawCursorError::Malformed
            ))
        ),
        "the request entrance must refuse trailing bytes as malformed raw structure, got {entrance:?}: {}",
        diag("q302_trailing_bytes_entrance", None, None, &with_trailing),
    );
}
