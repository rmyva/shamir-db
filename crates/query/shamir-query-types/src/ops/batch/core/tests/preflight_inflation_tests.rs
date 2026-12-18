//! Declared-count inflation / at-cap / allocation-bound suite for the
//! untrusted-bytes numeric request entrance (task #2166, brief 302) —
//! split from `preflight_hostile_tests.rs` for the 1000-line layout cap.
//! Content moved verbatim apart from the import list.

use crate::wire::preflight::numeric_caps::{validate_numeric_request_caps, NumericPreflightError};
use crate::wire::preflight::RequestDecodeError;
use rmp_serde::decode::Error as RmpError;

use super::preflight_harness::{
    decode_typed, diag, find_numeric_collection, inflate_collection, last_epochs_wire,
    last_queries_wire, last_return_only_wire, stable_under_reencode, watched, CAP,
};
use super::preflight_hostile_tests::refused;

/// Byte oracle: MAXIMUM REQUESTED allocator BYTES for the measured
/// `validate_numeric_request_caps` layer (numeric alias traversal plus raw
/// walk), derived as a function of the input length `L = input.len()` and
/// checked with checked arithmetic at the use site. Counting semantics as
/// implemented by `count_allocation_bytes`: requested bytes = `layout.size()`
/// per alloc/alloc_zeroed, `new_size` per realloc, dealloc NOT counted,
/// saturating addition.
///
/// Source-derived components (numeric_caps.rs, raw_cursor.rs):
///
/// 1. NO payload allocation: the numeric alias walk (`walk_aliases` ->
///    `walk_struct` / `count_alias_map` / `count_return_only`) uses only
///    stack values (`RawCursor` borrows the body; the duplicate-known-id
///    set is the fixed `[u64; MAX_KNOWN_FIELDS]` array at numeric_caps.rs),
///    and the raw walk skips string/bin/ext payloads by declared length
///    without reading or copying them (raw_cursor.rs module docs). No owned
///    map keys, no reader scratch: the obsolete named-path `ReadReader`
///    scratch / `next_key::<String>()` estimates do not apply to this
///    numeric layer and are gone.
/// 2. The only heap use is one traversal stack `Vec<(bool, usize)>` per
///    `skip_value_at_depth` call (raw_cursor.rs), each element
///    `size_of::<(bool, usize)>() == 16` bytes. A stack is bounded by
///    `MAX_RAW_WIRE_DEPTH = 256` entries (raw_cursor.rs `push_frame`), and
///    a doubling-growth `Vec`'s cumulative REQUESTED sizes are at most 2x
///    its final capacity, so ONE call requests at most
///    `2 * MAX_RAW_WIRE_DEPTH * 16 = 8192` bytes.
/// 3. Every `skip_value_at_depth` call consumes at least one input byte and
///    the calls do not overlap in consumed bytes, so there are at most L
///    such calls (the numeric schema walk and `walk_raw_body`'s root skip
///    are included in this count).
///
/// Total ≤ `8192 * L`, with no unexplained term. Scope note: the doubling
/// growth factor (2) is the allocator-implementation property Rust's
/// `RawVec` exhibits; it is the same property the previous derivation
/// relied on, now stated explicitly rather than hidden in a byte constant.
/// The refusal itself is a `Copy` enum (no heap string), and its `Display`
/// is never invoked inside the measurement window.
///
/// The byte-bound derivation above, as code: the total
/// `8192 * input_len` computed with checked arithmetic, so the derived
/// bound is reusable and explicit rather than an inline expression at the
/// single use site. `None` only on usize overflow.
fn max_requested_bytes(input_len: usize) -> Option<usize> {
    input_len.checked_mul(2 * crate::wire::preflight::raw_cursor::MAX_RAW_WIRE_DEPTH * 16)
}

/// Inflation suite for the three selected collections
/// (`batch.queries` map, `batch.return_only` array, `batch.interner_epochs`
/// map), built from the valid MINIMAL last-field producers
/// ([`last_queries_wire`] / [`last_return_only_wire`] /
/// [`last_epochs_wire`]) at exactly CAP = 1000 real entries — never from
/// already-over-cap fixtures. Each producer is a full-DTO-valid
/// `DbRequest::Execute` wire whose SELECTED collection is the LAST pair of
/// the encoded `batch` map, so no following sibling can be consumed as the
/// extra "entry". The collection header is located by PARSING (never raw
/// scanning) and ONLY the declared count is rewritten to 1001, 65535,
/// 65536 and u32::MAX — 2 live collections x 4 counts = 8 declared-count
/// `NumericDepth(RawCursorError::Truncated)` refusals (the entrance raw
/// walk runs before schema-aware cap checks). Retired member 11 (FK1 §B)
/// is never emitted, so it is covered by the tombstone refusal controls.
#[test]
fn q302_inflated_selected_collections_refused_structurally_invalid_marker_read() {
    let queries = last_queries_wire(CAP);
    let return_only = last_return_only_wire(CAP);
    // Validity control: each unmodified exact-CAP minimal seed is a valid
    // full-DTO request — the preflight accepts AND the typed decode accepts
    // (the omitted BatchRequest fields all carry real serde defaults).
    for (name, bytes) in [
        ("queries_map", &queries),
        ("return_only_array", &return_only),
    ] {
        let control = format!("q302_inflate/{name}/at_cap_seed");
        assert!(
            watched(&control, bytes, |input| {
                crate::wire::preflight::decode_db_request(input).map(|_| ())
            })
            .is_ok(),
            "the unmodified exact-CAP last-field seed must pass the preflight: {}",
            diag(&control, None, None, bytes),
        );
        assert!(
            watched(&format!("{control}/typed"), bytes, decode_typed).is_ok(),
            "the unmodified exact-CAP last-field seed must typed-decode: {}",
            diag(&control, None, None, bytes),
        );
    }
    // Tombstone refusal control: the retired member-11 wire shape (same
    // minimal last-field producer family) must be refused, not accepted.
    // Production refuses the tombstone at the RAW preflight layer
    // (numeric_caps.rs `FieldAction::Retired` ->
    // `NumericPreflightError::Malformed`), before typed decode and with no
    // diagnostic echo, so the exact class is
    // `NumericCaps(NumericPreflightError::Malformed)` (design FK1 §B).
    let epochs = last_epochs_wire(1);
    let tombstone = "q302_inflate/interner_epochs_tombstone_refused";
    let tombstone_err = watched(tombstone, &epochs, |input| {
        crate::wire::preflight::decode_db_request(input)
    })
    .expect_err("the retired interner_epochs tombstone member must be refused");
    assert!(
        matches!(
            tombstone_err,
            RequestDecodeError::NumericCaps(NumericPreflightError::Malformed)
        ),
        "the member-11 tombstone must be refused by the raw preflight as \
         Malformed, got: {tombstone_err:?}"
    );
    let mut cases = 0;
    for (name, body, path) in [
        ("queries_map", &queries, &[2, 2, 7][..]),
        ("return_only_array", &return_only, &[2, 2, 9][..]),
    ] {
        let header = find_numeric_collection(body, path)
            .unwrap_or_else(|| panic!("{name} header must be located by structural parse"));
        for count in [1001u64, 65_535, 65_536, u32::MAX as u64] {
            let count = u32::try_from(count).expect("table counts are u32");
            let inflated = inflate_collection(body, &header, count).expect("header rewrite");
            let case = format!("q302_inflate/{name}/count={count}");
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
                "a declared count above the real 1000-entry body must fail \
                 raw traversal on the missing next marker (Truncated), got {err:?}: {}",
                diag(&case, None, None, &inflated),
            );
            // Agreement: the typed decoder fails at the same missing marker.
            let typed = refused(
                &format!("{case}/typed"),
                &inflated,
                watched(&format!("{case}/typed"), &inflated, decode_typed),
            );
            assert!(
                matches!(typed, RmpError::InvalidMarkerRead(_)),
                "typed decode must refuse the declared-count inflation with a missing \
                 next marker (InvalidMarkerRead), got {typed:?}: {}",
                diag(&case, None, None, &inflated),
            );
            cases += 1;
        }
    }
    assert_eq!(
        cases, 8,
        "2 live collections x 4 inflated declared counts (1001, 65535, 65536, u32::MAX)"
    );
}

/// At-cap acceptance control, split from the inflation suite: the valid
/// MINIMAL last-field seed ([`last_queries_wire`] /
/// [`last_return_only_wire`] / [`last_epochs_wire`]) with exactly
/// CAP = 1000 entries (declared == actual) per selected collection — the
/// At-cap acceptance control, split from the inflation suite: the valid
/// MINIMAL last-field seed ([`last_queries_wire`] / [`last_return_only_wire`])
/// with exactly CAP = 1000 entries (declared == actual) per selected
/// collection — the SAME valid last-field shapes the inflation suite
/// rewrites — must be ACCEPTED by the preflight, typed-decode to a value,
/// and be stable under decode/encode/decode — one named case per
/// collection. The retired `interner_epochs` member 11 (design FK1 §B) is
/// a REFUSAL case instead: the raw shape passes the structural walk but
/// the strict typed decode must refuse the tombstone member.
#[test]
fn q302_at_cap_selected_collections_accepted_with_stable_typed_decode() {
    let mut cases = 0;
    for (name, bytes) in [
        ("queries_map", last_queries_wire(CAP)),
        ("return_only_array", last_return_only_wire(CAP)),
    ] {
        let case = format!("q302_at_cap/{name}");
        assert!(
            watched(&case, &bytes, |input| {
                crate::wire::preflight::decode_db_request(input).map(|_| ())
            })
            .is_ok(),
            "the real at-cap (1000-entry) encoded request must be accepted: {}",
            diag(&case, None, None, &bytes),
        );
        assert!(
            watched(&format!("{case}/typed"), &bytes, decode_typed).is_ok(),
            "typed decode must accept the real at-cap request: {}",
            diag(&case, None, None, &bytes),
        );
        assert!(
            watched(&format!("{case}/stability"), &bytes, stable_under_reencode),
            "accepted at-cap request must be stable under decode/encode/decode: {}",
            diag(&case, None, None, &bytes),
        );
        cases += 1;
    }
    assert_eq!(cases, 2, "one at-cap accepted control per live collection");

    // Refusal control: the retired member-11 tombstone map must never be
    // accepted, at any size. The raw preflight refuses it before typed
    // decode (numeric_caps.rs `FieldAction::Retired` -> `Malformed`, no
    // diagnostic echo; design FK1 §B).
    let epochs = last_epochs_wire(CAP);
    let case = "q302_at_cap/interner_epochs_tombstone_refused";
    let error = watched(case, &epochs, |input| {
        crate::wire::preflight::decode_db_request(input)
    })
    .expect_err("the retired interner_epochs tombstone member must be refused");
    assert!(
        matches!(
            error,
            RequestDecodeError::NumericCaps(NumericPreflightError::Malformed)
        ),
        "the member-11 tombstone must be refused by the raw preflight as \
         Malformed, got: {error:?}"
    );
}

/// Allocation-byte oracle: a valid minimal last-field request with exactly
/// CAP real queries has its structurally located map count rewritten to
/// `u32::MAX`. This measurement covers ONLY the standalone combined
/// `validate_numeric_request_caps` (numeric_caps.rs:369-377): it runs
/// `walk_aliases` FIRST and only then `walk_raw_body` — the inverse of the
/// request entrance, which raw-walks first. On this fixture the alias walk
/// itself refuses BEFORE the raw walk is reached: the declared u32::MAX
/// map holds only the 1000 real entries, and after consuming them
/// `count_alias_map`'s next `read_unsigned_id` hits end-of-input, yielding
/// `NumericPreflightError::Truncated`. The cap ordering cannot fire here:
/// `AliasCapExceeded` requires an actual 1001st alias key, and none exists.
/// (An over-cap fixture with 1001 REAL entries would produce
/// `AliasCapExceeded(Queries)`; those live in `q302_huge...`.) The request
/// entrance composes raw-walk-first, so it reports the same
/// `NumericDepth(RawCursorError::Truncated)` — asserted below for the
/// typed decode, not the entrance.
///
/// Typed decoding runs afterward, outside the allocation-counting window;
/// the requested-byte bound is `8192 * input.len()`, computed with checked
/// arithmetic from the documented stack-only allocation budget (see
/// [`max_requested_bytes`]).
#[test]
fn q302_allocation_requested_bytes_bounded_on_u32_max_declaration() {
    let body = last_queries_wire(CAP);
    let header = find_numeric_collection(&body, &[2, 2, 7]).expect("batch.queries header present");
    let inflated = inflate_collection(&body, &header, u32::MAX).expect("header rewrite");
    let bound = max_requested_bytes(inflated.len()).expect("the byte bound fits usize");
    let case = "q302_alloc/u32_max_queries_bytes";
    let (bytes_requested, verdict) = watched(case, &inflated, move |input| {
        crate::testing_alloc::count_allocation_bytes(move || validate_numeric_request_caps(input))
    });
    let err = refused(case, &inflated, verdict);
    assert!(
        matches!(err, NumericPreflightError::Truncated),
        "the u32::MAX declaration over a 1000-entry body must be refused \n         structurally (Truncated): the alias walk itself hits the missing \
         1001st key before any cap can fire, got {err:?}: {}",
        diag(case, None, None, &inflated),
    );
    assert!(
        bytes_requested <= bound,
        "requested allocation bytes {bytes_requested} exceed the derived bound {bound} \
         (8192 * {}): {}",
        inflated.len(),
        diag(case, None, None, &inflated),
    );
    let typed = refused(
        &format!("{case}/typed"),
        &inflated,
        watched(&format!("{case}/typed"), &inflated, decode_typed),
    );
    assert!(
        matches!(typed, RmpError::InvalidMarkerRead(_)),
        "typed decode must refuse the declared-count inflation with a missing \
         next marker (InvalidMarkerRead), got {typed:?}: {}",
        diag(case, None, None, &inflated),
    );
}
