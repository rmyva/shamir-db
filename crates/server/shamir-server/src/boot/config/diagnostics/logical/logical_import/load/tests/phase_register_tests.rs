//! Unit tests for the driver's phase registers (moved out of `driver.rs`):
//! the phase a killed import was inside of must stay named, and the slowest
//! completed phase of an attempt must be readable and resettable.

use std::time::{Duration, Instant};

use super::super::super::driver::{active_import_phase, phase, phase_begin, slowest_import_phase};

/// The active-phase register must keep the phase a killed import was
/// inside of: `phase_begin` names it and only the matching end-of-phase
/// `phase` line (or the next begin) changes it. Red before the register
/// existed: a budget-timeout kill could not name the active phase.
///
/// The same `phase()` lines feed the slowest-phase note: the strictly
/// longest completed phase wins, and a new attempt's preflight begin
/// clears it. Red before the note existed: the budget test's elapsed-time
/// assertion could not name the slow import phase, only the totals.
#[test]
fn phase_begin_names_the_active_phase_until_it_completes() {
    phase_begin("validate");
    assert_eq!(active_import_phase(), Some("validate"));
    // The completed phase releases the register ...
    phase(
        "validate",
        Instant::now() - std::time::Duration::from_secs(1),
        "",
    );
    assert_eq!(active_import_phase(), None);
    // ... and the next begin names the next phase.
    phase_begin("publish");
    assert_eq!(active_import_phase(), Some("publish"));

    // Slowest-phase note: a new attempt's preflight begin clears it ...
    phase_begin("preflight");
    assert_eq!(slowest_import_phase(), None);
    // ... a shorter later phase does not displace the longer one ...
    phase(
        "record_load",
        Instant::now() - Duration::from_millis(100),
        "",
    );
    phase("validate", Instant::now() - Duration::from_millis(40), "");
    let slowest = slowest_import_phase().expect("the completed record_load is noted");
    assert_eq!(slowest.0, "record_load");
    assert!(
        slowest.1 >= 100,
        "record_load stays the slowest: {slowest:?}"
    );
    // ... and a longer later phase wins.
    phase(
        "receipt_hash",
        Instant::now() - Duration::from_millis(200),
        "",
    );
    let slowest = slowest_import_phase().expect("the completed receipt_hash is noted");
    assert_eq!(slowest.0, "receipt_hash");
    assert!(
        slowest.1 >= 200,
        "the longer phase displaces the shorter: {slowest:?}"
    );
    // A new attempt clears the note again.
    phase_begin("preflight");
    assert_eq!(slowest_import_phase(), None);
}
