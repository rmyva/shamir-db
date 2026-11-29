use super::wire_dictionary_scan_tests::{
    check_all_types, check_completeness, check_hand_written_exist, check_snapshot_sanity, corpus,
};

#[test]
fn snapshot_order_pins_declaration_order_of_every_derived_wire_type() {
    let c = corpus();
    // Run the aggregate driver before the independent CHECK 0/3 existence
    // guards so missing scan entries are reported as mismatch lines here.
    let mism = check_all_types(c);
    assert!(
        mism.is_empty(),
        "wire-dictionary mismatches:\n{}",
        mism.join("\n")
    );
    check_snapshot_sanity(c).unwrap_or_else(|e| panic!("{e}"));
}

#[test]
fn snapshot_is_complete_no_silent_new_wire_type() {
    let c = corpus();
    check_snapshot_sanity(c).unwrap_or_else(|e| panic!("{e}"));
    check_completeness(c).unwrap_or_else(|e| panic!("{e}"));
}

#[test]
fn snapshot_hand_written_types_still_exist_in_the_crate() {
    let c = corpus();
    check_snapshot_sanity(c).unwrap_or_else(|e| panic!("{e}"));
    check_hand_written_exist(c).unwrap_or_else(|e| panic!("{e}"));
}
