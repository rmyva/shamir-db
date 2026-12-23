//! Allocation oracle for `RecordId::try_from_bytes`: the raw fixed-size
//! conversion must request ZERO allocations on the worker thread inside the
//! `crate::testing_alloc::count_allocations` window (the counting global
//! allocator is wired at src/types/tests/allocation_counter.rs; no second
//! allocator is added here). No allocation cap is claimed for text parsing.

use crate::testing_alloc::count_allocations;
use crate::types::record_id::RecordId;

use super::prng::XorShift64Star;
use super::support::{input_hex, run_case};

#[test]
fn try_from_bytes_requests_zero_allocations() {
    let mut rng = XorShift64Star::new(0x2164_A110_C8E0_0010);
    let mut bytes = [0u8; 16];
    for slot in bytes.iter_mut() {
        *slot = (rng.next_u64() & 0xff) as u8;
    }
    let diag = input_hex(&bytes);
    run_case("alloc_try_from_bytes_len_16", diag, move || {
        let (count, parsed) = count_allocations(|| RecordId::try_from_bytes(&bytes));
        let id = parsed.expect("16-byte input must parse");
        assert_eq!(id.as_bytes(), &bytes, "parsed value must be the input");
        assert_eq!(count, 0, "try_from_bytes requested {count} allocations");
        Ok(())
    });
    // The refusal path (wrong length) must also be allocation-free. The
    // 15-byte input is an OWNED buffer moved into the closure (a borrowed
    // slice would not be 'static); the count window surrounds ONLY the
    // try_from_bytes call.
    let mut short = [0u8; 15];
    short.copy_from_slice(&bytes[..15]);
    let diag = input_hex(&short);
    run_case("alloc_try_from_bytes_len_15", diag, move || {
        let (count, parsed) = count_allocations(|| RecordId::try_from_bytes(&short));
        assert!(parsed.is_none(), "15-byte input must be refused");
        assert_eq!(
            count, 0,
            "try_from_bytes refusal requested {count} allocations"
        );
        Ok(())
    });
}
