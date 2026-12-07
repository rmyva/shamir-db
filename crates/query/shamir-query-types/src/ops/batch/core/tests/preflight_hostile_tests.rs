//! Hostile-input tests for the untrusted-bytes preflight
//! `validate_request_alias_caps` (task #2166, brief 302). Every mutation is
//! asserted: typed refusal (checked by refusal CLASS — cap-kind `Syntax`
//! vs non-cap typed deserialize refusal — never bare Display) or a
//! documented `Ok` whose decoded value is verified. Exactly one red oracle
//! for a suspected production defect is kept failing on purpose and listed
//! in the lane report.

use rmp_serde::decode::Error as RmpError;

use shamir_types::types::value::QueryValue;

use crate::batch::BatchOp;
use crate::wire::DbRequest;

use super::preflight_harness::{
    compact_seed, compact_seed_with_bin, compact_seed_with_bin8_tail, decode_typed,
    decoded_execute_matches, depth_wire, diag, dup_queries_wire, find_collection, find_value_pos,
    full_seed, inflate_collection, inflate_string_len, is_cap_refusal, is_non_cap_refusal,
    is_typed_error, nested_dup_queries_wire, over_cap_epochs_wire, over_cap_queries_wire,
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

/// Deep-nesting depth far beyond rmp-serde's default 1024-frame limit.
const IGNORED_DEPTH: u32 = 10_000;

/// Allocation-call bound for the cap-refusal path. The global counting
/// allocator (src/read/tests/allocation_counter.rs:59, TLS bookkeeping at
/// :10-25, window at :51-56,70-81) counts alloc/alloc_zeroed/realloc CALLS
/// on the armed thread — NOT bytes. The bound below is derived from the
/// actual allocation CALL SITES reachable in the walk of THIS test body
/// (`over_cap_queries_wire(CAP + 1)`, whose entries are
/// `QueryEntry::from(ReadQuery::new("t"))`):
///
/// 1. Visited entries: the preflight refuses on the 1001st visited entry
///    (wire_preflight.rs:66-71), so at most CAP+1 = 1001 entries are ever
///    visited.
/// 2. Owned map keys: every `next_key::<String>()` allocates exactly one
///    `String` (wire_preflight.rs:33). Per visited queries entry the
///    `Shape::Op` visitor reads the entry's flattened op-map keys — a
///    serialized `QueryEntry` (flattened `ReadQuery`: from, select,
///    pagination, plus the conditional where/group_by/order_by,
///    count_total/temporal/with_version/explain keys, plus QueryEntry's
///    return_result/after/when/abort_on_skip, plus the "batch"/"for_each"
///    sub-batch keys) emits at most 17 wire keys, so at most 17 key
///    `String`s per visited entry. The `CappedMap` keys and every
///    `IgnoredAny` value allocate NOTHING: serde's `IgnoredAny` visitor
///    never buffers and rmp-serde reads string leaves by reference.
/// 3. Top-level request map: 4 owned keys ("op", "query_version", "db",
///    "batch") → 4 key `String` allocations, a constant.
/// 4. Error scaffolding: the refusal builds one dynamic message `String`
///    (`"decode cap exceeded: alias map"`, wire_preflight.rs:70) and
///    rmp-serde error variants each carry at most one heap `String`, so at
///    most 8 error-path `String`s in total — a small enumerated constant,
///    not a fudge factor.
///
/// Derived conservative ceiling: 17 * (CAP + 1) + 4 + 8 = 17029 calls.
///
/// Relation to the byte-side bound (kept separate): serde's
/// `serde::de::size_hint::cautious` and rmp-serde's 1 MiB preallocation
/// ceiling (MAX_PREALLOC_BYTES) bound how many BYTES a declared map/seq
/// length may cause a deserializer to RESERVE up front; they bound bytes,
/// not call counts. The 1000-entry decode cap additionally bounds the
/// number of VISITED entries, which is what bounds the CALL count asserted
/// here.
const MAX_ALLOC_CALLS: usize = 17 * (CAP + 1) + 4 + 8;

/// Unwrap any refused verdict (preflight or typed decode), failing with
/// full diagnostics on acceptance.
fn refused<T>(case: &str, bytes: &[u8], verdict: Result<T, RmpError>) -> RmpError {
    match verdict {
        Ok(_) => panic!(
            "expected a typed refusal, got Ok: {}",
            diag(case, None, None, bytes)
        ),
        Err(err) => err,
    }
}

/// Class oracle for a preflight refusal in a fuzz-style sweep: it must be
/// a typed error of a KNOWN class — the cap `Syntax` kind or a non-cap
/// typed deserialize refusal.
fn assert_refusal_class(case: &str, err: &RmpError, bytes: &[u8]) {
    assert!(
        is_cap_refusal(err) || is_non_cap_refusal(err),
        "refusal must be a cap-kind or non-cap typed deserialize refusal, got {err:?}: {}",
        diag(case, None, None, bytes),
    );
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
        Err(err) => assert!(
            is_non_cap_refusal(&err) || is_cap_refusal(&err),
            "typed decode of an accepted verdict must be a typed refusal, got {err:?}: {}",
            diag(case, None, None, bytes),
        ),
    }
}

#[test]
fn q302_seed_control_preflight_decoded_value_canonical_bytes_and_stability() {
    for (name, seed, producer) in seed_cases() {
        let ok = watched(name, &seed, |bytes| {
            crate::validate_request_alias_caps(bytes)
        });
        assert!(
            ok.is_ok(),
            "the crate's own seed must pass its preflight: {}",
            diag(name, None, None, &seed),
        );
        // Decoded VALUE per producer, canonical bytes, and stability — each
        // decode inside its own named watchdog worker.
        assert!(
            watched(&format!("{name}/value"), &seed, move |bytes| {
                decoded_execute_matches(bytes, &producer)
            }),
            "seed must decode to the actual producer DbRequest value (field-by-field): {}",
            diag(name, None, None, &seed),
        );
        assert!(
            watched(&format!("{name}/canonical"), &seed, reencode_matches),
            "seed bytes must be the canonical encoding of the decoded value: {}",
            diag(name, None, None, &seed),
        );
        assert!(
            watched(&format!("{name}/stability"), &seed, stable_under_reencode),
            "seed must be stable under decode/encode/decode: {}",
            diag(name, None, None, &seed),
        );
    }
}

/// Self-check for the structural locator: on a real producer seed carrying
/// all three capped collections, `find_collection` must locate each one by
/// PARSING the MessagePack structure (never scanning raw bytes), with the
/// correct container kind and declared count.
#[test]
fn q302_structural_locator_self_check_on_producer_seed() {
    let seed = full_seed();
    let queries = find_collection(&seed, &["batch", "queries"]).unwrap_or_else(|| {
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
    let return_only = find_collection(&seed, &["batch", "return_only"]).unwrap_or_else(|| {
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
    let epochs = find_collection(&seed, &["batch", "interner_epochs"]).unwrap_or_else(|| {
        panic!(
            "batch.interner_epochs must be located by structural parse: {}",
            diag("q302_locator/interner_epochs", None, None, &seed)
        )
    });
    assert!(epochs.is_map, "batch.interner_epochs must parse as a map");
    assert_eq!(
        epochs.declared, 2,
        "producer interner_epochs declares 2 entries"
    );
}

#[test]
fn q302_empty_input_typed_refusal_and_repeatable_no_state() {
    let err = refused(
        "q302_empty_input",
        &[],
        watched("q302_empty_input", &[], |bytes| {
            crate::validate_request_alias_caps(bytes)
        }),
    );
    assert!(
        is_non_cap_refusal(&err),
        "empty input must be a structural (non-cap) typed refusal, got {err:?}"
    );
    // State oracle: `validate_request_alias_caps` is a pure byte function;
    // there is no externally observable state (nothing published, no
    // reservation, no state machine), so the available oracles are an
    // identical repeated refusal and continued usability on valid bytes.
    // The post-refusal repeat also decodes under a named watchdog.
    let again = refused(
        "q302_empty_input/repeat",
        &[],
        watched("q302_empty_input/repeat", &[], |bytes| {
            crate::validate_request_alias_caps(bytes)
        }),
    );
    assert!(
        std::mem::discriminant(&err) == std::mem::discriminant(&again),
        "repeated empty-input calls must give the same error variant"
    );
    let valid = request_seed();
    assert!(
        watched("q302_empty_input/after_refusal", &valid, |bytes| {
            crate::validate_request_alias_caps(bytes)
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
                crate::validate_request_alias_caps(bytes)
            });
            match verdict {
                Ok(()) => assert_accepted_agreement(&case, prefix),
                Err(err) => assert_refusal_class(&case, &err, prefix),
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
                    crate::validate_request_alias_caps(bytes)
                });
                match verdict {
                    Ok(()) => assert_accepted_agreement(&case, &mutated),
                    Err(err) => assert_refusal_class(&case, &err, &mutated),
                }
                cases += 1;
            }
        }
    }
    assert!(cases > 0, "replacement sweep must run cases");
}

/// Inflation suite for the three selected collections
/// (`batch.queries` map, `batch.return_only` array, `batch.interner_epochs`
/// map), built from VALID request DTO seeds and rewritten by PARSING the
/// collection headers (never scanning raw bytes).
///
/// Reservation bound: serde's `serde::de::size_hint::cautious` and
/// rmp-serde's 1 MiB preallocation ceiling (MAX_PREALLOC_BYTES) bound how
/// many BYTES a deserializer may reserve from an untrusted declared
/// length, so even a u32::MAX declared count cannot reserve proportional
/// memory. The 1000-entry decode cap additionally bounds the number of
/// VISITED entries. Threshold derivation for the u32::MAX allocation-call
/// assertion (see `MAX_ALLOC_CALLS`): the refused walk visits at most
/// 1001 entries (wire_preflight.rs:66-71); per visited entry only the owned
/// op-map key `String`s allocate (at most 17 wire keys per serialized
/// `QueryEntry`, one `next_key::<String>()` allocation each at
/// wire_preflight.rs:33) while `IgnoredAny` values allocate nothing; the
/// refusal adds one message `String` plus bounded error scaffolding. Full
/// derivation and ceiling at `MAX_ALLOC_CALLS`.
///
/// At the cap (1000) the real encoded request must be accepted; 1001 must
/// be refused by BOTH the preflight and the typed decoder when the
/// declared count is structurally complete (declared == actual). For
/// inflated declared counts (65535, 65536, u32::MAX) over a body of
/// CAP+1 = 1001 ACTUAL entries, the preflight is still cap-refused (the
/// 1001st actual entry reaches the counter), while the typed decoder may
/// refuse STRUCTURALLY first — the internally-tagged `DbRequest`
/// (db_message.rs:59-62,78-85) buffers the whole body before the typed
/// cap visitors run — so for those the typed side asserts any typed
/// `RmpError`, not only the cap error.
#[test]
fn q302_inflated_selected_collections_refused_with_typed_cap_errors() {
    let queries = over_cap_queries_wire(CAP + 1);
    let queries_header =
        find_collection(&queries, &["batch", "queries"]).expect("batch.queries header present");
    let return_only = over_cap_return_only_wire(CAP + 1);
    let seq_header = find_collection(&return_only, &["batch", "return_only"])
        .expect("batch.return_only header present");
    let epochs = over_cap_epochs_wire(CAP + 1);
    let epochs_header = find_collection(&epochs, &["batch", "interner_epochs"])
        .expect("batch.interner_epochs header present");
    let mut cases = 0;
    for (name, body, header, path) in [
        (
            "queries_map",
            &queries,
            &queries_header,
            ["batch", "queries"],
        ),
        (
            "return_only_array",
            &return_only,
            &seq_header,
            ["batch", "return_only"],
        ),
        (
            "interner_epochs_map",
            &epochs,
            &epochs_header,
            ["batch", "interner_epochs"],
        ),
    ] {
        // Declared counts under test: 1001, 65535, 65536, u32::MAX (the
        // 1000 at-cap acceptance control runs separately below).
        for count in [1001u32, 65_535, 65_536, u32::MAX] {
            let inflated = inflate_collection(body, header, count).expect("header rewrite");
            let case = format!("q302_inflate/{name}/count={count}");
            let err = refused(
                &case,
                &inflated,
                watched(&case, &inflated, |bytes| {
                    crate::validate_request_alias_caps(bytes)
                }),
            );
            assert!(
                is_cap_refusal(&err),
                "an inflated declared count must hit the preflight cap error, got {err:?}: {}",
                diag(&case, None, None, &inflated),
            );
            // Agreement: with declared == actual (1001) the body is
            // structurally complete, so the typed decoder must ALSO refuse
            // with the cap error. With declared > actual the internally
            // tagged DbRequest may buffer structurally first — assert any
            // typed RmpError there, not only the cap error.
            let typed = watched(&format!("{case}/typed"), &inflated, decode_typed);
            if count == 1001 {
                let typed_err = refused(&format!("{case}/typed"), &inflated, typed);
                assert!(
                    is_cap_refusal(&typed_err),
                    "structurally complete over-cap count must give the typed cap error, \
                     got {typed_err:?}: {}",
                    diag(&case, None, None, &inflated),
                );
            } else {
                assert!(
                    typed.map_or_else(|err| is_typed_error(&err), |_| false),
                    "typed decode must refuse the truncated inflation with a typed error: {}",
                    diag(&case, None, None, &inflated),
                );
            }
            cases += 1;
        }
        // At-cap acceptance control: the REAL encoded request with exactly
        // CAP entries (declared == actual == 1000) must be accepted by the
        // preflight AND typed-decode to a value stable under re-encoding.
        let at_cap_bytes = match path[1] {
            "queries" => over_cap_queries_wire(CAP),
            "return_only" => over_cap_return_only_wire(CAP),
            _ => over_cap_epochs_wire(CAP),
        };
        let at_cap_case = format!("q302_inflate/{name}/at_cap_accept");
        assert!(
            watched(&at_cap_case, &at_cap_bytes, |bytes| {
                crate::validate_request_alias_caps(bytes)
            })
            .is_ok(),
            "the real at-cap (1000-entry) encoded request must be accepted: {}",
            diag(&at_cap_case, None, None, &at_cap_bytes),
        );
        assert!(
            watched(&format!("{at_cap_case}/typed"), &at_cap_bytes, decode_typed).is_ok(),
            "typed decode must accept the real at-cap request: {}",
            diag(&at_cap_case, None, None, &at_cap_bytes),
        );
        assert!(
            watched(
                &format!("{at_cap_case}/stability"),
                &at_cap_bytes,
                stable_under_reencode
            ),
            "accepted at-cap request must be stable under decode/encode/decode: {}",
            diag(&at_cap_case, None, None, &at_cap_bytes),
        );
        cases += 1;
    }
    assert_eq!(
        cases, 15,
        "3 collections x (4 inflated counts + 1 at-cap accept)"
    );
}

/// Allocation oracle: an inflated u32::MAX declaration over a body of
/// CAP+1 real entries must be cap-refused with a bounded number of
/// allocator CALLS (the global counting allocator counts calls, not
/// bytes). The counting window and the decode run on the SAME synchronous
/// watched worker thread (the allocator only counts the armed thread).
/// Threshold derivation in the `MAX_ALLOC_CALLS` doc comment.
#[test]
fn q302_allocation_call_count_bounded_on_u32_max_declaration() {
    let body = over_cap_queries_wire(CAP + 1);
    let header =
        find_collection(&body, &["batch", "queries"]).expect("batch.queries header present");
    let inflated = inflate_collection(&body, &header, u32::MAX).expect("header rewrite");
    let case = "q302_alloc/u32_max_queries";
    let (calls, verdict) = watched(case, &inflated, move |bytes| {
        crate::testing_alloc::count_allocations(move || crate::validate_request_alias_caps(bytes))
    });
    let err = refused(case, &inflated, verdict);
    assert!(
        is_cap_refusal(&err),
        "the u32::MAX declaration must be cap-refused, got {err:?}: {}",
        diag(case, None, None, &inflated),
    );
    assert!(
        calls <= MAX_ALLOC_CALLS,
        "allocation calls {calls} exceed the derived bound {MAX_ALLOC_CALLS}: {}",
        diag(case, None, None, &inflated),
    );
}

/// Parsed string/binary declared-length inflation: for the exercised header
/// widths, a declared length exceeding the bytes remaining after the value
/// must be refused STRUCTURALLY by both the preflight (the value sits under
/// an unknown key and is skipped via `IgnoredAny`) and the typed decoder;
/// assert the non-cap typed refusal class on both sides.
///
/// Targets are structurally located in COMPACT VALID request producers
/// (`compact_seed` / `compact_seed_with_bin`, real DTO encodings whose
/// empty late fields make the selected values short-tailed), never
/// raw-scanned:
/// - str8/str16/str32 target `batch.result_encoding`, the LAST wire value
///   (a real encoder-emitted fixstr with ZERO bytes after it): declared = 1
///   exceeds the remaining 0 bytes and fits every str width including u8.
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
            crate::validate_request_alias_caps(bytes)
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
    let bin8_body = compact_seed_with_bin8_tail();
    assert!(
        watched("q302_strlen/bin8_valid_control", &bin8_body, |bytes| {
            crate::validate_request_alias_caps(bytes)
        })
        .is_ok(),
        "the compact seed with the appended bin8 tail must pass the preflight: {}",
        diag("q302_strlen/bin8_valid_control", None, None, &bin8_body),
    );
    for (name, body, path, kind) in [
        (
            "str8",
            &str_body,
            &["batch", "result_encoding"][..],
            StrBinKind::Str8,
        ),
        (
            "str16",
            &str_body,
            &["batch", "result_encoding"][..],
            StrBinKind::Str16,
        ),
        (
            "str32",
            &str_body,
            &["batch", "result_encoding"][..],
            StrBinKind::Str32,
        ),
        ("bin8", &bin8_body, &["tail_bin"][..], StrBinKind::Bin8),
        (
            "bin16",
            &bin16_body,
            &["batch", "id"][..],
            StrBinKind::Bin16,
        ),
        (
            "bin32",
            &bin32_body,
            &["batch", "id"][..],
            StrBinKind::Bin32,
        ),
    ] {
        let pos = find_value_pos(body, path).expect("target value located structurally");
        let inflated = inflate_string_len(body, path, kind)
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
                crate::validate_request_alias_caps(bytes)
            }),
        );
        assert!(
            is_non_cap_refusal(&err),
            "a declared string/binary length beyond the remaining bytes must be a \
             STRUCTURAL (non-cap) typed refusal, got {err:?}: {}",
            diag(&case, None, None, &inflated),
        );
        let typed = refused(
            &format!("{case}/typed"),
            &inflated,
            watched(&format!("{case}/typed"), &inflated, decode_typed),
        );
        assert!(
            is_non_cap_refusal(&typed),
            "typed decode must refuse the inflated length structurally, got {typed:?}: {}",
            diag(&case, None, None, &inflated),
        );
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
            crate::validate_request_alias_caps(bytes)
        }),
    );
    assert!(
        is_cap_refusal(&err),
        "expected the cap refusal, got {err:?}: {}",
        diag("q302_dup_map_100k", None, None, &dup),
    );
    // Agreement oracle for the duplicate-map refusal: the typed decoder must
    // refuse with the cap error too (it counts wire entries at
    // decode_caps.rs:52-56 before any duplicate collapse).
    let typed = refused(
        "q302_dup_map_100k/typed",
        &dup,
        watched("q302_dup_map_100k/typed", &dup, decode_typed),
    );
    assert!(
        is_cap_refusal(&typed),
        "typed refusal must be the cap error, got {typed:?}: {}",
        diag("q302_dup_map_100k/typed", None, None, &dup),
    );

    let array = over_cap_return_only_wire(huge);
    let err = refused(
        "q302_alias_array_100k",
        &array,
        watched("q302_alias_array_100k", &array, |bytes| {
            crate::validate_request_alias_caps(bytes)
        }),
    );
    assert!(
        is_cap_refusal(&err),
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
        crate::validate_request_alias_caps(bytes)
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
/// wire counter (1001 > 1000). Typed decoding instead buffers the nested
/// `BatchOp` into a `QueryValue` (batch_op.rs:398-425) whose `TMap`
/// collapses the duplicate keys BEFORE `decode_caps` ever sees them, so
/// the nested typed cap is bypassed and the typed decode ACCEPTS — this is
/// exactly the buffering window documented at decode_caps.rs:11-16, kept
/// here as documented behavior (not an additional red oracle): the
/// accepted value is verified as a collapsed single "dup" entry.
#[test]
fn q302_nested_duplicate_alias_preflight_refuses_typed_buffers_and_collapses() {
    let wire = nested_dup_queries_wire(CAP + 1);
    let case = "q302_nested_dup_1001";
    let err = refused(
        case,
        &wire,
        watched(case, &wire, |bytes| {
            crate::validate_request_alias_caps(bytes)
        }),
    );
    assert!(
        is_cap_refusal(&err),
        "the preflight must reject the nested duplicates at its raw wire counter, \
         got {err:?}: {}",
        diag(case, None, None, &wire),
    );
    // Typed decode: buffering collapses the duplicates before the typed
    // cap, so the decode ACCEPTS (documented behavior); verify the
    // accepted value carries exactly one collapsed nested entry.
    let decoded = watched(&format!("{case}/typed"), &wire, decode_typed);
    let ok = decoded.unwrap_or_else(|err| {
        panic!(
            "typed decode buffers the nested BatchOp into QueryValue and collapses the \
             duplicates before the typed cap, so it must ACCEPT, got {err:?}: {}",
            diag(&format!("{case}/typed"), None, None, &wire),
        )
    });
    let DbRequest::Execute { batch, .. } = ok else {
        panic!(
            "producer is an Execute request: {}",
            diag(case, None, None, &wire)
        );
    };
    let entry = batch
        .queries
        .get("sub")
        .expect("outer alias 'sub' must survive");
    let BatchOp::Batch(sub) = &entry.op else {
        panic!(
            "nested entry must be a Batch op: {}",
            diag(case, None, None, &wire)
        );
    };
    assert_eq!(
        sub.batch.queries.len(),
        1,
        "the nested 1001 duplicate wire keys must collapse to one typed entry: {}",
        diag(case, None, None, &wire),
    );
    assert!(
        sub.batch.queries.contains_key("dup"),
        "the surviving collapsed alias is the duplicate alias 'dup': {}",
        diag(case, None, None, &wire),
    );
}

#[test]
fn q302_ignored_field_depth_10000_refused_without_stack_overflow() {
    let deep = depth_wire(IGNORED_DEPTH);
    let err = refused(
        "q302_ignored_depth_10000",
        &deep,
        watched("q302_ignored_depth_10000", &deep, |bytes| {
            crate::validate_request_alias_caps(bytes)
        }),
    );
    assert!(
        matches!(err, RmpError::DepthLimitExceeded),
        "deep nesting inside a skipped field must hit rmp-serde's typed depth limit, \
         got {err:?}: {}",
        diag("q302_ignored_depth_10000", None, None, &deep),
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
            crate::validate_request_alias_caps(input)
        });
        match verdict {
            Err(err) => assert_refusal_class(&case, &err, &bytes),
            Ok(()) => assert_accepted_agreement(&case, &bytes),
        }
        cases += 1;
    }
    assert_eq!(
        cases, RANDOM_CASES,
        "the deterministic sweep must be complete"
    );
}

/// RED ORACLE (suspected production defect, kept red on purpose): the
/// preflight deserializes a single value from the slice and never checks
/// that the whole input was consumed, so a valid request followed by
/// arbitrary trailing bytes is ACCEPTED (rmp_serde::Deserializer::new at
/// wire_preflight.rs:125-126 has no remaining-bytes check; typed
/// `rmp_serde::from_slice` shows the same leniency). The trailing value is
/// generated by this crate's own serializer (`QueryValue::Null` via
/// rmp_serde), never hand-typed. This test asserts the desired behavior
/// and is expected to fail until production closes the trailing-byte
/// window. Do not weaken. It is the ONLY red oracle in this lane.
#[test]
fn q302_red_oracle_trailing_bytes_must_be_refused() {
    let seed = request_seed();
    let mut with_trailing = seed.clone();
    let trailing = rmp_serde::to_vec_named(&QueryValue::Null)
        .expect("this crate's serializer produces the trailing value");
    with_trailing.extend_from_slice(&trailing);
    let verdict = watched("q302_trailing_bytes_red_oracle", &with_trailing, |bytes| {
        crate::validate_request_alias_caps(bytes)
    });
    assert!(
        verdict.is_err(),
        "RED ORACLE (suspected production defect, kept red on purpose): unvalidated \
         trailing bytes after a valid request must be refused \
         (wire_preflight.rs:125-126); {}",
        diag("q302_trailing_bytes_red_oracle", None, None, &with_trailing),
    );
}
